"""The desk's JavaScript client in Chrome against the Rust test agent (checkpoint 1.1 of
``docs/desktop/checkpoints.md``): the real set-up path, real ICE to an ICE-lite agent, the
real sign-off, the real picture and input, with nothing mocked but ``sc.exe`` and
``tailscale serve``.

Each run is in its own user and network namespaces (``inside.sh``), so it touches no host
port or route and needs no root. Needs Chrome, ``cargo`` (the test builds the test agent)
and unprivileged user namespaces; skipped otherwise.

    uv run pytest -m integration tests/desktop_interop

The ``insecure-dev`` test agent is built into its own target folder, so the development
feature never reaches ``desktop/target/release``.
"""

from __future__ import annotations

import os
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

from tests.desktop_interop.files import make_run

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
DESKTOP = ROOT / "desktop"
CHROME = shutil.which("google-chrome") or shutil.which("chromium")

pytestmark = [pytest.mark.integration, pytest.mark.timeout(900)]


def _namespaces() -> bool:
    try:
        done = subprocess.run(["unshare", "-rn", "true"], capture_output=True, timeout=10)
    except (OSError, subprocess.TimeoutExpired):
        return False
    return done.returncode == 0


def _agent(dev: bool) -> Path:
    if shutil.which("cargo") is None:
        pytest.skip("cargo not installed")
    target = DESKTOP / "target" / ("insecure-dev" if dev else "")
    argv = ["cargo", "build", "--release", "-p", "hive-desktop-test-agent"]
    if dev:
        argv += ["--features", "insecure-dev", "--target-dir", str(target)]
    done = subprocess.run(argv, cwd=DESKTOP, capture_output=True, text=True, timeout=840)
    assert done.returncode == 0, done.stderr[-4000:]
    return target / "release" / "hive-desktop-test-agent"


@pytest.mark.skipif(CHROME is None, reason="Chrome not installed")
@pytest.mark.skipif(not _namespaces(), reason="no unprivileged user namespaces")
@pytest.mark.parametrize("auth", ["passkey", "dev-none"])
def test_the_page_signs_off_and_drives_the_rust_test_agent(auth: str, tmp_path: Path) -> None:
    dev = auth == "dev-none"
    agent = _agent(dev)
    run = Path(os.environ.get("HIVE_INTEROP_RUN_DIR") or tmp_path) / auth
    make_run(run, agent)
    assert CHROME is not None
    argv = ["unshare", "-rn", "bash", str(HERE / "inside.sh"), sys.executable, str(run)]
    argv += [str(agent), CHROME] + (["dev-none"] if dev else [])
    done = subprocess.run(argv, capture_output=True, text=True, timeout=180)
    logs = {
        name: (run / name).read_text()[-2000:] if (run / name).exists() else ""
        for name in ("agent.log", "desk.log")
    }
    assert done.returncode == 0, f"{done.stdout}\n{done.stderr}\n{logs}"
    assert "RESULT green" in done.stdout
