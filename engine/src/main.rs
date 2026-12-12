use anyhow::{Result, bail};
use cacheteria::server::Server;
use cacheteria::store::{Store, default_root};
use clap::{Parser, Subcommand};
use std::io;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Parser)]
#[command(
    name = "cacheteria",
    version,
    about = "Local, content-addressed build cache for Maven"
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
    /// Run the shared instance that Maven builds connect to (foreground, live console output)
    Start {
        /// Detach and run in the background, logging to <dir>/run/daemon.log
        #[arg(long)]
        daemon: bool,
        /// Seconds between status lines while there is activity; 0 disables them
        #[arg(long, default_value_t = 10)]
        status_interval: u64,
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
    /// Evict least-recently-used entries until the cache fits in --max-size
    Gc {
        /// e.g. 500M, 2G
        #[arg(long, default_value = "5G")]
        max_size: String,
        /// Keep unreferenced blobs younger than this many seconds (protects in-flight builds)
        #[arg(long, default_value_t = 600)]
        grace_secs: u64,
    },
    /// Delete the whole cache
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
    Ok(num.parse::<u64>()? * mul)
}

#[cfg(unix)]
fn start(root: PathBuf, daemon: bool, status_interval: u64) -> Result<()> {
    // Absolute, so the instance keeps working regardless of its working directory.
    let root = std::path::absolute(root)?;
    if daemon {
        cacheteria::daemon::spawn_detached(&root, status_interval)
    } else {
        cacheteria::daemon::run(root, Duration::from_secs(status_interval))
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
fn start(_: PathBuf, _: bool, _: u64) -> Result<()> {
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
    let root = cli.dir.unwrap_or_else(default_root);
    match cli.cmd {
        Cmd::Start {
            daemon,
            status_interval,
        } => start(root, daemon, status_interval),
        Cmd::Stop { wait_secs } => stop(root, wait_secs),
        Cmd::Status => status(root),
        Cmd::Serve => Server::new(Store::open(root)?).run(io::stdin().lock(), io::stdout().lock()),
        Cmd::Stats => {
            let (entries, blobs, size) = Store::open(root.clone())?.stats()?;
            println!(
                "dir:     {}\nentries: {entries}\nblobs:   {blobs}\nsize:    {:.1} MiB",
                root.display(),
                size as f64 / 1048576.0
            );
            Ok(())
        }
        Cmd::Gc {
            max_size,
            grace_secs,
        } => {
            let (m, b) =
                Store::open(root)?.gc(parse_size(&max_size)?, Duration::from_secs(grace_secs))?;
            println!("removed {m} entries, {b} blobs");
            Ok(())
        }
        Cmd::Clear => {
            #[cfg(unix)]
            cacheteria::daemon::ensure_not_running(&root, "clear")?;
            if root.exists() {
                std::fs::remove_dir_all(&root)?;
            }
            println!("cleared {}", root.display());
            Ok(())
        }
    }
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
