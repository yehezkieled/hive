"""fleet-up.sh: dry-run and idempotency, with stubbed herdr/process/port checks.

Nothing here starts a real service: herdr is a stub, ports and the claude
process are faked through FLEET_UP_FAKE_* variables, and every real-start path
runs only with --only firstmate against the stub. The service manager is a stub
too: ``systemctl`` and ``systemd-run`` are fakes first on PATH that fail, so no
real unit is asked and no real scope is made.
"""

import configparser
import contextlib
import os
import plistlib
import shlex
import shutil
import signal
import stat
import subprocess
import sys
import time
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts" / "fleet-up.sh"
DEPLOY = ROOT / "deploy"

STUB_HERDR = r"""#!/usr/bin/env bash
# Stateful herdr stub: `workspace create` makes a firstmate workspace with one
# pane; `pane run` makes that pane report the claude agent. Deleting
# $STUB_DIR/running simulates claude exiting (the shell pane stays).
#
# Session restore, only when a test asks for it: STUB_RESTORE_AFTER=<s> has the
# started server bring the last firstmate back <s> seconds later, the way herdr
# restores its panes; STUB_RESTORE_ON_CREATE=1 brings it back as `workspace create`
# runs. The restored session is a fake claude process in $FM_DIR
# (STUB_RESTORE_SEEN_AS=process, its pane not yet reporting an agent) or only a pane
# reporting claude (=pane). With STUB_CLAUDE set, `pane run` starts that fake claude
# in $FM_DIR too, with the arguments the run command gave claude, so the process table
# shows every session either way started.
echo "$*" >> "$STUB_DIR/calls"
spawn_claude() {
  [ -n "${STUB_CLAUDE:-}" ] || return 0
  local before n=0
  touch "$STUB_DIR/claude-pids"
  before="$(wc -l < "$STUB_DIR/claude-pids")"
  (cd "$FM_DIR" && exec setsid nohup "$STUB_CLAUDE" "$@") >/dev/null 2>&1 </dev/null &
  while [ "$(wc -l < "$STUB_DIR/claude-pids")" -le "$before" ] \
    && [ "$n" -lt 50 ]; do
    sleep 0.1
    n=$((n + 1))
  done
}
restore() {
  touch "$STUB_DIR/created"
  if [ "${STUB_RESTORE_SEEN_AS:-process}" = pane ]; then
    touch "$STUB_DIR/running"
  else
    spawn_claude --resume
  fi
}
case "$1 $2" in
  "pane list")
    if [ ! -f "$STUB_DIR/created" ]; then
      printf '{"result":{"panes":[]}}'
    else
      agent=null
      [ -f "$STUB_DIR/running" ] && agent='"claude"'
      crew=""
      [ -f "$STUB_DIR/crew" ] && crew="$(cat "$STUB_DIR/crew"),"
      fm='{"agent":%s,"cwd":"%s","pane_id":"w1:p1","workspace_id":"w1"}'
      printf "{\"result\":{\"panes\":[%s$fm]}}" "$crew" "$agent" "${STUB_FM_CWD:-$FM_DIR}"
    fi ;;
  "workspace list")
    if [ -f "$STUB_DIR/created" ]; then
      printf '{"result":{"workspaces":[{"label":"firstmate","workspace_id":"w1"}]}}'
    else
      printf '{"result":{"workspaces":[]}}'
    fi ;;
  "workspace create")
    [ -z "${STUB_CREATE_DELAY:-}" ] || sleep "$STUB_CREATE_DELAY"
    touch "$STUB_DIR/created"
    [ -z "${STUB_RESTORE_ON_CREATE:-}" ] || restore
    printf '{"result":{"workspace":{"pane_id":"w1:p1"}}}' ;;
  "pane run")
    touch "$STUB_DIR/running"
    set -f
    # shellcheck disable=SC2086
    set -- $4
    shift
    spawn_claude "$@" ;;
  # The server is up unless a test took it down; `herdr server` brings it up again.
  "server ")
    touch "$STUB_DIR/server-started"
    if [ -n "${STUB_RESTORE_AFTER:-}" ]; then
      (sleep "$STUB_RESTORE_AFTER"; restore) >/dev/null 2>&1 </dev/null &
    fi ;;
  "status --json")
    if [ -f "$STUB_DIR/server-down" ] && [ ! -f "$STUB_DIR/server-started" ]; then
      printf '{"server":{"running":false}}'
    else
      printf '{"server":{"running":true}}'
    fi ;;
esac
"""

# Matches nothing on the host, so a real Hive runtime here never leaks in.
NO_RUNTIME = "fleet-up-test-no-such-runtime-xyz$"
ALL_PORTS = "8480 8492 3001 4388 8765"  # every service already listening


def _fake(tmp_path, name, body):
    """A fake command in the directory that is first on the tests' PATH."""
    bindir = tmp_path / "fakebin"
    bindir.mkdir(exist_ok=True)
    cmd = bindir / name
    cmd.write_text(f"#!/usr/bin/env bash\n{body}\n")
    cmd.chmod(0o755)
    return cmd


@pytest.fixture
def env(tmp_path):
    stub_dir = tmp_path / "stub"
    stub_dir.mkdir()
    herdr = tmp_path / "herdr"
    herdr.write_text(STUB_HERDR)
    herdr.chmod(herdr.stat().st_mode | stat.S_IEXEC)
    fm_dir = tmp_path / "firstmate"
    fm_dir.mkdir()
    for tool in ("systemctl", "systemd-run"):
        _fake(tmp_path, tool, "exit 1")
    e = {
        **{k: v for k, v in os.environ.items() if not k.startswith(("TELEGRAM_", "HIVE_"))},
        "PATH": f"{tmp_path / 'fakebin'}:{os.environ['PATH']}",
        "HOME": str(tmp_path),
        "STUB_DIR": str(stub_dir),
        "HERDR_BIN": str(herdr),
        "FM_DIR": str(fm_dir),
        "FLEET_UP_FAKE_PORTS": "",
        "FLEET_UP_FAKE_FM_PROCESS": "0",
        "FM_RESTORE_WAIT": "0",  # no test waits for a restore unless it asks to
        "FM_RESUME_WAIT": "1",
        "RUNTIME_STATUS_CMD": "false",
        "GONEDARK_STATUS_CMD": "false",
        "HIVE_RUNTIME_PATTERN": NO_RUNTIME,
        "HIVE_DIR": str(tmp_path),
        "TAILSCALE_BIN": str(tmp_path / "no-such-tailscale"),
    }
    e.pop("CLAUDE_CONFIG_DIR", None)  # transcripts are looked up under the fake HOME
    return e, stub_dir


# Shaped like a BotFather token, and obviously not one.
FAKE_TOKEN = "123456789:" + "FAKE" * 9
OTHER_TOKEN = "987654321:" + "ALSOFAKE" * 4


def configure_telegram(e):
    e["TELEGRAM_BOT_TOKEN"] = FAKE_TOKEN
    e["TELEGRAM_ALLOWED_USER_IDS"] = "1"


@pytest.fixture
def fake_runtime():
    """A process whose command line ends like a running Hive runtime's."""
    marker = f"fake-hive-runtime-{os.getpid()}"
    proc = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)", "-m", marker])
    try:
        yield f" -m {marker}$", proc.pid
    finally:
        proc.kill()
        proc.wait()


def run(env, *args):
    return subprocess.run(
        ["bash", str(SCRIPT), *args], env=env, capture_output=True, text=True, timeout=60
    )


def calls(stub_dir):
    f = stub_dir / "calls"
    return f.read_text().splitlines() if f.exists() else []


def test_dry_run_prints_every_step_and_executes_nothing(env, tmp_path):
    e, stub = env
    configure_telegram(e)
    r = run(e, "--dry-run")
    assert r.returncode == 0, r.stderr
    out = r.stdout
    for port in ("8480", "8492", "3001", "4388", "8765"):
        assert f":{port} closed; would run" in out
    for pair in ("8443", "8444", "8445", "8446", "8448"):
        assert f"serve --bg --https={pair}" in out
    assert "runtime: not running; would run: systemctl --user start hive-telegram" in out
    for d in ("apps/broke-no-more", "fm-preview-proxy", "fm-preview"):
        assert f"(in {tmp_path}/{d})" in out
    assert "would run: " in out and "workspace create" in out
    assert not any(c.startswith(("workspace create", "pane run")) for c in calls(stub))
    assert "funnel" not in out


def test_open_ports_are_left_alone(env):
    e, _ = env
    e["FLEET_UP_FAKE_PORTS"] = "8480 8492 3001 4388 8765"
    r = run(e, "--dry-run", "--only", "gateway,clipdesk,bnm,lavish,preview")
    assert r.stdout.count("already listening") == 5
    assert "would run" not in r.stdout


def test_firstmate_pane_running_is_not_restarted(env):
    e, stub = env
    (stub / "created").touch()
    (stub / "running").touch()
    r = run(e, "--only", "firstmate")
    assert r.returncode == 0
    assert "already running in a herdr pane" in r.stdout
    assert not any(c.startswith("workspace create") for c in calls(stub))


def test_firstmate_process_running_is_not_restarted(env):
    e, stub = env
    e["FLEET_UP_FAKE_FM_PROCESS"] = "1"
    r = run(e, "--only", "firstmate")
    assert "not starting a second" in r.stdout
    assert not any(c.startswith("workspace create") for c in calls(stub))


def test_firstmate_starts_exactly_once_across_runs(env):
    e, stub = env
    first = run(e, "--only", "firstmate")
    assert first.returncode == 0, first.stdout + first.stderr
    second = run(e, "--only", "firstmate")
    assert second.returncode == 0
    c = calls(stub)
    assert sum(x.startswith("workspace create") for x in c) == 1
    pane_runs = [x for x in c if x.startswith("pane run")]
    assert pane_runs == ["pane run w1:p1 claude"]


def test_exited_firstmate_is_retried_in_its_pane_not_a_new_workspace(env):
    e, stub = env
    assert run(e, "--only", "firstmate").returncode == 0
    for _ in range(3):  # claude exits at once (no network) and the timer reruns
        (stub / "running").unlink()
        r = run(e, "--only", "firstmate")
        assert r.returncode == 0, r.stdout + r.stderr
        assert "reusing pane w1:p1" in r.stdout
    c = calls(stub)
    assert sum(x.startswith("workspace create") for x in c) == 1
    assert [x for x in c if x.startswith("pane run")] == ["pane run w1:p1 claude"] * 4


@pytest.mark.parametrize(
    "crew",
    [
        '{"agent":"codex","cwd":"/wt/task","pane_id":"w1:p9","workspace_id":"w1"}',
        '{"agent":"pi","cwd":"FM","pane_id":"w1:p9","workspace_id":"w1"}',
        '{"agent":null,"cwd":"/wt/task","pane_id":"w1:p9","workspace_id":"w1"}',
        # a crew opened in FM_DIR: same cwd, but it runs claude in its own worktree
        '{"agent":"claude","cwd":"FM","foreground_cwd":"/wt/task","pane_id":"w1:p9",'
        '"workspace_id":"w1"}',
    ],
)
def test_exited_firstmate_never_reuses_a_crew_pane(env, crew):
    e, stub = env
    (stub / "created").touch()
    (stub / "crew").write_text(crew.replace('"FM"', f'"{e["FM_DIR"]}"'))
    r = run(e, "--only", "firstmate")
    assert r.returncode == 0, r.stdout + r.stderr
    assert [x for x in calls(stub) if x.startswith("pane run")] == ["pane run w1:p1 claude"]


def test_firstmate_workspace_without_an_idle_fm_pane_gets_a_new_one(env):
    e, stub = env
    (stub / "created").touch()
    crew = '{"agent":"codex","cwd":"/wt/task","pane_id":"w1:p9","workspace_id":"w1"}'
    (stub / "crew").write_text(crew)
    e["STUB_FM_CWD"] = "/home/someone/elsewhere"  # an idle shell, but not at FM_DIR
    r = run(e, "--only", "firstmate")
    assert r.returncode == 0, r.stdout + r.stderr
    c = calls(stub)
    assert sum(x.startswith("workspace create") for x in c) == 1
    assert not any(x.startswith("pane run w1:p9") for x in c)


# --- herdr's session restore after a boot ---------------------------------------
# After a reboot the firstmate step starts the herdr server, and herdr then restores
# its last session, firstmate's `claude --resume` included, a couple of seconds later.
# A fresh `claude` launched in that gap makes two firstmate sessions: the fresh, empty
# one takes the session lock and the restored one, which holds the history, runs
# read-only. These tests use a fake claude, a process whose name is claude (bash under
# that name: a script's process takes its interpreter's name), so the real process check
# sees it; they stop only the processes they started, by pid.

FAKE_CLAUDE = """
echo "$$" >> "$STUB_DIR/claude-pids"
echo "claude $*" >> "$STUB_DIR/claude-launches"
# A resume of a conversation that cannot start: claude says so and exits at once.
[ "${1:-}" = --resume ] && [ -f "$STUB_DIR/resume-fails" ] && exit 1
exec "$CLAUDE_AS_BASH" -c 'while :; do sleep 1; done'
"""


@pytest.fixture
def restoring(env, tmp_path):
    """A herdr that is down, and whose server restores sessions once started."""
    e, stub = env
    e["STUB_CLAUDE"] = str(_fake(tmp_path, "claude", FAKE_CLAUDE))
    as_bash = tmp_path / "named" / "claude"
    as_bash.parent.mkdir()
    as_bash.symlink_to(shutil.which("bash"))
    e["CLAUDE_AS_BASH"] = str(as_bash)
    del e["FLEET_UP_FAKE_FM_PROCESS"]  # read the real process table
    (stub / "server-down").touch()
    try:
        yield e, stub
    finally:
        time.sleep(float(e.get("STUB_RESTORE_AFTER", 0)) + 0.5)  # let a pending restore land
        pids = stub / "claude-pids"
        for pid in pids.read_text().split() if pids.exists() else []:
            with contextlib.suppress(ProcessLookupError):
                os.kill(int(pid), signal.SIGKILL)


def sessions(stub):
    """Every claude session started in the firstmate home: a fake process or a pane run."""
    f = stub / "claude-launches"
    launched = f.read_text().splitlines() if f.exists() else []
    pane_only = [c for c in calls(stub) if c.startswith("pane run")] if not launched else []
    return launched + pane_only


@pytest.mark.parametrize("seen_as", ["process", "pane"])
def test_a_firstmate_herdr_restores_late_is_kept_and_no_second_is_started(restoring, seen_as):
    e, stub = restoring
    e["STUB_RESTORE_AFTER"] = "2"
    e["STUB_RESTORE_SEEN_AS"] = seen_as
    e["FM_RESTORE_WAIT"] = "8"
    if seen_as == "pane":
        e["FLEET_UP_FAKE_FM_PROCESS"] = "0"
    r = run(e, "--only", "firstmate")
    assert r.returncode == 0, r.stdout + r.stderr
    assert "firstmate: starting the herdr server" in r.stdout
    assert "kept the restored session" in r.stdout
    assert not any(c.startswith(("workspace create", "pane run")) for c in calls(stub))
    assert sessions(stub) == (["claude --resume"] if seen_as == "process" else [])


def test_a_restore_that_lands_just_before_the_launch_is_still_kept(restoring):
    # The window has passed, yet the restore lands while the step picks its pane: the
    # check right before `pane run` sees it.
    e, stub = restoring
    e["STUB_RESTORE_ON_CREATE"] = "1"
    r = run(e, "--only", "firstmate")
    assert r.returncode == 0, r.stdout + r.stderr
    assert "kept the restored session" in r.stdout
    assert not any(c.startswith("pane run") for c in calls(stub))
    assert sessions(stub) == ["claude --resume"]


def test_nothing_restored_starts_exactly_one_firstmate_after_the_window(restoring):
    e, stub = restoring
    e["FM_RESTORE_WAIT"] = "2"
    started = time.monotonic()
    r = run(e, "--only", "firstmate")
    assert r.returncode == 0, r.stdout + r.stderr
    assert time.monotonic() - started >= 2
    assert "nothing restored a firstmate within 2s" in r.stdout
    assert "firstmate: started in pane w1:p1" in r.stdout
    assert sessions(stub) == ["claude "]
    again = run(e, "--only", "firstmate")
    assert "not starting a second" in again.stdout or "already running" in again.stdout
    assert sessions(stub) == ["claude "]


def test_concurrent_firstmate_runs_start_exactly_one(env):
    e, stub = env
    e["STUB_CREATE_DELAY"] = "1"
    first = subprocess.Popen(
        ["bash", str(SCRIPT), "--only", "firstmate"],
        env=e,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    time.sleep(0.1)
    second = run(e, "--only", "firstmate")
    first_out, first_err = first.communicate(timeout=10)
    assert first.returncode == 0, first_out + first_err
    assert second.returncode == 0, second.stdout + second.stderr
    assert "another fleet-up run holds the lock" in second.stdout
    assert sum(c.startswith("pane run") for c in calls(stub)) == 1


def test_firstmate_reclaims_old_lock_without_pid(env):
    e, stub = env
    lock = Path(e["HOME"]) / ".local/state/hive-fleet-up/firstmate.lock"
    lock.mkdir(parents=True)
    old = time.time() - 5
    os.utime(lock, (old, old))
    r = run(e, "--only", "firstmate")
    assert r.returncode == 0, r.stdout + r.stderr
    assert "firstmate: started in pane w1:p1" in r.stdout
    assert sum(c.startswith("pane run") for c in calls(stub)) == 1


def test_firstmate_does_not_reclaim_fresh_lock_without_pid(env):
    e, stub = env
    lock = Path(e["HOME"]) / ".local/state/hive-fleet-up/firstmate.lock"
    lock.mkdir(parents=True)
    r = run(e, "--only", "firstmate")
    assert r.returncode == 0, r.stdout + r.stderr
    assert "another fleet-up run holds the lock" in r.stdout
    assert lock.is_dir()
    assert not any(c.startswith(("workspace create", "pane run")) for c in calls(stub))


def test_firstmate_reclaims_lock_owned_by_unrelated_live_process(env):
    e, stub = env
    owner = subprocess.Popen(["sleep", "30"])
    try:
        lock = Path(e["HOME"]) / ".local/state/hive-fleet-up/firstmate.lock"
        lock.mkdir(parents=True)
        (lock / "pid").write_text(f"{owner.pid}\n")
        old = time.time() - 5
        os.utime(lock, (old, old))
        r = run(e, "--only", "firstmate")
        assert r.returncode == 0, r.stdout + r.stderr
        assert "firstmate: started in pane w1:p1" in r.stdout
        assert sum(c.startswith("pane run") for c in calls(stub)) == 1
    finally:
        owner.terminate()
        owner.wait()


def test_firstmate_signal_exits_while_holding_lock(env):
    e, stub = env
    e["STUB_CREATE_DELAY"] = "2"
    first = subprocess.Popen(
        ["bash", str(SCRIPT), "--only", "firstmate"],
        env=e,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        start_new_session=True,
    )
    try:
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline and not any(
            c.startswith("workspace create") for c in calls(stub)
        ):
            time.sleep(0.05)
        assert any(c.startswith("workspace create") for c in calls(stub))
        os.killpg(first.pid, signal.SIGTERM)
        first.communicate(timeout=10)
        assert not any(c.startswith("pane run") for c in calls(stub))
    finally:
        if first.poll() is None:
            os.killpg(first.pid, signal.SIGKILL)
            first.wait()


def test_a_firstmate_already_running_starts_nothing(restoring):
    e, stub = restoring  # herdr is down too: the running session is found first
    subprocess.run(
        ["bash", "-c", '(cd "$FM_DIR" && exec setsid "$STUB_CLAUDE") >/dev/null 2>&1 </dev/null &'],
        env=e,
        check=True,
    )
    assert _wait_for(stub / "claude-pids")
    r = run(e, "--only", "firstmate")
    assert r.returncode == 0, r.stdout + r.stderr
    assert "not starting a second" in r.stdout
    assert not any(c.startswith(("server", "workspace create", "pane run")) for c in calls(stub))
    assert sessions(stub) == ["claude "]


# --- resuming the same firstmate conversation -----------------------------------
# When the step has to start a firstmate, it resumes the conversation firstmate recorded
# as the one that last held the fleet ($FM_DIR/state/.lock-session), and opens a blank
# one only when none can be resumed. The ids here are made up for the test.

SESSION_ID = "0d3c2b1a-9e8f-4a7b-8c6d-5e4f3a2b1c0d"


def _record(e, content=SESSION_ID + "\n", transcript=True):
    """Firstmate's session record, and Claude Code's transcript of that conversation."""
    fm = Path(e["FM_DIR"])
    (fm / "state").mkdir(exist_ok=True)
    (fm / "state" / ".lock-session").write_text(content)
    if transcript:
        enc = "".join(c if c.isalnum() else "-" for c in str(fm))
        project = Path(e["HOME"]) / ".claude" / "projects" / enc
        project.mkdir(parents=True, exist_ok=True)
        (project / f"{SESSION_ID}.jsonl").write_text("{}\n")


def _all_logs(e, r):
    log_dir = Path(e["HOME"]) / ".local" / "state" / "hive-fleet-up"
    logs = [p.read_text() for p in log_dir.rglob("*") if p.is_file()] if log_dir.exists() else []
    return r.stdout + r.stderr + "".join(logs)


def test_a_recorded_conversation_is_resumed_not_started_blank(restoring):
    e, stub = restoring
    _record(e)
    r = run(e, "--only", "firstmate")
    assert r.returncode == 0, r.stdout + r.stderr
    assert sessions(stub) == [f"claude --resume {SESSION_ID}"]
    assert "firstmate: resumed conversation" in r.stdout
    assert r.stdout.rstrip().endswith("firstmate: started in pane w1:p1")
    assert SESSION_ID not in _all_logs(e, r)
    # The pane runs the resume alone: nothing chained after it can open a blank one.
    assert [c for c in calls(stub) if c.startswith("pane run")] == [
        f"pane run w1:p1 claude --resume {SESSION_ID}"
    ]


def test_the_launch_commands_own_flags_are_kept_on_a_resume(restoring):
    e, stub = restoring
    e["FM_LAUNCH_CMD"] = "claude --model opus"
    _record(e)
    r = run(e, "--only", "firstmate")
    assert r.returncode == 0, r.stdout + r.stderr
    assert sessions(stub) == [f"claude --model opus --resume {SESSION_ID}"]


@pytest.mark.parametrize(
    ("content", "transcript", "why"),
    [
        (None, False, "no session record"),
        ("", True, "the session record is empty"),
        ("\n", True, "the session record is empty"),
        ("not-a-session-id\n", True, "the session record is not a session id"),
        (f"{SESSION_ID}\n{SESSION_ID}\n", True, "the session record is not a session id"),
        (f"{SESSION_ID}" + "x" * 129, True, "the session record is not a session id"),
        (SESSION_ID + "\0", True, "the session record is not a session id"),
        (f"--dangerously-skip-permissions {SESSION_ID}", True, "not a session id"),
        (f"{SESSION_ID}; touch pwned", True, "not a session id"),
        ("../../../etc/passwd", True, "not a session id"),
        (SESSION_ID.upper(), True, "not a session id"),
        (SESSION_ID, False, "no transcript of it for"),
    ],
)
def test_nothing_to_resume_starts_one_blank_firstmate(restoring, content, transcript, why):
    e, stub = restoring
    if content is not None:
        _record(e, content, transcript)
    r = run(e, "--only", "firstmate")
    assert r.returncode == 0, r.stdout + r.stderr
    assert sessions(stub) == ["claude "]
    assert "firstmate: no conversation to resume (" in r.stdout
    assert why in r.stdout
    assert "), started blank" in r.stdout
    assert SESSION_ID not in _all_logs(e, r)
    assert not (Path(e["FM_DIR"]) / "pwned").exists()


def test_a_record_that_is_a_link_is_not_followed(restoring, tmp_path):
    e, stub = restoring
    _record(e)
    real = Path(e["FM_DIR"]) / "state" / ".lock-session"
    target = tmp_path / "elsewhere"
    real.rename(target)
    real.symlink_to(target)
    r = run(e, "--only", "firstmate")
    assert r.returncode == 0, r.stdout + r.stderr
    assert sessions(stub) == ["claude "]
    assert "not a plain file" in r.stdout


def test_resuming_can_be_turned_off(restoring):
    e, stub = restoring
    e["FM_RESUME"] = "0"
    _record(e)
    r = run(e, "--only", "firstmate")
    assert sessions(stub) == ["claude "]
    assert "no conversation to resume (resuming is off), started blank" in r.stdout


def test_the_record_path_is_a_setting(restoring, tmp_path):
    e, stub = restoring
    _record(e)
    moved = tmp_path / "record"
    (Path(e["FM_DIR"]) / "state" / ".lock-session").rename(moved)
    e["FM_SESSION_FILE"] = str(moved)
    r = run(e, "--only", "firstmate")
    assert r.returncode == 0, r.stdout + r.stderr
    assert sessions(stub) == [f"claude --resume {SESSION_ID}"]


def test_a_resume_that_fails_to_start_starts_exactly_one_blank(restoring):
    e, stub = restoring
    _record(e)
    (stub / "resume-fails").touch()
    r = run(e, "--only", "firstmate")
    assert r.returncode == 0, r.stdout + r.stderr
    assert sessions(stub) == [f"claude --resume {SESSION_ID}", "claude "]
    assert "firstmate: resume failed to start, started blank" in r.stdout
    assert "resumed conversation" not in r.stdout
    assert SESSION_ID not in _all_logs(e, r)
    again = run(e, "--only", "firstmate")  # the blank one runs now: nothing more starts
    assert "not starting a second" in again.stdout or "already running" in again.stdout
    assert sessions(stub) == [f"claude --resume {SESSION_ID}", "claude "]


def test_a_resumed_session_that_ends_later_is_resumed_again_never_blank(restoring):
    e, stub = restoring
    _record(e)
    r = run(e, "--only", "firstmate")
    assert "resumed conversation" in r.stdout
    # The healthy session ends after the run (its normal end, Ctrl-C, a crash).
    for pid in (stub / "claude-pids").read_text().split():
        with contextlib.suppress(ProcessLookupError):
            os.kill(int(pid), signal.SIGKILL)
    time.sleep(0.3)
    assert sessions(stub) == [f"claude --resume {SESSION_ID}"]  # no blank opened behind it
    (stub / "running").unlink()  # the pane is an idle shell again
    again = run(e, "--only", "firstmate")
    assert again.returncode == 0, again.stdout + again.stderr
    assert "reusing pane w1:p1" in again.stdout
    assert "resumed conversation" in again.stdout
    assert sessions(stub) == [f"claude --resume {SESSION_ID}"] * 2


def test_a_running_firstmate_is_never_resumed_over(restoring):
    e, stub = restoring
    _record(e)
    subprocess.run(
        ["bash", "-c", '(cd "$FM_DIR" && exec setsid "$STUB_CLAUDE") >/dev/null 2>&1 </dev/null &'],
        env=e,
        check=True,
    )
    assert _wait_for(stub / "claude-pids")
    r = run(e, "--only", "firstmate")
    assert "not starting a second" in r.stdout
    assert sessions(stub) == ["claude "]
    assert not any(c.startswith("pane run") for c in calls(stub))


def test_a_restore_is_kept_and_nothing_is_resumed_over_it(restoring):
    e, stub = restoring
    _record(e)
    e["STUB_RESTORE_AFTER"] = "1"
    e["FM_RESTORE_WAIT"] = "5"
    r = run(e, "--only", "firstmate")
    assert "kept the restored session" in r.stdout
    assert sessions(stub) == ["claude --resume"]
    assert not any(c.startswith("pane run") for c in calls(stub))


def test_a_launch_command_that_resumes_itself_runs_as_set(restoring):
    # An older hand-made config resumes in FM_LAUNCH_CMD itself: no second resume is added.
    e, stub = restoring
    e["FM_LAUNCH_CMD"] = "claude --continue"
    _record(e)
    r = run(e, "--only", "firstmate")
    assert r.returncode == 0, r.stdout + r.stderr
    assert sessions(stub) == ["claude --continue"]
    assert (
        r.stdout.count(
            "firstmate: started via the configured launch command, which owns resume-or-blank "
            "(resume vs blank not observed by fleet-up)"
        )
        == 1
    )
    assert SESSION_ID not in _all_logs(e, r)


def test_dry_run_says_it_would_resume_without_the_id(env):
    e, stub = env
    _record(e)
    r = run(e, "--dry-run", "--only", "firstmate")
    assert "--resume <the recorded conversation>" in r.stdout
    assert SESSION_ID not in r.stdout
    assert not any(c.startswith("pane run") for c in calls(stub))


def _bin(tmp_path, *tools):
    """A PATH holding only the named tools, so nothing else on the host can be reached."""
    bindir = tmp_path / "bin"
    bindir.mkdir()
    for tool in tools:
        (bindir / tool).symlink_to(shutil.which(tool))
    return str(bindir)


# What the firstmate step and the herdr stub need; no herdr, as on a service manager's PATH.
SERVICE_TOOLS = ("bash", "cat", "date", "dirname", "jq", "mkdir", "mv", "ps", "rm", "stat", "touch")


def _bin_without_setsid(tmp_path):
    """A PATH holding only what ensure_service needs, minus setsid (as on macOS)."""
    return _bin(tmp_path, "bash", "dirname", "mkdir", "nohup", "sleep", "touch")


def _older_conf(tmp_path, *gone):
    """The shipped config as a copy made before some settings existed: without those lines."""
    conf = tmp_path / "fleet-up.conf"
    shipped = (DEPLOY / "fleet-up" / "fleet-up.conf").read_text().splitlines()
    conf.write_text("\n".join(ln for ln in shipped if not ln.startswith(gone)) + "\n")
    return conf


def _wait_for(path):
    for _ in range(50):
        if path.exists():
            return True
        time.sleep(0.1)
    return False


def test_a_config_without_an_optional_step_skips_it_and_brings_firstmate_up(env, tmp_path):
    # 22 Nov: the installed config was a copy made before the gone-dark step existed. Under
    # `set -u` the run ended at that step, every five minutes, and never reached firstmate.
    e, stub = env
    del e["GONEDARK_STATUS_CMD"]
    e["FLEET_UP_FAKE_PORTS"] = ALL_PORTS
    conf = _older_conf(tmp_path, "GONEDARK_")
    r = run(e, "--conf", str(conf))
    assert r.returncode == 0, r.stdout + r.stderr
    assert "unbound variable" not in r.stdout + r.stderr
    gonedark = [ln for ln in r.stdout.splitlines() if ln.startswith("fleet-up: gonedark")]
    assert gonedark == [f"fleet-up: gonedark: skipped; GONEDARK_STATUS_CMD is not set in {conf}"]
    assert "broke-no-more: already listening on :3001" in r.stdout
    assert "firstmate: started in pane w1:p1" in r.stdout
    assert "pane run w1:p1 claude" in calls(stub)


@pytest.mark.parametrize(
    ("step", "gone", "setting"),
    [
        ("clipdesk", "CLIP_DESK_", "CLIP_DESK_PORT"),
        ("runtime", "RUNTIME_", "RUNTIME_STATUS_CMD"),
        ("bnm", "BNM_", "BNM_PORT"),
        ("lavish", "LAVISH_START_CMD", "LAVISH_START_CMD"),
        ("preview", "PREVIEW_", "PREVIEW_PORT"),
        ("serve", "SERVE_MAP", "SERVE_MAP"),
    ],
)
def test_every_optional_step_is_skipped_when_its_setting_is_missing(
    env, tmp_path, step, gone, setting
):
    e, stub = env
    e.pop(setting, None)
    conf = _older_conf(tmp_path, gone)
    r = run(e, "--conf", str(conf), "--only", f"{step},firstmate")
    assert r.returncode == 0, r.stdout + r.stderr
    assert f"fleet-up: {step}: skipped; {setting} is not set in {conf}" in r.stdout
    assert "failed" not in r.stdout
    assert "pane run w1:p1 claude" in calls(stub)


def test_a_step_that_dies_never_stops_the_steps_after_it(env, tmp_path):
    # a step that is not optional, missing its setting: it ends alone, the run goes on
    e, stub = env
    e["FLEET_UP_FAKE_PORTS"] = "3001"
    r = run(e, "--conf", str(_older_conf(tmp_path, "GATEWAY_")), "--only", "gateway,bnm,firstmate")
    assert r.returncode == 1
    assert "GATEWAY_PORT: unbound variable" in r.stderr
    assert "fleet-up: step gateway failed; the run goes on" in r.stdout
    assert "broke-no-more: already listening on :3001" in r.stdout
    assert "firstmate: started in pane w1:p1" in r.stdout
    assert "pane run w1:p1 claude" in calls(stub)


def test_a_service_that_does_not_come_up_never_stops_firstmate(env, tmp_path):
    e, stub = env
    e["PORT_WAIT"] = "1"
    e["BNM_DIR"] = str(tmp_path)
    e["BNM_START_CMD"] = "true"  # starts, and never listens
    r = run(e, "--only", "bnm,firstmate")
    assert r.returncode == 1
    assert "broke-no-more: still not listening on :3001 after 1s" in r.stdout
    assert "fleet-up: step bnm failed; the run goes on" in r.stdout
    assert "pane run w1:p1 claude" in calls(stub)


def test_firstmate_step_finds_herdr_in_the_users_own_bin_directory(env, tmp_path):
    # 22 Nov: the desk's Wake runs this script with the desk service's PATH, which has no
    # ~/.local/bin; herdr and claude are installed only there, so the start could not work.
    e, stub = env
    local = tmp_path / ".local" / "bin"
    local.mkdir(parents=True)
    shutil.copy(tmp_path / "herdr", local / "herdr")
    e["HERDR_BIN"] = "herdr"  # as the shipped config has it
    e["PATH"] = _bin(tmp_path, *SERVICE_TOOLS)
    r = run(e, "--only", "firstmate")
    assert r.returncode == 0, r.stdout + r.stderr
    assert "firstmate: started in pane w1:p1" in r.stdout
    assert "pane run w1:p1 claude" in calls(stub)


def test_firstmate_step_says_at_once_when_herdr_is_not_installed(env, tmp_path):
    e, stub = env
    e["HERDR_BIN"] = "herdr"
    e["PATH"] = _bin(tmp_path, *SERVICE_TOOLS)
    start = time.monotonic()
    r = run(e, "--only", "firstmate")
    assert r.returncode == 1
    assert "fleet-up: firstmate: herdr not found: 'herdr' is not a command here" in r.stdout
    assert "set HERDR_BIN to its full path in" in r.stdout
    assert time.monotonic() - start < 10  # no 20 s wait for a server that cannot start
    assert calls(stub) == []


def _scope_recorder(tmp_path):
    """A systemd-run that notes how it was called, then runs the command it was given."""
    log = tmp_path / "systemd-run.calls"
    _fake(
        tmp_path,
        "systemd-run",
        f'echo "$*" >> "{log}"\nwhile [ "$1" != -- ]; do shift; done\nshift\nexec "$@"',
    )
    return log


def test_the_herdr_server_is_started_in_a_scope_of_its_own(env, tmp_path):
    # The desk's Wake runs this script inside the desk's service. A plain child would stay
    # in that service's control group and be stopped (firstmate and every crew pane with
    # it) the next time the desk restarts; a scope of its own outlives it.
    e, stub = env
    log = _scope_recorder(tmp_path)
    (stub / "server-down").touch()
    r = run(e, "--only", "firstmate")
    assert r.returncode == 0, r.stdout + r.stderr
    assert "firstmate: starting the herdr server" in r.stdout
    assert "firstmate: started in pane w1:p1" in r.stdout
    scope = "--user --scope --quiet --collect --"
    assert log.read_text().splitlines() == [f"{scope} true", f"{scope} {tmp_path / 'herdr'} server"]


def test_the_herdr_server_starts_without_a_scope_when_no_user_manager_answers(env, tmp_path):
    e, stub = env  # the fixture's systemd-run fails, as where no user manager runs
    (stub / "server-down").touch()
    r = run(e, "--only", "firstmate")
    assert r.returncode == 0, r.stdout + r.stderr
    assert "server" in calls(stub)
    assert "firstmate: started in pane w1:p1" in r.stdout


def test_a_started_service_gets_no_scope(env, tmp_path):
    e, stub = env
    log = _scope_recorder(tmp_path)
    e["PORT_WAIT"] = "1"
    e["BNM_DIR"] = str(tmp_path)
    e["BNM_START_CMD"] = f"touch {stub}/bnm-started"
    run(e, "--only", "bnm")
    assert _wait_for(stub / "bnm-started")
    assert not log.exists()


def test_a_herdr_server_that_does_not_come_up_is_said_with_where_to_look(env, tmp_path):
    e, stub = env
    (stub / "server-down").touch()
    e["HERDR_SERVER_WAIT"] = "1"
    herdr = tmp_path / "herdr"
    herdr.write_text(herdr.read_text().replace('touch "$STUB_DIR/server-started"', "exit 1"))
    r = run(e, "--only", "firstmate")
    assert r.returncode == 1
    assert "firstmate: herdr server did not come up within 1s (see " in r.stdout
    assert f"{tmp_path}/.local/state/hive-fleet-up/herdr-server.log)" in r.stdout
    assert not any(c.startswith(("workspace create", "pane run")) for c in calls(stub))


def test_service_starts_without_setsid(env, tmp_path):
    e, stub = env
    e["PATH"] = _bin_without_setsid(tmp_path)
    e["PORT_WAIT"] = "1"
    e["BNM_DIR"] = str(tmp_path)
    e["BNM_START_CMD"] = f"touch {stub}/bnm-started"
    r = run(e, "--only", "bnm")
    assert "broke-no-more: starting on :3001" in r.stdout, r.stdout + r.stderr
    assert _wait_for(stub / "bnm-started")


def test_env_overrides_config_file(env):
    e, _ = env
    e["GATEWAY_PORT"] = "9999"
    r = run(e, "--dry-run", "--only", "gateway")
    assert ":9999 closed" in r.stdout


@pytest.mark.skipif(shutil.which("shellcheck") is None, reason="shellcheck not installed")
@pytest.mark.parametrize(
    "script",
    [
        "fleet-up.sh",
        "hive-telegram.sh",
        "telegram-setup.sh",
        "hive-gonedark.sh",
        "gonedark-setup.sh",
    ],
)
def test_script_is_shellcheck_clean(script):
    r = subprocess.run(
        ["shellcheck", str(ROOT / "scripts" / script)], capture_output=True, text=True
    )
    assert r.returncode == 0, r.stdout


@pytest.mark.skipif(shutil.which("systemd-analyze") is None, reason="no systemd-analyze")
def test_systemd_units_verify():
    units = [str(p) for p in sorted((DEPLOY / "systemd").glob("*.service"))]
    r = subprocess.run(
        ["systemd-analyze", "--user", "verify", *units], capture_output=True, text=True
    )
    # The ExecStart paths live in the installed checkout, absent in CI.
    problems = [
        ln for ln in (r.stdout + r.stderr).splitlines() if ln and "is not executable" not in ln
    ]
    assert problems == []


def _unit(name):
    parser = configparser.ConfigParser(interpolation=None, strict=False)
    parser.optionxform = str
    parser.read(DEPLOY / "systemd" / name)
    return parser


def _environment(name):
    """The [Service] Environment= assignments, which systemd accumulates across lines."""
    env, section = {}, None
    for line in (DEPLOY / "systemd" / name).read_text().splitlines():
        line = line.strip()
        if line.startswith("["):
            section = line
        elif section == "[Service]" and line.startswith("Environment="):
            for pair in shlex.split(line.partition("=")[2]):
                k, _, v = pair.partition("=")
                env[k] = v
    return env


def _deps(unit):
    keys = ("Requires", "Requisite", "BindsTo", "PartOf", "Wants", "Upholds")
    return " ".join(unit["Unit"].get(k, "") for k in keys).split()


def test_gateway_unit_restarts_always():
    unit = _unit("hive-gateway.service")
    assert unit["Service"]["Restart"] == "always"
    assert unit["Install"]["WantedBy"] == "default.target"


def test_runtime_step_skipped_when_already_running(env):
    e, _ = env
    e["RUNTIME_STATUS_CMD"] = "true"
    r = run(e, "--dry-run", "--only", "runtime")
    assert "runtime: Telegram bot already running" in r.stdout


def test_runtime_step_skipped_when_unconfigured(env):
    e, _ = env
    r = run(e, "--dry-run", "--only", "runtime")
    assert r.returncode == 0
    assert "runtime: not starting; hive-telegram: skipping: TELEGRAM_BOT_TOKEN" in r.stdout
    assert "would run" not in r.stdout


def test_runtime_step_skipped_when_another_runtime_runs(env, fake_runtime):
    e, _ = env
    configure_telegram(e)
    e["HIVE_RUNTIME_PATTERN"], pid = fake_runtime
    r = run(e, "--dry-run", "--only", "runtime")
    assert r.returncode == 0
    assert f"a Hive runtime is already running (pid {pid})" in r.stdout
    assert "would run" not in r.stdout


def test_runtime_failure_never_fails_fleet_up(env):
    e, _ = env
    configure_telegram(e)
    e["RUNTIME_START_CMD"] = "false"
    r = run(e, "--only", "runtime")
    assert r.returncode == 0
    assert "start failed (ignored)" in r.stdout


def _telegram(tmp_path, *args, **extra):
    e = {k: v for k, v in os.environ.items() if not k.startswith(("TELEGRAM_", "HIVE_"))}
    base = {"HOME": str(tmp_path), "HIVE_DIR": str(tmp_path), "HIVE_RUNTIME_PATTERN": NO_RUNTIME}
    e.update({**base, **extra})
    script = ROOT / "scripts" / "hive-telegram.sh"
    return subprocess.run(["bash", str(script), *args], env=e, capture_output=True, text=True)


def test_telegram_skips_without_config(tmp_path):
    r = _telegram(tmp_path, "--check")
    assert r.returncode == 1 and "skipping" in r.stderr
    r = _telegram(tmp_path)  # run mode: skip is a clean exit, so no restart loop
    assert r.returncode == 0 and "skipping" in r.stderr


def test_telegram_needs_both_token_and_allowlist(tmp_path):
    r = _telegram(tmp_path, "--check", TELEGRAM_BOT_TOKEN="x")
    assert r.returncode == 1


def test_telegram_check_passes_from_env_file(tmp_path):
    cfg = tmp_path / ".config" / "hive"
    cfg.mkdir(parents=True)
    body = f"TELEGRAM_BOT_TOKEN={FAKE_TOKEN}\nTELEGRAM_ALLOWED_USER_IDS=1\n"
    (cfg / "telegram.env").write_text(body)
    (cfg / "telegram.env").chmod(0o600)
    assert _telegram(tmp_path, "--check").returncode == 0


@pytest.mark.parametrize(
    "dotenv",
    [
        f"TELEGRAM_BOT_TOKEN={FAKE_TOKEN}\nTELEGRAM_ALLOWED_USER_IDS=1\n",
        f"# hive\nexport TELEGRAM_BOT_TOKEN='{FAKE_TOKEN}'\nTELEGRAM_ALLOWED_USER_IDS = \"1,2\"\n"
        "HIVE_DB=postgresql://u:p@h/db?a=1&b=2\n",
    ],
)
def test_telegram_check_passes_from_hive_dotenv(tmp_path, dotenv):
    hive_dir = tmp_path / "hive"
    hive_dir.mkdir()
    (hive_dir / ".env").write_text(dotenv)
    assert _telegram(tmp_path, "--check", HIVE_DIR=str(hive_dir)).returncode == 0


def test_telegram_dotenv_without_allowlist_is_unconfigured(tmp_path):
    hive_dir = tmp_path / "hive"
    hive_dir.mkdir()
    body = f"TELEGRAM_BOT_TOKEN={FAKE_TOKEN}\n# TELEGRAM_ALLOWED_USER_IDS=1\n"
    (hive_dir / ".env").write_text(body)
    r = _telegram(tmp_path, "--check", HIVE_DIR=str(hive_dir))
    assert r.returncode == 1 and "skipping" in r.stderr


def test_telegram_wrapper_never_starts_a_second_runtime(tmp_path, fake_runtime):
    pattern, pid = fake_runtime
    creds = {"TELEGRAM_BOT_TOKEN": FAKE_TOKEN, "TELEGRAM_ALLOWED_USER_IDS": "1"}
    r = _telegram(tmp_path, "--check", **creds, HIVE_RUNTIME_PATTERN=pattern)
    assert r.returncode == 1 and f"already running (pid {pid})" in r.stderr
    # run mode: a clean exit before exec, so launchd/systemd do not restart it
    r = _telegram(tmp_path, **creds, HIVE_RUNTIME_PATTERN=pattern)
    assert r.returncode == 0 and "already running" in r.stderr


def test_runtime_unit_conflicts_with_hive_service_and_is_independent():
    unit = _unit("hive-telegram.service")
    assert unit["Service"]["Restart"] == "always"
    assert unit["Service"]["ExecCondition"].endswith("hive-telegram.sh --check")
    assert unit["Unit"]["Conflicts"].split() == ["hive.service"]
    # A rejected token or bad config (exit 78) is not retried; the config lives in the
    # wrapper's checked file, not in a unit-level EnvironmentFile.
    assert unit["Service"]["RestartPreventExitStatus"] == "78"
    assert "EnvironmentFile" not in unit["Service"]
    assert unit["Install"]["WantedBy"] == "default.target"
    assert not any(d.startswith("hive-") for d in _deps(unit))
    assert not any(d.startswith("hive-") for d in _deps(_unit("hive-gateway.service")))
    plist = plistlib.loads((DEPLOY / "macos" / "com.hive.telegram.plist").read_bytes())
    assert plist["KeepAlive"] == {"SuccessfulExit": False}
    assert "TELEGRAM_BOT_TOKEN" not in plist.get("EnvironmentVariables", {})


def _configure_gonedark(tmp_path):
    f = tmp_path / ".config" / "hive" / "gonedark.env"
    f.parent.mkdir(parents=True, exist_ok=True)
    f.write_text("HIVE_GONEDARK_URL=https://hc-ping.example/secret-check-id\n")
    f.chmod(0o600)


def test_gonedark_step_is_off_without_config(env):
    e, _ = env
    r = run(e, "--dry-run", "--only", "gonedark")
    assert r.returncode == 0
    assert "gonedark: not starting; hive-gonedark: skipping: off: no ping address" in r.stdout
    assert "would run" not in r.stdout


def test_gonedark_step_starts_the_sender_when_configured(env, tmp_path):
    e, _ = env
    _configure_gonedark(tmp_path)
    r = run(e, "--dry-run", "--only", "gonedark")
    assert "gonedark: not running; would run: systemctl --user start hive-gonedark.service" in (
        r.stdout
    )
    assert "secret-check-id" not in r.stdout + r.stderr
    e["GONEDARK_STATUS_CMD"] = "true"
    assert "gonedark: already running" in run(e, "--dry-run", "--only", "gonedark").stdout


def test_gonedark_failure_never_fails_fleet_up(env, tmp_path):
    e, _ = env
    _configure_gonedark(tmp_path)
    e["GONEDARK_START_CMD"] = "false"
    r = run(e, "--only", "gonedark")
    assert r.returncode == 0
    assert "gonedark: start failed (ignored)" in r.stdout


def test_gonedark_unit_is_optional_outbound_and_independent():
    unit = _unit("hive-gonedark.service")
    assert unit["Service"]["Restart"] == "always"
    assert unit["Service"]["ExecCondition"].endswith("hive-gonedark.sh --check")
    assert unit["Service"]["RestartPreventExitStatus"] == "78"
    assert "EnvironmentFile" not in unit["Service"]
    assert unit["Install"]["WantedBy"] == "default.target"
    assert not any(d.startswith("hive-") for d in _deps(unit))
    plist = plistlib.loads((DEPLOY / "macos" / "com.hive.gonedark.plist").read_bytes())
    assert plist["KeepAlive"] == {"SuccessfulExit": False}
    assert plist["ProgramArguments"][-1].endswith("scripts/hive-gonedark.sh")
    assert "HIVE_GONEDARK_URL" not in plist.get("EnvironmentVariables", {})


def test_dry_run_clip_desk_step_and_serve_pair(env):
    e, _ = env
    r = run(e, "--dry-run", "--only", "clipdesk,serve")
    assert "clipdesk: :8492 closed; would run: systemctl --user start clip-desk.service" in r.stdout
    assert "serve --bg --https=8448 http://127.0.0.1:8492" in r.stdout
    assert "8490" not in r.stdout


def test_clip_desk_units_use_8492_and_restart_always():
    unit = _unit("clip-desk.service")
    assert unit["Service"]["Restart"] == "always"
    assert _environment("clip-desk.service")["CLIP_DESK_PORT"] == "8492"
    plist = plistlib.loads((DEPLOY / "macos" / "com.hive.clip-desk.plist").read_bytes())
    assert plist["EnvironmentVariables"]["CLIP_DESK_PORT"] == "8492"
    assert plist["KeepAlive"] is True


@pytest.mark.parametrize(
    "name", ["com.hive.gateway.plist", "com.hive.clip-desk.plist", "com.hive.fleet-up.plist"]
)
def test_plists_are_valid(name):
    data = plistlib.loads((DEPLOY / "macos" / name).read_bytes())
    assert data["RunAtLoad"] is True
    if name != "com.hive.fleet-up.plist":
        assert data["KeepAlive"] is True
    else:
        assert data["AbandonProcessGroup"] is True
