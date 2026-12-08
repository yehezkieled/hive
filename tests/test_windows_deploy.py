"""Executable checks for deploy/windows."""

import os
import re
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
@pytest.mark.parametrize(
    "script", ["Test-HiveAdminHelper.ps1", "Test-HiveInstall.ps1", "Test-HiveDesktop.ps1"]
)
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

ACL_RS = ROOT / "desktop" / "crates" / "audit" / "src" / "acl.rs"
DESKTOP_PS1 = WIN / "HiveDesktop.ps1"
SID = "S-1-5-21-1004336348-1177238915-682003330-1001"


def _rust_const(name: str) -> str:
    m = re.search(rf'pub const {name}: &str = "([^"]+)";', ACL_RS.read_text())
    assert m, name
    return m[1]


def _rust_format(name: str) -> str:
    text = ACL_RS.read_text()
    m = re.search(rf'pub fn {name}\(.*?format!\(\s*"([^"]+)"', text, re.S)
    assert m, name
    return m[1].replace("{captain_sid}", SID)


def _ps_folder(key: str) -> str:
    m = re.search(rf"^\s*'{key}'\s*=\s*[\'\"]([^\'\"]+)[\'\"]", DESKTOP_PS1.read_text(), re.M)
    assert m, key
    return m[1].replace("$OwnerSid", SID)


def test_installer_folder_rules_are_the_agents():
    """The installer's folder rules are acl.rs's, which the agent applies to its own files."""
    assert _ps_folder("config") == _rust_const("ADMIN_ONLY")
    assert _ps_folder("devices") == _rust_const("ADMIN_ONLY")
    assert _ps_folder("secret") == _rust_const("SECRET")
    assert _ps_folder("public") == _rust_const("PUBLIC")
    assert _ps_folder("pairing") == _rust_format("pairing_sddl")


def test_installer_paths_are_the_agents():
    """Every path the installer writes is one the agent reads (agent/src/paths.rs)."""
    paths = (ROOT / "desktop" / "crates" / "agent" / "src" / "paths.rs").read_text()
    ps = DESKTOP_PS1.read_text()
    data = r"C:\ProgramData\HiveDesktop"
    for const, rel in [
        ("SETTINGS", r"config\settings.json"),
        ("IDENTITY_KEY", r"secret\identity.key"),
        ("PAIRING_KEY", r"pairing\pairing.key"),
        ("STATUS", r"public\status.json"),
        ("OFF_MARKER", r"devices\off"),
        ("AUDIT_LOG", "audit.log"),
    ]:
        assert f'{const}: &str = r"{data}\\{rel}"' in paths, const
        assert f"'{rel}'" in ps, rel
    assert r'PROGRAM_DIR: &str = r"C:\Program Files\Hive\Desktop"' in paths
    assert r"'C:\Program Files\Hive\Desktop'" in ps
    assert f"'{data}'" in ps
    assert 'SERVICE: &str = "HiveDesktop"' in paths
    assert r"'hive-desktop-net.exe'" in ps
    if "NET_PROGRAM" in paths:  # the net helper's lanes add it (protocol.md 10.7)
        assert r'NET_PROGRAM: &str = r"C:\Program Files\Hive\Desktop\hive-desktop-net.exe"' in paths
    assert "Service      = 'HiveDesktop'" in ps


@needs_pwsh
def test_installer_identity_key_halves_match(tmp_path):
    """identity.pub is the public half of identity.key, as the agent derives it."""
    ec = pytest.importorskip("cryptography.hazmat.primitives.asymmetric.ec")
    out = tmp_path / "key"
    env = {**os.environ, "HIVE_DESKTOP_KEY_OUT": str(out)}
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
    private, public = out.read_text().split()
    key = ec.derive_private_key(int(private, 16), ec.SECP256R1())
    point = key.public_key().public_numbers()
    assert public == "04" + f"{point.x:064x}" + f"{point.y:064x}"
