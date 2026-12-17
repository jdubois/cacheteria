#!/usr/bin/env python3
"""
Deterministic performance & correctness benchmark harness for Cacheteria.

Supports:
  - Offline synthetic 8-module reactor (`--suite synthetic`) for A/B checks.
  - Pinned real-world OSS GitHub corpus (`--suite oss` or `--suite all`):
      * OpenFeign/feign    (multi-module reactor, human edits, N=1..6 AI worktrees, CI sim)
      * jhipster/jhipster-sample-app (backend tests, packaging, generated sources and edits)
      * apache/maven (full reactor) and jdubois/boot-ui (CLI, relocation and edits)
      * Extended: Spring Petclinic, Spring Data JPA, Quarkus ArC and Apache Camel core
  - SHA-256 output parity verification against uncached builds on every audited project.
  - Structured JSON baseline capture (`--save-baseline`) and delta reporting (`--compare`).
  - Back-to-back git-ref A/B benchmarking (`--ab <base-ref> [candidate-ref]`).
  - Self-contained HTML & vector-SVG PDF report generation (`--html`, `--pdf`).
  - Developer and agent experiments: python3 -m scripts.benchmark_workflows --help
"""
from __future__ import annotations

import argparse
import hashlib
import html
import json
import os
import platform
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
import xml.etree.ElementTree as ET
import zipfile
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

try:
    import resource
except ImportError:  # pragma: no cover (Windows)
    resource = None  # type: ignore[assignment]

REPO_ROOT = Path(__file__).resolve().parent.parent
JDK_25_PROJECTS = ("feign", "boot-ui", "petclinic", "jhipster")
DEFAULT_OSS = ("jhipster", "feign", "maven", "boot-ui")
EXTENDED_OSS = ("petclinic", "spring-data-jpa", "quarkus", "camel")

PINNED_OSS = {
    "maven": {
        "repo": "https://github.com/apache/maven.git",
        "sha": "3e54c93a704957b63ee3494413a2b544fd3d825b",
        "category": "multi-module",
        "args": ["clean", "test"],
    },
    "spring-data-jpa": {
        "repo": "https://github.com/spring-projects/spring-data-jpa.git",
        "sha": "522fd16ee59ce45cc59a860ff8310e5be964c8fb",
        "category": "multi-module",
        "args": ["-pl", "spring-data-jpa", "-am", "clean", "test"],
    },
    "quarkus": {
        "repo": "https://github.com/quarkusio/quarkus.git",
        "sha": "d1a1739f3d14035670c1dcd294caeab0d153d79b",
        "category": "multi-module",
        # The separate ArC tests module writes nondeterministic bytecode into test-classes.
        "args": ["-f", "independent-projects/arc/pom.xml", "-pl", "runtime,processor", "-am", "clean", "test"],
    },
    "camel": {
        "repo": "https://github.com/apache/camel.git",
        "sha": "4936ada737a7f905eb63438d1ef22e88a7d2e81f",
        "category": "multi-module",
        # Parallel JUnit classes can move cases between Surefire XML files on identical builds.
        "args": ["-f", "core/pom.xml", "-pl", "camel-util,camel-api,camel-support", "-am",
                 "-Dcamel.surefire.parallel=false", "clean", "test"],
    },
    "feign": {
        "repo": "https://github.com/OpenFeign/feign.git",
        "sha": "923489bcc1c9f2565b3816c2c92bdc72514e8fba",
        "category": "multi-module",
        "args": [
            "-Dtoolchain.skip=true",
            "-pl",
            "core,gson,jackson,java11,mock,slf4j,fastjson2",
            "-am",
            "clean",
            "test",
            "-Dlicense.skip=true",
            "-Dformatter.skip=true",
            "-Dimpsort.skip=true",
            "-Dsort.skip=true",
        ],
    },
    "boot-ui": {
        "repo": "https://github.com/jdubois/boot-ui.git",
        "sha": "2eeee5391e7003fdcbbfef1dc6729f4814191709",
        "category": "multi-module",
        "args": ["-pl", "bootui-cli", "-am", "clean", "test"],
        "edit": ("bootui-cli/src/main/java/io/github/jdubois/bootui/client/BootUiClient.java",
                 "Math.min(maxResponseBytes, 8192)", "Math.min(maxResponseBytes, {size})", 4096),
    },
    "petclinic": {
        "repo": "https://github.com/spring-projects/spring-petclinic.git",
        "sha": "1a87d2987d2cb7bd4247859db286b068cad1c40c",
        "category": "single-module",
        "args": ["clean", "verify"],
        "edit": ("src/main/java/org/springframework/samples/petclinic/owner/Owner.java",
                 "pets = new ArrayList<>()", "pets = new ArrayList<>({size})", 4),
    },
    "jhipster": {
        "repo": "https://github.com/jhipster/jhipster-sample-app.git",
        "sha": "cd6f935f6733d51b7051d1f50d418263ebc0dcd2",
        "category": "single-module",
        "args": ["-P-webapp", "clean", "package"],
        "edit": ("src/main/java/io/github/jhipster/sample/domain/User.java",
                 "authorities = new HashSet<>()", "authorities = new HashSet<>({size})", 4),
    },
}

SUMMARY_RE = re.compile(
    r"\[cacheteria\] (?P<hits>\d+) hits, (?P<misses>\d+) misses(?:, (?P<bypassed>\d+) bypassed)?"
    r"(?: \((?P<hit_pct>\d+)% hit rate\)(?:, (?P<restored_files>\d+) files restored)?)?"
    r"(?:, (?P<unsupported>\d+) unsupported)?(?:, (?P<disabled>\d+) disabled)?"
    r"(?:, \d+ of (?P<goals>\d+) goals reused)?"
)
TRACE_RE = re.compile(r"\[cacheteria-trace\] (lookup(?:_staged|_module)?|restore|save(?:_module)?): \d+ calls, ([0-9.]+)(ms|s|us|µs|ns)")
PUBLISH_RE = re.compile(r"\[cacheteria-trace\] .*: publication (\d+) us")


def short_tmp_root() -> Path:
    # Keep Unix domain socket paths well below macOS 104-byte SUN_LEN limit.
    p = Path("/tmp")
    if os.name == "posix" and p.is_dir() and os.access(p, os.W_OK):
        return p
    return Path(tempfile.gettempdir())


def goal_counts(output: str) -> dict[str, int | None]:
    match = SUMMARY_RE.search(output)
    counts: dict[str, int | None] = {
        key: int(match[key] or 0) if match else 0 for key in SUMMARY_RE.groupindex
    }
    # Older extensions only reported eligible goals, not the whole execution plan.
    if not match or match["goals"] is None:
        counts.update(unsupported=None, disabled=None, goals=None)
    return counts


def trace_timings(output: str) -> dict[str, float | None]:
    timings: dict[str, float | None] = dict.fromkeys(("lookup_ms", "restore_ms", "save_ms", "publish_ms"))
    scale = {"s": 1000, "ms": 1, "us": 0.001, "µs": 0.001, "ns": 0.000001}
    for op, val, unit in TRACE_RE.findall(output):
        key = op.split("_", 1)[0] + "_ms"
        timings[key] = (timings[key] or 0) + float(val) * scale[unit]
    if times := PUBLISH_RE.findall(output):
        timings["publish_ms"] = sum(map(int, times)) / 1000
    return timings


def find_mvn() -> str:
    env_mvn = os.environ.get("MVN")
    if env_mvn:
        return env_mvn
    found = shutil.which("mvn")
    if found:
        return found
    raise RuntimeError("Could not find `mvn` on PATH; set MVN=/path/to/mvn")


def detect_jdk(prefer_version: int = 21) -> tuple[str | None, int]:
    candidates: list[Path] = []
    env_jh = os.environ.get(f"JAVA_HOME_{prefer_version}") or (
        os.environ.get("JAVA_HOME") if prefer_version == 21 else None
    )
    if env_jh and Path(env_jh).is_dir():
        candidates.append(Path(env_jh))

    for brew_prefix in (Path("/opt/homebrew/opt"), Path("/usr/local/opt")):
        cand = brew_prefix / f"openjdk@{prefer_version}" / "libexec/openjdk.jdk/Contents/Home"
        if cand.is_dir():
            candidates.append(cand)

    if sys.platform == "darwin" and Path("/usr/libexec/java_home").exists():
        proc = subprocess.run(
            ["/usr/libexec/java_home", "-v", f"{prefer_version}.*"],
            capture_output=True,
            text=True,
        )
        if proc.returncode == 0 and proc.stdout.strip():
            p = Path(proc.stdout.strip())
            if p.is_dir():
                candidates.append(p)

    if os.environ.get("JAVA_HOME") and Path(os.environ["JAVA_HOME"]).is_dir():
        candidates.append(Path(os.environ["JAVA_HOME"]))

    java_bin = shutil.which("java")
    home_str: str | None = str(candidates[0]) if candidates else None
    if home_str:
        java_bin = str(Path(home_str) / "bin" / "java")

    major = 21
    if java_bin:
        p = subprocess.run([java_bin, "-version"], capture_output=True, text=True)
        txt = p.stderr + "\n" + p.stdout
        m = re.search(r'version "(\d+)', txt)
        if m:
            major = int(m.group(1))
    return home_str, major


def host_metadata(mvn_bin: str, jdk_home: str | None, checkout: Path) -> dict[str, Any]:
    git_sha = "unknown"
    p = subprocess.run(["git", "rev-parse", "--short=12", "HEAD"], cwd=checkout, capture_output=True, text=True)
    if p.returncode == 0:
        git_sha = p.stdout.strip()
    mvn_ver = "unknown"
    env = os.environ.copy()
    if jdk_home:
        env["JAVA_HOME"] = jdk_home
    mp = subprocess.run([mvn_bin, "--version"], env=env, capture_output=True, text=True)
    if mp.returncode == 0 and mp.stdout.strip():
        mvn_ver = mp.stdout.splitlines()[0].strip()
    return {
        "timestamp_utc": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "git_commit": git_sha,
        "os": platform.system(),
        "arch": platform.machine(),
        "cpu_count": os.cpu_count() or 1,
        "python": platform.python_version(),
        "maven": mvn_ver,
    }


def extension_jar(checkout: Path) -> Path:
    module = checkout / "maven-extension"
    version = ET.parse(module / "pom.xml").findtext("{*}version")
    if not version:
        raise ValueError(f"Missing Maven extension version in {module / 'pom.xml'}")
    return module / "target" / f"cacheteria-maven-extension-{version}.jar"


def build_cacheteria(checkout: Path, mvn_bin: str, jdk_home: str | None) -> tuple[Path, Path]:
    print(f"[build] Building Cacheteria release engine + extension in {checkout.name} ...", flush=True)
    subprocess.run(
        ["cargo", "build", "--locked", "--release", "--manifest-path", str(checkout / "engine/Cargo.toml")],
        cwd=checkout,
        check=True,
    )
    env = os.environ.copy()
    if jdk_home:
        env["JAVA_HOME"] = jdk_home
    subprocess.run(
        [
            mvn_bin,
            "-B",
            "-ntp",
            "-q",
            "-f",
            str(checkout / "maven-extension/pom.xml"),
            "package",
            "-Dspotless.check.skip=true",
        ],
        cwd=checkout,
        env=env,
        check=True,
    )
    exe = "cacheteria.exe" if os.name == "nt" else "cacheteria"
    engine_bin = checkout / "engine/target/release" / exe
    ext_jar = extension_jar(checkout)
    if not engine_bin.exists() or not ext_jar.is_file():
        raise RuntimeError("Failed to locate built engine binary or extension JAR")
    return engine_bin, ext_jar


def dir_size_bytes(root: Path) -> int:
    total = 0
    if not root.exists():
        return 0
    for dirpath, _, filenames in os.walk(root):
        for f in filenames:
            fp = os.path.join(dirpath, f)
            if not os.path.islink(fp):
                try:
                    total += os.path.getsize(fp)
                except OSError:
                    pass
    return total


def target_dirs_bytes(repo_dir: Path) -> int:
    total = 0
    for dirpath, dirnames, _ in os.walk(repo_dir):
        if os.path.basename(dirpath) == "target":
            total += dir_size_bytes(Path(dirpath))
            dirnames[:] = []
    return total


def normalize_jar_entry(name: str, data: bytes) -> bytes:
    if name == "META-INF/MANIFEST.MF":
        try:
            txt = data.decode("utf-8")
            txt = re.sub(r"(?m)^Bnd-LastModified: \d+\r?$", "Bnd-LastModified: 0", txt)
            txt = re.sub(r"(?m)^Build-Timestamp: .+\r?$", "Build-Timestamp: 0", txt)
            return txt.encode("utf-8")
        except UnicodeDecodeError:
            return data
    if name.startswith("META-INF/maven/") and name.endswith("/pom.properties"):
        try:
            lines = [ln for ln in data.decode("utf-8").splitlines(True) if not ln.startswith("#")]
            return "".join(lines).encode("utf-8")
        except UnicodeDecodeError:
            return data
    return data


def fingerprint_outputs(repo_dir: Path, *, generated: bool = False) -> dict[str, str]:
    """Hash classes, JAR contents, Surefire outcomes and optionally annotation processor outputs."""
    fp: dict[str, str] = {}
    for dirpath, dirnames, filenames in os.walk(repo_dir):
        dirnames.sort()
        rel_dir = Path(dirpath).relative_to(repo_dir)
        parts = rel_dir.parts
        if ".git" in parts:
            dirnames[:] = []
            continue
        if "target" not in parts:
            continue

        if generated and parts[:2] in (("target", "generated-sources"), ("target", "generated-test-sources")):
            for fn in sorted(filenames):
                p = Path(dirpath) / fn
                fp["generated:" + p.relative_to(repo_dir).as_posix()] = hashlib.sha256(p.read_bytes()).hexdigest()

        # 1. Compiled .class files
        if "classes" in parts or "test-classes" in parts:
            for fn in sorted(filenames):
                if fn.endswith(".class"):
                    p = Path(dirpath) / fn
                    fp["class:" + p.relative_to(repo_dir).as_posix()] = hashlib.sha256(p.read_bytes()).hexdigest()

        # 2. Packaged .jar archives (normalized for volatile build timestamps)
        if parts[-1] == "target":
            for fn in sorted(filenames):
                if fn.endswith(".jar") and not fn.startswith("original-"):
                    p = Path(dirpath) / fn
                    h = hashlib.sha256()
                    with zipfile.ZipFile(p, "r") as zf:
                        for zi in sorted(zf.infolist(), key=lambda x: x.filename):
                            h.update(zi.filename.encode("utf-8") + b"\0")
                            if not zi.is_dir():
                                h.update(hashlib.sha256(normalize_jar_entry(zi.filename, zf.read(zi))).digest())
                    fp["jar:" + p.relative_to(repo_dir).as_posix()] = h.hexdigest()

        # 3. Surefire XML outcomes (ignoring elapsed wall-clock attributes)
        if parts[-1] == "surefire-reports":
            for fn in sorted(filenames):
                if fn.startswith("TEST-") and fn.endswith(".xml"):
                    p = Path(dirpath) / fn
                    root = ET.fromstring(p.read_bytes())
                    cases = []
                    for tc in root.findall("testcase"):
                        status = "pass"
                        if tc.find("failure") is not None:
                            status = "failure"
                        elif tc.find("error") is not None:
                            status = "error"
                        elif tc.find("skipped") is not None:
                            status = "skipped"
                        cases.append(f"{tc.attrib.get('classname','')}#{tc.attrib.get('name','')}:{status}")
                    cases.sort()
                    fp["surefire:" + p.relative_to(repo_dir).as_posix()] = hashlib.sha256(
                        "\n".join(cases).encode("utf-8")
                    ).hexdigest()
    return fp


def assert_parity(context: str, expected: dict[str, str], actual: dict[str, str]) -> None:
    if not expected:
        raise RuntimeError(f"No reference outputs in {context}")
    if expected != actual:
        only_exp = sorted(set(expected) - set(actual))[:5]
        only_act = sorted(set(actual) - set(expected))[:5]
        changed = sorted(k for k in set(expected) & set(actual) if expected[k] != actual[k])[:5]
        raise RuntimeError(
            f"Output parity mismatch in {context}! missing={only_exp} extra={only_act} differing={changed}"
        )


class Runner:
    def __init__(self, mvn_bin: str, engine_bin: Path, ext_jar: Path, default_jdk: str | None):
        self.mvn_bin = mvn_bin
        self.engine_bin = engine_bin
        self.ext_jar = ext_jar
        self.default_jdk = default_jdk

    def command(self, store_dir: Path, *, isolated: bool = False) -> list[str]:
        # mvnd can outlive a trial. Pass per-build paths explicitly; the
        # benchmark measures output reuse, not cold dependency downloads.
        return [
            self.mvn_bin, "-B", "-ntp", f"-Dmaven.ext.class.path={self.ext_jar}",
            f"-Dcacheteria.bin={self.engine_bin}", f"-Dcacheteria.dir={store_dir}",
            f"-Dcacheteria.repo={str(isolated).lower()}",
        ]

    def start_daemon(self, store_dir: Path) -> None:
        if os.name == "nt":
            return
        subprocess.run(
            [str(self.engine_bin), "start", "--daemon", "--dir", str(store_dir)],
            check=True,
            stdout=subprocess.DEVNULL,
        )

    def stop_daemon(self, store_dir: Path) -> None:
        if os.name == "nt":
            return
        subprocess.run(
            [str(self.engine_bin), "stop", "--dir", str(store_dir)],
            check=False,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )

    def run_edit(
        self, repo: Path, args: list[str], store: Path, jdk: str | None = None, use_daemon: bool = True,
    ) -> dict[str, Any]:
        # Edited inputs need their own control. Keep it and hashing outside the cached timer.
        self.run_mvn(repo, args, store, jdk=jdk, enabled=False)
        return self.run_mvn(repo, args, store, jdk=jdk, use_daemon=use_daemon, expected=fingerprint_outputs(repo))

    def run_mvn(
        self,
        repo_dir: Path,
        args: list[str],
        store_dir: Path,
        jdk: str | None = None,
        enabled: bool = True,
        use_daemon: bool = True,
        expected: dict[str, str] | None = None,
        generated: bool = False,
    ) -> dict[str, Any]:
        env = os.environ.copy()
        eff_jdk = jdk or self.default_jdk
        if eff_jdk:
            env["JAVA_HOME"] = eff_jdk
        env["CACHETERIA_BIN"] = str(self.engine_bin)
        env["CACHETERIA_DIR"] = str(store_dir)
        env["CACHETERIA_TRACE"] = "1"

        cmd = self.command(store_dir)
        if not enabled:
            cmd.append("-Dcacheteria.enabled=false")
        elif not use_daemon or os.name == "nt":
            cmd.append("-Dcacheteria.daemon=false")
        cmd.extend(args)

        r0 = resource.getrusage(resource.RUSAGE_CHILDREN) if resource else None
        t0 = time.perf_counter()
        proc = subprocess.run(cmd, cwd=repo_dir, env=env, capture_output=True, text=True)
        wall = time.perf_counter() - t0
        r1 = resource.getrusage(resource.RUSAGE_CHILDREN) if resource else None
        cpu_s = round((r1.ru_utime - r0.ru_utime) + (r1.ru_stime - r0.ru_stime), 3) if (r0 and r1) else None

        out = proc.stdout + "\n" + proc.stderr
        if proc.returncode != 0:
            tail = "\n".join(out.splitlines()[-30:])
            raise RuntimeError(f"Maven failed ({proc.returncode}) in {repo_dir}:\n{tail}")

        if expected is not None:
            assert_parity(f"{repo_dir.name}: {' '.join(args)}", expected,
                          fingerprint_outputs(repo_dir, generated=generated))

        return {
            "wall_s": round(wall, 3),
            "cpu_s": cpu_s,
            **goal_counts(out),
            **trace_timings(out),
        }

    def run_median(self, trials: int, fn) -> dict[str, Any]:
        return self.median_results([fn() for _ in range(max(1, trials))])

    @staticmethod
    def median_results(runs: list[dict[str, Any]]) -> dict[str, Any]:
        if len(runs) == 1:
            return runs[0]
        med = dict(runs[-1])
        for k in ("wall_s", "mean_agent_s", "cpu_s", "lookup_ms", "restore_ms", "save_ms", "publish_ms"):
            if k in med:
                med[k] = None if any(r[k] is None for r in runs) else round(statistics.median(r[k] for r in runs), 3)
        med["trial_walls_s"] = [r["wall_s"] for r in runs]
        return med


# ---------------------------------------------------------------------------
# Synthetic 8-Module Reactor Generator & Benchmark
# ---------------------------------------------------------------------------
SYNTH_LEAVES = ["util", "codec", "http", "json", "metrics", "logging"]


def generate_synthetic_reactor(root: Path) -> None:
    modules = ["core"] + SYNTH_LEAVES + ["app"]
    mod_xml = "".join(f"<module>{m}</module>" for m in modules)
    (root / "pom.xml").write_text(
        f"""<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>bench</groupId><artifactId>synth-parent</artifactId><version>1.0-SNAPSHOT</version><packaging>pom</packaging>
  <properties>
    <maven.compiler.release>17</maven.compiler.release>
    <project.build.sourceEncoding>UTF-8</project.build.sourceEncoding>
  </properties>
  <modules>{mod_xml}</modules>
  <dependencyManagement><dependencies>
    <dependency><groupId>org.junit.jupiter</groupId><artifactId>junit-jupiter</artifactId><version>5.11.4</version><scope>test</scope></dependency>
  </dependencies></dependencyManagement>
  <build><pluginManagement><plugins>
    <plugin><artifactId>maven-compiler-plugin</artifactId><version>3.13.0</version></plugin>
    <plugin><artifactId>maven-surefire-plugin</artifactId><version>3.5.2</version></plugin>
    <plugin><artifactId>maven-resources-plugin</artifactId><version>3.3.1</version></plugin>
    <plugin><artifactId>maven-jar-plugin</artifactId><version>3.4.2</version></plugin>
  </plugins></pluginManagement></build>
</project>
"""
    )

    for m in modules:
        mdir = root / m
        (mdir / f"src/main/java/bench/{m}").mkdir(parents=True)
        (mdir / f"src/test/java/bench/{m}").mkdir(parents=True)
        (mdir / "src/main/resources").mkdir(parents=True)

        deps = []
        if m in SYNTH_LEAVES:
            deps.append("<dependency><groupId>bench</groupId><artifactId>core</artifactId><version>1.0-SNAPSHOT</version></dependency>")
        elif m == "app":
            for lf in SYNTH_LEAVES:
                deps.append(f"<dependency><groupId>bench</groupId><artifactId>{lf}</artifactId><version>1.0-SNAPSHOT</version></dependency>")
        deps.append("<dependency><groupId>org.junit.jupiter</groupId><artifactId>junit-jupiter</artifactId><scope>test</scope></dependency>")

        (mdir / "pom.xml").write_text(
            f"""<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <parent><groupId>bench</groupId><artifactId>synth-parent</artifactId><version>1.0-SNAPSHOT</version></parent>
  <artifactId>{m}</artifactId>
  <dependencies>{"".join(deps)}</dependencies>
</project>
"""
        )
        (mdir / f"src/main/resources/{m}.properties").write_text(f"module={m}\nversion=1.0\n")
        for idx in range(12):
            call = "bench.core.Svc0.compute(x)" if m in SYNTH_LEAVES else "x * 31 + 7"
            (mdir / f"src/main/java/bench/{m}/Svc{idx}.java").write_text(
                f"""package bench.{m};
public class Svc{idx} {{
    public static int compute(int x) {{
        int acc = {call};
        for (int i = 0; i < 50; i++) acc = (acc * 33 + i + {idx}) ^ (acc >>> 3);
        return acc;
    }}
}}
"""
            )
        (mdir / f"src/test/java/bench/{m}/SvcTest.java").write_text(
            f"""package bench.{m};
import org.junit.jupiter.api.Test;
import static org.junit.jupiter.api.Assertions.assertNotEquals;
class SvcTest {{
    @Test void computesDeterministically() throws Exception {{
        Thread.sleep(60);
        int sum = 0;
        for (int i = 0; i < 200; i++) sum += Svc0.compute(i);
        assertNotEquals(0, sum);
    }}
}}
"""
        )

    subprocess.run(["git", "init", "-q"], cwd=root, check=True)
    subprocess.run(["git", "config", "user.email", "bench@example.com"], cwd=root, check=True)
    subprocess.run(["git", "config", "user.name", "Bench"], cwd=root, check=True)
    subprocess.run(["git", "add", "."], cwd=root, check=True)
    subprocess.run(["git", "commit", "-q", "-m", "init synthetic reactor"], cwd=root, check=True)


def run_parallel_worktrees(
    runner: Runner,
    base_repo: Path,
    args: list[str],
    leaf_files: list[Path],
    store_dir: Path,
    jdk: str | None,
    trials: int,
) -> dict[str, Any]:
    tmp_parent = Path(tempfile.mkdtemp(prefix="cb-wt-", dir=short_tmp_root()))
    worktrees: list[Path] = []
    try:
        for idx, rel_file in enumerate(leaf_files):
            wt = tmp_parent / f"w{idx+1}"
            subprocess.run(
                ["git", "worktree", "add", "--detach", str(wt), "HEAD"],
                cwd=base_repo,
                check=True,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
            ext = wt / ".mvn/extensions.xml"
            if ext.exists():
                ext.unlink()
            worktrees.append(wt)

        def exec_n(n: int, enabled: bool) -> dict[str, Any]:
            env = os.environ.copy()
            if jdk or runner.default_jdk:
                env["JAVA_HOME"] = (jdk or runner.default_jdk)  # type: ignore[assignment]
            env["CACHETERIA_BIN"] = str(runner.engine_bin)
            env["CACHETERIA_DIR"] = str(store_dir)
            cmd = runner.command(store_dir)
            if not enabled:
                cmd.append("-Dcacheteria.enabled=false")
            cmd.extend(args)

            def run_agent(i: int) -> tuple[float, str]:
                start = time.perf_counter()
                p = subprocess.run(cmd, cwd=worktrees[i], env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
                wall = time.perf_counter() - start
                if p.returncode != 0:
                    raise RuntimeError(f"Worktree agent {i+1} failed:\n" + "\n".join(p.stdout.splitlines()[-25:]))
                return wall, p.stdout

            # Drain each log independently so a slow first build cannot stall or inflate later ones.
            r0 = resource.getrusage(resource.RUSAGE_CHILDREN) if resource else None
            t0 = time.perf_counter()
            with ThreadPoolExecutor(max_workers=n) as pool:
                results = list(pool.map(run_agent, range(n)))
            makespan = round(time.perf_counter() - t0, 3)
            r1 = resource.getrusage(resource.RUSAGE_CHILDREN) if resource else None
            counts = [goal_counts(out) for _, out in results]
            totals = {}
            for key in ("hits", "misses", "bypassed", "unsupported", "disabled", "goals", "restored_files"):
                values = [c[key] for c in counts]
                totals[key] = None if None in values else sum(values)
            cpu_s = round((r1.ru_utime - r0.ru_utime) + (r1.ru_stime - r0.ru_stime), 2) if (r0 and r1) else None
            tot = totals["hits"] + totals["misses"]
            return {
                "n": n,
                "wall_s": makespan,
                "mean_agent_s": round(statistics.mean(wall for wall, _ in results), 3),
                "cpu_s": cpu_s,
                **totals,
                "hit_pct": round(100.0 * totals["hits"] / tot, 1) if tot else 0.0,
            }

        out_res: dict[str, Any] = {"warm_cached": {}, "uncached": {}}
        originals = [(wt / leaf).read_text() for wt, leaf in zip(worktrees, leaf_files)]
        salt_counter = 1
        for n in (1, 2, 4, 6):
            controls, cached = [], []
            for trial in range(trials):
                salt_counter += 1
                for i, txt in enumerate(originals[:n]):
                    rb = txt.rfind("}")
                    tag = f"\n  static final int BENCH_WT_TAG = {salt_counter * 100 + i};\n"
                    (worktrees[i] / leaf_files[i]).write_text(txt[:rb] + tag + txt[rb:])
                controls.append(exec_n(n, False))
                expected = [fingerprint_outputs(wt) for wt in worktrees[:n]]
                cached.append(exec_n(n, True))
                for wt, fp in zip(worktrees, expected):
                    assert_parity(f"{base_repo.name}:n={n}:trial={trial + 1}:{wt.name}", fp, fingerprint_outputs(wt))
            out_res["uncached"][str(n)] = runner.median_results(controls)
            out_res["warm_cached"][str(n)] = runner.median_results(cached)
        return out_res
    finally:
        for wt in worktrees:
            subprocess.run(["git", "worktree", "remove", "--force", str(wt)], cwd=base_repo, check=False, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        shutil.rmtree(tmp_parent, ignore_errors=True)


def run_ci_simulation(
    runner: Runner,
    base_repo: Path,
    populated_store: Path,
    args: list[str],
    leaf_rel: Path,
    root_java_rel: Path,
    raw_target_mb: float,
    jdk: str | None,
) -> dict[str, Any]:
    ci_tmp = Path(tempfile.mkdtemp(prefix="cb-ci-", dir=short_tmp_root()))
    try:
        ci_store = ci_tmp / "store"
        shutil.copytree(populated_store, ci_store, ignore=shutil.ignore_patterns("run", "stat", "tmp"))
        ci_tar = ci_tmp / "store.tar.gz"
        subprocess.run(["tar", "-czf", str(ci_tar), "-C", str(ci_store), "."], check=True)
        tar_mb = round(ci_tar.stat().st_size / (1024 * 1024), 2)
        store_mb = round(dir_size_bytes(ci_store) / (1024 * 1024), 2)

        checkout = ci_tmp / "checkout"
        subprocess.run(["git", "clone", "-q", str(base_repo), str(checkout)], check=True)
        ext = checkout / ".mvn/extensions.xml"
        if ext.exists():
            ext.unlink()

        docs_pr = runner.run_edit(checkout, args, ci_store, jdk=jdk, use_daemon=False)

        lf = checkout / leaf_rel
        orig_l = lf.read_text()
        rb = orig_l.rfind("}")
        lf.write_text(orig_l[:rb] + "\n  static final int CI_LEAF_PR = 1;\n" + orig_l[rb:])
        leaf_pr = runner.run_edit(checkout, args, ci_store, jdk=jdk, use_daemon=False)
        lf.write_text(orig_l)

        rf = checkout / root_java_rel
        orig_r = rf.read_text()
        rf.write_text(orig_r + "\n// CI formatting comment\n")
        root_comment_pr = runner.run_edit(checkout, args, ci_store, jdk=jdk, use_daemon=False)

        return {
            "raw_target_mb": raw_target_mb,
            "portable_store_mb": store_mb,
            "tar_gz_mb": tar_mb,
            "docs_pr": docs_pr,
            "leaf_pr": leaf_pr,
            "root_comment_pr": root_comment_pr,
        }
    finally:
        shutil.rmtree(ci_tmp, ignore_errors=True)


def run_synthetic_suite(runner: Runner, trials: int) -> dict[str, Any]:
    print("[suite:synthetic] Generating 8-module synthetic Maven reactor ...", flush=True)
    ws = Path(tempfile.mkdtemp(prefix="cb-syn-", dir=short_tmp_root()))
    store = ws / "store"
    repo = ws / "repo"
    repo.mkdir()
    store.mkdir()
    args = ["clean", "verify"]
    try:
        generate_synthetic_reactor(repo)
        # Unmeasured warmup so JUnit/Surefire plugins are present in ~/.m2
        _ = runner.run_mvn(repo, args, store, enabled=False)
        fp_uncached = fingerprint_outputs(repo)
        shutil.rmtree(store)
        store.mkdir()

        def unchanged(enabled=True, daemon=True, parallel=False):
            goals = ["-T", "4"] + args if parallel else args
            return runner.run_mvn(repo, goals, store, enabled=enabled, use_daemon=daemon, expected=fp_uncached)

        uncached = runner.run_median(trials, lambda: unchanged(enabled=False))
        raw_target_mb = round(target_dirs_bytes(repo) / (1024 * 1024), 2)

        def cold_once():
            shutil.rmtree(store, ignore_errors=True)
            store.mkdir(parents=True, exist_ok=True)
            return unchanged(daemon=False)

        cold = runner.run_median(trials, cold_once)

        time.sleep(2.2)
        warm_serve = runner.run_median(trials, lambda: unchanged(daemon=False))

        runner.start_daemon(store)
        try:
            unchanged()
            warm_daemon = runner.run_median(trials, unchanged)

            unchanged(parallel=True)
            warm_t4 = runner.run_median(trials, lambda: unchanged(parallel=True))

            # Human developer edits
            core_java = repo / "core/src/main/java/bench/core/Svc0.java"
            orig_cj = core_java.read_text()
            c_idx = 0

            def do_comment():
                nonlocal c_idx
                c_idx += 1
                core_java.write_text(orig_cj + f"\n// doc comment {c_idx}\n")
                try:
                    return runner.run_edit(repo, args, store)
                finally:
                    core_java.write_text(orig_cj)

            comment_root = runner.run_median(trials, do_comment)

            core_test = repo / "core/src/test/java/bench/core/SvcTest.java"
            orig_ct = core_test.read_text()

            def do_test():
                nonlocal c_idx
                c_idx += 1
                rb = orig_ct.rfind("}")
                core_test.write_text(orig_ct[:rb] + f"\n  static final int T_{c_idx} = {c_idx};\n" + orig_ct[rb:])
                try:
                    return runner.run_edit(repo, args, store)
                finally:
                    core_test.write_text(orig_ct)

            test_root = runner.run_median(trials, do_test)

            core_res = repo / "core/src/main/resources/core.properties"
            orig_cr = core_res.read_text()

            def do_res():
                nonlocal c_idx
                c_idx += 1
                core_res.write_text(orig_cr + f"ts={c_idx}\n")
                try:
                    return runner.run_edit(repo, args, store)
                finally:
                    core_res.write_text(orig_cr)

            resource_root = runner.run_median(trials, do_res)

            leaf_java = repo / "json/src/main/java/bench/json/Svc0.java"
            orig_lj = leaf_java.read_text()

            def do_leaf():
                nonlocal c_idx
                c_idx += 1
                rb = orig_lj.rfind("}")
                leaf_java.write_text(orig_lj[:rb] + f"\n  static final int L_{c_idx} = {c_idx};\n" + orig_lj[rb:])
                try:
                    return runner.run_edit(repo, args, store)
                finally:
                    leaf_java.write_text(orig_lj)

            leaf_edit = runner.run_median(trials, do_leaf)

            # Re-warm clean HEAD before worktree scaling
            unchanged()
            leaf_files = [Path(f"{m}/src/main/java/bench/{m}/Svc0.java") for m in SYNTH_LEAVES]
            ai_worktrees = run_parallel_worktrees(runner, repo, args, leaf_files, store, None, trials)
        finally:
            runner.stop_daemon(store)

        ci_sim = run_ci_simulation(
            runner,
            repo,
            store,
            args,
            Path("util/src/main/java/bench/util/Svc0.java"),
            Path("core/src/main/java/bench/core/Svc0.java"),
            raw_target_mb,
            None,
        )
        store_mb = round(dir_size_bytes(store) / (1024 * 1024), 2)
        print(
            f"[suite:synthetic] PASS parity verified | uncached={uncached['wall_s']}s -> warm={warm_daemon['wall_s']}s "
            f"({uncached['wall_s']/max(0.01, warm_daemon['wall_s']):.2f}x, {reuse(warm_daemon)} goals reused) "
            f"| N=6 AI={ai_worktrees['warm_cached']['6']['wall_s']}s vs {ai_worktrees['uncached']['6']['wall_s']}s",
            flush=True,
        )
        return {
            "uncached": uncached,
            "cold": cold,
            "warm_serve": warm_serve,
            "warm_daemon": warm_daemon,
            "warm_t4_daemon": warm_t4,
            "comment_root": comment_root,
            "test_root": test_root,
            "resource_root": resource_root,
            "leaf_edit": leaf_edit,
            "raw_target_mb": raw_target_mb,
            "store_mb": store_mb,
            "ai_worktrees": ai_worktrees,
            "ci_simulation": ci_sim,
        }
    finally:
        runner.stop_daemon(store)
        shutil.rmtree(ws, ignore_errors=True)


# ---------------------------------------------------------------------------
# Pinned Real-World OSS Corpus Suite
# ---------------------------------------------------------------------------
def ensure_pinned_clone(name: str, spec: dict[str, Any], cache_dir: Path, host_jdk_major: int) -> tuple[Path, str | None]:
    cache_dir.mkdir(parents=True, exist_ok=True)
    dest = cache_dir / f"{name}-{spec['sha'][:10]}"
    if not (dest / ".git").exists():
        print(f"[oss:{name}] Fetching {spec['repo']} @ {spec['sha'][:12]} ...", flush=True)
        shutil.rmtree(dest, ignore_errors=True)
        dest.mkdir(parents=True)
        subprocess.run(["git", "init", "-q"], cwd=dest, check=True)
        subprocess.run(["git", "remote", "add", "origin", spec["repo"]], cwd=dest, check=True)
        subprocess.run(["git", "fetch", "--depth", "1", "origin", spec["sha"]], cwd=dest, check=True)
        subprocess.run(["git", "checkout", "-q", "FETCH_HEAD"], cwd=dest, check=True)

    head = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=dest, text=True).strip()
    if head != spec["sha"]:
        raise RuntimeError(f"Expected {spec['sha']} in {dest}, found {head}")
    subprocess.run(["git", "checkout", "--", "."], cwd=dest, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    subprocess.run(
        ["git", "clean", "-fd", "-e", "target", "-e", "*/target"],
        cwd=dest,
        check=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )

    jdk_override: str | None = None
    if name in JDK_25_PROJECTS:
        jdk25, maj25 = detect_jdk(25)
        if jdk25 and maj25 >= 24:
            jdk_override = jdk25
        elif name == "feign" and host_jdk_major < 24:
            jvm_cfg = dest / ".mvn/jvm.config"
            if jvm_cfg.exists():
                jvm_cfg.write_text(jvm_cfg.read_text().replace("--sun-misc-unsafe-memory-access=allow", ""))
    return dest, jdk_override


def prepare_oss_checkout(repo: Path, project: str) -> None:
    if project in ("spring-data-jpa", "quarkus"):
        # Exclude upstream build scans and competing caches from every arm.
        (repo / ".mvn/extensions.xml").unlink()


def oss_reference(repo: Path, *, generated: bool) -> dict[str, str]:
    outputs = fingerprint_outputs(repo, generated=generated)
    if not any(k.startswith("surefire:") for k in outputs):
        raise RuntimeError(f"No Surefire reports in {repo} control")
    if generated:
        if not any(k.startswith("generated:") for k in outputs):
            raise RuntimeError("JHipster control produced no annotation processor outputs")
        if not any(k.startswith("jar:") for k in outputs):
            raise RuntimeError("JHipster control produced no backend JAR")
    return outputs


def run_relocated_edits(
    runner: Runner, repo: Path, spec: dict[str, Any], store: Path, jdk: str | None,
    trials: int, expected: dict[str, str], *, generated: bool,
) -> dict[str, Any]:
    relative, before, after, initial_size = spec["edit"]
    relocated, edits = [], []
    with tempfile.TemporaryDirectory(prefix="cb-edit-", dir=short_tmp_root()) as tmp:
        for trial in range(trials):
            wt = Path(tmp) / f"checkout-{trial}"
            subprocess.run(["git", "worktree", "add", "-q", "--detach", str(wt), spec["sha"]], cwd=repo, check=True)
            try:
                relocated.append(runner.run_mvn(wt, spec["args"], store, jdk=jdk, expected=expected, generated=generated))
                path = wt / relative
                src = path.read_text()
                if src.count(before) != 1:
                    raise RuntimeError(f"Expected a unique edit target in {relative}")
                path.write_text(src.replace(before, after.format(size=initial_size + trial)))
                runner.run_mvn(wt, spec["args"], store, jdk=jdk, enabled=False)
                edited = oss_reference(wt, generated=generated)
                if not any(k.startswith("class:") and expected.get(k) != v for k, v in edited.items()):
                    raise RuntimeError(f"Edit did not change bytecode in {relative}")
                edits.append(runner.run_mvn(wt, spec["args"], store, jdk=jdk, expected=edited, generated=generated))
            finally:
                subprocess.run(["git", "worktree", "remove", "--force", str(wt)], cwd=repo, check=True)
    return {"relocated": runner.median_results(relocated), "leaf_edit": runner.median_results(edits)}


def run_oss_suite(runner: Runner, selected: list[str], cache_dir: Path, trials: int, host_jdk_major: int) -> dict[str, Any]:
    oss_out: dict[str, Any] = {}
    for name in selected:
        spec = PINNED_OSS[name]
        repo_dir, jdk = ensure_pinned_clone(name, spec, cache_dir, host_jdk_major)
        args = list(spec["args"])
        store = Path(tempfile.mkdtemp(prefix=f"cb-{name[:6]}-", dir=short_tmp_root()))
        try:
            prepare_oss_checkout(repo_dir, name)
            print(f"[oss:{name}] Warming ~/.m2 and running {trials} trial(s) ...", flush=True)
            _ = runner.run_mvn(repo_dir, args, store, jdk=jdk, enabled=False)
            generated = name == "jhipster"
            fp_unc = oss_reference(repo_dir, generated=generated)
            shutil.rmtree(store)
            store.mkdir()

            def unchanged(enabled=True, daemon=True, command=args):
                return runner.run_mvn(repo_dir, command, store, jdk=jdk, enabled=enabled, use_daemon=daemon,
                                      expected=fp_unc, generated=generated)

            uncached = runner.run_median(trials, lambda: unchanged(enabled=False))
            raw_mb = round(target_dirs_bytes(repo_dir) / (1024 * 1024), 2)

            def cold_run():
                shutil.rmtree(store, ignore_errors=True)
                store.mkdir(parents=True, exist_ok=True)
                return unchanged(daemon=False)

            cold = runner.run_median(trials, cold_run)

            time.sleep(2.2)
            warm_serve = runner.run_median(trials, lambda: unchanged(daemon=False))

            extra: dict[str, Any] = {}
            if name == "jhipster":
                repeats = {"incremental": [], "incremental_verify": []}
                for trial in range(trials):
                    for label in (reversed(repeats) if trial % 2 else repeats):
                        verify = str(label == "incremental_verify").lower()
                        command = [f"-Dcacheteria.verifyCompilers={verify}", *args]
                        unchanged(daemon=False, command=command)
                        command.remove("clean")
                        repeats[label].append(unchanged(daemon=False, command=command))
                extra.update({label: runner.median_results(rows) for label, rows in repeats.items()})

            runner.start_daemon(store)
            try:
                unchanged()
                warm_daemon = runner.run_median(trials, unchanged)

                if "edit" in spec:
                    extra.update(run_relocated_edits(runner, repo_dir, spec, store, jdk, trials, fp_unc,
                                                     generated=generated))

                if name == "feign":
                    cj = repo_dir / "core/src/main/java/feign/Feign.java"
                    orig_c = cj.read_text()
                    cj.write_text(orig_c + "\n// audit root comment\n")
                    extra["comment_root"] = runner.run_edit(repo_dir, args, store, jdk=jdk)
                    cj.write_text(orig_c)

                    lj = repo_dir / "jackson/src/main/java/feign/jackson/JacksonIteratorDecoder.java"
                    orig_l = lj.read_text()
                    rb = orig_l.rfind("}")
                    lj.write_text(orig_l[:rb] + "\n  static final int AUDIT_LEAF = 7;\n" + orig_l[rb:])
                    extra["leaf_edit"] = runner.run_edit(repo_dir, args, store, jdk=jdk)
                    lj.write_text(orig_l)

                    unchanged()
                    feign_leaves = [
                        Path("gson/src/main/java/feign/gson/GsonDecoder.java"),
                        Path("jackson/src/main/java/feign/jackson/JacksonIteratorDecoder.java"),
                        Path("java11/src/main/java/feign/http2client/Http2Client.java"),
                        Path("mock/src/main/java/feign/mock/VerificationAssertionError.java"),
                        Path("slf4j/src/main/java/feign/slf4j/Slf4jLogger.java"),
                        Path("fastjson2/src/main/java/feign/fastjson2/Fastjson2Encoder.java"),
                    ]
                    extra["ai_worktrees"] = run_parallel_worktrees(runner, repo_dir, args, feign_leaves, store, jdk, trials)
            finally:
                runner.stop_daemon(store)

            if name == "feign":
                extra["ci_simulation"] = run_ci_simulation(
                    runner,
                    repo_dir,
                    store,
                    args,
                    Path("gson/src/main/java/feign/gson/GsonDecoder.java"),
                    Path("core/src/main/java/feign/Feign.java"),
                    raw_mb,
                    jdk,
                )

            store_mb = round(dir_size_bytes(store) / (1024 * 1024), 2)
            sp = uncached["wall_s"] / max(0.01, warm_daemon["wall_s"])
            print(
                f"[oss:{name}] PASS parity verified | uncached={uncached['wall_s']}s -> warm={warm_daemon['wall_s']}s "
                f"({sp:.2f}x, {warm_daemon['hit_pct']}% eligible hits, {reuse(warm_daemon)} goals reused) | store={store_mb}MB",
                flush=True,
            )
            oss_out[name] = {
                "sha": spec["sha"],
                "category": spec["category"],
                "uncached": uncached,
                "cold": cold,
                "warm_serve": warm_serve,
                "warm_daemon": warm_daemon,
                "raw_target_mb": raw_mb,
                "store_mb": store_mb,
                **extra,
            }
        finally:
            runner.stop_daemon(store)
            subprocess.run(["git", "checkout", "--", "."], cwd=repo_dir, check=False, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            shutil.rmtree(store, ignore_errors=True)
    return oss_out


# ---------------------------------------------------------------------------
# Baseline Comparison & HTML / PDF Report Rendering
# ---------------------------------------------------------------------------
def flatten_metrics(doc: dict[str, Any]) -> dict[str, dict[str, Any]]:
    flat: dict[str, dict[str, Any]] = {}
    if syn := doc.get("synthetic"):
        for k in ("uncached", "cold", "warm_serve", "warm_daemon", "warm_t4_daemon", "comment_root", "test_root", "resource_root", "leaf_edit"):
            if k in syn:
                flat[f"synthetic.{k}"] = syn[k]
        for n in ("1", "2", "4", "6"):
            if n in syn.get("ai_worktrees", {}).get("warm_cached", {}):
                flat[f"synthetic.ai_warm_n{n}"] = syn["ai_worktrees"]["warm_cached"][n]
    for proj, pdata in doc.get("oss", {}).items():
        for k in ("uncached", "cold", "warm_serve", "warm_daemon", "incremental", "incremental_verify",
                  "relocated", "comment_edit", "test_edit", "comment_root", "leaf_edit"):
            if k in pdata:
                flat[f"oss.{proj}.{k}"] = pdata[k]
        for n in ("1", "2", "4", "6"):
            if n in pdata.get("ai_worktrees", {}).get("warm_cached", {}):
                flat[f"oss.{proj}.ai_warm_n{n}"] = pdata["ai_worktrees"]["warm_cached"][n]
    return flat


def timing(row: dict[str, Any], key: str) -> str:
    value = row.get(key)
    if value is None:
        return "—"
    return f"{value:.2f}s" if key.endswith("_s") else f"{value:.1f}ms"


def reuse(row: dict[str, Any]) -> str:
    return f"{row['hits']}/{row['goals']}" if row.get("goals") is not None else "—"


def format_comparison_markdown(baseline: dict[str, Any], current: dict[str, Any]) -> str:
    b_flat = flatten_metrics(baseline)
    c_flat = flatten_metrics(current)
    b_sha = baseline.get("host", {}).get("git_commit", "baseline")
    c_sha = current.get("host", {}).get("git_commit", "current")

    lines = [
        f"## Cacheteria Performance Audit Delta (`{b_sha}` → `{c_sha}`)",
        "",
        "| Scenario | Base Wall (s) | New Wall (s) | Δ Wall | Base CPU (s) | New CPU (s) | Hits (%) | Goals reused |",
        "| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |",
    ]
    for k, row in c_flat.items():
        base = b_flat.get(k, {})
        bw = base.get("wall_s")
        cw = row["wall_s"]
        base_wall = f"{bw:.3f}s" if bw is not None else "—"
        delta = f"**{(cw - bw) / bw:+.1%}**" if bw else "—"
        lines.append(
            f"| `{k}` | {base_wall} | {cw:.3f}s | {delta} | {timing(base, 'cpu_s')} | "
            f"{timing(row, 'cpu_s')} | {row.get('hit_pct', 0)}% | {reuse(row)} |"
        )
    return "\n".join(lines)


def find_chrome() -> str | None:
    candidates = [
        os.environ.get("CHROME_BIN"),
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        shutil.which("google-chrome"),
        shutil.which("chromium"),
        shutil.which("chromium-browser"),
    ]
    for c in candidates:
        if c and Path(c).exists():
            return c
    return None


def render_html_report(current: dict[str, Any], baseline: dict[str, Any] | None = None) -> str:
    esc = lambda s: html.escape(str(s))
    c_flat = flatten_metrics(current)
    b_flat = flatten_metrics(baseline) if baseline else {}

    # Build vector SVG bar chart for all measured scenarios
    keys = list(c_flat.keys())
    row_h = 24
    H = max(140, 52 + len(keys) * row_h)
    W = 760
    lx, pw = 225, 420
    max_v = max([1.0] + [c_flat[k]["wall_s"] for k in keys] + [b_flat[k]["wall_s"] for k in keys if k in b_flat]) * 1.12

    svg = [
        f'<svg viewBox="0 0 {W} {H}" width="100%" xmlns="http://www.w3.org/2000/svg" '
        'font-family="-apple-system, BlinkMacSystemFont, Segoe UI, Helvetica, Arial, sans-serif">',
        f'<rect width="{W}" height="{H}" rx="8" fill="#fafbfc" stroke="#d0d7de"/>',
        '<text x="16" y="22" font-size="11" font-weight="700" fill="#1f2328">Scenario Wall-Clock Latency (s)</text>',
    ]
    if baseline:
        svg.append('<rect x="500" y="12" width="10" height="10" rx="2" fill="#94a3b8"/>')
        svg.append('<text x="514" y="21" font-size="8.8" fill="#57606a">Baseline</text>')
        svg.append('<rect x="575" y="12" width="10" height="10" rx="2" fill="#0969da"/>')
        svg.append('<text x="589" y="21" font-size="8.8" fill="#57606a">Current</text>')

    for i in range(5):
        tv = (max_v * i) / 4.0
        tx = lx + (tv / max_v) * pw
        svg.append(f'<line x1="{tx:.1f}" y1="34" x2="{tx:.1f}" y2="{H-18}" stroke="#eaeef2"/>')
        svg.append(f'<text x="{tx:.1f}" y="{H-6}" font-size="8.3" fill="#57606a" text-anchor="middle">{tv:.1f}s</text>')

    for idx, k in enumerate(keys):
        y = 38 + idx * row_h
        cw = c_flat[k]["wall_s"]
        svg.append(f'<text x="{lx-8}" y="{y+13}" font-size="8.8" font-weight="600" fill="#24292f" text-anchor="end">{esc(k)}</text>')
        if k in b_flat:
            bw = b_flat[k]["wall_s"]
            w_b = (bw / max_v) * pw
            w_c = (cw / max_v) * pw
            col = "#1a7f37" if cw <= bw else "#cf222e"
            svg.append(f'<rect x="{lx}" y="{y+2}" width="{w_b:.1f}" height="7.5" rx="2" fill="#94a3b8"/>')
            svg.append(f'<rect x="{lx}" y="{y+10.5}" width="{w_c:.1f}" height="8.5" rx="2" fill="{col}"/>')
            delta = ((cw - bw) / bw * 100.0) if bw > 0 else 0.0
            svg.append(
                f'<text x="{lx + max(w_b, w_c) + 6:.1f}" y="{y+15}" font-size="8.3" font-weight="700" fill="{col}">'
                f'{bw:.2f}s → {cw:.2f}s ({delta:+.1f}%)</text>'
            )
        else:
            w_c = (cw / max_v) * pw
            col = "#6e7781" if "uncached" in k else "#0969da"
            svg.append(f'<rect x="{lx}" y="{y+4}" width="{w_c:.1f}" height="12" rx="3" fill="{col}"/>')
            svg.append(
                f'<text x="{lx + w_c + 6:.1f}" y="{y+13.5}" font-size="8.4" font-weight="700" fill="#24292f">'
                f'{cw:.2f}s ({c_flat[k].get("hit_pct", 0)}% hits)</text>'
            )
    svg.append("</svg>")

    trs = []
    for k in keys:
        cur = c_flat[k]
        base_cell = delta_cell = "—"
        if k in b_flat:
            bw = b_flat[k]["wall_s"]
            base_cell = f"{bw:.3f}s"
            d = ((cur["wall_s"] - bw) / bw * 100.0) if bw > 0 else 0.0
            delta_cell = f"{d:+.1f}%"
        trs.append(
            f"<tr><td class='mono'>{esc(k)}</td><td class='num'>{base_cell}</td>"
            f"<td class='num'><strong>{cur['wall_s']:.3f}s</strong></td><td class='num'>{delta_cell}</td>"
            f"<td class='num'>{timing(cur, 'cpu_s')}</td><td class='num'>{timing(cur, 'lookup_ms')}</td>"
            f"<td class='num'>{timing(cur, 'publish_ms')}</td>"
            f"<td class='num'>{cur.get('hit_pct', 0)}%</td><td class='num'>{reuse(cur)}</td></tr>"
        )

    host = current.get("host", {})
    logo = (REPO_ROOT / "engine/assets/cacheteria-dark.svg").read_text(encoding="utf-8")
    return f"""<!DOCTYPE html>
<html lang="en"><head><meta charset="utf-8"/><title>Cacheteria Performance Audit</title>
<style>
  @page {{ size: A4 portrait; margin: 13mm 14mm; }}
  body {{ font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Helvetica, Arial, sans-serif; font-size: 9.2pt; color: #1f2328; margin: 0; -webkit-print-color-adjust: exact; print-color-adjust: exact; }}
  .hero {{ background: linear-gradient(135deg, #0d1117, #0969da); color: #fff; padding: 15px 20px; border-radius: 8px; margin-bottom: 12px; }}
  .hero h1 {{ display: flex; align-items: center; gap: .45em; margin: 0 0 4px 0; font-size: 15.5pt; }}
  .hero h1 svg {{ width: 1.5em; flex: none; }}
  .hero p {{ margin: 0; font-size: 8.6pt; opacity: 0.9; }}
  table {{ width: 100%; border-collapse: collapse; font-size: 8pt; margin-top: 10px; }}
  th {{ background: #0d1117; color: #fff; padding: 5px 6px; text-align: left; }}
  td {{ padding: 4px 6px; border-bottom: 1px solid #e5e7eb; }}
  td.num, th.num {{ text-align: right; }}
  .mono {{ font-family: ui-monospace, SFMono-Regular, Menlo, monospace; }}
</style></head><body>
<div class="hero">
  <h1>{logo}Cacheteria Performance &amp; Parity Audit</h1>
  <p>Commit: <strong>{esc(host.get('git_commit', ''))}</strong> · Host: {esc(host.get('os', ''))} {esc(host.get('arch', ''))} ({esc(host.get('cpu_count', ''))} cores) · {esc(host.get('maven', ''))} · {esc(host.get('timestamp_utc', ''))}</p>
</div>
{"".join(svg)}
<table>
  <thead><tr><th>Scenario</th><th class="num">Baseline</th><th class="num">Current</th><th class="num">Δ Wall</th><th class="num">CPU-s</th><th class="num">Lookup</th><th class="num">Publish</th><th class="num">Hits</th><th class="num">Reused</th></tr></thead>
  <tbody>{"".join(trs)}</tbody>
</table>
<p>Hits count eligible lookups. Reused shows hits / all goals. — means not measured.</p>
</body></html>
"""


def run_single_checkout(checkout: Path, args: argparse.Namespace, mvn_bin: str, jdk_home: str | None, jdk_major: int) -> dict[str, Any]:
    if args.no_build:
        exe = "cacheteria.exe" if os.name == "nt" else "cacheteria"
        engine_bin = checkout / "engine/target/release" / exe
        ext_jar = extension_jar(checkout)
        if not engine_bin.exists() or not ext_jar.is_file():
            engine_bin, ext_jar = build_cacheteria(checkout, mvn_bin, jdk_home)
    else:
        engine_bin, ext_jar = build_cacheteria(checkout, mvn_bin, jdk_home)

    runner = Runner(mvn_bin, engine_bin, ext_jar, jdk_home)
    doc: dict[str, Any] = {
        "schema_version": 2,
        "suite": args.suite,
        "trials": args.trials,
        "host": host_metadata(mvn_bin, jdk_home, checkout),
    }
    if args.suite in ("synthetic", "all"):
        doc["synthetic"] = run_synthetic_suite(runner, args.trials)
    if args.suite in ("oss", "all"):
        doc["oss"] = run_oss_suite(runner, args.projects, Path(args.cache_repos_dir), args.trials, jdk_major)
    return doc


def select_projects(value: str) -> list[str]:
    if value == "extended":
        return list(EXTENDED_OSS)
    if value == "all":
        return list(DEFAULT_OSS + EXTENDED_OSS)
    selected = [p.strip() for p in value.split(",") if p.strip()]
    if not selected or any(p not in PINNED_OSS for p in selected):
        raise argparse.ArgumentTypeError(f"Choose 'extended', 'all' or projects from {', '.join(PINNED_OSS)}")
    return selected


def main() -> int:
    ap = argparse.ArgumentParser(description="Run reproducible Cacheteria performance & parity benchmarks.")
    ap.add_argument("--suite", choices=["synthetic", "oss", "all"], default="synthetic",
                    help="Run the synthetic reactor (default), selected OSS projects, or both (all)")
    ap.add_argument("--projects", type=select_projects, default=",".join(DEFAULT_OSS),
                    help="Comma-separated OSS projects (default: %(default)s), "
                         f"'extended' for {','.join(EXTENDED_OSS)}, or 'all' for both tiers")
    ap.add_argument("--trials", type=int, default=1, help="Timed trials per scenario; records median when >1")
    ap.add_argument("--cache-repos-dir", default=str(Path(tempfile.gettempdir()) / "cacheteria-bench-repos"), help="Directory for cached pinned OSS clones")
    ap.add_argument("--no-build", action="store_true", help="Reuse existing release binary & packaged extension JAR if present")
    ap.add_argument("--save-baseline", metavar="JSON_PATH", help="Write portable benchmark results JSON to this path")
    ap.add_argument("--compare", metavar="BASELINE_JSON", help="Compare current results against a saved baseline JSON")
    ap.add_argument("--ab", nargs="+", metavar="GIT_REF", help="Back-to-back A/B run: `<base-ref>` (vs working tree) or `<base-ref> <candidate-ref>`")
    ap.add_argument("--markdown", metavar="MD_PATH", help="Write Markdown comparison summary to this path")
    ap.add_argument("--html", metavar="HTML_PATH", help="Write self-contained HTML + SVG report")
    ap.add_argument("--pdf", metavar="PDF_PATH", help="Render PDF report via headless Chrome/Chromium")
    args = ap.parse_args()
    if args.trials < 1:
        ap.error("--trials must be positive")

    mvn_bin = find_mvn()
    jdk_home, jdk_major = detect_jdk(21)

    baseline_doc: dict[str, Any] | None = None
    if args.ab:
        if len(args.ab) > 2:
            ap.error("--ab accepts 1 or 2 git refs: <base-ref> [candidate-ref]")
        base_ref = args.ab[0]
        cand_ref = args.ab[1] if len(args.ab) == 2 else None
        ab_tmp = Path(tempfile.mkdtemp(prefix="cb-ab-", dir=short_tmp_root()))
        try:
            base_wt = ab_tmp / "base"
            subprocess.run(["git", "worktree", "add", "--detach", str(base_wt), base_ref], cwd=REPO_ROOT, check=True)
            args_forced_build = argparse.Namespace(**{**vars(args), "no_build": False})
            print(f"=== Running A/B Baseline Ref: {base_ref} ===", flush=True)
            baseline_doc = run_single_checkout(base_wt, args_forced_build, mvn_bin, jdk_home, jdk_major)

            if cand_ref:
                cand_wt = ab_tmp / "cand"
                subprocess.run(["git", "worktree", "add", "--detach", str(cand_wt), cand_ref], cwd=REPO_ROOT, check=True)
                print(f"=== Running A/B Candidate Ref: {cand_ref} ===", flush=True)
                current_doc = run_single_checkout(cand_wt, args_forced_build, mvn_bin, jdk_home, jdk_major)
            else:
                print("=== Running A/B Candidate: Current Working Tree ===", flush=True)
                current_doc = run_single_checkout(REPO_ROOT, args_forced_build, mvn_bin, jdk_home, jdk_major)
        finally:
            for sub in ("base", "cand"):
                wt_p = ab_tmp / sub
                if wt_p.exists():
                    subprocess.run(["git", "worktree", "remove", "--force", str(wt_p)], cwd=REPO_ROOT, check=False, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            shutil.rmtree(ab_tmp, ignore_errors=True)
    else:
        if args.compare:
            baseline_doc = json.loads(Path(args.compare).read_text())
        current_doc = run_single_checkout(REPO_ROOT, args, mvn_bin, jdk_home, jdk_major)

    if args.save_baseline:
        out_p = Path(args.save_baseline)
        out_p.parent.mkdir(parents=True, exist_ok=True)
        out_p.write_text(json.dumps(current_doc, indent=2) + "\n")
        print(f"[saved] Wrote benchmark results to {out_p}", flush=True)

    if baseline_doc:
        md = format_comparison_markdown(baseline_doc, current_doc)
        print("\n" + md + "\n", flush=True)
        if args.markdown:
            Path(args.markdown).write_text(md + "\n")

    if args.html or args.pdf:
        html_str = render_html_report(current_doc, baseline_doc)
        if args.html:
            hp = Path(args.html)
            hp.parent.mkdir(parents=True, exist_ok=True)
            hp.write_text(html_str)
            print(f"[report] Wrote HTML report to {hp}", flush=True)
        if args.pdf:
            chrome = find_chrome()
            if not chrome:
                raise RuntimeError("Could not find Chrome/Chromium for --pdf; set CHROME_BIN or use --html")
            pp = Path(args.pdf)
            pp.parent.mkdir(parents=True, exist_ok=True)
            with tempfile.NamedTemporaryFile("w", suffix=".html", dir=short_tmp_root(), delete=False, encoding="utf-8") as tf:
                tf.write(html_str)
                tmp_html = Path(tf.name)
            tmp_html.chmod(0o644)
            try:
                subprocess.run(
                    [chrome, "--headless=new", "--disable-gpu", "--no-pdf-header-footer", f"--print-to-pdf={pp}", f"file://{tmp_html}"],
                    check=True,
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                )
            finally:
                tmp_html.unlink(missing_ok=True)
            print(f"[report] Wrote PDF report to {pp} ({pp.stat().st_size} bytes)", flush=True)

    return 0


if __name__ == "__main__":
    sys.exit(main())
