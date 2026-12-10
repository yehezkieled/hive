# deploy/windows

Windows side of "the PC as a self-healing server". The captain's step list is
[`docs/anywhere-sitting.md`](../../docs/anywhere-sitting.md); this file is the
reference behind it.

| File | Purpose |
| --- | --- |
| `Install-HiveAnywhere.ps1` | The one-sitting script. Run once as administrator. Idempotent; `-WhatIf` previews. |
| `Register-HiveWsl.ps1` | The WSL keep-alive task. The installer calls it with `-LogonOnly`. Also usable alone (see `docs/fleet-up.md`). |
| `HiveAdminHelper.ps1` | The narrow admin helper. Copied by the installer to `C:\Program Files\Hive\AdminHelper\`. |
| `Probe-HiveDesktopTailnet.ps1` | Read-only probe for the desktop agent's Tailscale reading and packet filters ([protocol.md](../../docs/desktop/protocol.md), Tailscale and the packet filters). Run raised; changes nothing. |
| `HiveDesktop.ps1` | The remote desktop agent: `install`, `update`, `verify`, `off`, `uninstall`. Raised, except `verify`. See [below](#the-desktop-agent-hivedesktopps1). |
| `desktop-settings.json` | The agent's settings as shipped, with a placeholder origin; `make-desktop-bundle.sh` puts the desk's own in. |
| `make-desktop-bundle.sh` | Builds `hive-desktop.exe` and `hive-desktop-net.exe` on this host and puts them, `HiveDesktop.ps1`, the settings and `SHA256SUMS` in one folder; fails if either program is not built. A `desktop-settings.json` already in that folder is kept, with only `origin` and `rp_id` set; the shipped one is written only when there is none. |
| `tests/` | PowerShell tests (no Pester) and the shared request cases. Run by `tests/test_windows_deploy.py` when `pwsh` is installed. `Invoke-HiveDesktopRehearsal.ps1` is the install rehearsal (below), for a CI runner only. |

## What the installer changes

Every step checks first and reports `changed`, `unchanged`, `would change`
(under `-WhatIf`), `manual` or `failed`. A failed step does not stop
the others. Exit code 1 if any step failed.

| Step | Change | Check that it is already right |
| --- | --- | --- |
| a. Tailscale unattended | `tailscale set --unattended=true`. The PC joins the tailnet before anyone signs in. | `tailscale debug prefs` has `ForceDaemon: true`. |
| b1. ARSO "Always" | `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System`: `DisableAutomaticRestartSignOn=0`, `AutomaticRestartSignOnConfig=1`. Windows signs in and locks after update and planned restarts. | Both values already set. |
| b2. Autologon | Sysinternals `Autologon64.exe <user> <domain> <password> /accepteula`. Covers cold boots (power cut, crash). | `Winlogon\AutoAdminLogon=1`, `DefaultUserName` and `DefaultDomainName` match this account. Re-run with `-ResetAutologon` after a password change. |
| b3. Lock at logon | Task `\Hive\Hive Lock At Logon`: at this user's logon, `rundll32 user32.dll,LockWorkStation`. | Same enabled task already registered. |
| c1. WSL keep-alive | Task `Hive WSL Keepalive` via `Register-HiveWsl.ps1 -LogonOnly`: at logon, a hidden loop runs `wsl.exe -d Ubuntu -u hezki --exec /usr/bin/sleep infinity` and starts it again 10 s after it ends. | Same action, user, logon type and enabled state. |
| c2. Retire Startup script | Moves `Startup\wsl-keepalive.vbs` to `%LOCALAPPDATA%\Hive\retired-startup\`, only after `Hive WSL Keepalive` is registered and enabled. The `sleep` it already started is left running. | No file in Startup. |
| d. `.wslconfig` | `%UserProfile%\.wslconfig`: `[wsl2] vmIdleTimeout=-1`, `[general] instanceIdleTimeout=-1`. Other lines kept; old file saved as `.wslconfig.bak-hive`. Takes effect at the next WSL start. | Both keys already `-1`. |
| e. Admin helper | Folders and permissions below, the helper copied in, task `\Hive\Hive Admin Helper` (SYSTEM, on demand, no trigger), and the task's permissions set so this user may start it. | File hash, enabled task and permissions already match. |
| f. Checklist | Prints BIOS power-on, Tailscale key expiry, Windows Hello-only and Claude sign-in as `manual`. | - |

Task checks (b3, c1, e) compare accounts by resolved SID, so a task under a
different account with the same user name is not accepted as already right.

`.wslconfig`: support for these keys in WSL 2.7.3 is unverified. WSL ignores
keys it does not know, so the lines are harmless if ignored. The keep-alive
loop is what actually holds WSL up.

### The password

- Asked for only when Autologon is not set yet, or with `-ResetAutologon`.
  Never under `-WhatIf`.
- Read with `Read-Host -AsSecureString`, typed twice to catch typos.
- Handed to `Autologon64.exe` as its command-line argument through
  `System.Diagnostics.Process`, so PowerShell transcripts and module logging
  never see it. Autologon stores it as an LSA secret.
- `Autologon64.exe` must carry a valid Microsoft Corporation signature or it is
  not run. If none is found next to the script or in
  `C:\Program Files\Hive\Sysinternals\`, it is downloaded from
  `https://live.sysinternals.com/Autologon64.exe` and then signature-checked.
- If a plain-text `Winlogon\DefaultPassword` exists afterwards, it is deleted.
- Accepted exposure (the captain's choice): an administrator on the PC can read
  the stored password back. BitLocker is off, so anyone with the disk could
  already read it. The house is the security boundary.
- While Autologon runs, the password is on its command line. Only processes
  allowed to read an elevated process's memory (administrators) can see it
  during that second. `[UNSURE]` whether Autologon in this mode shows a
  dialog; it is expected to exit silently.

## The admin helper

One elevated task, started on demand, that runs one verb from a fixed list.
The desk's Run page is its one caller ([docs/run-queue.md](../../docs/run-queue.md)): each Windows
button writes one request, starts the task and reads this audit log for the reply.

### Verbs

| Verb | Number | Does |
| --- | --- | --- |
| `ping` | - | Nothing. Logs `pong`. For testing that the task can be started. |
| `restart-wsl` | - | Restarts the `WSLService` (or `LxssManager`) service. All WSL distros stop; the keep-alive loop starts Ubuntu again. |
| `restart-tailscale` | - | Restarts the `Tailscale` service. |
| `tailscale-up` | - | `tailscale up --unattended --timeout=60s`. Output goes into the audit log with links and long tokens redacted. |
| `restart-pc` | optional hour `0`-`23` | `shutdown /g`: restart in 30 s, or at the next HH:00 local time. With ARSO it signs in and locks again. |
| `pause-updates` | optional days `1`-`35` (default 7) | Sets the Windows Update pause values under `HKLM\SOFTWARE\Microsoft\WindowsUpdate\UX\Settings`. |

Whether an unelevated process from WSL can start the on-demand helper task
without an admin prompt is unverified; `ping` is the only no-side-effect way
to prove it during the sitting, and it changes nothing on the machine beyond
appending an audit-log line.

### How to call it

1. Write one line to `C:\ProgramData\HiveAdmin\request\request.txt`
   (`/mnt/c/ProgramData/HiveAdmin/request/request.txt` from WSL):
   `<nonce> <verb> [<number>]`, ASCII, at most 128 bytes, optional line end.
   The nonce is 8 to 64 of `A-Z a-z 0-9 - _`, starting with a letter or digit,
   and new for each request. Requests are removed before validation or action;
   a nonce in the last 200 consumed requests is ignored.
2. `schtasks.exe /run /tn '\Hive\Hive Admin Helper'`
3. Read `C:\ProgramData\HiveAdmin\audit.log` for lines with that nonce:
   `started`, then `ok` or `failed`. A request that does not validate is logged
   as `rejected` with a reason. A recently consumed nonce is `ignored`.

### Why it cannot run anything else

| Layer | How |
| --- | --- |
| No input but one short line | The task has fixed arguments. The only input is the request file, read as bytes, at most 128, printable ASCII only. |
| Strict grammar | One regex anchored at both ends, ASCII digits only. The verb must equal an allow-list key exactly (case-sensitive). The number exists only for two verbs and is range-checked as an `[int]`. |
| Fixed handlers | Each verb is one branch of a `switch` with hard-coded commands. Request text is never run, never passed to a shell, and never pasted into a command line. |
| No PATH lookups | `shutdown.exe` and `tailscale.exe` come from `System32` and `Program Files` paths taken from Windows, not from `PATH`. Module path is reset to the system one. |
| Code is admin-only | The helper lives in `C:\Program Files\Hive\AdminHelper\`: SYSTEM and Administrators full control, Users read. Nothing running as the user can change what SYSTEM runs. |
| Runs as SYSTEM | Not as the user, so the user's environment variables and profile do not reach the elevated process. |
| Task is start-only | The task's permissions: SYSTEM and Administrators full; this user read and run only, so the user cannot change its action. |
| Request handling | The helper removes the request file before validation or action, and refuses removal if the request folder or file is a link. Its last 200 consumed nonces (`state\consumed-nonces`) and the audit log are in admin-owned folders. |
| Audit | Every start appends one line, including rejected and ignored ones. Rejection reasons never echo the request text. |

**Plainly: anything that runs as the captain's Windows user, or as any agent
in WSL (WSL processes run as that user on the Windows side), can trigger every
verb on this list.** That is why the list is short and every verb is
something the captain would be fine with an agent doing unasked: each one at
worst restarts something or delays updates. No verb reads files, changes
settings beyond the update pause, or takes free text. A general "run anything
as admin" helper cannot be made safe on this PC and is deliberately not built.

The helper limits what the helper does. It does not make the captain's
Windows account a security boundary against code running as that account:
Microsoft does not treat UAC as one.

### Folders

| Path | Who can write |
| --- | --- |
| `C:\Program Files\Hive\AdminHelper\HiveAdminHelper.ps1` | SYSTEM, Administrators |
| `C:\ProgramData\HiveAdmin\audit.log` | SYSTEM, Administrators (Users read) |
| `C:\ProgramData\HiveAdmin\request\` | SYSTEM, Administrators, the captain's account |
| `C:\ProgramData\HiveAdmin\state\` | SYSTEM, Administrators (nobody else reads) |

## Not verified (needs the real PC)

| # | Unknown | How the sitting finds out |
| --- | --- | --- |
| 1 | Whether an unelevated process (from WSL) may start the SYSTEM task with `schtasks /run` using the task permissions set here, with no UAC prompt. Folder `\Hive` permissions may also matter. | Step 2 of the sitting (`ping`). |
| 2 | `AutomaticRestartSignOnConfig=1` as the "Always" mode of ARSO. | The test restart lands on the lock screen. |
| 3 | Autologon with a Microsoft account and Windows Hello-only sign-in on. | Same. |
| 4 | A brief unlocked moment between auto sign-in and the lock task. | Watch the screen once. |
| 5 | `vmIdleTimeout` / `instanceIdleTimeout` in WSL 2.7.3. | Harmless either way. |
| 6 | Service name `WSLService` for `restart-wsl` (store WSL); `LxssManager` is the fallback. | First real `restart-wsl`. |
| 7 | `tailscale up --unattended` run as SYSTEM, and whether it needs other flags repeated. | First real `tailscale-up`; redacted output is in the audit log. |
| 8 | Whether Windows Update honours the pause values without the Settings app. | Settings > Windows Update shows "Updates paused". |
| 9 | BIOS menu name for power-on after AC loss. | The sitting, step 4. |

None of the scripts has been run on Windows. On Linux the request validation,
restart-hour and pause-window maths, argument quoting and `.wslconfig` merge
are tested through PowerShell, and every script is parsed.

## Undo

In an administrator PowerShell:

```powershell
# a. Tailscale unattended off
& "$env:ProgramFiles\Tailscale\tailscale.exe" set --unattended=false
# b. Auto sign-in off (Autologon GUI: Disable), ARSO policy back to unset, lock task
& "$env:ProgramFiles\Hive\Sysinternals\Autologon64.exe"
Remove-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System' -Name DisableAutomaticRestartSignOn, AutomaticRestartSignOnConfig
Unregister-ScheduledTask -TaskPath '\Hive\' -TaskName 'Hive Lock At Logon' -Confirm:$false
# c. Keep-alive task off, Startup script back
.\Register-HiveWsl.ps1 -Uninstall
Move-Item "$env:LOCALAPPDATA\Hive\retired-startup\wsl-keepalive.vbs" ([Environment]::GetFolderPath('Startup'))
# d. .wslconfig back
Move-Item "$env:USERPROFILE\.wslconfig.bak-hive" "$env:USERPROFILE\.wslconfig" -Force
# e. Admin helper gone
Unregister-ScheduledTask -TaskPath '\Hive\' -TaskName 'Hive Admin Helper' -Confirm:$false
Remove-Item "$env:ProgramFiles\Hive\AdminHelper", "$env:ProgramData\HiveAdmin" -Recurse -Force
```

If there was no `.wslconfig` before, delete it instead of moving the backup.

## The desktop agent: HiveDesktop.ps1

The installer of `hive-desktop.exe`, the Desktop tab's agent, and its net helper
`hive-desktop-net.exe` (protocol.md, the net helper rights). The captain's steps are
[`docs/desktop/install.md`](../../docs/desktop/install.md); the contract is
[`docs/desktop/protocol.md`](../../docs/desktop/protocol.md) section 10. It downloads
nothing. Every step checks first and reports `changed`, `unchanged`, `ok`, `info`,
`skipped`, `problem` or `failed`; a failed step does not stop the others; the exit code
is 1 if any step failed or `verify` found a problem.

### `install`

| Step | Change | Already right when |
| --- | --- | --- |
| Captain's account | The account running it; refused if another account is signed in at the screen (then `-Owner <name or SID>`). Must be an `S-1-5-21-…` user. | - |
| Settings check | `desktop-settings.json` (or `-Settings`) against the agent's own rules (`supervisor/src/files.rs`): known keys only, https origin, `rp_id` its host, loopback desk, full program paths with no quotes, at most 16 apps. | - |
| Program check | `hive-desktop.exe` (or `-Binary`) and `hive-desktop-net.exe` beside it against `SHA256SUMS` when present; `hive-desktop.exe version` must answer. The net helper is never run here (it refuses an administrator). Without either program nothing is installed: the agent cannot open a session without its net helper. | - |
| Data folder owners | Refuses to go on if anything under `C:\ProgramData\HiveDesktop` is owned by an account other than SYSTEM or administrators (one that made a file there first could change its rules later). | - |
| Program folder | `C:\Program Files\Hive\Desktop`, owner administrators, protected: SYSTEM and administrators full, everyone and `LOCAL SERVICE` (the net helper's account) read and run. `hive-desktop.exe`, `hive-desktop-net.exe` and `HiveDesktop.ps1` copied in. If either installed program differs, the service is stopped first. | Same rules, same file hashes. |
| Data folders | `config`, `devices` (SYSTEM, administrators), `secret` (SYSTEM writes, administrators read), `pairing` (plus the captain reads), `public` (everyone reads), the folder itself (everyone may list it). Exactly `audit/src/acl.rs`'s SDDL; a test keeps them equal. None names `LOCAL SERVICE`, so the net helper reads none of them. A data folder that is already there and owned by an account other than SYSTEM or administrators stops the install instead of being taken over (whoever made it could keep a handle that still changes its rules). | Same owner and same rules by meaning (protected, same entries in order; Windows' `AI`/`AR` read-back flags ignored). |
| Keys | `secret\identity.key` (P-256 private scalar, 64 hex digits) with `public\identity.pub` (`04…`, 130 hex digits and a line end), and `pairing\pairing.key` (32 random bytes, 64 hex digits). Made with the folder closed to administrators-only, then `secret` closed to SYSTEM-only writing. | Both files present and well formed: kept. |
| Data folder check | After the folders and keys exist: every folder must have exactly its rules above, and nothing under `C:\ProgramData\HiveDesktop` may be owned by an account other than SYSTEM or administrators. A folder is made a moment before its rules are put on it, and in that moment it inherits `C:\ProgramData`'s, under which any user can make a file and keep owning it; so the owners are asked again here, and the install stops (no settings, no service, no start) if the check fails. | - |
| Settings | `config\settings.json`: the settings file with `owner_sid` added (and `port` 48446 if absent), UTF-8 without a byte order mark. Warns when a tile's program does not exist. | Byte for byte the same. |
| Event Log source | `HiveDesktop` in the Application log. | Exists. |
| Service | `HiveDesktop`: `"C:\Program Files\Hive\Desktop\hive-desktop.exe" service`, LocalSystem, automatic; restart after 5 s, 5 s, 60 s on failure; rules `D:(A;;CCLCSWRPWPDTLOCRRC;;;SY)(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;BA)(A;;CCLCRPWPDTLOCRRC;;;<captain>)`, so no other account can query, start, stop or arm it. | Same program, start, account and rules. |
| Firewall | No rule is made: the service adds `Hive Desktop net helper (armed)` (group `Hive Desktop`; inbound allow, UDP on its port, for `hive-desktop-net.exe`, from the enrolled devices' addresses) only while armed, and removes it (protocol.md, Tailscale and the packet filters). Any other rule naming either program or in the `Hive Desktop` group is removed. | No such other rule. |
| Start | Starts the service; when the keys or settings step changed something, stops and starts a running service, since the agent reads them only when it starts. Reads `public\status.json`. A `fault` is a problem. | Running, and keys and settings unchanged. |
| Verify | As below. | - |

### `update`

Checks the new `hive-desktop.exe` and `hive-desktop-net.exe` as above, stops the service
(a live session ends and the PC locks), ends any helper left running from the program
folder, copies the programs and the script in, starts the service and runs `verify`.
Unchanged when both hashes are already the installed ones. Settings, keys and devices are not touched.
Refuses when `hive-desktop-net.exe` is not beside `hive-desktop.exe`. A service that is
Disabled (after `off`) is not started and stays Disabled: the programs are replaced and
the start step reports `skipped`; only `install` sets it back to automatic.

### `verify`

Changes nothing. Prints: the service (state, start, account, program) and its
permissions; the agent's `status.json`; both programs and their hashes; each firewall
profile; every rule for the programs or in the `Hive Desktop` group, with its port and
addresses (the armed rule is checked against protocol.md, Tailscale and the packet filters and is a problem while the
agent is not armed; any other rule is a problem); the packet filters with "Hive" in
their name (raised only, from `netsh wfp show filters`); what is bound to the UDP port
and by which process (anything but the net helper is a problem); how many of each
program run (a net helper while not armed is a problem); any TCP listener of either. Raised, it compares every folder's access rules and owners with the
table above. Unraised, it tries the reads and writes threat-model S16 names: the identity
key, device list and settings cannot be read; the pairing key, status and audit log can;
`diag.log` cannot be read; the programs, settings, audit log, pairing key, `public` and
`devices` cannot be written. The last lines are `door: SHUT` (nothing bound),
`TAILNET-ONLY` (bound only on tailnet addresses while the agent is armed, enrolling or
live, with every inbound allow for the programs limited to tailnet addresses) or `OPEN`
(anything else), and the number of problems.

### `off` (break-glass)

`hive-desktop.exe off` (the agent's own: ends any session, locks the PC, stores `off`;
refused outside the PC's own console session, and then the rest still runs), then the
service set to Disabled and stopped, then any `Hive Desktop net helper (armed)` rule
removed (a service stopped while armed would otherwise leave it, as a disabled service
never starts to remove it), then `verify`.
Undone by `install` and `hive-desktop.exe on` at the PC.

### `uninstall`

Stops the service (the PC locks if a session was live) and deletes it; removes every
firewall rule for either program, in the `Hive Desktop` group or named `Hive Desktop net
helper (armed)`, and the Event Log source; deletes the program folder (and
`C:\Program Files\Hive` if nothing else is in it) and the data folder, after taking it
back for administrators with `takeown` and `icacls` (administrators may only read
`secret`). A link (junction or symbolic link) inside the data folder is deleted first, as
a link, so nothing it points at is taken back or deleted. Ends by listing anything left behind, or "Removed: nothing of the Hive Desktop
is left on this PC."

### Tests

`tests/Test-HiveDesktop.ps1` covers the pure parts: the SID rule, the folder and service
SDDL and the check of the service's rules, the settings check against the agent's own
broken cases, the settings JSON, key generation, the program folder's rules, the data
folder paths, the tailnet range, the door verdict, the armed rule check, the by-meaning
rule comparison, the agent-listener filter (also with no agent process running), that a
data folder another account made is refused and `install` stops before settings, service
and start when the data folder check fails, and that `uninstall` deletes a link inside the
data folder without touching what it points at.
`desktop/crates/agent/src/paths.rs` runs the installer's `Get-HiveDesktopLayout` and
`Get-HiveDesktopFolderSddl` in `pwsh` and checks them against `paths.rs` and `acl.rs`
(skipped without `pwsh`). `tests/test_windows_deploy.py` checks that `identity.pub` is the
public half of `identity.key`, and that `make-desktop-bundle.sh` keeps an edited
`desktop-settings.json` and makes no bundle without the net helper. `supervisor/src/files.rs` checks that the agent reads the shipped
settings once `owner_sid` is in. The open checks on the PC are listed at the end of
`docs/desktop/install.md`.

### The install rehearsal

The CI job `desktop-windows-install` (`.github/workflows/ci.yml`) runs the whole cycle on
a throwaway `windows-latest` runner, so the first install at the PC is not the script's
first run. `make-desktop-bundle.sh` itself makes the bundle, through a stand-in `cargo`
that builds natively instead of with `cargo xwin`, from a throwaway copy of the shipped
settings with a fake origin (less any tile whose program the runner lacks). Then
`tests/Invoke-HiveDesktopRehearsal.ps1`, which refuses to run anywhere but a GitHub-hosted
runner, checks:

0. the runner: it runs raised, nothing of the Hive Desktop is installed yet, the firewall
   is on. *Rehearses* the footing install.md assumes (a raised PowerShell, step 4's
   firewall profiles enabled). *Runner-limited*: the firewall is switched on if the
   runner's was off;
1. the bundle: five files, each the one `SHA256SUMS` names. *Rehearses* install.md step 1.
   *Runner-limited*: built natively, not with `cargo xwin`, and from throwaway settings;
2. `install` from the bundle folder: each step and line, ending in `door: SHUT` and
   `problems: 0`. *Rehearses* install.md step 3. *Runner-limited*: with no `-Owner` the
   captain is the account at the screen, so a runner with some other account signed in
   at its console stops here ("is signed in at the screen"), which says nothing about
   the PC; phase 0 prints the console user;
3. `verify` from the installed copy, raised: each line, and the same read independently
   (one `hive-desktop.exe`, the service's; `status.json` idle; no net helper, firewall
   rule, packet filter or UDP 48446 listener). *Rehearses* install.md step 4;
4. `install` again: every step `[unchanged]`, the service not restarted. *Rehearses* the
   way back after a step that failed, install.md step 3's "`[unchanged]` on a second
   run" and "Running it again is safe";
5. the arm code, `sc.exe control HiveDesktop 200`: with no Tailscale the agent faults with
   `tailscale` and leaves nothing open; `verify` reports exactly that problem; a restart
   brings it back to idle. *Rehearses* the fault path: a failed arm (checkpoint 2.6 a)
   shuts the door, step 4 shows it as a `[problem]` line, and a service restart is the
   way back. *Runner-limited*: with no tailnet an arm can only fault; an arm that opens
   (install.md step 7) is not rehearsed;
6. the net helper: the agent's ignored unit test
   `the_net_helper_starts_as_low_local_service_in_its_job` calls the service's own
   `start_net` on the installed `hive-desktop-net.exe`, run as LocalSystem in session 0 by a
   scheduled task from a copy of the test program in the install folder (removed after).
   The helper must still be running after 2 s (it ends at once when not started as the
   service starts it), as LOCAL SERVICE at Low integrity, not elevated, with no privilege
   but `SeChangeNotifyPrivilege`, in session 0, alone in a job that ends it on close and
   holds one process; and it must end when the job closes. Then the door is read and
   `verify` run again. *Rehearses* install.md's open check "the service can start the
   net helper as a cut-down LOCAL SERVICE" (checkpoint 2). *Runner-limited*: a SYSTEM
   task calls `start_net`, since the service's own arming stops at `tailscale` first.
   In the same task the ignored test `the_net_helpers_rights_can_answer_an_offer` starts
   the test program again with the net helper's own token (`net_token`) and job
   (`net_job`), and there, as LOCAL SERVICE at Low integrity, answers an offer as the net
   helper does, which makes its DTLS certificate. *Rehearses* F1
   (`docs/desktop/f1-key-test.md`). *Runner-limited*: the test program answers, not
   `hive-desktop-net.exe`, from a loopback offer and with no socket;
7. the captain, unraised: `install -Owner` a new standard account (settings and service
   permissions change, the service restarts), then as that account `verify` (unraised:
   every read and write probe as expected) and `sc.exe control HiveDesktop 200` (let
   through: the agent faults with `tailscale`), and `sc.exe config` refused. *Rehearses*
   how the captain's card runs it: install.md step 3 with the captain named, step 4
   "later, unraised", `install` for changed settings ("restarted for the new
   settings"), and the open checks on an unraised `verify` and an unraised arm.
   *Runner-limited*: the captain is a local account made for the phase and run with its
   credentials, not signed in at the screen and not from WSL; its arm can only fault;
8. `uninstall` from another folder: exits 0, no `[failed]` or `[problem]` line, "Removed:
   nothing of the Hive Desktop is left on this PC." *Rehearses* install.md, Undo, the
   last row;
9. nothing left: no service, no program or data folder, no Event Log source, no process,
   rule, filter or listener, and `verify` says `not installed`, `door: SHUT`.
   *Rehearses* what that row promises, read without the installer.

A phase that stops on an error is a FAIL row, "the phase ran to its end", and the phases
after it still run: `uninstall`, the nothing-left checks, the totals and the job summary
always come.

The job summary has one row per check. What a runner cannot show about the PC:

| On the PC | On the runner |
| --- | --- |
| Tailscale connected, an enrolled iPad | No Tailscale, no enrolment: arming stops at `tailscale`, so the service itself never starts the net helper; phase 6 calls the same `start_net` from a SYSTEM task instead, and the net helper is never given a tailnet address, so it binds nothing and makes no DTLS certificate; phase 6 makes one with its token and job in the test program instead (F1, `docs/desktop/f1-key-test.md`) |
| The captain signed in at the screen | A runner session with no console user [UNSURE]; `off`, `on` and `enrol` need the PC's screen and are not run |
| Windows 11, the captain's account | Windows Server, `runneradmin` (raised, UAC off) and a standard account made for phase 7 |
| The firewall on | Switched on by the rehearsal if it was off |
| `wsl.exe` and the shipped tiles | Tiles whose program is missing are dropped from the throwaway settings |

