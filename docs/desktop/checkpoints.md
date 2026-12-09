# Checkpoint scripts

Each stage of the Desktop build ends at a checkpoint the captain can see with his own
eyes. This document is the script for each one: what to do, in order, what must be seen,
and what to keep as evidence. A stage is done when every script of its checkpoint
passes, not when its code is merged.

Status: draft, 2026-12-07, written before any product code. Stages, checkpoints and
captain steps (C1 to C13) are the build plan's (sections 12 and 15). Commands that
depend on code not written yet are described, not spelled; the lane that builds the
thing fills the exact command in, in the same pull request. Anything not checked is
marked `[UNSURE]`.

## Rules for every script

1. **The captain's go.** Nothing is raised, installed or switched on without his go for
   that captain step. Unraised prototype and test runs in his session are covered by his
   standing go, with him aware that one is running.
2. **One at a time on the real PC.** It has one screen, one session and one graphics
   desktop. Real-PC scripts are booked and never run side by side.
3. **Never the live desk.** Scripts use a throwaway desk on its own port. Nothing here
   stops, restarts or signals `hive-gateway.service`. Clean-up stops only the process a
   script started, by its process id.
4. **Evidence stays out of the repository.** Screenshots, log lines and command output go
   to the folder of the task that ran the script. A script's evidence names the date,
   the agent's version (`hive-desktop.exe version`) and the desk's commit.
5. **A failure is a finding.** A script that fails is written up and fixed. It is not
   rerun until it happens to pass.
6. **After a Windows update, checkpoint 2 is run again.** The PC is on a preview build
   `[UNSURE]`, and lock-screen and session behaviour can change under us.
7. **Nothing typed is recorded.** No script captures a PIN, a password or the screen's
   contents beyond the screenshots it asks for, and those show no secrets.

Each script says who runs it: **Captain** (at the iPad or the PC), **Worker** (an agent
in WSL), or both. "Proves" points at requirements in
[threat-model.md](threat-model.md#5-security-requirements) and open points in
[protocol.md](protocol.md#15-open-points).

---

## Checkpoint 0: decided and probed

Done when the spec and mockups are approved, the probes have answers, and the version-only
Windows program exists. The program is built only after spec approval; no product code
precedes that approval. No Windows change.

### 0.1 The spec is approved

1. This directory is merged.
2. The security lane has reviewed [protocol.md](protocol.md) against
   [threat-model.md](threat-model.md), starting from
   [its list](threat-model.md#8-what-the-first-review-should-attack), and its findings
   are closed or accepted in writing.
3. The mockups of the three Machine tabs are approved copies in `docs/design/`.

No Windows program is built before this approval. The program in 0.4 is plan stage 0:
it has no product logic and prints its version only.

### 0.2 The tailnet, read-only (C1)

Worker, with the captain's go for C1. Runs Tailscale's own read-only commands on the
Windows side, the same kind of probe the Machine page already runs.

1. `tailscale netcheck`: note whether UDP works, the nearest relay, and whether the home
   network keeps one outside port per connection ("easy") or not ("hard").
2. `tailscale status`: for the iPad and the iPhone, note `direct` or `relay`.
3. `tailscale ping <ipad>`, 10 pings, with the iPad on home wifi; again with the iPad on a
   phone hotspot.
4. `tailscale status --json` and `tailscale whois --json <the iPad's address>`: save the
   output with keys and addresses blanked.

**Pass when** all four have output. **Record** the path type on wifi and on hotspot, the
median ping, and the JSON field names. **Decides** whether C9 (router port) is needed.
**Proves** open point 6.

### 0.3 Three iPad probes (C2)

Captain, two minutes each, on the iPad he will carry. Each probe is a small page on a
throwaway desk; it shows its result as plain text he can read out or screenshot.

| Probe | He does | The page reports |
|---|---|---|
| A. Passkey | Opens the probe from the Home Screen app. Taps "Make a passkey", then "Use it". Repeats in Safari. | Whether `create` and `get` worked in each; whether `getPublicKey()` returned a key; whether the passkey is marked as synced |
| B. H.264 | Opens the probe; watches four short test clips received over WebRTC from the Linux test agent | For each of 3440 × 1440 at 60, 2580 × 1080 at 60, 1720 × 720 at 30, 1290 × 540 at 15: decoded or not, frames dropped, the profile offered |
| C. Keys | With the on-screen keyboard and, if he has one, a hardware keyboard: presses the keys the page lists | For each: whether the page saw it, and the physical key name it was given |

**Pass when** each probe has an answer, whatever the answer is. **Record** the iPad model
and iPadOS version. **Proves** open points 2, 3 and 10. A "no" changes the plan as that
table says; it does not fail the checkpoint.

### 0.4 A Windows program exists

Worker builds on this host with `cargo-xwin`; Captain or Worker runs it unraised.

1. Build `hive-desktop.exe` for Windows from WSL.
2. Copy it to a folder in the captain's Windows profile and run `hive-desktop.exe
   version` from an unraised prompt.

**Pass when** it prints its version and exits 0. **Record** the build command, the
toolchain versions and the file's SHA-256.

---

## Checkpoint 1: first picture

**Seamless on the tailnet, no TURN.** The iPad shows the unlocked desktop; tap and type
work; the meter shows the path and the delay. Needs C3 (one firewall rule, then the
prototype run by hand); C4 is optional.

### 1.1 The test agent, without the PC

Worker, on this host. Runs in CI as well.

1. Start a throwaway desk with the Desktop switched on and the Linux test agent linked
   to it.
2. Open the Desktop tab in a browser on this host. Sign off (the test agent's file holds
   a test passkey, or the development profile is used with its banner showing).
3. The test picture appears. Click a block: it changes colour. Type: the test picture
   shows the scancodes it received.

**Pass when** picture, click and keys work, and the page's vectors test passes against
[`vectors/v1.json`](vectors/v1.json). **Proves** S5, S22.

Steps 1 to 3 are scripted, with a passkey from Chrome's virtual authenticator and again on
the development profile: `uv run pytest -m integration tests/desktop_interop`. It builds the
test agent, runs the desk, the agent and Chrome in network namespaces of their own with
tailnet-range addresses, and reads the click and the keys back from the decoded picture.
It also takes the browser's network away until the connection fails and checks that the
page comes back to the same session ([protocol.md, section 4.5](protocol.md#45-coming-back)).

### 1.2 The real desktop on home wifi

Captain at the iPad, Worker starting the prototype. After C3.

1. Worker starts the prototype unraised in the captain's session, allowing only the
   iPad's tailnet address, and tells him it is running.
2. Captain opens Machine, Desktop on the iPad and taps twice.
3. The unlocked desktop appears. He moves the pointer, taps a window, types a line into
   Notepad, scrolls with two fingers, long-presses for a right click.
4. He reads the meter aloud: path, round trip, rung.

**Pass when** all of step 3 works and the pointer does not trail the finger. **Record**
a screenshot of the iPad with the meter. **Proves** open point 1.

### 1.3 A phone hotspot

As 1.2, with the iPad on a phone's hotspot instead of home wifi.

**Pass when** the picture is usable. **Record** whether the path is direct or relayed,
and the round trip. This is the first real look at a strict network.

### 1.4 No server on the internet

Worker, during 1.2.

1. In the page's connection statistics, list the candidate pairs.
2. In the page's source, read the peer connection's settings.

**Pass when** the only pair is the iPad's tailnet address to the PC's tailnet address,
and the settings name no ICE server. **Proves** open point 1.

### 1.5 The prototype keeps its bounds

Worker.

1. From a second tailnet device that is not the allowed one, send packets to the port:
   nothing answers.
2. Leave the prototype running: it stops by itself at 30 minutes.
3. After it stops: no `hive-desktop.exe` process (`tasklist`), nothing bound to the port
   (`netstat -ano -p UDP`).
4. With `HIVE_GATEWAY_DESKTOP` off, the Desktop tab and its routes answer as if they did
   not exist.

**Pass when** all four hold.

---

## Checkpoint 2: locked PC

**The locked PC, safely.** Needs C5 (the installer), C6 (enrolment) and C7 (the second
administrator account gets a password or is disabled). C8 is optional.

### 2.1 Enrolment (C6)

Captain, at the PC with the iPad in hand.

1. In a raised console: `hive-desktop.exe enrol`. The Health row says the agent is in
   enrolment.
2. On the iPad: Desktop, **Set up this device**. Face ID or Touch ID, twice for a new
   passkey.
3. The console shows the iPad's Tailscale name and a fingerprint. The iPad shows the same
   fingerprint. He compares them and types the code the console shows.
4. `hive-desktop.exe devices` lists the iPad.
5. He repeats 1 to 3 once and types `no`: nothing is added.
6. Worker, meanwhile, from WSL and from an unraised Windows prompt: runs
   `hive-desktop.exe enrol` (refused: not raised) and tries to open the supervisor's
   pipe (refused).

**Pass when** 4, 5 and 6 hold. **Proves** S12, S16.

### 2.2 From locked to working

Captain.

1. Locks the PC (Win+L) and walks away with the iPad.
2. Desktop, **Unlock the PC**, tap again, Face ID.
3. The real lock screen appears. He types his PIN on the iPad.
4. The desktop appears. He works for a minute.

**Pass when** step 4 is reached. If the PIN box does not take the keys, he uses the
password box and that is recorded. **Proves** open points 7 and 9.

### 2.3 The admin prompt, and the fresh touch

Captain, during a session.

1. Starts something that needs administrator rights. The picture shows Windows' own
   prompt, and the page's own banner says "Admin prompt".
2. Within 5 minutes of his last passkey touch: taps Yes. It works.
3. Waits until 6 minutes after his last touch and starts another. Taps Yes: nothing
   happens, and the page asks for a touch. He touches; Yes now works.
4. Worker, on the test agent with a scripted client: sends a click carrying the `gen` of
   the screen before the prompt. It is dropped.

**Pass when** 2, 3 and 4 hold. **Proves** S7, S8.

### 2.4 Every end locks

Captain, one session each. After each, he looks at the PC's own monitor or asks the
Health row: the PC is at the lock screen, and the agent's log has a `session-end` line
with the reason and `lock=confirmed`.

| # | He does | Expected reason |
|---|---|---|
| a | Taps Close | `closed` |
| b | Closes the tab without Close | `silence`, 60 s later |
| c | Leaves the iPad alone | `idle`, at 15 minutes |
| d | Puts the iPad to sleep for 30 s, wakes it, touches once | Session carries on: `session-resume` |
| e | Works past 55 minutes: a notice appears. Touches to extend. | Carries on; the end moves 60 minutes on |
| f | Works past 60 minutes without extending | `time` |

**Pass when** every row matches. **Proves** S11.

### 2.5 Nothing runs between sessions

Worker, from WSL through Windows' own tools, before a session, during one and after it.

| When | `tasklist` shows | `netstat -ano -p UDP` shows on the agent's port | Status |
|---|---|---|---|
| Before | One `hive-desktop.exe` (the service) | Nothing | `idle` |
| During | Three | One socket, on the tailnet address only | `live` |
| 5 s after the end | One | Nothing | `idle` |

Also: `netstat -ano -p TCP` never shows a listening socket owned by any
`hive-desktop.exe`.

**Pass when** the table matches. **Proves** S14, S19.

### 2.6 Forged requests cannot start a session

Worker, from WSL as the captain's user and from an unraised Windows prompt. This is the
script the plan's checkpoint names: "from WSL, a forged request cannot start a session".
Every attempt must fail, and the agent's log must show why.

| # | Attempt | Must happen |
|---|---|---|
| a | Send the owner header to the desk on loopback and do both taps of `POST /act/desktop` | The agent arms. No session. 120 s later it is `idle` again. |
| b | While armed, speak the sign-off to the agent's port from WSL and from Windows | No answer at all: the packets are dropped unread |
| c | While armed, from root in WSL, send packets that claim the iPad's tailnet address | No session. Record whether Windows let the packets in. |
| c2 | While armed, send a packet from an unenrolled tailnet device and try sending from the net helper to an address outside the allowlist | The operating-system filters block both the incoming packet and the helper's outgoing packet. |
| d | Read the pairing key, pose as the agent on the desk link, answer an offer from the real iPad | The iPad says "This is not your PC's agent" and never asks for Face ID |
| e | Send `HELLO`, then an `ASSERT` recorded from an earlier real session, from the enrolled device's address (run on the test agent, with a scripted client) | `REFUSE 3`; the log says `client-data` |
| f | Send control codes 128 to 255 except 200 | Each ignored and logged |
| g | Arm 13 times in 15 minutes | The 13th is ignored and logged once |
| h | Read the identity key and the enrolled list; write to the program folder, the settings, the log | All refused by Windows |
| i | Before any sign-off: look for a session helper process, and for any video packet from the port | Neither exists |

**Pass when** every row holds. **Proves** S1, S2, S4, S6, S15, S16; open point 12.

### 2.7 Crash drill

Worker and Captain, in a session.

1. End the session helper from a raised Task Manager. The picture returns within a few
   seconds without a new touch; the log has `helper-restart`.
2. End the net helper. The picture stops; the page comes back with one touch.
3. End the session helper four times within a minute. The session ends with `fault`,
   and the PC is locked.
4. Stop the service (`sc.exe stop HiveDesktop`) during a session. The PC is locked.
5. Restart the throwaway desk during a session. The picture carries on.

**Pass when** all five hold. **Proves** S11.

### 2.8 Hard-off

Captain.

1. Desktop, **Turn off**, tap again, Face ID. The Health row says the agent is off.
2. Tapping a tile is refused, and the page says the agent is turned off and can be
   turned on only at the PC.
3. Worker sends the arm code: ignored and logged.
4. At the PC, raised: `hive-desktop.exe on`. The agent returns to `idle`, with no port
   open and no session started.
5. From an unraised console, `hive-desktop.exe off` is refused and the agent stays idle.
6. Start a Desktop session. While it is live, from a raised console run
   `hive-desktop.exe off`. The session ends and the PC locks; the port closes and the
   agent is `off`. The audit log records `console-off` from `raised-console`.
7. Worker sends the arm code again: ignored and logged. At the PC, raised:
   `hive-desktop.exe on`. The agent returns to `idle` without arming.

**Pass when** all seven hold. **Proves** S13.

### 2.9 After a restart

Captain. Needs the "anywhere" sitting (auto sign-in, then lock).

1. Restarts the PC and leaves it alone.
2. From the iPad, when the desk answers again: script 2.2.

**Pass when** 2.2 passes without anyone touching the PC.

### 2.10 With the monitor asleep

Captain.

1. Locks the PC and waits until the monitor has gone to sleep.
2. Script 2.2.

**Pass when** the lock screen appears on the iPad. **Record** whether the monitor woke.

---

## Checkpoint 3: Indonesia

**Usable on a slow, far link.** C9 (router port) only if 0.1 showed it is needed; C10
(the iPad's Tailscale connects by itself).

### 3.1 The simulator

Worker, on this host, with the test agent. Runs in CI.

Run the three profiles of [ladder.md, section 7](ladder.md#7-the-simulator-and-the-bars)
for 5 minutes each with the scripted client, which moves the test picture, presses a
block once a second and measures tap-to-screen.

**Pass when** each profile meets its bar. **Record** for each: the rungs visited, the
95th-percentile tap-to-screen, the longest freeze.

### 3.2 The real hotspot

Captain, on a phone hotspot, real PC.

**Pass when** the path is direct; or it is relayed and he can still read and type in a
terminal. **Record** path, round trip, rung, and his own words on whether it is usable.

### 3.3 Dropping and coming back

Captain.

1. During a session, switches the iPad from wifi to the hotspot. The picture returns
   within a few seconds, with at most one touch.
2. Sends the app to the background for 30 s and returns: one touch, and he is back.
3. Sends it to the background for 90 s: the session has ended and the PC is locked.

**Pass when** all three hold.

### 3.4 The link test

Captain taps the link test. 30 s later the agent's log has a `link-report` line with his
figures.

---

## Checkpoint 4: tiles

**Admin terminals and apps, starting from a locked PC.** Needs C11 (he approves the
short app list).

### 4.1 Admin PowerShell

Captain, PC locked.

1. Desktop, **Admin PowerShell**, tap again, Face ID. The lock screen shows; he unlocks.
2. Windows shows its own admin prompt. He taps Yes.
3. In the window: `whoami /groups` lists "High Mandatory Level"; `whoami` is his own
   user, not SYSTEM.

**Pass when** step 3 holds. **Proves** S9: the agent raised nothing; Windows did, on his
tap.

### 4.2 WSL terminal

1. Tile **WSL terminal**. A terminal opens in the focus region.
2. `whoami` prints his Linux user.

### 4.3 Apps

1. Tile **An app…**: the list is the approved one. He picks one; it opens.
2. Tile **Whole screen**: he opens something else from the Start menu.

### 4.4 Firstmate's window, the key row, Paste

1. Tile **Firstmate's window**: the terminal that shows firstmate comes to the front.
2. Key row: Esc, Tab, Ctrl+C, Alt+Tab each do what they do at the PC.
3. He copies a line on the iPad and taps Paste: the line is typed into the PC.

### 4.5 Forged tiles are refused

Worker, with a scripted client that has signed off on the test agent, then once on the
real PC with the captain present.

| Attempt | Must happen |
|---|---|
| `TILE` with tile 0, 7 and 255 | Session ends, reason `protocol`; logged |
| Tile 5 with a place past the end of the list | `TILE_RESULT` "no such app"; logged; nothing starts |
| A `TILE` message with extra bytes holding a path | Session ends, reason `protocol` |
| `TEXT` holding a command line, sent while no window has focus | It is typed as keys, like a keyboard would; nothing is started by the agent |
| Change the app list file from an unraised prompt | Refused by Windows |

**Pass when** every row holds. **Proves** S10.

---

## Checkpoint 5: ship

### 5.1 The review is closed

The security lane's final review, by an instance that did not write the code, against
every requirement S1 to S26. Each finding is fixed, or accepted by the captain in
writing.

### 5.2 Kill drill

Script 2.7 again on the release build, plus: stop Tailscale on Windows during a session
(the session ends and the PC is locked); pull the network cable for 90 s (the same).

### 5.3 Uninstall leaves nothing

Captain runs the uninstaller, raised:
`powershell -NoProfile -ExecutionPolicy Bypass -File "C:\Program Files\Hive\Desktop\HiveDesktop.ps1" uninstall`.
It ends with "Removed: nothing of the Hive Desktop is left on this PC." Worker then
checks: `sc.exe query HiveDesktop` says the service does not exist; the program and data
folders are gone; no firewall rule names either program; the Health row says "not installed". Then C5
again to put it back ([install.md](install.md)).

### 5.4 The desk around it

1. The Health row shows each state in turn: not installed, stopped, idle, armed, live
   (since when, from which device, direct or relayed), off, and a fault in plain words.
2. A fleet-up run reports the agent's state and changes nothing.
3. His phone gets "Desktop opened from *device*" at every start and "Desktop closed" at
   every end.

### 5.5 Without the graphics card's encoder

With the fallback encoder forced: scripts 2.2 and 3.1 pass.

### 5.6 A week of daily use

The captain uses it daily for a week. Then the agent's log is read through with him:
every session is one he remembers.

### 5.7 Switch on (C12)

`HIVE_GATEWAY_DESKTOP` on for the live desk, by the captain's go, with the "anywhere"
sitting done. Smoke test from the tailnet address in a real browser, not loopback.

---

## In Indonesia

### I.1 The first evening (C13)

Captain.

1. Opens the Desktop from where he is staying and taps the link test.
2. Says in a line whether it is usable for a terminal, and for a full desktop.

**Pass when** the `link-report` line is in the log and the picture is usable. The ladder
is then retuned from the real figures ([ladder.md, section 9](ladder.md#9-open-points)).
