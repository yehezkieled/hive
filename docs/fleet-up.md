# Fleet up: boot auto-start and prevention

After an unattended restart nothing came back for 9 hours. This is the fix:
the OS service manager brings up the Hive desk and keeps it up, and one
idempotent script brings up everything else and, if it is not running,
firstmate.

Files (all shipped in this repo, none installed by it):

| File | Purpose |
| --- | --- |
| `scripts/fleet-up.sh` | The idempotent "fleet up" script. `--dry-run` prints and changes nothing. |
| `deploy/fleet-up/fleet-up.conf` | Paths and ports (the captain's current values). A copy at `~/.config/hive/fleet-up.conf` replaces it whole; the environment wins over either (see "Settings" below). |
| `deploy/systemd/hive-gateway.service` | Gateway, `Restart=always`. |
| `deploy/systemd/clip-desk.service` | Clip desk (`~/apps/clip-desk`, loopback :8492, tailnet https 8448), `Restart=always`. Never port 8490: it is stuck in Windows' WSL relay. |
| `deploy/systemd/hive-fleet-up.{service,timer}` | Runs fleet-up at boot and every 5 minutes. |
| `deploy/windows/Register-HiveWsl.ps1` | Task Scheduler task that starts and holds WSL, restarting it 10 s after it ends. |
| `deploy/windows/Install-HiveAnywhere.ps1` | One-sitting Windows setup (Tailscale unattended, auto sign-in then lock, keep-alive, `.wslconfig`, admin helper). See [`anywhere-sitting.md`](anywhere-sitting.md). |
| `deploy/systemd/hive-telegram.service` | The Telegram bot (`python -m hive.telegram`, [telegram.md](telegram.md)), `Restart=always`, only if configured; `Conflicts=hive.service`. |
| `scripts/hive-telegram.sh` | Wrapper: reads the private config, skips cleanly when it is missing, malformed, loose, rejected by Telegram, or another Hive runtime runs. |
| `scripts/telegram-setup.sh` | Writes, rotates or removes the bot's token and allowlist (hidden prompt, mode 0600). |
| `deploy/macos/com.hive.telegram.plist` | LaunchAgent for the Telegram bot, `KeepAlive` on crash only. |
| `deploy/systemd/hive-gonedark.service` | The gone-dark alarm (`python -m hive.gonedark`, [gone-dark.md](gone-dark.md)): one outbound ping per interval while the PC is healthy, `Restart=always`, only if configured. |
| `scripts/hive-gonedark.sh` | Wrapper: reads the private config, skips cleanly when it is missing, malformed or loose. |
| `scripts/gonedark-setup.sh` | Writes, changes or removes the ping address (hidden prompt, https only, mode 0600). |
| `deploy/macos/com.hive.gonedark.plist` | LaunchAgent for the gone-dark alarm, `KeepAlive` on crash only. |
| `deploy/macos/com.hive.gateway.plist` | LaunchAgent, `RunAtLoad` + `KeepAlive`. |
| `deploy/macos/com.hive.clip-desk.plist` | LaunchAgent for the clip desk, `RunAtLoad` + `KeepAlive`. |
| `deploy/macos/com.hive.fleet-up.plist` | LaunchAgent, `RunAtLoad` + every 5 minutes, `AbandonProcessGroup` so started services outlive it. |

## What fleet-up does

In order: Hive gateway (:8480, via the service manager), the clip desk (:8492,
via `clip-desk.service`), the Telegram bot (via its service), the gone-dark alarm (via its
service, only when configured), broke-no-more (:3001), the Lavish bridge
(`node lavish-proxy.js`, :4388), the preview server (:8765), then
`tailscale serve --bg --https=8443..8446,8448` to the local ports (tailnet only,
never `funnel`), then firstmate. Step names for `--only`: `gateway clipdesk runtime gonedark bnm
lavish preview serve firstmate`.

Each service step probes its port and only starts what is closed. The
firstmate step exits without doing anything when either a herdr pane in
`FM_DIR` runs the `claude` agent (a crew pane opened there but running in its
worktree does not count) or a `claude` process has `FM_DIR` as its
working directory. All `fleet-up` firstmate steps serialize their checks and
launch through a lock in `LOG_DIR` (or `~/.local/state/hive-fleet-up` when that
setting is absent); a concurrent caller that cannot acquire it
logs and exits successfully without launching. A stale lock is reclaimed after a
three-second creation grace period, and a recorded PID counts as an owner only
while it still identifies a `fleet-up.sh` process. Otherwise the step makes sure
the herdr server is up and runs `claude` in an idle shell pane (no agent,
cwd `FM_DIR`) of an earlier `firstmate` workspace, left when `claude` exited
(for example no network at boot), so each rerun retries in place. Crew panes
(any agent, or another cwd) are never reused; with no idle pane it creates a
new workspace at `FM_DIR`. It runs `FM_LAUNCH_CMD` (default `claude`, the launch
command in firstmate's README, "Install and launch"), resuming firstmate's last
conversation when there is one (below).

**The same firstmate, not a blank one.** When the step has to start a firstmate,
it resumes the conversation that last held the fleet: firstmate records its
session id in `FM_DIR/state/.lock-session` (`FM_SESSION_FILE` moves it), and the
pane runs `FM_LAUNCH_CMD --resume <that id>`. The record is used only when it is a
plain file (not a link) holding exactly one Claude Code session id (one line, a
lowercase UUID, so it can carry no shell syntax, option or path) and Claude Code
keeps that conversation's transcript for `FM_DIR`
(`~/.claude/projects/<FM_DIR with every other character as ->/<id>.jsonl`, or under
`CLAUDE_CONFIG_DIR`). Otherwise it starts a blank one. The step then waits
`FM_RESUME_WAIT` seconds (default 10) and reads the process table: a resume that
could not start (claude refused the conversation and exited at once) is followed by
exactly one blank `FM_LAUNCH_CMD` in the same pane. The pane never runs a fallback
chained after the resume (`claude --resume ... || claude`): a resumed session that
ends later (its normal end, Ctrl-C, a crash) would open a blank one behind it. A
session that ends after the step instead leaves an idle pane, and the next run (the
5-minute timer, or Wake) resumes it again. One line says which happened, never with
the session id:

- `fleet-up: firstmate: resumed conversation`
- `fleet-up: firstmate: no conversation to resume (<why>), started blank`; `<why>` is
  `no session record` (the normal case on a new host), `the session record is
  empty`, `the session record is not a session id`, `the session record is not a
  plain file`, `no transcript of it for <FM_DIR>` or `resuming is off`
- `fleet-up: firstmate: resume failed to start, started blank`

followed by `fleet-up: firstmate: started in pane <pane>`. `FM_RESUME=0` turns
resuming off (always blank). A `FM_LAUNCH_CMD` that already resumes on its own
(`--resume`, `-r`, `--continue`, `-c`) runs as set, with nothing added. None of this
runs while a firstmate pane or process exists, or when herdr restored one (below).
For a command that already owns resume behavior, fleet-up logs exactly one outcome
line: `fleet-up: firstmate: started via the configured launch command, which owns
resume-or-blank (resume vs blank not observed by fleet-up)`. The command's result is
opaque to fleet-up, so that line does not claim which session it opened.
The restore wait and existing-session checks still run before starting a pane.

**herdr's session restore wins.** When the step has to start the herdr server
(after a boot), herdr restores its last session a few seconds later, firstmate's
`claude --resume` with it. A fresh `claude` started in that gap makes two firstmate
sessions in `FM_DIR`: the fresh, empty one takes the session lock and the restored
one, which holds the history, runs read-only. So after starting the server the step
waits up to `FM_RESTORE_WAIT` seconds (default 15; set it in the config), checking
every second for a firstmate (the same two checks as above: a `claude` agent pane or
a `claude` process in `FM_DIR`). When one appears it keeps it and starts nothing
(`fleet-up: firstmate: herdr restored the firstmate session in ...; kept the restored
session, not starting another`); only when none appears in the window does it start
one (`nothing restored a firstmate within 15s; starting one`). It checks once more
right before running `claude`, whether it started the server or not. This catches a
restore that lands while the step selects a pane, but herdr can still restore after
that final check; preventing that race requires herdr to coordinate with this
launch. When the server was already up there is no wait. The waits fit the
desk's Wake (which gives the step 90 s: at most 20 s for the server, 15 s for the
restore and 10 s to see a resume start) and the 5-minute timer. A resume makes the
step, and so a Wake's "Starting…" before its result, about `FM_RESUME_WAIT` seconds
longer than a blank start.

[UNSURE] Starting the herdr server with `herdr server` when it is
down was not exercised here; if it needs a different command, set it by
bringing herdr up first and the step skips the start.

**Settings.** The script reads one config: `--conf`, else `FLEET_UP_CONF`, else
`~/.config/hive/fleet-up.conf`, else the shipped `deploy/fleet-up/fleet-up.conf`.
The environment wins over it. Nothing is filled in from the shipped file, so a
step added later stays off on a host until its lines are copied into that host's
config. Every step but `gateway` and `firstmate` is optional: when one of its
settings is missing or empty (`*_PORT` or `*_START_CMD` for clipdesk, bnm, lavish
and preview; `*_STATUS_CMD` or `*_START_CMD` for runtime and gonedark;
`TAILSCALE_BIN` or `SERVE_MAP` for serve) the step is skipped with one line,
`fleet-up: <step>: skipped; <SETTING> is not set in <config>`, and that is no
failure.

**One step never stops the next.** Each step runs on its own. A step that fails
(a service that does not open its port, a command that is missing, a setting the
gateway or firstmate step needs left unset) logs
`fleet-up: step <name> failed; the run goes on`; the steps after it still run,
firstmate last, and the run exits 1.

**Any caller.** The timer (`hive-fleet-up.service`) runs the whole script and the
desk's Wake runs `--only firstmate` from inside `hive-gateway.service`, so the
script does not rely on what its caller provides. It puts `~/.local/bin` (where
`herdr`, `claude` and `node` are installed) on `PATH` itself; a service manager's
`PATH` does not list it. Under systemd it starts the herdr server in a transient
scope of its own (`systemd-run --user --scope`): a herdr server started from the
desk would otherwise belong to the desk's service and be stopped, with firstmate
and every crew pane in it, the next time that service restarts. Without a systemd
user manager (macOS) the server is detached plainly (`nohup setsid`, or `nohup`
where there is no `setsid`), the way bnm, lavish and preview always are.
The firstmate step says which tool is missing (`herdr not found: ...`, `jq not
found`) instead of waiting for a server that cannot start.

Check without changing anything:

```sh
scripts/fleet-up.sh --dry-run
scripts/fleet-up.sh --dry-run --only serve,firstmate
```

Logs of started services: `~/.local/state/hive-fleet-up/` (macOS the same).

## Wake firstmate (desk and Telegram)

The captain can bring firstmate back from the Hive desk or the Telegram bot,
without a terminal. Two separate actions, each offered only in its own state:

- **Wake firstmate** (state `down`): runs exactly `scripts/fleet-up.sh --only
  firstmate` and holds no start logic of its own, so it inherits that step's
  rules: idempotent, never a second firstmate. A no-op if a session runs. When
  the process table shows firstmate down, it first releases a stale herdr
  `claude` report on firstmate's own pane, the same way Restart does (below). It
  reports success only once a new firstmate process is seen (up to 10 s), else a
  failure saying to run the step from a terminal. A start step that fails is
  reported as `Firstmate did not start: <the step's own last line>` (for example
  `herdr not found: ...`); the script's whole output goes to the desk's log.
- **Restart session** (state `session up, watcher silent`, a connected but wedged
  session): stops that one firstmate session and then runs the same fleet-up
  step to start a new session, resuming the same conversation as above. It signals
  only the single `claude` process whose working directory is firstmate's home, by
  pid (SIGTERM, then SIGKILL after 10 s); never a worker, a crew or a broad `pkill`.
  Once the process table shows no
  firstmate `claude` left, a herdr pane at firstmate's home that still reports
  `agent: claude` (with its foreground cwd, if reported, also the home: a crew
  pane opened in the home keeps that cwd but runs in its worktree, and is never
  counted) is stale (a killed session never sends its release), and
  fleet-up would take it for a running firstmate. So that one pane's report is
  released with `herdr pane release-agent --source hive-wake --agent claude
  <pane>` (no other pane; a failed release is logged, not fatal). After the
  start step it waits up to 10 s for a new firstmate process, and reports
  success only then; otherwise it says the old session was stopped but a new one
  did not start, to run `scripts/fleet-up.sh --only firstmate` from a terminal. It refuses, stopping nothing, when
  more than one such process runs, or when Claude Code's records show a turn in
  the last 5 minutes (the session's `~/.claude/sessions/<pid>.json` saying
  `busy`, or a transcript under `~/.claude/projects/<firstmate home>/` written
  that recently).

**Status** (read only, never written to firstmate's records): a process named
`claude` whose working directory is firstmate's home, and the mtime of
`state/.last-watcher-beat`. `alive` is a session with a beat under 5 minutes old;
`session up, watcher silent` is a session without a fresh beat; `down` is no
session; `unknown` is a read that failed or timed out. The desk reads it from a
cache refreshed in the background (15 s), so a page never waits on it; each action
re-reads it fresh first.

**Desk**: a `firstmate · <state>` chip beside the quota chip on every page. It
holds **Wake firstmate** when firstmate is down and **Restart session** when its
watcher is silent; each needs a second tap, with the confirm text shown beside
the armed button (a confirm page without JavaScript; the restart's says plainly
that it stops the running session). The first `200` only asks for that second
tap; nothing has run yet. The confirmed tap is answered within a second like
every other `/act/*`: a start step still running answers `202 pending`, the
button reads "Starting…" (never "Sent") and the page asks again with the same
request id until it ends, then shows the chip as it now is, or "Failed ✗" with
the reason. While a wake or restart runs, the chip on every page reads `starting`
(or `restarting`) and offers no second button, so leaving the page loses nothing;
until firstmate is alive again the chip keeps the last try's time and how it
ended (kept in the desk's memory, so only tries made through this desk process
since it started). `POST /act/wake` and
`POST /act/restart` go through the gateway's owner gate (tailnet login, loopback
peer, Host/Origin, CSRF) plus a step-up token, and work while firstmate's snapshot
is unreadable.

**Telegram**: `/wake` shows the status and the matching button (Wake when down,
Restart session when the watcher is silent). A tapped button is removed. Restart
first posts "This stops the running firstmate session and starts a new one.
Confirm?" with Confirm and Cancel; only Confirm restarts, once, within 2 minutes,
on that same message in that same chat. `/restart` posts that confirm
directly. Only ids in `TELEGRAM_ALLOWED_USER_IDS` are served; an empty allowlist
serves nobody, and anyone else gets no reply and no effect. The bot's full
command list is in [telegram.md](telegram.md).

**Guards**: one wake or restart per 60 s across both actions, the desk and the
bot (a shared lock file); a press inside that minute is refused (`429` on the
desk) with how long ago the last try was and how many seconds to wait, whether
or not that try started anything. One audit line per attempt (action, who, when,
outcome) in `<HIVE_GATEWAY_DATA_DIR>/wake-audit.log` (default
`~/.local/state/hive-gateway/`), a Hive-owned file. The bot needs the same
`HIVE_GATEWAY_*` environment as the gateway so both read the same data dir and
firstmate home.

### Automatic recovery (watchdog ladder)

Hive can wake or restart firstmate by itself when it goes silent
([ADR 0034](adr/0034-automatic-firstmate-recovery-ladder.md)). It is **off by
default**; nothing below runs until the owner switches it on.

**Switch it on or off**: the desk's firstmate chip opens a panel with
*Automatic recovery: off/on/halted*, the latest events and a **Turn on** /
**Turn off** button (owner-only; turning on takes a second tap, turning off is
immediate and is the kill switch). The same switch on Telegram, for ids in
`TELEGRAM_ALLOWED_USER_IDS` only: `/watchdog on` (answers with a Confirm /
Cancel button bound to that chat and message, valid once for 2 minutes),
`/watchdog off` (immediate), `/watchdog status`. The switch lives in `<HIVE_GATEWAY_DATA_DIR>/watchdog.json`
(mode 0600, Hive's own file, never firstmate's), and every flip is audited.
Switching it off then on also clears a halt.

**The ladder** (it only looks while work is under way: a working crew or an
in-flight ticket in firstmate's snapshot):

1. watcher beat older than **T1 = 10 min**: **Wake** at once if no firstmate
   session runs; a running session with a silent watcher is not restarted
   here, only announced, which starts its T2 grace;
2. still silent **T2 = 10 min** after step 1: **one Restart session** (one more
   Wake if the session is down again);
3. still silent **30 min** after step 1 (T3 = 40 min counted as T1 + 30), with
   the last step given at least T2 to work, or **2 automatic restarts in 6 h**
   already used: it **stops** and alerts you on Telegram, the desk and Web Push.
   No more attempts until firstmate beats again, you Wake or Restart it by
   hand, or you switch it off and on.

T2 and T3 count from step 1, not from the beat's age, so a beat that is already
hours old when you switch it on (or when the gateway comes back) still gets
step 1 first (a Wake, or the announcement and grace), never a Restart or halt; a missing beat record only ages while work is under way. When work stops (or
firstmate beats again) the episode ends: the next silence starts at step 1 with
a fresh grace, while the 6 h restart cap and the cooldown carry over (a halt
stays until firstmate beats, you act by hand, or you switch it off and on).

**Guards**: every action is `WakeService.wake` / `restart`, so it runs
fleet-up's firstmate step and nothing else, never starts a second firstmate, and
never restarts a session that was mid-turn in the last 5 minutes (Restart's own
refusal; the rung is then handed back and retried, announced once per episode). At least 15 min between two
automatic restarts. A manual Wake or Restart resets the ladder. It never touches
a worker, never merges, never decides. Firstmate's settings
(`data/projects.md`, `config/crew-dispatch.json`, `config/crew-harness`,
`config/claude-permission-mode`) are only read, through `fmconfig`: if they are
missing or unparsable it does nothing and alerts once. An unparsable
`watchdog.json` means off, plus one alert.

**Thresholds** (all in `watchdog.json`, with these defaults):
`silent_after_s` 600, `restart_after_s` 600, `give_up_after_s` 2400,
`restart_cooldown_s` 900, `max_restarts` 2, `window_s` 21600 (needs
`give_up_after_s` > `silent_after_s` + `restart_after_s`).

**State and audit**: the ladder position, the automatic-restart history and the
event log are one file, `watchdog-state.json`, written *before* each action, so
a gateway restart never repeats a step. Each step and decision is one line in
`wake-audit.log` (`who=watchdog via=watchdog`). The gateway writes the events;
`hive-telegram` relays them to the chat (its `watchdog-telegram-cursor` file
keeps a restart from resending), so it needs the same `HIVE_GATEWAY_*`
environment as the gateway.

## Telegram bot

`hive-telegram` runs `python -m hive.telegram`: a standalone bot with six fixed
commands, outbound polling and no database. Setup, commands, rotation and the
security note are in [telegram.md](telegram.md).

| Rule | Why |
| --- | --- |
| Its own unit, no dependency on the gateway either way | A bot crash or missing config never stops the desk. |
| Skipped (not failed) without a sound config | No error loop; fleet-up logs one line per run. |
| `Conflicts=hive.service`, and the wrapper skips while any `python -m hive` runs | The Vault runtime polls the same token when it has one; two pollers make Telegram answer `409 Conflict`. |

## Gone-dark alarm

`hive-gonedark` runs `python -m hive.gonedark`: one outbound HTTPS GET per interval to
a dead-man's-switch service, sent only while the desk answers, a firstmate session
runs and Tailscale is connected, so the phone hears when the PC goes dark. Same rules
as the bot: its own unit, skipped (not failed) without a sound config, never blocks a
fleet-up step. Setup, states and the end-to-end check are in [gone-dark.md](gone-dark.md).

## Windows (WSL) install

Prerequisites, once, inside WSL:

```sh
# /etc/wsl.conf must contain:
#   [boot]
#   systemd=true
# then, from PowerShell: wsl --shutdown
sudo loginctl enable-linger "$USER"

# The Telegram bot and the Vault runtime never run together on one token.
systemctl --user disable --now hive.service 2>/dev/null || true

mkdir -p ~/.config/systemd/user ~/.config/hive
cp ~/apps/hive/deploy/systemd/hive-* ~/apps/hive/deploy/systemd/clip-desk.service ~/.config/systemd/user/
cp ~/apps/hive/deploy/fleet-up/fleet-up.conf ~/.config/hive/fleet-up.conf
# On WSL Tailscale is the Windows one:
#   TAILSCALE_BIN='/mnt/c/Program Files/Tailscale/tailscale.exe'
systemctl --user daemon-reload
systemctl --user enable --now hive-gateway.service clip-desk.service hive-telegram.service hive-gonedark.service hive-fleet-up.timer
# Then give the bot its token (docs/telegram.md):
~/apps/hive/scripts/telegram-setup.sh set
# Optional: the gone-dark alarm's ping address (docs/gone-dark.md):
~/apps/hive/scripts/gonedark-setup.sh set
```

Then, in an elevated PowerShell on Windows:

```powershell
.\deploy\windows\Register-HiveWsl.ps1 -DryRun     # preview
.\deploy\windows\Register-HiveWsl.ps1             # register
```

The task runs a hidden loop that starts
`wsl.exe -d Ubuntu -u hezki --exec /usr/bin/sleep infinity` and starts it again
10 seconds after it ends, at startup and at logon. Holding a process keeps the
WSL VM (and so the systemd user services) alive. Use `-Distro` and `-User` if
yours differ. [UNSURE] An S4U task runs without a stored password but only
while the machine is up; confirm after the first reboot with `wsl -l -v` and
`systemctl --user status hive-gateway`.

With auto sign-in (the captain's PC), use `-LogonOnly` instead: the task runs
at this user's logon in the signed-in session, like the old Startup-folder
`wsl-keepalive.vbs`. `Install-HiveAnywhere.ps1` does this, together with the
rest of the one-sitting setup in [`anywhere-sitting.md`](anywhere-sitting.md).

### Windows uninstall

```powershell
.\deploy\windows\Register-HiveWsl.ps1 -Uninstall
```

```sh
systemctl --user disable --now hive-fleet-up.timer hive-gateway.service clip-desk.service hive-telegram.service hive-gonedark.service
rm ~/.config/systemd/user/{hive-gateway.service,clip-desk.service,hive-telegram.service,hive-gonedark.service,hive-fleet-up.service,hive-fleet-up.timer}
systemctl --user daemon-reload
```

## macOS install

fleet-up runs natively (bash 3.2 compatible). Needs `jq`, `node`, `herdr` and
Tailscale (`TAILSCALE_BIN=/Applications/Tailscale.app/Contents/MacOS/Tailscale`
when the CLI is not on PATH).

```sh
mkdir -p ~/.config/hive ~/Library/LaunchAgents
cp deploy/fleet-up/fleet-up.conf ~/.config/hive/fleet-up.conf
# in that file, set the gateway start for launchd:
#   GATEWAY_START_CMD='launchctl kickstart gui/$(id -u)/com.hive.gateway'
#   CLIP_DESK_START_CMD='launchctl kickstart gui/$(id -u)/com.hive.clip-desk'
#   RUNTIME_START_CMD='launchctl kickstart gui/$(id -u)/com.hive.telegram'
#   RUNTIME_STATUS_CMD='launchctl print gui/$(id -u)/com.hive.telegram | grep -q "pid = "'
#   GONEDARK_START_CMD='launchctl kickstart gui/$(id -u)/com.hive.gonedark'
#   GONEDARK_STATUS_CMD='launchctl print gui/$(id -u)/com.hive.gonedark | grep -q "pid = "'
# Stop any other Hive runtime (python -m hive) first; the job skips while one runs.
# Give the bot its token with scripts/telegram-setup.sh set (docs/telegram.md).
for f in com.hive.gateway com.hive.clip-desk com.hive.telegram com.hive.gonedark com.hive.fleet-up; do
  sed -e "s#__HIVE_DIR__#$HOME/apps/hive#g" -e "s#__HOME__#$HOME#g" \
    deploy/macos/$f.plist > ~/Library/LaunchAgents/$f.plist
  plutil -lint ~/Library/LaunchAgents/$f.plist
  launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/$f.plist
done
```

LaunchAgents start at user login, so enable automatic login (System Settings
> Users & Groups) or the Mac sits at the login window after a restart.

### macOS uninstall

```sh
for f in com.hive.gateway com.hive.clip-desk com.hive.telegram com.hive.gonedark com.hive.fleet-up; do
  launchctl bootout gui/$(id -u)/$f
  rm ~/Library/LaunchAgents/$f.plist
done
```

## Prevention guide

Goal: the machine does not sleep, and restarts happen when nobody is relying
on it.

### Windows

- **No sleep on power**: Settings > System > Power > Screen and sleep > set
  "When plugged in, put my device to sleep after" to Never. Or
  `powercfg /change standby-timeout-ac 0` and
  `powercfg /change hibernate-timeout-ac 0`. Disable hybrid sleep and
  hibernation (`powercfg /h off`) if it should never suspend.
- **Restarts outside active hours**: Settings > Windows Update > Advanced
  options > Active hours. Set them to cover the hours the fleet must be up
  (a window of up to 18 hours). Windows will not auto-restart for updates
  inside it. Also turn on "Notify me when a restart is required to finish
  updating", and consider Group Policy "No auto-restart with logged on users
  for scheduled automatic updates installations".
- **WSL idle shutdown**: `Register-HiveWsl.ps1` keeps a process attached; also
  set `vmIdleTimeout=-1` under `[wsl2]` and `instanceIdleTimeout=-1` under
  `[general]` in `%UserProfile%\.wslconfig` (`Install-HiveAnywhere.ps1` does
  both). [UNSURE] Key availability depends on the WSL version; unknown keys
  are ignored.
- **Wake-on-LAN**: possible only for waking a sleeping or powered-off PC from
  another device on the same LAN, not over the tailnet by itself (magic
  packets are broadcast on the LAN; a second always-on device on the LAN, such
  as a router or Pi, is needed to send one for you). Enable it in BIOS/UEFI
  ("Wake on LAN" / "Power on by PCI-E") and in Device Manager > the Ethernet
  adapter > Power Management > "Allow this device to wake the computer" and
  "Only allow a magic packet". Wi-Fi adapters usually cannot wake from full
  power-off. It does not help while the PC is up but WSL is down. Fast Startup
  can break WoL from shutdown; turn it off. [UNSURE] Per-NIC support varies.

### macOS

- **No sleep**: `sudo pmset -a sleep 0 disksleep 0` and, on a laptop on power,
  `sudo pmset -c sleep 0`; `sudo pmset -a autorestart 1` powers the Mac back on
  after a power failure. Check with `pmset -g`. For a bounded run,
  `caffeinate -dimsu -t 3600` holds sleep off for an hour; as a standing guard
  `caffeinate -s &` while on AC power.
- **Restarts outside active hours**: System Settings > General > Software
  Update > (i) > turn off "Install macOS updates" automatic installation, or
  leave downloads on and install by hand in the evening. macOS has no active
  hours setting; automatic installs restart overnight. `sudo pmset repeat
  wakeorpoweron MTWRFSU 03:55:00` can schedule a wake before a planned
  window.
- **Wake-on-LAN**: Apple calls it "Wake for network access" (System Settings >
  Battery/Energy > Options). `sudo pmset -a womp 1`. It works on Ethernet
  for a sleeping Mac, and on recent Macs on Wi-Fi only from sleep, not from
  power-off. Same LAN limitation as Windows: the magic packet must originate
  on the LAN. [UNSURE] Wi-Fi behaviour varies by model.
