use std::fs;
use std::path::Path;
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_cacheteria");

fn run(dir: &Path, action: &str) -> Output {
    Command::new(BIN)
        .current_dir(dir)
        .env("CACHETERIA_BIN", BIN)
        .env("CACHETERIA_DIR", dir.join("store"))
        .arg(action)
        .output()
        .unwrap()
}

#[test]
fn init_requires_a_pom_and_never_overwrites_project_files() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let file = root.join(".mvn/extensions.xml");
    assert!(!run(root, "init").status.success());
    assert!(!file.exists());
    fs::write(root.join("pom.xml"), "<project/>").unwrap();
    assert!(run(root, "init").status.success());
    let xml = fs::read_to_string(&file).unwrap();
    let version = env!("CARGO_PKG_VERSION");
    assert!(xml.contains(&format!("<version>{version}</version>")));
    assert!(run(root, "init").status.success());
    assert_eq!(fs::read_to_string(&file).unwrap(), xml);
    for other in [
        xml.replace(version, "9.9.9"),
        "<extensions><!-- keep --></extensions>".into(),
        "<broken".into(),
    ] {
        fs::write(&file, &other).unwrap();
        assert!(!run(root, "init").status.success());
        assert_eq!(fs::read_to_string(&file).unwrap(), other);
    }
}

#[cfg(unix)]
#[test]
fn doctor_checks_the_module_root_reports_mismatches_and_keeps_settings_private() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir_all(root.join(".mvn")).unwrap();
    fs::create_dir_all(root.join("app")).unwrap();
    fs::write(root.join("app/pom.xml"), "<project/>").unwrap();
    fs::write(
        root.join(".mvn/maven.config"),
        "-Dmaven.repo.local=/example\n-Ddemo=PRIVATE\n",
    )
    .unwrap();
    fs::write(root.join(".mvn/extensions.xml"), "<extensions><extension><groupId>com.julien-dubois.cacheteria</groupId><artifactId>cacheteria-maven-extension</artifactId><version>wrong</version></extension></extensions>").unwrap();
    let mvn = root.join("mvn");
    fs::write(
        &mvn,
        "#!/bin/sh\necho 'Apache Maven 4.0.0-rc-7'\necho 'Java version: 21, vendor: demo'\n",
    )
    .unwrap();
    fs::set_permissions(mvn, fs::Permissions::from_mode(0o755)).unwrap();
    let output = Command::new(BIN)
        .arg("doctor")
        .current_dir(root.join("app"))
        .env("CACHETERIA_DIR", root.join("store"))
        .env("CACHETERIA_BIN", BIN)
        .env("PATH", root)
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("Maven 4.0.0-rc-7 | Java 21"));
    assert!(stdout.contains("extension version differs"));
    assert!(stdout.contains("maven.repo.local"));
    assert!(!stdout.contains("PRIVATE"));
    assert!(!root.join("store").exists());
    assert!(!root.join("app/.mvn").exists());
}
