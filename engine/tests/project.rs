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
fn init_does_not_create_a_nested_maven_root_before_the_first_setup() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let app = root.join("app");
    fs::create_dir(&app).unwrap();
    fs::write(
        root.join("pom.xml"),
        "<project><modules><module>app</module></modules></project>",
    )
    .unwrap();
    fs::write(app.join("pom.xml"), "<project/>").unwrap();
    let result = run(&app, "init");
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("Maven root"));
    assert!(!app.join(".mvn").exists());
    assert!(!root.join(".mvn").exists());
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
fn doctor_does_not_run_the_wrapper_or_claim_to_know_a_custom_repository() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(root.join("pom.xml"), "<project/>").unwrap();
    fs::write(root.join("mvnw"), "#!/bin/sh\nexit 1\n").unwrap();
    assert!(run(root, "init").status.success());
    fs::create_dir(root.join(".m2")).unwrap();
    fs::write(
        root.join(".m2/settings.xml"),
        "<settings><localRepository>/custom</localRepository></settings>",
    )
    .unwrap();
    let output = Command::new(BIN)
        .arg("doctor")
        .current_dir(root)
        .env("HOME", root)
        .env("PATH", root)
        .env("CACHETERIA_BIN", BIN)
        .env("CACHETERIA_DIR", root.join("store"))
        .env_remove("MAVEN_ARGS")
        .env_remove("MAVEN_OPTS")
        .output()
        .unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(output.status.success(), "{stdout}");
    assert!(stdout.contains("./mvnw --version"));
    assert!(stdout.contains("effective repository"));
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
        "#!/bin/sh\n[ ! -f pom.xml ] && [ -z \"$MAVEN_BASEDIR\" ] || exit 1\necho 'Apache Maven 4.0.0-rc-7'\necho 'Java version: 21, vendor: demo'\n",
    )
    .unwrap();
    fs::set_permissions(mvn, fs::Permissions::from_mode(0o755)).unwrap();
    let output = Command::new(BIN)
        .arg("doctor")
        .current_dir(root.join("app"))
        .env("HOME", root)
        .env("CACHETERIA_DIR", root.join("store"))
        .env("CACHETERIA_BIN", BIN)
        .env("MAVEN_BASEDIR", root)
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

fn with_home(dir: &Path, home: &Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .current_dir(dir)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("CACHETERIA_BIN", BIN)
        .env("CACHETERIA_DIR", dir.join("store"))
        .env_remove("MAVEN_ARGS")
        .env_remove("MAVEN_OPTS")
        .output()
        .unwrap()
}

#[test]
fn init_global_creates_the_user_file_without_a_pom_and_never_overwrites_it() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    fs::create_dir(&home).unwrap();
    let file = home.join(".m2/extensions.xml");
    let version = env!("CARGO_PKG_VERSION");
    assert!(
        with_home(temp.path(), &home, &["init", "--global"])
            .status
            .success()
    );
    let xml = fs::read_to_string(&file).unwrap();
    assert!(xml.contains(&format!("<version>{version}</version>")));
    assert!(!temp.path().join(".mvn").exists());
    assert!(
        with_home(temp.path(), &home, &["init", "--global"])
            .status
            .success()
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), xml);
    for other in [
        xml.replace(version, "9.9.9"),
        "<extensions><!-- keep --></extensions>".into(),
        "<broken".into(),
    ] {
        fs::write(&file, &other).unwrap();
        assert!(
            !with_home(temp.path(), &home, &["init", "--global"])
                .status
                .success()
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), other);
    }
}

#[cfg(unix)]
fn fake_maven(root: &Path, version: &str) {
    use std::os::unix::fs::PermissionsExt;
    let mvn = root.join("mvn");
    fs::write(
        &mvn,
        format!(
            "#!/bin/sh\necho 'Apache Maven {version}'\necho 'Maven home: {}/maven'\necho 'Java version: 21, vendor: demo'\n",
            root.display()
        ),
    )
    .unwrap();
    fs::set_permissions(mvn, fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
fn doctor_with_user_file(
    maven: &str,
    project_xml: Option<String>,
    user_xml: &str,
) -> (bool, String) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let home = root.join("home");
    fs::create_dir_all(home.join(".m2")).unwrap();
    fs::write(home.join(".m2/extensions.xml"), user_xml).unwrap();
    fs::write(root.join("pom.xml"), "<project/>").unwrap();
    if let Some(xml) = project_xml {
        fs::create_dir(root.join(".mvn")).unwrap();
        fs::write(root.join(".mvn/extensions.xml"), xml).unwrap();
    }
    fake_maven(root, maven);
    doctor(root)
}

#[cfg(unix)]
fn doctor(root: &Path) -> (bool, String) {
    let output = Command::new(BIN)
        .arg("doctor")
        .current_dir(root)
        .env("HOME", root.join("home"))
        .env("PATH", root)
        .env("CACHETERIA_BIN", BIN)
        .env("CACHETERIA_DIR", root.join("store"))
        .env_remove("MAVEN_ARGS")
        .env_remove("MAVEN_OPTS")
        .output()
        .unwrap();
    (
        output.status.success(),
        String::from_utf8(output.stdout).unwrap(),
    )
}

#[cfg(unix)]
fn declaration(version: &str) -> String {
    format!(
        "<extensions><extension><groupId>com.julien-dubois.cacheteria</groupId><artifactId>cacheteria-maven-extension</artifactId><version>{version}</version></extension></extensions>"
    )
}

#[cfg(unix)]
#[test]
fn doctor_checks_global_extensions_starting_with_maven_3_10() {
    let version = env!("CARGO_PKG_VERSION");
    for maven in ["3.10.0", "3.10.3", "4.0.0-rc-7"] {
        let (ok, stdout) = doctor_with_user_file(maven, None, &declaration(version));
        assert!(ok, "{stdout}");
        assert!(stdout.contains(".m2/extensions.xml"), "{stdout}");
    }
    let (ok, stdout) = doctor_with_user_file("3.9.15", None, &declaration(version));
    assert!(!ok, "{stdout}");
    assert!(
        stdout.contains("does not load user-level extensions"),
        "{stdout}"
    );
    let (ok, stdout) = doctor_with_user_file("4.0.0-rc-7", None, "<extensions/>");
    assert!(!ok, "{stdout}");
    assert!(stdout.contains("Cacheteria not declared"), "{stdout}");
}

#[cfg(unix)]
#[test]
fn doctor_ignores_invalid_global_files_only_on_older_maven() {
    let xml = declaration(env!("CARGO_PKG_VERSION"));
    let (ok, stdout) = doctor_with_user_file("3.9.16", Some(xml.clone()), "<broken");
    assert!(ok, "{stdout}");
    let (ok, stdout) = doctor_with_user_file("3.10.3", Some(xml), "<broken");
    assert!(!ok, "{stdout}");
    assert!(stdout.contains("invalid extensions.xml"), "{stdout}");
}

#[cfg(unix)]
#[test]
fn doctor_resolves_maven_4_overrides_against_their_respective_homes() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let xml = declaration(env!("CARGO_PKG_VERSION"));
    fs::create_dir(root.join(".mvn")).unwrap();
    fs::create_dir_all(root.join("home/.m2")).unwrap();
    fs::create_dir_all(root.join("maven/conf")).unwrap();
    fs::write(root.join("pom.xml"), "<project/>").unwrap();
    fs::write(root.join("maven/conf/extensions.xml"), &xml).unwrap();
    fs::write(root.join("maven/conf/custom.xml"), declaration("9.9.9")).unwrap();
    fs::write(root.join("home/.m2/custom.xml"), &xml).unwrap();
    fs::write(
        root.join(".mvn/maven.config"),
        "-Dmaven.user.extensions=.m2/custom.xml\n",
    )
    .unwrap();
    fs::write(
        root.join(".mvn/jvm.config"),
        "-Dmaven.installation.extensions=conf/custom.xml\n",
    )
    .unwrap();

    fake_maven(root, "3.10.3");
    let (ok, stdout) = doctor(root);
    assert!(ok, "{stdout}");
    assert!(stdout.contains("maven/conf/extensions.xml"), "{stdout}");
    assert!(!stdout.contains("custom.xml"), "{stdout}");

    fake_maven(root, "4.0.0-rc-7");
    let (ok, stdout) = doctor(root);
    assert!(ok, "{stdout}");
    assert!(stdout.contains("home/.m2/custom.xml"), "{stdout}");
    assert!(
        stdout.contains("maven/conf/custom.xml declares Cacheteria 9.9.9"),
        "{stdout}"
    );

    fs::remove_file(root.join("home/.m2/custom.xml")).unwrap();
    fs::write(root.join("maven/conf/custom.xml"), xml).unwrap();
    fs::write(root.join("maven/conf/extensions.xml"), "<broken").unwrap();
    let (ok, stdout) = doctor(root);
    assert!(ok, "{stdout}");
    assert!(stdout.contains("maven/conf/custom.xml"), "{stdout}");
}

#[cfg(unix)]
#[test]
fn doctor_does_not_assume_a_wrapper_can_load_global_extensions() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir_all(root.join("home/.m2")).unwrap();
    fs::write(root.join("pom.xml"), "<project/>").unwrap();
    fs::write(root.join("mvnw"), "#!/bin/sh\nexit 1\n").unwrap();
    fs::write(
        root.join("home/.m2/extensions.xml"),
        declaration(env!("CARGO_PKG_VERSION")),
    )
    .unwrap();
    let (ok, stdout) = doctor(root);
    assert!(!ok, "{stdout}");
    assert!(stdout.contains("cannot verify"), "{stdout}");
    assert!(stdout.contains("./mvnw --version"), "{stdout}");
    assert!(!stdout.contains("OK  Maven extension"), "{stdout}");
}

#[cfg(unix)]
#[test]
fn doctor_gives_the_project_file_precedence_over_the_user_file() {
    let version = env!("CARGO_PKG_VERSION");
    let (ok, stdout) = doctor_with_user_file(
        "4.0.0-rc-7",
        Some(declaration(version)),
        &declaration("9.9.9"),
    );
    assert!(ok, "{stdout}");
    assert!(stdout.contains("takes precedence"), "{stdout}");
    let (ok, stdout) = doctor_with_user_file(
        "4.0.0-rc-7",
        Some(declaration("9.9.9")),
        &declaration(version),
    );
    assert!(!ok, "{stdout}");
    assert!(stdout.contains("extension version differs"), "{stdout}");
    assert!(stdout.contains("9.9.9"), "{stdout}");
    assert!(stdout.contains(".mvn/extensions.xml"), "{stdout}");
}

#[cfg(unix)]
#[test]
fn doctor_honours_extension_file_properties_on_maven_4_but_not_on_maven_3_10() {
    let version = env!("CARGO_PKG_VERSION");
    for (maven, honoured) in [("4.0.0-rc-7", true), ("3.10.3", false)] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let custom = root.join("custom.xml");
        fs::write(&custom, declaration(version)).unwrap();
        fs::create_dir_all(root.join(".mvn")).unwrap();
        fs::write(
            root.join(".mvn/maven.config"),
            format!("-Dmaven.user.extensions={}\n", custom.display()),
        )
        .unwrap();
        fs::create_dir_all(root.join("home/.m2")).unwrap();
        fs::write(root.join("pom.xml"), "<project/>").unwrap();
        fake_maven(root, maven);
        let output = Command::new(BIN)
            .arg("doctor")
            .current_dir(root)
            .env("HOME", root.join("home"))
            .env("PATH", root)
            .env("CACHETERIA_BIN", BIN)
            .env("CACHETERIA_DIR", root.join("store"))
            .env_remove("MAVEN_ARGS")
            .env_remove("MAVEN_OPTS")
            .output()
            .unwrap();
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert_eq!(output.status.success(), honoured, "{maven}: {stdout}");
    }
}

#[cfg(unix)]
fn doctor_output(root: &Path) -> (bool, String) {
    let output = Command::new(BIN)
        .arg("doctor")
        .current_dir(root)
        .env("HOME", root.join("home"))
        .env("PATH", root)
        .env("CACHETERIA_BIN", BIN)
        .env("CACHETERIA_DIR", root.join("store"))
        .env_remove("MAVEN_ARGS")
        .env_remove("MAVEN_OPTS")
        .output()
        .unwrap();
    (
        output.status.success(),
        String::from_utf8(output.stdout).unwrap(),
    )
}

#[cfg(unix)]
#[test]
fn doctor_resolves_relative_extension_properties_like_maven_4() {
    let version = env!("CARGO_PKG_VERSION");
    for (property, base) in [
        ("maven.user.extensions", "home"),
        ("maven.installation.extensions", "maven"),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::create_dir_all(root.join(base).join("custom")).unwrap();
        fs::write(root.join(base).join("custom/ext.xml"), declaration(version)).unwrap();
        fs::create_dir_all(root.join(".mvn")).unwrap();
        fs::write(
            root.join(".mvn/maven.config"),
            format!("-D{property}=custom/ext.xml\n"),
        )
        .unwrap();
        fs::create_dir_all(root.join("home/.m2")).unwrap();
        fs::write(root.join("pom.xml"), "<project/>").unwrap();
        fake_maven(root, "4.0.0-rc-7");
        let (ok, stdout) = doctor_output(root);
        assert!(ok, "{property}: {stdout}");
        assert!(stdout.contains("custom/ext.xml"), "{property}: {stdout}");
    }
}

#[cfg(unix)]
#[test]
fn doctor_does_not_assume_a_user_level_extension_without_a_known_maven() {
    let version = env!("CARGO_PKG_VERSION");
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir_all(root.join("home/.m2")).unwrap();
    fs::write(root.join("home/.m2/extensions.xml"), declaration(version)).unwrap();
    fs::write(root.join("pom.xml"), "<project/>").unwrap();
    fs::write(root.join("mvnw"), "#!/bin/sh\nexit 1\n").unwrap();
    let (ok, stdout) = doctor_output(root);
    assert!(!ok, "{stdout}");
    assert!(stdout.contains("Maven version is unknown"), "{stdout}");
    assert!(stdout.contains("./mvnw --version"), "{stdout}");
}
