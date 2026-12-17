use anyhow::{Result, bail};
use cacheteria::analysis;
use cacheteria::pool::{
    exec_with_repo, gc_worktrees, list_worktrees, pool_stats, purge_worktree, seed_pool,
};
use cacheteria::server::Server;
use cacheteria::store::{Store, default_root};
use clap::{Parser, Subcommand};
use std::io;
use std::path::PathBuf;
use std::time::Duration;

mod project;

#[derive(Parser)]
#[command(
    name = "cacheteria",
    version,
    about = "Local, content-addressed build and dependency cache for Maven"
)]
struct Cli {
    /// Cache directory (default: $CACHETERIA_DIR or ~/.cache/cacheteria)
    #[arg(long, global = true)]
    dir: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Enable the matching extension in this Maven project without replacing existing files
    Init {
        /// Enable it for every project of this user in ~/.m2/extensions.xml (Maven 3.10+)
        #[arg(long)]
        global: bool,
    },
    /// Check Maven, Java, extension setup, the shared instance and Docker without building
    Doctor,
    /// Run the shared instance that Maven builds connect to (foreground, live console output)
    Start {
        /// Disable the build dashboard
        #[arg(long)]
        no_dashboard: bool,
        /// Make the dashboard read-only instead of allowing overrides for the next build
        #[arg(long, conflicts_with = "no_dashboard")]
        no_live_settings: bool,
        // Keep accepting the previous opt-in flag in existing launch scripts.
        #[arg(long, hide = true, conflicts_with_all = ["no_dashboard", "no_live_settings"])]
        live_settings: bool,
        /// Detach and run in the background, logging to <dir>/run/daemon.log
        #[arg(long)]
        daemon: bool,
        /// Log individual cache operations and client connections
        #[arg(short, long)]
        verbose: bool,
        /// Seconds between activity summaries (default: off, 10 with --verbose; 0 disables)
        #[arg(long)]
        status_interval: Option<u64>,
        #[arg(long, hide = true, conflicts_with = "daemon")]
        daemon_child: bool,
    },
    /// Stop the running instance after its active clients finish
    Stop {
        /// Seconds to wait for the instance to exit
        #[arg(long, default_value_t = 10)]
        wait_secs: u64,
    },
    /// Show whether an instance is running and its live counters (exit 1 if not)
    Status,
    /// JSON-lines protocol on stdin/stdout, private to one caller (Maven fallback)
    Serve,
    /// Show cache location, entry count and size
    Stats,
    /// List private worktree repositories and their IDs
    Worktrees,
    /// Delete one private worktree repository, leaving its checkout and shared cache untouched
    PurgeWorktree {
        /// Exact ID from `cacheteria worktrees` or the dashboard
        id: String,
    },
    /// Read a local report recorded with mvn -Dcacheteria.analyze=true
    Analyze {
        /// JSON report from one Maven session
        #[arg(default_value = "target/cacheteria-analysis.json")]
        report: PathBuf,
        /// Also write a self-contained HTML report
        #[arg(long, conflicts_with = "compare")]
        html: Option<PathBuf>,
        /// Compare with an earlier local analysis, without contacting the engine
        #[arg(long, value_name = "BEFORE")]
        compare: Option<PathBuf>,
        /// Emit a structured comparison instead of text
        #[arg(long, requires = "compare")]
        json: bool,
    },
    /// Print a snapshot inventory for read-through caching (never uploads anything)
    RemoteIndex,
    /// Import verified third-party release artifacts from a Maven local repository into the shared pool
    SeedPool {
        /// Source Maven local repository (default: ~/.m2/repository)
        #[arg(long)]
        from: Option<PathBuf>,
    },
    /// Run an external command while holding a shared lease on this worktree's repository overlay
    Exec {
        /// Directory inside the target worktree (default: current directory)
        #[arg(long)]
        worktree: Option<PathBuf>,
        /// Command and arguments to run (after `--`)
        #[arg(required = true, last = true)]
        command: Vec<String>,
    },
    /// Evict least-recently-used entries until the cache fits in --max-size and prune deleted worktrees
    Gc {
        /// Report each evicted goal, its original execution time and incremental blob cost
        #[arg(short, long)]
        verbose: bool,
        /// e.g. 500M, 2G
        #[arg(long, default_value = "5G")]
        max_size: String,
        /// Keep unreferenced blobs and newly created worktrees younger than this many seconds
        #[arg(long, default_value_t = 600)]
        grace_secs: u64,
    },
    /// Delete the whole cache (including the shared m2 pool and all worktree overlays)
    Clear,
}

fn parse_size(s: &str) -> Result<u64> {
    let s = s.trim().to_ascii_uppercase();
    let (num, mul) = match s.chars().last() {
        Some('K') => (&s[..s.len() - 1], 1u64 << 10),
        Some('M') => (&s[..s.len() - 1], 1 << 20),
        Some('G') => (&s[..s.len() - 1], 1 << 30),
        Some(c) if c.is_ascii_digit() => (&s[..], 1),
        _ => bail!("invalid size: {s}"),
    };
    num.parse::<u64>()?
        .checked_mul(mul)
        .ok_or_else(|| anyhow::anyhow!("size overflow: {s}"))
}

#[cfg(unix)]
fn start(
    root: PathBuf,
    daemon: bool,
    verbose: bool,
    status_interval: u64,
    daemon_child: bool,
    no_dashboard: bool,
    live_settings: bool,
) -> Result<()> {
    // Absolute, so the instance keeps working regardless of its working directory.
    let root = std::path::absolute(root)?;
    if daemon {
        cacheteria::daemon::spawn_detached(
            &root,
            status_interval,
            verbose,
            no_dashboard,
            live_settings,
        )
    } else {
        cacheteria::daemon::run(
            root,
            Duration::from_secs(status_interval),
            verbose,
            daemon_child,
            no_dashboard,
            live_settings,
        )
    }
}

#[cfg(unix)]
fn stop(root: PathBuf, wait_secs: u64) -> Result<()> {
    cacheteria::daemon::stop(&std::path::absolute(root)?, Duration::from_secs(wait_secs))
}

#[cfg(unix)]
fn status(root: PathBuf) -> Result<()> {
    if cacheteria::daemon::print_status(&std::path::absolute(root)?)? {
        Ok(())
    } else {
        std::process::exit(1)
    }
}

#[cfg(not(unix))]
fn start(_: PathBuf, _: bool, _: bool, _: u64, _: bool, _: bool, _: bool) -> Result<()> {
    bail!("start requires a Unix platform; Maven falls back to a private `serve` process")
}

#[cfg(not(unix))]
fn stop(_: PathBuf, _: u64) -> Result<()> {
    bail!("stop requires a Unix platform")
}

#[cfg(not(unix))]
fn status(_: PathBuf) -> Result<()> {
    bail!("status requires a Unix platform")
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let root = cli.dir.clone().unwrap_or_else(default_root);
    match cli.cmd {
        Cmd::Init { global } => project::init(global),
        Cmd::Doctor => project::doctor(cli.dir),
        Cmd::Start {
            daemon,
            no_dashboard,
            no_live_settings,
            live_settings: _,
            verbose,
            status_interval,
            daemon_child,
        } => start(
            root,
            daemon,
            verbose,
            status_interval.unwrap_or(if verbose { 10 } else { 0 }),
            daemon_child,
            no_dashboard,
            !no_dashboard && !no_live_settings,
        ),
        Cmd::Stop { wait_secs } => stop(root, wait_secs),
        Cmd::Status => status(root),
        Cmd::Analyze {
            report,
            html,
            compare,
            json,
        } => match compare {
            Some(before) => analysis::compare(&before, &report, json),
            None => analysis::analyze(&report, html.as_deref()),
        },
        Cmd::Serve => Server::new(Store::open(root)?.with_remote_env())
            .run(io::stdin().lock(), io::stdout().lock()),
        Cmd::RemoteIndex => {
            use std::io::Write;
            io::stdout()
                .lock()
                .write_all(&Store::open(root)?.remote_index()?)?;
            Ok(())
        }
        Cmd::Stats => {
            let (entries, blobs, size) = Store::open(root.clone())?.stats()?;
            let (pool_files, pool_bytes, wt_count, wt_bytes) = pool_stats(&root);
            println!(
                "dir:       {}\nentries:   {entries}\nblobs:     {blobs}\nsize:      {:.1} MiB\nm2 pool:   {pool_files} files ({:.1} MiB)\nworktrees: {wt_count} overlays ({:.1} MiB)",
                root.display(),
                size as f64 / 1048576.0,
                pool_bytes as f64 / 1048576.0,
                wt_bytes as f64 / 1048576.0,
            );
            Ok(())
        }
        Cmd::Worktrees => {
            for meta in list_worktrees(&root)? {
                println!("{}\t{}", meta.id, meta.worktree.display());
            }
            Ok(())
        }
        Cmd::PurgeWorktree { id } => {
            if purge_worktree(&root, &id)? {
                println!("purged private repository {id}; shared cache unchanged");
                Ok(())
            } else {
                bail!("worktree {id} has an active build; no files removed")
            }
        }
        Cmd::SeedPool { from } => {
            let src = from.unwrap_or_else(|| {
                let home = std::env::var_os("HOME")
                    .or_else(|| std::env::var_os("USERPROFILE"))
                    .unwrap_or_else(|| ".".into());
                PathBuf::from(home).join(".m2").join("repository")
            });
            let st = seed_pool(&root, &src)?;
            println!(
                "seeded {} files ({:.1} MiB) from {} into {}",
                st.promoted_files,
                st.promoted_bytes as f64 / 1048576.0,
                src.display(),
                root.join("m2").display(),
            );
            Ok(())
        }
        Cmd::Exec { worktree, command } => {
            let cwd = match worktree {
                Some(p) => p,
                None => std::env::current_dir()?,
            };
            let code = exec_with_repo(&root, &cwd, &command)?;
            if code != 0 {
                std::process::exit(code);
            }
            Ok(())
        }
        Cmd::Gc {
            verbose,
            max_size,
            grace_secs,
        } => {
            let max_bytes = parse_size(&max_size)?;
            let grace = Duration::from_secs(grace_secs);
            let (wt_removed, _) = gc_worktrees(&root, grace)?;
            let (m, b) =
                Store::open(root)?.gc_with_evictions(max_bytes, grace, |entry, bytes| {
                    if verbose {
                        let time = entry.execution_ns.map_or_else(
                            || "unknown".to_string(),
                            |ns| format!("{:.3}s", Duration::from_nanos(ns).as_secs_f64()),
                        );
                        eprintln!(
                            "evicted {:?} execution={time} additional_bytes={bytes}",
                            entry.id
                        );
                    }
                })?;
            println!("removed {m} entries, {b} blobs, {wt_removed} dead worktrees");
            Ok(())
        }
        Cmd::Clear => {
            #[cfg(unix)]
            cacheteria::daemon::ensure_not_running(&root, "clear")?;
            if root.exists() {
                clear_store(&root)?;
            }
            println!("cleared {}", root.display());
            Ok(())
        }
    }
}

fn clear_store(root: &std::path::Path) -> Result<()> {
    #[cfg(windows)]
    #[allow(clippy::permissions_set_readonly_false)]
    {
        for e in walkdir::WalkDir::new(root).into_iter().flatten() {
            if e.file_type().is_file()
                && let Ok(meta) = std::fs::metadata(e.path())
            {
                let mut p = meta.permissions();
                if p.readonly() {
                    p.set_readonly(false);
                    let _ = std::fs::set_permissions(e.path(), p);
                }
            }
        }
    }
    std::fs::remove_dir_all(root)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn sizes() {
        assert_eq!(super::parse_size("2G").unwrap(), 2 << 30);
        assert_eq!(super::parse_size("500m").unwrap(), 500 << 20);
        assert!(super::parse_size("x").is_err());
    }
}
