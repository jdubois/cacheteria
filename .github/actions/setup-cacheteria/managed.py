"""Job-local handoff between the managed setup and finish composite actions."""

import hashlib
import json
import os
from pathlib import Path
import re
import stat
import sys
import time
import xml.etree.ElementTree as ET


def emit(file, **values):
    with open(os.environ[file], "a", encoding="utf-8") as stream:
        for key, value in values.items():
            if "\n" in value or "\r" in value:
                raise ValueError(f"Unexpected newline in {key}")
            print(f"{key}={value}", file=stream)


def trusted():
    env = os.environ
    return (
        env["GITHUB_EVENT_NAME"] in ("push", "schedule", "workflow_dispatch")
        and env["GITHUB_REPOSITORY"] == env["EVENT_REPOSITORY"]
        and bool(env["DEFAULT_BRANCH"])
        and env["GITHUB_REF"] == "refs/heads/" + env["DEFAULT_BRANCH"]
    )


def job_id():
    return [os.environ[f"GITHUB_{field}"] for field in ("REPOSITORY", "RUN_ID", "RUN_ATTEMPT", "JOB", "SHA")]


def jdk_label():
    release = (Path(os.environ["JAVA_HOME"]) / "release").read_text(encoding="utf-8")
    props = dict(re.findall(r'^(\w+)="([^"]*)"$', release, re.M))
    vendor = props["IMPLEMENTOR"].lower()
    if vendor == "eclipse adoptium":
        vendor = "temurin"
    vendor = re.sub("[^a-z0-9]+", "-", vendor).strip("-")
    major = props["JAVA_VERSION"].split(".")[0].split("-")[0]
    if not vendor or not major.isdecimal():
        raise ValueError("Cannot identify JDK distribution and major from JAVA_HOME/release")
    return f"{vendor}-{major}"


def check_xml(activation, release):
    xml = Path(".mvn/extensions.xml")
    if not xml.exists():
        return
    root = ET.parse(xml).getroot()
    if root.tag.rsplit("}", 1)[-1] != "extensions":
        raise ValueError("Expected an extensions root in .mvn/extensions.xml")
    versions = [
        e.findtext("{*}version", "").strip()
        for e in root.findall("{*}extension")
        if e.findtext("{*}groupId", "").strip() == "com.julien-dubois.cacheteria"
        and e.findtext("{*}artifactId", "").strip() == "cacheteria-maven-extension"
    ]
    if versions and (activation == "direct" or len(versions) > 1):
        raise ValueError("Cacheteria already declared: use xml activation and a single extension entry")
    if versions and re.fullmatch(r"v[0-9].*", release) and versions[0] != release[1:]:
        raise ValueError("Match the Cacheteria release to .mvn/extensions.xml")


def init(root):
    env = os.environ
    activation = env["ACTIVATION"] or "xml"
    mode = env["MODE"] or "read"
    if mode not in ("read", "write") or activation not in ("xml", "direct", "seed"):
        raise ValueError("Expected cache-mode read/write and activation xml/direct/seed")
    for name in ("PREFIX", "WORKLOAD"):
        if not re.fullmatch(r"[A-Za-z0-9_.-]{1,80}", env[name]):
            raise ValueError("Managed mode requires workload and key-prefix (1-80 letters, digits, ., _ or -)")
    if env["CUSTOM_DIR"]:
        raise ValueError("Managed mode requires a private runner store; omit cache-dir")
    if any(env[name] not in ("true", "false") for name in ("ANALYZE", "INSTALL_EXTENSION")):
        raise ValueError("Expected analyze and install-extension to be true or false")
    analyze = env["ANALYZE"] == "true"
    if activation != "xml" and (not env["RELEASE"] or env["INSTALL_EXTENSION"] != "false"):
        raise ValueError("Direct and seed activation require release and no install-extension")
    if env["CHECKSUMS"] and not env["RELEASE"]:
        raise ValueError("checksums requires release")
    if activation == "seed":
        if mode != "read" or analyze or not re.fullmatch(r"[a-z0-9.-]+-[0-9]+", env["SEED_JDK"]):
            raise ValueError("Seed requires seed-jdk (e.g. temurin-21), read mode and no analysis")
    else:
        if env["SEED_JDK"]:
            raise ValueError("seed-jdk is only for seed activation")
        check_xml(activation, env["RELEASE"])
    root.mkdir()
    return {
        "job": job_id(),
        "activation": activation,
        "mode": mode,
        "analyze": analyze,
        "started": time.time_ns(),
        "namespace": env["PREFIX"],
        "workload": env["WORKLOAD"],
        "jdk": env["SEED_JDK"] or jdk_label(),
    }


def prepare(root, state):
    tools = root / "tools"
    env = os.environ
    if state["mode"] == "write" and not trusted():
        print("::notice::Using read-only Cacheteria mode outside the trusted default branch")
        state["mode"] = "read"
    # Fingerprint the actual binaries, including moving releases and local source builds.
    binary = tools / ("cacheteria.exe" if env["RUNNER_OS"] == "Windows" else "cacheteria")
    jar = tools / "extension.jar"
    digest = hashlib.sha256(binary.read_bytes())
    if jar.exists():
        digest.update(hashlib.sha256(jar.read_bytes()).digest())
    prefix = ":".join([
        state["namespace"], "managed2", env["RUNNER_OS"], env["RUNNER_ARCH"],
        state["jdk"], state["workload"], digest.hexdigest(), "",
    ])
    key = prefix + env["GITHUB_SHA"]
    if len(key) > 512:
        raise ValueError("Cache key exceeds 512 characters")
    opts = env.get("MAVEN_OPTS", "")
    if state["activation"] == "direct":
        if not jar.is_file() or any(c.isspace() for c in jar.as_posix()):
            raise ValueError("Direct loading requires a verified JAR in a runner temp path without spaces")
        config = Path(".mvn/jvm.config")
        options = [env.get(v, "") for v in ("MAVEN_OPTS", "MAVEN_ARGS", "JAVA_TOOL_OPTIONS", "JDK_JAVA_OPTIONS")]
        if config.is_file():
            options.append(config.read_text(encoding="utf-8"))
        if any("maven.ext.class.path" in value for value in options):
            raise ValueError("Existing maven.ext.class.path: use XML activation instead")
        opts += " -Dmaven.ext.class.path=" + jar.as_posix()
    if state["analyze"]:
        opts += " -Dcacheteria.analyze=true"
    if opts != env.get("MAVEN_OPTS", ""):
        emit("GITHUB_ENV", MAVEN_OPTS=opts)
    emit("GITHUB_OUTPUT", key=key, prefix=prefix, mode=state["mode"])
    state.update(key=key, prefix=prefix, prepared=time.time_ns())


def snapshot(store):
    """Count only files sent to actions/cache. Never follow links during collection."""
    def scan(path):
        total = 0
        with os.scandir(path) as entries:
            for entry in entries:
                info = entry.stat(follow_symlinks=False)
                if getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT:
                    raise ValueError("Unexpected reparse point in Cacheteria snapshot")
                if stat.S_ISDIR(info.st_mode):
                    total += scan(entry.path)
                elif stat.S_ISREG(info.st_mode):
                    total += info.st_size
                else:
                    raise ValueError("Unexpected link or special file in Cacheteria snapshot")
        return total

    if store.resolve() != Path(os.environ["RUNNER_TEMP"]).resolve() / "cacheteria-managed/tools/store":
        raise ValueError("Expected a private store")
    total = 0
    for name in ("ac", "cas", "idx", "jar"):
        directory = store / name
        if directory.is_symlink() or directory.resolve() != store.resolve() / name:
            raise ValueError("Unexpected link in Cacheteria snapshot")
        if directory.exists():
            total += scan(directory)
    return total


def restored(root, state):
    matched = os.environ["MATCHED_KEY"]
    if matched and not re.fullmatch(re.escape(state["prefix"]) + r"[0-9a-f]{40,64}", matched):
        raise ValueError("Incompatible managed cache key")
    status = "miss" if not matched else "exact" if matched == state["key"] else "fallback"
    state.update(status=status, restored=time.time_ns(), restored_bytes=snapshot(root / "tools/store"))
    emit("GITHUB_OUTPUT", status=status)
    print(f"Cacheteria: {state['mode']}, {status}, {state['restored_bytes']} restored bytes")


def load(root):
    state = json.loads((root / "state.json").read_text(encoding="utf-8"))
    if state["job"] != job_id():
        raise ValueError("Cacheteria setup and finish must run in the same job")
    return state


def main(command):
    root = Path(os.environ["RUNNER_TEMP"]) / "cacheteria-managed"
    if command == "init":
        state = init(root)
    else:
        state = load(root)
        {"prepare": prepare, "restored": restored}[command](root, state)
    (root / "state.json").write_text(json.dumps(state), encoding="utf-8")


if __name__ == "__main__":
    main(sys.argv[1])
