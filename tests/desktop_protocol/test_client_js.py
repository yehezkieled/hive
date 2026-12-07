"""The desk page's protocol code agrees with the test vectors, byte for byte.

``src/hive/gateway/pages/desktop_protocol.js`` is what the Desktop page runs in the browser.
``client_vectors.mjs`` loads it under Node (whose WebCrypto is the browser's API) and checks
it against ``docs/desktop/vectors/v1.json``: the sign-off transcript, the identity signature,
the keys, sealing, and every message of protocol.md section 8 (README, "The vectors").
"""

from __future__ import annotations

import shutil
import subprocess
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[2]
PROTOCOL_JS = ROOT / "src" / "hive" / "gateway" / "pages" / "desktop_protocol.js"
VECTORS = ROOT / "docs" / "desktop" / "vectors" / "v1.json"
RUNNER = Path(__file__).with_name("client_vectors.mjs")


@pytest.mark.skipif(shutil.which("node") is None, reason="node not installed")
def test_page_protocol_matches_the_vectors() -> None:
    done = subprocess.run(
        ["node", str(RUNNER), str(PROTOCOL_JS), str(VECTORS)],
        capture_output=True,
        text=True,
        timeout=60,
        check=False,
    )
    assert done.returncode == 0, done.stdout + done.stderr
    assert done.stdout.startswith("ok "), done.stdout
