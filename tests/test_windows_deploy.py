"""Executable checks for deploy/windows."""

import json
import os
import shutil
import subprocess
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
WIN = ROOT / "deploy" / "windows"


def _pwsh() -> str | None:
    return os.environ.get("HIVE_PWSH") or shutil.which("pwsh")


def _run_pwsh(args: list[str]) -> subprocess.CompletedProcess:
    exe = _pwsh()
    assert exe
    return subprocess.run(
        [exe, "-NoProfile", "-NonInteractive", *args],
        capture_output=True,
        text=True,
        timeout=180,
        check=False,
    )


def _ps_path(path: Path) -> str:
    if os.environ.get("HIVE_PWSH", "").endswith(".exe"):
        return subprocess.run(
            ["wslpath", "-w", str(path)], capture_output=True, text=True, check=True
        ).stdout.strip()
    return str(path)


needs_pwsh = pytest.mark.skipif(_pwsh() is None, reason="PowerShell not installed")


@needs_pwsh
@pytest.mark.parametrize("script", ["Test-HiveAdminHelper.ps1", "Test-HiveInstall.ps1"])
def test_powershell_suite(script):
    result = _run_pwsh(["-ExecutionPolicy", "Bypass", "-File", _ps_path(WIN / "tests" / script)])
    assert result.returncode == 0, result.stdout + result.stderr
    assert "failed=0" in result.stdout


@needs_pwsh
def test_powershell_parses_and_lints():
    files = sorted(WIN.rglob("*.ps1"))
    paths = ",".join("'" + _ps_path(path).replace("'", "''") + "'" for path in files)
    script = (
        "$bad = 0; foreach ($f in @(" + paths + ")) { $t = $null; $e = $null; "
        "[void][System.Management.Automation.Language.Parser]::ParseFile($f, [ref]$t, [ref]$e); "
        'foreach ($x in $e) { $bad++; "${f}:$($x.Extent.StartLineNumber): $($x.Message)" } }; '
        "if (Get-Module -ListAvailable PSScriptAnalyzer) { foreach ($f in @(" + paths + ")) { "
        "foreach ($d in Invoke-ScriptAnalyzer -Path $f -Severity Error) { $bad++; "
        '"${f}:$($d.Line): $($d.RuleName) $($d.Message)" } } }; exit $bad'
    )
    result = _run_pwsh(["-Command", script])
    assert result.returncode == 0, result.stdout + result.stderr


# ---- HiveDesktop.ps1: the desktop agent's installer -----------------------------------------


@needs_pwsh
def test_installer_suite_and_identity_key_halves_match(tmp_path):
    """The HiveDesktop.ps1 suite passes, and identity.pub is the public half of identity.key."""
    ec = pytest.importorskip("cryptography.hazmat.primitives.asymmetric.ec")
    out = tmp_path / "key"
    wslenv = ":".join(filter(None, [os.environ.get("WSLENV"), "HIVE_DESKTOP_KEY_OUT/p"]))
    env = {**os.environ, "HIVE_DESKTOP_KEY_OUT": str(out), "WSLENV": wslenv}
    exe = _pwsh()
    assert exe
    script = _ps_path(WIN / "tests" / "Test-HiveDesktop.ps1")
    result = subprocess.run(
        [exe, "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File", script],
        capture_output=True,
        text=True,
        timeout=180,
        check=False,
        env=env,
    )
    assert result.returncode == 0, result.stdout + result.stderr
    assert "failed=0" in result.stdout
    private, public = out.read_text().split()
    key = ec.derive_private_key(int(private, 16), ec.SECP256R1())
    point = key.public_key().public_numbers()
    assert public == "04" + f"{point.x:064x}" + f"{point.y:064x}"


# ---- make-desktop-bundle.sh: the folder the captain installs from ---------------------------


def _bundle(tmp_path: Path, out: Path, origin: str, built: str) -> subprocess.CompletedProcess:
    """Run the bundle script with a stand-in for cargo that "builds" the named programs."""
    fake_bin = tmp_path / "bin"
    fake_bin.mkdir(exist_ok=True)
    cargo = fake_bin / "cargo"
    cargo.write_text(
        "#!/usr/bin/env bash\nset -e\n"
        'd="$CARGO_TARGET_DIR/x86_64-pc-windows-msvc/release"\nmkdir -p "$d"\n'
        'for p in $FAKE_BUILT; do echo "$p" > "$d/$p"; done\n'
    )
    cargo.chmod(0o755)
    env = {
        **os.environ,
        "PATH": f"{fake_bin}{os.pathsep}{os.environ['PATH']}",
        "CARGO_TARGET_DIR": str(tmp_path / "target"),
        "FAKE_BUILT": built,
    }
    return subprocess.run(
        ["bash", str(WIN / "make-desktop-bundle.sh"), str(out), origin],
        capture_output=True,
        text=True,
        timeout=60,
        check=False,
        env=env,
    )


BOTH = "hive-desktop.exe hive-desktop-net.exe"


def test_bundle_keeps_the_captains_settings_and_sets_only_the_origin(tmp_path):
    out = tmp_path / "HiveDesktop"
    first = _bundle(tmp_path, out, "https://pc.one.ts.net:8446", BOTH)
    assert first.returncode == 0, first.stdout + first.stderr
    settings = out / "desktop-settings.json"
    shipped = json.loads((WIN / "desktop-settings.json").read_text())
    made = json.loads(settings.read_text())
    assert (made["origin"], made["rp_id"]) == ("https://pc.one.ts.net:8446", "pc.one.ts.net")
    assert {**made, "origin": shipped["origin"], "rp_id": shipped["rp_id"]} == shipped

    # The captain edits the app list (Notepad saves with a byte order mark); a new build is
    # then bundled into the same folder, for a desk that has moved.
    made["apps"] = [{"label": "Paint", "program": "C:\\Windows\\System32\\mspaint.exe"}]
    settings.write_text(json.dumps(made), encoding="utf-8-sig")
    second = _bundle(tmp_path, out, "https://pc.two.ts.net", BOTH)
    assert second.returncode == 0, second.stdout + second.stderr
    kept = json.loads(settings.read_text())
    assert kept == {**made, "origin": "https://pc.two.ts.net", "rp_id": "pc.two.ts.net"}
    sums = {
        name.lstrip("*"): digest
        for digest, name in (line.split() for line in (out / "SHA256SUMS").read_text().splitlines())
    }
    assert set(sums) == {*BOTH.split(), "HiveDesktop.ps1", "desktop-settings.json"}
    checked = subprocess.run(
        ["sha256sum", "--check", "--quiet", "SHA256SUMS"], cwd=out, capture_output=True, text=True
    )
    assert checked.returncode == 0, checked.stdout + checked.stderr


def test_bundle_fails_without_the_net_helper(tmp_path):
    out = tmp_path / "HiveDesktop"
    result = _bundle(tmp_path, out, "https://pc.one.ts.net:8446", "hive-desktop.exe")
    assert result.returncode != 0
    assert not (out / "SHA256SUMS").exists()
