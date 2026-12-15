use anyhow::{Context, Result, bail, ensure};
use cacheteria::store::default_root;
use roxmltree::Document;
use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const GROUP: &str = "com.julien-dubois.cacheteria";
const ARTIFACT: &str = "cacheteria-maven-extension";

fn extension() -> String {
    format!(
        "  <extension>\n    <groupId>{GROUP}</groupId>\n    <artifactId>{ARTIFACT}</artifactId>\n    <version>{VERSION}</version>\n  </extension>"
    )
}

fn version(xml: &str) -> Result<Option<String>> {
    let doc = Document::parse(xml).context("invalid extensions.xml")?;
    let root = doc.root_element();
    ensure!(
        root.tag_name().name() == "extensions",
        "expected <extensions>"
    );
    let mut found = None;
    for node in root
        .children()
        .filter(|n| n.tag_name().name() == "extension")
    {
        let field = |name: &str| {
            node.children()
                .find(|n| n.tag_name().name() == name)
                .and_then(|n| n.text())
                .map(str::trim)
        };
        if field("groupId") == Some(GROUP) && field("artifactId") == Some(ARTIFACT) {
            ensure!(found.is_none(), "duplicate Cacheteria extensions");
            found = Some(
                field("version")
                    .context("missing Cacheteria extension version")?
                    .to_owned(),
            );
        }
    }
    Ok(found)
}

fn project_root() -> Result<PathBuf> {
    let cwd = env::current_dir()?;
    ensure!(
        cwd.join("pom.xml").is_file(),
        "run this command in a Maven project containing pom.xml"
    );
    let mut root = cwd.as_path();
    for dir in cwd.ancestors() {
        if dir.join(".mvn").is_dir() {
            return Ok(dir.to_owned());
        }
        if dir.join("pom.xml").is_file() {
            root = dir;
        }
        if dir.join(".git").exists() {
            break;
        }
    }
    Ok(root.to_owned())
}

pub fn init() -> Result<()> {
    let root = project_root()?;
    ensure!(
        root == env::current_dir()?,
        "run cacheteria init at the Maven root: {}",
        root.display()
    );
    let dir = root.join(".mvn");
    ensure!(
        !dir.is_symlink(),
        "refusing to write through a .mvn symlink"
    );
    fs::create_dir_all(&dir)?;
    let path = dir.join("extensions.xml");
    let xml = format!("<extensions>\n{}\n</extensions>\n", extension());
    match fs::File::create_new(&path) {
        Ok(mut file) => {
            file.write_all(xml.as_bytes())?;
            println!("Created .mvn/extensions.xml for Cacheteria {VERSION}.");
        }
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            let existing = fs::read_to_string(&path)?;
            match version(&existing)?.as_deref() {
                Some(VERSION) => println!("Cacheteria {VERSION} is already configured."),
                Some(_) => bail!(
                    "Existing extension version differs. Set its version to {VERSION} in .mvn/extensions.xml. No files changed."
                ),
                None => bail!(
                    "Kept .mvn/extensions.xml unchanged. Add this inside <extensions>:\n{}",
                    extension()
                ),
            }
        }
        Err(e) => return Err(e.into()),
    }
    if VERSION.ends_with("-SNAPSHOT") {
        println!(
            "Development build: install the matching extension in Maven's local repository first."
        );
    }
    println!(
        "Keep cacheteria on PATH or set CACHETERIA_BIN. Run cacheteria doctor, then mvn clean verify."
    );
    Ok(())
}

fn settings(root: &Path) -> Result<HashMap<String, String>> {
    let mut props = HashMap::new();
    for file in ["jvm.config", "maven.config"] {
        let text = match fs::read_to_string(root.join(".mvn").join(file)) {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        for line in text.lines().map(str::trim).filter(|s| !s.starts_with('#')) {
            let mut property = |arg: &str| {
                if let Some(flag) = arg.strip_prefix("-D") {
                    let (key, value) = flag.split_once('=').unwrap_or((flag, "true"));
                    props.insert(key.to_string(), value.to_string());
                }
            };
            if file == "jvm.config" {
                line.split_whitespace().for_each(property);
            } else {
                property(line);
            }
        }
    }
    Ok(props)
}

// These commands have small, fixed outputs. Bound hangs and never print command stderr.
fn probe(program: &str, args: &[&str]) -> Result<String> {
    // Keep Maven's launcher from loading the project's .mvn/jvm.config for a version probe.
    let mut child = Command::new(program)
        .args(args)
        .current_dir(env::temp_dir())
        .env_remove("MAVEN_BASEDIR")
        .env_remove("MAVEN_PROJECTBASEDIR")
        .env_remove("MAVEN_ARGS")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let start = Instant::now();
    while child.try_wait()?.is_none() {
        if start.elapsed() > Duration::from_secs(5) {
            let _ = child.kill();
            child.wait()?;
            bail!("timed out");
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let output = child.wait_with_output()?;
    ensure!(output.status.success(), "exited with {}", output.status);
    Ok(String::from_utf8(output.stdout)?)
}

fn maven(project: &Path) -> Result<()> {
    let mvn = if cfg!(windows) { "mvn.cmd" } else { "mvn" };
    let wrapper = if cfg!(windows) { "mvnw.cmd" } else { "mvnw" };
    let output = match probe(mvn, &["--version"]) {
        Err(e)
            if e.downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == ErrorKind::NotFound)
                && project.join(wrapper).is_file() =>
        {
            println!(
                "Info  No Maven on PATH. Check the project's Maven and Java versions with ./{wrapper} --version."
            );
            return Ok(());
        }
        result => result?,
    };
    let maven = output
        .lines()
        .find_map(|l| l.split_once("Apache Maven "))
        .and_then(|(_, tail)| tail.split_whitespace().next())
        .context("unknown Maven version")?;
    let java = output
        .lines()
        .find_map(|l| l.split_once("Java version: "))
        .and_then(|(_, tail)| tail.split(',').next())
        .context("unknown Java version")?;
    println!("Maven {maven} | Java {java} (mvn on PATH)");
    let major = java
        .split(['.', '-'])
        .next()
        .context("unknown Java version")?
        .parse::<u32>()?;
    ensure!(major >= 17, "Maven needs Java 17 or newer for Cacheteria");
    Ok(())
}

fn repository_override(props: &HashMap<String, String>) -> Result<bool> {
    if ["MAVEN_OPTS", "MAVEN_ARGS"]
        .iter()
        .any(|name| env::var(name).is_ok_and(|value| value.contains("-Dmaven.repo.local")))
    {
        return Ok(true);
    }
    if props.contains_key("maven.repo.local") {
        return Ok(false);
    }
    let Some(home) = env::home_dir() else {
        return Ok(false);
    };
    let xml = match fs::read_to_string(home.join(".m2/settings.xml")) {
        Ok(xml) => xml,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e).context("cannot check Maven repository settings"),
    };
    let doc = Document::parse(&xml).context("cannot parse Maven repository settings")?;
    Ok(doc
        .root_element()
        .children()
        .any(|n| n.tag_name().name() == "localRepository"))
}

fn extension_check(project: &Path, props: &HashMap<String, String>) -> Result<()> {
    let xml = fs::read_to_string(project.join(".mvn/extensions.xml"))
        .context("cannot read .mvn/extensions.xml; run cacheteria init for a new setup")?;
    let actual = version(&xml)?
        .context("Cacheteria not declared; run cacheteria init for the XML snippet")?;
    ensure!(
        actual == VERSION,
        "extension version differs from engine {VERSION}; check .mvn/extensions.xml"
    );
    println!("OK  Maven extension {VERSION} declared");
    let repo = props
        .get("maven.repo.local")
        .map(PathBuf::from)
        .or_else(|| env::home_dir().map(|h| h.join(".m2/repository")))
        .context("cannot locate Maven repository")?;
    let relative = PathBuf::from(GROUP.replace('.', "/"))
        .join(ARTIFACT)
        .join(VERSION)
        .join(format!("{ARTIFACT}-{VERSION}.jar"));
    let mut repos = vec![repo];
    if let Some(tail) = props.get("maven.repo.local.tail") {
        repos.extend(tail.split(',').map(PathBuf::from));
    }
    if let Some(jar) = repos
        .iter()
        .map(|r| r.join(&relative))
        .find(|j| j.is_file())
    {
        let mut archive =
            zip::ZipArchive::new(fs::File::open(jar)?).context("invalid extension JAR")?;
        archive
            .by_name("io/github/jdubois/cacheteria/maven/CacheteriaEventSpy.class")
            .context("extension JAR missing CacheteriaEventSpy")?;
        println!("OK  Extension JAR found in the local repository");
    } else if repository_override(props)? {
        println!(
            "WARN  Extension JAR not found in the checked repository. Confirm Maven's effective repository in your settings and environment."
        );
    } else if VERSION.ends_with("-SNAPSHOT") {
        bail!(
            "snapshot JAR not found in the checked repository; install the extension there or check Maven settings"
        );
    } else {
        println!("Info  Extension not found locally; Maven must resolve it at startup");
    }
    Ok(())
}

#[cfg(unix)]
fn instance(root: &Path) -> Result<()> {
    if !root.join("run/daemon.sock").try_exists()? {
        println!(
            "Info  No shared instance. Maven can start a private engine. Run cacheteria start --daemon for live builds."
        );
        return Ok(());
    }
    let status = cacheteria::daemon::request(root, &serde_json::json!({"op":"status"}))?;
    ensure!(
        status["running"] == true,
        "shared instance did not report running"
    );
    ensure!(
        status["version"] == VERSION,
        "shared instance version mismatch; restart with the matching engine"
    );
    let dashboard = if status["dashboard"].is_string() {
        "enabled"
    } else {
        "off"
    };
    println!("OK  Shared instance reachable | Dashboard {dashboard}");
    Ok(())
}

#[cfg(not(unix))]
fn instance(_: &Path) -> Result<()> {
    println!("Info  Private Maven engine only on this platform");
    Ok(())
}

pub fn doctor(dir: Option<PathBuf>) -> Result<()> {
    let cwd = env::current_dir()?;
    let project = project_root()?;
    let props = settings(&project)?;
    println!("Cacheteria {VERSION} | Maven root: {}", project.display());
    let mut errors = 0;
    let mut check = |name: &str, result: Result<()>| {
        if let Err(e) = result {
            errors += 1;
            println!("ERROR  {name}: {e:#}");
        }
    };
    check("mvn --version", maven(&project));
    check("Maven extension", extension_check(&project, &props));
    let executable = env::current_exe()?.canonicalize()?;
    let bin = props
        .get("cacheteria.bin")
        .map(PathBuf::from)
        .or_else(|| env::var_os("CACHETERIA_BIN").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("cacheteria"));
    let candidate = if bin.components().count() == 1 {
        env::split_paths(&env::var_os("PATH").unwrap_or_default())
            .map(|p| p.join(&bin))
            .map(|p| {
                if cfg!(windows) {
                    p.with_extension("exe")
                } else {
                    p
                }
            })
            .find(|p| p.is_file())
    } else {
        Some(bin)
    };
    match candidate
        .filter(|p| p.is_file())
        .and_then(|p| p.canonicalize().ok())
    {
        Some(path) if path == executable => println!("OK  Maven engine: {}", executable.display()),
        Some(_) => {
            println!("WARN  Maven selects another binary. Check cacheteria.bin and CACHETERIA_BIN.")
        }
        None => check(
            "Engine",
            Err(anyhow::anyhow!(
                "set CACHETERIA_BIN to {} or put cacheteria on PATH",
                executable.display()
            )),
        ),
    }
    if props.contains_key("maven.repo.local") {
        println!(
            "Info  Explicit maven.repo.local disables worktree repository isolation, not goal caching."
        );
    }
    let root = dir
        .or_else(|| props.get("cacheteria.dir").map(PathBuf::from))
        .unwrap_or_else(default_root);
    println!("Store: {}", std::path::absolute(&root)?.display());
    if props
        .get("cacheteria.enabled")
        .is_some_and(|v| !v.eq_ignore_ascii_case("true"))
    {
        println!("WARN  cacheteria.enabled disables caching.");
    } else if props
        .get("cacheteria.daemon")
        .is_some_and(|v| !v.eq_ignore_ascii_case("true"))
    {
        println!("Info  Shared engine disabled. Maven will not appear on the dashboard.");
    } else {
        check("Shared instance", instance(&root));
    }
    match probe("docker", &["info", "--format", "{{.ServerVersion}}"]) {
        Ok(v) if !v.trim().is_empty() => println!("OK  Docker reachable"),
        _ => println!("Info  Docker unavailable. Testcontainers Auto runs tests fresh."),
    }
    let report = [cwd, project]
        .into_iter()
        .map(|root| root.join("target/cacheteria-analysis.json"))
        .find(|report| report.is_file());
    if let Some(report) = report {
        check("Last analysis", cacheteria::analysis::diagnose(&report));
    } else {
        println!("Info  For goal diagnostics run mvn -Dcacheteria.analyze=true verify.");
    }
    ensure!(errors == 0, "{errors} setup check(s) failed");
    Ok(())
}
