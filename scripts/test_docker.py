"""Smoke-test a local engine image without publishing or using a real cache."""

import http.client
import io
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import tempfile
import time


def check_dashboard(image: str) -> None:
    host = "127.0.0.1:7878"
    container = subprocess.check_output([
        "docker", "create", "--init", "--read-only", "--cap-drop=ALL",
        "--security-opt=no-new-privileges", "--tmpfs", "/cache:uid=65532,gid=65532,mode=0700",
        "-p", f"{host}:7878", image,
    ], text=True).strip()
    try:
        subprocess.run(["docker", "start", container], check=True, stdout=subprocess.DEVNULL)
        deadline = time.monotonic() + 15
        while True:
            logs = subprocess.check_output(["docker", "logs", container], text=True)
            link = re.search(r"Dashboard: (http://127\.0\.0\.1:7878/#([0-9a-f]{32}))", logs)
            if link and f"-p {host}:7878" in logs:
                break
            if time.monotonic() >= deadline:
                raise AssertionError("Missing Docker dashboard link or port hint in the startup log")
            time.sleep(0.1)
        status = subprocess.check_output(["docker", "exec", container, "/cacheteria", "status"], text=True)
        assert link[1] in status

        def get(path, headers):
            conn = http.client.HTTPConnection(host, timeout=5)
            try:
                conn.request("GET", path, headers=headers)
                response = conn.getresponse()
                return response.status, response.read()
            finally:
                conn.close()

        assert get("/", {})[0] == 200
        assert get("/builds/0", {})[0] == 404
        assert get("/", {"Host": "example.invalid"})[0] == 403
        code, data = get("/builds/0", {"X-Cacheteria": link[2]})
        assert code == 200 and json.loads(data)["builds"] == []
    finally:
        subprocess.run(["docker", "rm", "-f", container], check=True, stdout=subprocess.DEVNULL)


def check_image(image: str, version: str) -> None:
    metadata = json.loads(subprocess.check_output(["docker", "image", "inspect", image]))[0]
    config = metadata["Config"]
    assert config["User"] == "65532:65532", config["User"]
    assert set(config["ExposedPorts"]) == {"7878/tcp"}, config["ExposedPorts"]
    container = subprocess.check_output(["docker", "create", image], text=True).strip()
    try:
        filesystem = subprocess.check_output(["docker", "export", container])
        with tarfile.open(fileobj=io.BytesIO(filesystem)) as archive:
            members = archive.getmembers()
            runtime_size = sum(member.size for member in members if member.isfile())
            assert runtime_size <= 12 * 1024 * 1024, runtime_size
            files = {member.name for member in members if member.isfile() and member.size}
            assert files == {"cacheteria", "licenses/cacheteria/LICENSE"}, files
            cache = archive.getmember("cache")
            assert (cache.uid, cache.gid, cache.mode) == (65532, 65532, 0o700), cache
    finally:
        subprocess.run(["docker", "rm", container], check=True, stdout=subprocess.DEVNULL)
    check_dashboard(image)
    hardened = [
        "docker", "run", "--rm", "--read-only", "--network=none",
        "--cap-drop=ALL", "--security-opt=no-new-privileges",
    ]
    output = subprocess.check_output([*hardened, image, "--version"], text=True).strip()
    assert output.startswith("cacheteria "), output
    if version:
        assert output == f"cacheteria {version}", output
    subprocess.run(
        [*hardened, "--tmpfs", "/cache:uid=65532,gid=65532,mode=0700", image, "stats"],
        check=True,
    )
    with tempfile.TemporaryDirectory(prefix="cacheteria-docker-") as directory:
        root = Path(directory)
        (root / "cache").mkdir()
        module = root / "module"
        module.mkdir()
        source = module / "source.txt"
        source.write_text("original")
        target = module / "target"
        target.mkdir()
        stage = root / "stage"
        stage.mkdir()
        command = [
            *hardened, "-i", "--user", f"{os.getuid()}:{os.getgid()}",
            "--mount", f"type=bind,src={root / 'cache'},dst=/cache",
            "--mount", f"type=bind,src={module},dst=/workspace",
            "--mount", f"type=bind,src={stage},dst=/stage",
            image, "serve",
        ]
        with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as engine:
            def request(**fields):
                engine.stdin.write(json.dumps(fields) + "\n")
                engine.stdin.flush()
                response = json.loads(engine.stdout.readline())
                assert "error" not in response, response
                return response

            try:
                action = {
                    "id": "container-smoke",
                    "base": "/workspace",
                    "outputs": ["/workspace/target"],
                    "components": [{"kind": "files", "name": "source", "paths": ["/workspace/source.txt"]}],
                }
                miss = request(op="lookup_staged", stage="/stage", **action)
                assert miss["hit"] is False, miss
                snapshot = request(op="snapshot", dirs=["/workspace/target"])["snapshot"]
                expected = {
                    "result.bin": b"compressed output parity\x00\xff\n",
                    "archive.jar": b"raw archive output parity\x00\xff\n",
                }
                for name, content in expected.items():
                    (target / name).write_bytes(content)
                saved = request(
                    op="save", id=action["id"], key=miss["key"],
                    base=action["base"], snapshot=snapshot,
                )
                assert saved["stored"] == len(expected), saved
                for name in expected:
                    (target / name).unlink()
            finally:
                engine.stdin.close()
                engine.wait(timeout=30)
            assert engine.returncode == 0, engine.returncode

        # A fresh process must restore the persisted bytes, not in-memory state.
        result = subprocess.check_output(
            command, input=json.dumps({"op": "lookup_staged", "stage": "/stage", **action}) + "\n", text=True,
        )
        hit = json.loads(result)
        assert hit["hit"] is True and hit["files"] == len(expected), hit
        for name, content in expected.items():
            assert (stage / "target" / name).read_bytes() == content
            assert not (target / name).exists()
        source.write_text("changed source")
        result = subprocess.check_output(
            command, input=json.dumps({"op": "lookup_staged", "stage": "/stage", **action}) + "\n", text=True,
        )
        changed = json.loads(result)
        assert changed["hit"] is False and changed["key"] != miss["key"], changed
    print(
        f"Container smoke test passed ({runtime_size / (1024 * 1024):.2f} MiB runtime): "
        "dashboard, non-root, read-only, persisted output parity and invalidation."
    )


if __name__ == "__main__":
    check_image(sys.argv[1], sys.argv[2] if len(sys.argv) > 2 else "")
