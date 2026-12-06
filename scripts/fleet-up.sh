#!/usr/bin/env bash
# fleet-up: bring the captain's fleet up after a boot. Idempotent; safe to run
# repeatedly (the systemd timer / launchd interval does). See docs/fleet-up.md.
#
#   fleet-up.sh [--dry-run] [--conf FILE] [--only STEP[,STEP...]]
#
# Steps: gateway clipdesk runtime gonedark bnm lavish preview serve firstmate
# Bash 3.2 compatible (macOS).
set -u

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DRY_RUN=0
ONLY=""
CONF="${FLEET_UP_CONF:-}"

while [ $# -gt 0 ]; do
  case "$1" in
    --dry-run) DRY_RUN=1 ;;
    --conf) shift; CONF="${1:?--conf needs a file}" ;;
    --only) shift; ONLY="${1:?--only needs a list}" ;;
    -h|--help) sed -n '2,8p' "$0"; exit 0 ;;
    *) echo "fleet-up: unknown argument: $1" >&2; exit 2 ;;
  esac
  shift
done

# Environment wins over the config file: remember what was set, source, restore.
VARS="GATEWAY_PORT GATEWAY_START_CMD CLIP_DESK_PORT CLIP_DESK_START_CMD BNM_PORT BNM_DIR BNM_START_CMD LAVISH_PORT LAVISH_DIR LAVISH_START_CMD PREVIEW_PORT PREVIEW_DIR PREVIEW_START_CMD RUNTIME_START_CMD RUNTIME_STATUS_CMD GONEDARK_START_CMD GONEDARK_STATUS_CMD TAILSCALE_BIN SERVE_MAP FM_DIR FM_LAUNCH_CMD FM_RESUME FM_SESSION_FILE FM_RESUME_WAIT FM_WORKSPACE_LABEL HERDR_BIN HERDR_SERVER_WAIT FM_RESTORE_WAIT LOG_DIR PORT_WAIT"
SAVED=""
for v in $VARS; do
  if [ -n "${!v+x}" ]; then
    SAVED="$SAVED$v=$(printf '%q' "${!v}");"
  fi
done
if [ -z "$CONF" ]; then
  if [ -f "$HOME/.config/hive/fleet-up.conf" ]; then
    CONF="$HOME/.config/hive/fleet-up.conf"
  else
    CONF="$HERE/../deploy/fleet-up/fleet-up.conf"
  fi
fi
[ -f "$CONF" ] || { echo "fleet-up: config not found: $CONF" >&2; exit 2; }
# shellcheck disable=SC1090
. "$CONF"
eval "$SAVED"
# Derived after the config, so a config that moves FM_DIR moves the record with it.
FM_SESSION_FILE="${FM_SESSION_FILE:-${FM_DIR:-}/state/.lock-session}"

# Tools installed for the user (herdr, claude, node) live in ~/.local/bin. A service
# manager's PATH does not list it, and the desk's Wake runs this script with the desk
# service's environment, so every caller gets it here. Started services inherit it.
case ":$PATH:" in
  *":$HOME/.local/bin:"*) ;;
  *) PATH="$HOME/.local/bin:$PATH" ;;
esac
export PATH

want() {
  [ -z "$ONLY" ] && return 0
  case ",$ONLY," in *",$1,"*) return 0 ;; esac
  return 1
}

log() { printf 'fleet-up: %s\n' "$*"; }

# port_open <port>: true when something accepts TCP on loopback.
port_open() {
  if [ -n "${FLEET_UP_FAKE_PORTS+x}" ]; then
    case " $FLEET_UP_FAKE_PORTS " in *" $1 "*) return 0 ;; esac
    return 1
  fi
  (exec 3<>"/dev/tcp/127.0.0.1/$1") 2>/dev/null
}

# scope_ok: a systemd user manager answers, so a command can get a scope of its own.
scope_ok() {
  command -v systemd-run >/dev/null 2>&1 \
    && systemd-run --user --scope --quiet --collect -- true >/dev/null 2>&1
}

# detach <cmd...>: run in the background, surviving this script's exit.
# setsid where it exists (Linux); macOS has none, and launchd's
# AbandonProcessGroup keeps the child alive there.
detach() {
  if command -v setsid >/dev/null 2>&1; then
    nohup setsid "$@" &
  else
    nohup "$@" &
  fi
}

# detach_scoped <cmd...>: detach, surviving the stop of the service that ran this script
# too. Under systemd the command gets a transient scope of its own: a plain child stays in
# its caller's control group, and the desk's service would take a herdr server it had
# started (firstmate and every crew pane with it) down on its next restart. Without a
# systemd user manager it is a plain detach.
detach_scoped() {
  if scope_ok; then
    detach systemd-run --user --scope --quiet --collect -- "$@"
  else
    detach "$@"
  fi
}

wait_port() {
  [ "$DRY_RUN" = 1 ] && return 0
  local n=0
  while [ "$n" -lt "$PORT_WAIT" ]; do
    port_open "$1" && return 0
    sleep 1
    n=$((n + 1))
  done
  return 1
}

# ensure_service <name> <port> <dir> <start-cmd>
ensure_service() {
  local name="$1" port="$2" dir="$3" cmd="$4"
  if port_open "$port"; then
    log "$name: already listening on :$port"
    return 0
  fi
  if [ "$DRY_RUN" = 1 ]; then
    log "$name: :$port closed; would run (in ${dir:-.}): $cmd"
    return 0
  fi
  mkdir -p "$LOG_DIR"
  log "$name: starting on :$port"
  (
    [ -z "$dir" ] || cd "$dir" || exit 1
    detach bash -c "$cmd" >>"$LOG_DIR/$name.log" 2>&1 </dev/null
  ) || { log "$name: start failed"; return 1; }
  if wait_port "$port"; then
    log "$name: up on :$port"
  else
    log "$name: still not listening on :$port after ${PORT_WAIT}s (see $LOG_DIR/$name.log)"
    return 1
  fi
}

step_gateway() {
  if port_open "$GATEWAY_PORT"; then
    log "gateway: already listening on :$GATEWAY_PORT"
    return 0
  fi
  if [ "$DRY_RUN" = 1 ]; then
    log "gateway: :$GATEWAY_PORT closed; would run: $GATEWAY_START_CMD"
    return 0
  fi
  log "gateway: starting via service manager"
  bash -c "$GATEWAY_START_CMD" && wait_port "$GATEWAY_PORT" && log "gateway: up on :$GATEWAY_PORT"
}

# The clip desk (its own repo, ~/apps/clip-desk), owned by clip-desk.service the
# way the gateway is. Port 8490 is stuck in Windows' WSL relay: never use it.
step_clipdesk() {
  if port_open "$CLIP_DESK_PORT"; then
    log "clipdesk: already listening on :$CLIP_DESK_PORT"
    return 0
  fi
  if [ "$DRY_RUN" = 1 ]; then
    log "clipdesk: :$CLIP_DESK_PORT closed; would run: $CLIP_DESK_START_CMD"
    return 0
  fi
  log "clipdesk: starting via service manager"
  bash -c "$CLIP_DESK_START_CMD" && wait_port "$CLIP_DESK_PORT" && log "clipdesk: up on :$CLIP_DESK_PORT"
}

# The Telegram bot (python -m hive.telegram), via hive-telegram.sh and its service.
# Independent of the gateway: a failure here is logged and never blocks a step.
# Not started when unconfigured, malformed, rejected by Telegram, or when another
# Hive runtime already polls the token; that is one quiet line per run, no retry loop.
step_runtime() {
  local reason
  if bash -c "$RUNTIME_STATUS_CMD" >/dev/null 2>&1; then
    log "runtime: Telegram bot already running"
    return 0
  fi
  if ! reason="$("$HERE/hive-telegram.sh" --check 2>&1)"; then
    log "runtime: not starting; $reason"
    return 0
  fi
  if [ "$DRY_RUN" = 1 ]; then
    log "runtime: not running; would run: $RUNTIME_START_CMD"
    return 0
  fi
  log "runtime: starting the Telegram bot via the service manager"
  bash -c "$RUNTIME_START_CMD" || log "runtime: start failed (ignored)"
  return 0
}

# The gone-dark alarm (python -m hive.gonedark), via hive-gonedark.sh and its
# service. Off unless a ping address is configured. Like the bot: a failure here is
# logged and never blocks a step; not starting is one quiet line per run.
step_gonedark() {
  local reason
  if bash -c "$GONEDARK_STATUS_CMD" >/dev/null 2>&1; then
    log "gonedark: already running"
    return 0
  fi
  if ! reason="$("$HERE/hive-gonedark.sh" --check 2>&1)"; then
    log "gonedark: not starting; $reason"
    return 0
  fi
  if [ "$DRY_RUN" = 1 ]; then
    log "gonedark: not running; would run: $GONEDARK_START_CMD"
    return 0
  fi
  log "gonedark: starting the sender via the service manager"
  bash -c "$GONEDARK_START_CMD" || log "gonedark: start failed (ignored)"
  return 0
}

step_serve() {
  # Tailnet-only. `serve` is idempotent; `funnel` is never used.
  local pair https local_port
  for pair in $SERVE_MAP; do
    https="${pair%%=*}"
    local_port="${pair##*=}"
    if [ "$DRY_RUN" = 1 ]; then
      log "serve: would run: $TAILSCALE_BIN serve --bg --https=$https http://127.0.0.1:$local_port"
    else
      "$TAILSCALE_BIN" serve --bg --https="$https" "http://127.0.0.1:$local_port" \
        || log "serve: failed for :$https"
    fi
  done
}

# --- firstmate ---------------------------------------------------------------

# fm_pane_running: a herdr pane already runs claude in $FM_DIR. Only a pane whose
# cwd and foreground_cwd (if reported) are both $FM_DIR counts; a crew opened there
# runs in its worktree and is ignored.
fm_pane_running() {
  local out
  out="$("$HERDR_BIN" pane list 2>/dev/null)" || return 1
  printf '%s' "$out" | jq -e --arg d "$FM_DIR" \
    '[.result.panes[]? | select(.cwd == $d and (.foreground_cwd // $d) == $d and .agent == "claude")] | length > 0' \
    >/dev/null 2>&1
}

# fm_process_running: a claude process has $FM_DIR as its working directory.
fm_process_running() {
  if [ -n "${FLEET_UP_FAKE_FM_PROCESS+x}" ]; then
    [ "$FLEET_UP_FAKE_FM_PROCESS" = 1 ]
    return
  fi
  local pid cwd
  for pid in $(pgrep -x claude 2>/dev/null); do
    if [ -d "/proc/$pid" ]; then
      cwd="$(readlink "/proc/$pid/cwd" 2>/dev/null)"
    else
      cwd="$(lsof -a -p "$pid" -d cwd -Fn 2>/dev/null | sed -n 's/^n//p')"
    fi
    [ "$cwd" = "$FM_DIR" ] && return 0
  done
  return 1
}

# fm_idle_pane: an idle shell pane (no agent) at $FM_DIR in an earlier
# $FM_WORKSPACE_LABEL workspace, left when claude exited (e.g. no network at
# boot), so a rerun retries it in place. Crew panes (an agent, or another cwd)
# are never chosen.
fm_idle_pane() {
  local ids
  ids="$("$HERDR_BIN" workspace list 2>/dev/null | jq -c --arg l "$FM_WORKSPACE_LABEL" \
    '[.result.workspaces[]? | select(.label == $l) | .workspace_id]' 2>/dev/null)" || return 0
  "$HERDR_BIN" pane list 2>/dev/null | jq -r --argjson ids "${ids:-[]}" --arg d "$FM_DIR" \
    '[.result.panes[]? | select((.workspace_id as $w | $ids | index($w))
      and .agent == null and .cwd == $d and (.foreground_cwd // $d) == $d) | .pane_id][0] // empty' \
    2>/dev/null
}

# fm_running: a firstmate already runs in $FM_DIR, as a herdr agent pane or a claude process.
fm_running() {
  fm_pane_running || fm_process_running
}

# fm_restored: herdr's own session restore brought a firstmate back within
# $FM_RESTORE_WAIT seconds (default 15) of the server starting. Checked once more when
# the window ends, so a restore that lands in its last moment is still seen.
fm_restored() {
  local n=0 wait="${FM_RESTORE_WAIT:-15}"
  while [ "$n" -lt "$wait" ]; do
    fm_running && return 0
    sleep 1
    n=$((n + 1))
  done
  fm_running
}

# fm_resume_id: find the firstmate conversation to resume and set FM_RESUME_ID to it
# (never logged). It is the session id firstmate recorded as the one that last held the
# fleet ($FM_SESSION_FILE), used only when it is a plain file holding one Claude Code
# session id (a UUID, so it can carry no shell syntax, option or path) and Claude Code
# keeps that conversation's transcript for $FM_DIR. Otherwise it fails and sets
# FM_RESUME_WHY to why there is nothing to resume.
FM_RESUME_ID=""
FM_RESUME_WHY=""
fm_resume_id() {
  local f="$FM_SESSION_FILE" id projects enc real
  FM_RESUME_ID=""
  if [ "${FM_RESUME:-1}" = 0 ]; then
    FM_RESUME_WHY="resuming is off"
    return 1
  fi
  if [ -L "$f" ] || { [ -e "$f" ] && [ ! -f "$f" ]; }; then
    FM_RESUME_WHY="the session record is not a plain file"
    return 1
  fi
  if [ ! -e "$f" ]; then
    FM_RESUME_WHY="no session record"
    return 1
  fi
  local bytes without_nul
  bytes="$(wc -c < "$f" 2>/dev/null | tr -d '[:space:]')" || bytes=""
  case "$bytes" in '' | *[!0-9]*) bytes=0 ;; esac
  without_nul="$(tr -d '\000' < "$f" 2>/dev/null | wc -c | tr -d '[:space:]')" || without_nul=""
  if [ "$bytes" -gt 37 ] || [ "$without_nul" != "$bytes" ]; then
    FM_RESUME_WHY="the session record is not a session id"
    return 1
  fi
  id="$(cat "$f" 2>/dev/null)" || id=""
  if [ -z "$id" ]; then
    FM_RESUME_WHY="the session record is empty"
    return 1
  fi
  # One line: exactly a lowercase UUID; $(...) already dropped one trailing newline.
  if [ "$(printf '%s' "$id" | wc -l | tr -d ' ')" != 0 ] \
    || ! printf '%s' "$id" | grep -qE '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'; then
    FM_RESUME_WHY="the session record is not a session id"
    return 1
  fi
  # Claude Code keeps a folder's transcripts under its path with every other character
  # turned into '-'; the real path too, for an FM_DIR reached through a link.
  projects="${CLAUDE_CONFIG_DIR:-$HOME/.claude}/projects"
  real="$(cd "$FM_DIR" 2>/dev/null && pwd -P)" || real="$FM_DIR"
  for enc in "$FM_DIR" "$real"; do
    enc="$(printf '%s' "$enc" | sed 's/[^A-Za-z0-9]/-/g')"
    if [ -f "$projects/$enc/$id.jsonl" ]; then
      FM_RESUME_ID="$id"
      return 0
    fi
  done
  FM_RESUME_WHY="no transcript of it for $FM_DIR"
  return 1
}

# fm_launch_resumes: FM_LAUNCH_CMD already resumes on its own (an older hand-made config):
# it runs as set, and the step adds no resume of its own.
fm_launch_resumes() {
  case " $FM_LAUNCH_CMD " in *" --resume"*|*" -r "*|*" --continue"*|*" -c "*) return 0 ;; esac
  return 1
}

# fm_survives <seconds>: the started claude still runs in $FM_DIR once the window ends.
# Read from the process table, not herdr's pane report, which can stay "claude" for a
# moment after claude exits.
fm_survives() {
  local n=0 wait="$1"
  case "$wait" in '' | *[!0-9]*) wait=10 ;; esac
  while [ "$n" -lt "$wait" ]; do
    sleep 1
    n=$((n + 1))
  done
  fm_process_running
}

herdr_server_up() {
  "$HERDR_BIN" status --json 2>/dev/null | jq -e '.server.running == true' >/dev/null 2>&1
}

step_firstmate_locked() {
  if fm_pane_running; then
    log "firstmate: already running in a herdr pane at $FM_DIR; nothing to do"
    return 0
  fi
  if fm_process_running; then
    log "firstmate: a claude process already runs in $FM_DIR; not starting a second"
    return 0
  fi
  if [ "$DRY_RUN" = 1 ]; then
    log "firstmate: not running; would ensure the herdr server is up (after starting it,"
    log "  wait up to ${FM_RESTORE_WAIT:-15}s for herdr to restore a firstmate and keep that one), then:"
    log "  reuse an idle pane in the $FM_WORKSPACE_LABEL workspace, or"
    log "  $HERDR_BIN workspace create --label $FM_WORKSPACE_LABEL --cwd $FM_DIR --no-focus"
    if ! fm_launch_resumes && fm_resume_id; then
      log "  $HERDR_BIN pane run <pane> $FM_LAUNCH_CMD --resume <the recorded conversation>"
      log "  (and $FM_LAUNCH_CMD, blank, only if that resume is gone within ${FM_RESUME_WAIT:-10}s)"
    else
      log "  $HERDR_BIN pane run <pane> $FM_LAUNCH_CMD"
    fi
    return 0
  fi
  # Say which tool is missing instead of waiting for a server that cannot start.
  command -v "$HERDR_BIN" >/dev/null 2>&1 || {
    log "firstmate: herdr not found: '$HERDR_BIN' is not a command here; set HERDR_BIN to its full path in $CONF"
    return 1
  }
  command -v jq >/dev/null 2>&1 || { log "firstmate: jq not found; install jq"; return 1; }
  if ! herdr_server_up; then
    log "firstmate: starting the herdr server"
    mkdir -p "$LOG_DIR"
    detach_scoped "$HERDR_BIN" server >>"$LOG_DIR/herdr-server.log" 2>&1 </dev/null
    local n=0
    while [ "$n" -lt "$HERDR_SERVER_WAIT" ] && ! herdr_server_up; do
      sleep 1
      n=$((n + 1))
    done
    herdr_server_up || {
      log "firstmate: herdr server did not come up within ${HERDR_SERVER_WAIT}s (see $LOG_DIR/herdr-server.log)"
      return 1
    }
    # A server just started restores its last session, firstmate's `claude --resume`
    # with it, a few seconds later. A fresh claude started before that lands makes a
    # second firstmate, which takes the session lock from the restored one.
    if fm_restored; then
      log "firstmate: herdr restored the firstmate session in $FM_DIR; kept the restored session, not starting another"
      return 0
    fi
    log "firstmate: nothing restored a firstmate within ${FM_RESTORE_WAIT:-15}s; starting one"
  fi
  local ws pane
  pane="$(fm_idle_pane)"
  if [ -n "$pane" ]; then
    log "firstmate: reusing pane $pane in the $FM_WORKSPACE_LABEL workspace"
  else
    ws="$("$HERDR_BIN" workspace create --label "$FM_WORKSPACE_LABEL" --cwd "$FM_DIR" --no-focus)" \
      || { log "firstmate: workspace create failed"; return 1; }
    pane="$(printf '%s' "$ws" | jq -r '[.. | objects | .pane_id? // empty][0] // empty')"
    [ -n "$pane" ] || { log "firstmate: could not find the new pane id"; return 1; }
  fi
  # Once more right before the launch: never a second firstmate, however late one lands.
  if fm_running; then
    log "firstmate: a firstmate session appeared in $FM_DIR; kept the restored session, not starting another"
    return 0
  fi
  fm_launch "$pane" || return 1
  log "firstmate: started in pane $pane"
}

# fm_launch <pane>: start firstmate in the pane, resuming the recorded conversation when
# there is one. A blank session starts only when nothing can be resumed, or when the
# resume is gone again within $FM_RESUME_WAIT seconds (default 10): it did not start.
# The pane runs one command with no fallback chained after it, so a resumed session that
# ends later (its normal end, Ctrl-C, a crash) never opens a blank one behind it; the next
# run resumes it again. Says which it did in one line, never with the session id.
fm_launch() {
  local pane="$1"
  if fm_launch_resumes; then
    fm_pane_run "$pane" "$FM_LAUNCH_CMD" || return 1
    log "firstmate: started via the configured launch command, which owns resume-or-blank (resume vs blank not observed by fleet-up)"
    return
  fi
  if ! fm_resume_id; then
    fm_pane_run "$pane" "$FM_LAUNCH_CMD" || return 1
    log "firstmate: no conversation to resume ($FM_RESUME_WHY), started blank"
    return 0
  fi
  fm_pane_run "$pane" "$FM_LAUNCH_CMD --resume $FM_RESUME_ID" "$FM_LAUNCH_CMD --resume <recorded>" || return 1
  if fm_survives "${FM_RESUME_WAIT:-10}"; then
    log "firstmate: resumed conversation"
    return 0
  fi
  fm_pane_run "$pane" "$FM_LAUNCH_CMD" || return 1
  log "firstmate: resume failed to start, started blank"
}

# fm_pane_run <pane> <cmd> [<cmd as said>]: type the command into the pane's shell.
fm_pane_run() {
  "$HERDR_BIN" pane run "$1" "$2" \
    || { log "firstmate: could not run '${3:-$2}' in pane $1"; return 1; }
}

step_firstmate() {
  if [ "$DRY_RUN" = 1 ]; then
    step_firstmate_locked
    return
  fi
  local lock_dir="${LOG_DIR:-$HOME/.local/state/hive-fleet-up}"
  mkdir -p "$lock_dir"
  local lock="$lock_dir/firstmate.lock" owner stale="$lock_dir/firstmate.lock.stale.$$"
  if ! mkdir "$lock" 2>/dev/null; then
    owner="$(cat "$lock/pid" 2>/dev/null || true)"
    local live_owner=0 lock_mtime now owner_cmd
    case "$owner" in
      ''|*[!0-9]*) ;;
      *)
        if kill -0 "$owner" 2>/dev/null; then
          owner_cmd="$(ps -p "$owner" -o command= 2>/dev/null || true)"
          case "$owner_cmd" in *fleet-up.sh*) live_owner=1 ;; esac
        fi
        ;;
    esac
    if [ "$live_owner" = 1 ]; then
      log "firstmate: another fleet-up run holds the lock; skipping"
      return 0
    fi
    now="$(date +%s)"
    lock_mtime="$(stat -c %Y "$lock" 2>/dev/null || true)"
    case "$lock_mtime" in
      *[!0-9]*|'') lock_mtime="$(stat -f %m "$lock" 2>/dev/null || true)" ;;
    esac
    case "$lock_mtime" in *[!0-9]*|'') lock_mtime="$now" ;; esac
    if [ "$((now - lock_mtime))" -lt 3 ]; then
      log "firstmate: another fleet-up run holds the lock; skipping"
      return 0
    fi
    mv "$lock" "$stale" 2>/dev/null || {
      log "firstmate: another fleet-up run holds the lock; skipping"
      return 0
    }
    rm -rf "$stale"
    mkdir "$lock" 2>/dev/null || {
      log "firstmate: another fleet-up run holds the lock; skipping"
      return 0
    }
  fi
  printf '%s\n' "$$" >"$lock/pid"
  FM_LOCK_PATH="$lock"
  trap 'rm -rf "$FM_LOCK_PATH"' EXIT
  trap 'exit 1' HUP INT TERM
  step_firstmate_locked
}

# step_settings <step>: the settings an optional step cannot run without. The gateway and
# firstmate steps are not optional and list none.
step_settings() {
  case "$1" in
    clipdesk) echo "CLIP_DESK_PORT CLIP_DESK_START_CMD" ;;
    runtime) echo "RUNTIME_STATUS_CMD RUNTIME_START_CMD" ;;
    gonedark) echo "GONEDARK_STATUS_CMD GONEDARK_START_CMD" ;;
    bnm) echo "BNM_PORT BNM_START_CMD" ;;
    lavish) echo "LAVISH_PORT LAVISH_START_CMD" ;;
    preview) echo "PREVIEW_PORT PREVIEW_START_CMD" ;;
    serve) echo "TAILSCALE_BIN SERVE_MAP" ;;
  esac
}

# run_step <step>: an optional step with a setting left out is not set up on this host: it
# is skipped with one line and is no failure. Each step runs in a subshell of its own, so
# nothing that goes wrong inside one (a command that fails, a setting left unset under
# `set -u`) can end the run before the steps after it: the firstmate step is always
# reached. A step that fails says so in one more line and makes the run exit 1.
run_step() {
  want "$1" || return 0
  local v
  for v in $(step_settings "$1"); do
    if [ -z "${!v:-}" ]; then
      log "$1: skipped; $v is not set in $CONF"
      return 0
    fi
  done
  (
    case "$1" in
      gateway) step_gateway ;;
      clipdesk) step_clipdesk ;;
      runtime) step_runtime ;;
      gonedark) step_gonedark ;;
      bnm) ensure_service broke-no-more "$BNM_PORT" "${BNM_DIR:-}" "$BNM_START_CMD" ;;
      lavish) ensure_service lavish "$LAVISH_PORT" "${LAVISH_DIR:-}" "$LAVISH_START_CMD" ;;
      preview) ensure_service preview "$PREVIEW_PORT" "${PREVIEW_DIR:-}" "$PREVIEW_START_CMD" ;;
      serve) step_serve ;;
      firstmate) step_firstmate ;;
    esac
  ) && return 0
  log "step $1 failed; the run goes on"
  rc=1
}

rc=0
log "config: $CONF$([ "$DRY_RUN" = 1 ] && echo ' (dry run)')"
for step in gateway clipdesk runtime gonedark bnm lavish preview serve firstmate; do
  run_step "$step"
done
exit "$rc"
