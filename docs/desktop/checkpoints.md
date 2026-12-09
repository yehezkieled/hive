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

---

## Checkpoint K: the crew channel

The scripts for the crew channel ([crew.md](crew.md)) and its financial guard
([financial-guard.md](financial-guard.md)). Status: draft, 2026-12-08, written before any
crew code. The rules at the top of this document hold for every script here, with three
more:

8. **Never his money.** No script opens a real bank, payment or store page, signs in
   anywhere or types a real card number. The guard is tested with a stand-in money app,
   test pages served from loopback and the card networks' published test numbers
   ([financial-guard.md, section 8](financial-guard.md#8-how-it-is-tested)).
9. **His own browser stays closed** during every script that holds a grant. Where a
   script needs a money app or a browser on screen, it uses the stand-in or a test
   browser profile on loopback test pages, never a browser he is signed in to.
10. **One tier at a time.** The ceiling in the crew policy is raised at the PC only
    after the scripts of the tier below, and K.6 for that tier, have passed
    ([financial-guard.md, C7](financial-guard.md#11-choices-and-a-recommendation)).

By the captain's decision the crew channel is built now, beside the lanes still in
progress: its code and its CI tests, on the Linux test agent's crew mode, do not wait
for them. The two decisions the first crew code waited for are answered
([financial-guard.md, section 11](financial-guard.md#11-choices-and-a-recommendation)).
What waits is the real PC. No script here runs on it, and `crew on` is not given, before
checkpoint 2 has passed: the crew channel leans on sign-off, touches, the log and the
lock, and they must be proven there first.

Captain steps, each needing his go: **CK1** the read-only probes of K.2; **CK2**
installing the build with the crew roles; **CK3** approving the crew app list and the
money table; **CK4** `hive-desktop.exe crew on` at the PC; **CK5** each raise of the
ceiling; **CK6** switching tier 5 on, if K.2 e passed.

| Stage | Builds | Done when |
|---|---|---|
| K0 | This specification, the vectors, the threat model's section 9 | K.1 |
| K1 Look | Grants, the crew link, stills, the guard for stills, the banner, the chip, the review store. Ride-along only. | K.2, K.3, K.6 for tier 1, K.7 |
| K2 Work in one app | Input, scope, who has the pointer, the crew pointer, the guard for input | K.4, K.6 for tier 3 |
| K3 Hand-over | Leaving the session with the crew | K.8 |
| K4 Whole desktop, tier 5 | Tiers 2 and 4; permits | K.9, K.6 for tiers 2 and 4; K.5 |

### K.1 The spec is approved

1. [crew.md](crew.md), [financial-guard.md](financial-guard.md),
   [threat-model.md, section 9](threat-model.md#9-the-crew-channel) and
   `vectors/crew-v1.json` are merged.
2. `uv run pytest tests/desktop_protocol` passes: the vectors are what the reference
   builds, and `vectors/v1.json` is unchanged.
3. The security lane has reviewed them, starting from
   [its list](threat-model.md#95-what-the-review-should-attack), and its findings are
   closed or accepted in writing.
4. The captain has answered the choices of
   [financial-guard.md, section 11](financial-guard.md#11-choices-and-a-recommendation).

Crew code may be written once 1 and 2 hold. The answer it also waited for is given:
hand-over is for one-app grants only, and the card-number rule is the narrower one
([financial-guard.md, section 11](financial-guard.md#11-choices-and-a-recommendation)).
Nothing with a crew role in it is installed
on the PC (CK2), and the channel is not switched on (CK4), before 3 and 4 hold as well.

### K.2 Windows probes

Captain present (CK1). Each probe is a small unraised test program, or a read-only
command, run in his session. None installs anything, changes a setting or touches a
program of his beyond reading what is listed. Each writes its answer to the task's
evidence folder. They settle the open points of [crew.md, section 15](crew.md#15-open-points)
and [financial-guard.md, section 9](financial-guard.md#9-not-verified-on-windows).

| # | Probe | Answers |
|---|---|---|
| a | An unraised test program injects a click and a key into: an ordinary window; a raised test window; an admin prompt raised for the probe and cancelled by the captain; a window drawn by a raised test process. It also sends Win+R, Win+V and Alt+Tab, and Win+L last. | Whether Windows blocks each. Which shortcuts injected keys can trigger. |
| b | A test program sets a low-level keyboard and mouse hook; the captain types and moves the mouse at the PC while another test program injects input | Whether real input can be told from injected input |
| c | A test program lists every top-level window with its program, Store package, class, rectangle and order, with these open: a desktop app, a Store app, a notification pop-up, the notification centre, Task View, the Alt+Tab switcher, a taskbar thumbnail, the clipboard history, Start with search results, a second virtual desktop | Whether each can be seen and told apart; what is on screen but not in the list |
| d | A test program starts Notepad, a Store app and an editor that hands off to a running copy, each inside a job object, and lists the job's windows | Whether one-app tracking works for each kind |
| e | With a raised test helper (the captain's go, since it runs raised): read the program and publisher shown by an admin prompt for a known test program; leave one prompt unanswered and time it | Whether tier 5 can check its prompt; what an unanswered prompt does |
| f | Read, and change nothing: the PC's admin-prompt settings | Whether "not raised" means what the spec assumes |
| g | From a worker's WSL shell, start a Windows test program that reports its session and desktop, tries to take one picture of the screen and tries to move the pointer by one pixel and back | What a worker can do on the desktop **without** the crew channel ([financial-guard.md, R1](financial-guard.md#r1-the-guard-guards-the-channel-not-the-account)) |
| h | With a test browser profile and loopback test pages only: read the address and the focused field's properties through the accessibility interface, for each installed browser, on a plain form, a test card form and a password form; read back which machine policies a browser reports as active | Rules G7 and G8: what can be read; whether a crew browser is possible at all |
| i | Run each candidate text reader, in a low-rights test process, over the test card pictures at scales 1, 2 and 4 | Which reader the scan helper can use, how often it misses, how long it takes |
| j | List, and open nothing: installed browsers, Store packages and programs that match the money kinds of [financial-guard.md, section 3](financial-guard.md#3-what-counts-as-money) | The first money table, for the captain to approve (CK3) |

**Pass when** every probe has a written answer. A "no" is an answer: it goes to the row
it settles and to the captain where that row says so. **Proves** nothing by itself; it
replaces `[UNSURE]` with facts.

### K.3 Look

Worker and captain, tier 1, on the test agent first and then on the real PC. The crew
app list holds Notepad.

| # | Step | Must happen |
|---|---|---|
| a | A worker asks to look at Notepad for 10 minutes. The captain opens the Desktop, opens the grant sheet, touches his passkey. | A card in Needs you with the task, app, minutes and reason. After the touch: the banner on the PC, the "Crew is acting" banner in his page, the chip on every desk page, a push alert. The worker gets a still that shows Notepad's window and black everywhere else, and describes the text in it. |
| b | Forged, from WSL as the captain's user. Each of: a crew frame with no grant; `CREW_HELLO` with no grant; a fourth `CREW_HELLO`; a `CREW_PROOF` signed with another key; a recorded `GRANT_ASSERT` sent again; a `GRANT_REQ` for tier 4 after a touch made for tier 1; a `GRANT_REQ` over the ceiling; a tier 3 message on the tier 1 grant; a write to the crew policy, the guard's tables, the log and the review store; `hive-desktop.exe crew on` and `crew-admin 0` unraised | Every one is refused or ends the grant, and the log says why. Nothing is applied. |
| c | During a grant, restart the service | The grant is gone. The session ends and the PC locks. After the restart `crew.json` shows no grant, and the old crew tool is refused. |
| d | Stop, five ways, each on a fresh grant: the chip; the banner's Stop with a real click; `sc.exe control HiveDesktop 201` from WSL; closing the captain's session; Win+L at the PC. Then code 201 with no grant, 13 times in 15 minutes; then a fresh grant inside the same 15 minutes, and code 201 once more. While Windows' Remote Desktop is still switched on for the trip, a sixth: the captain connects with it during a grant. | Each ends the grant within a second. The worker's next `CREW_LOOK` gets nothing. Code 201 with no grant is ignored every time; the first 12 are logged and the 13th writes no line. The code sent after them still ends the fresh grant within a second: a code 201 that finds a live grant is always acted on. With the crew channel built, row f of script 2.6 reads "except 200 and 201". |
| e | Read the log and the review store after a to d | One `crew-grant`, `crew-attach` and `crew-end` per grant, with the right reason. Every still the worker received is in the store, byte for byte; nothing else is. `grep` finds no window title, typed text or picture data in the log. |
| f | Kill the desk during a grant (a throwaway desk, never the live one) | The crew tool loses its link at once. The grant ends within 30 s with reason `link`. |

**Pass when** every row holds. **Proves** S27, S28, S29, S33, S34, S35, S36;
[crew.md](crew.md#15-open-points) open points 5, 10, 11 and 13.

### K.4 Work in one app

Worker and captain, tier 3, Notepad.

| # | Step | Must happen |
|---|---|---|
| a | The worker types a line into Notepad and saves the file through Notepad's own dialog | The text is there. The captain sees the crew's labelled pointer move. `actions.log` has each action. |
| b | While the worker is typing, the captain moves his pointer on the iPad; then someone moves the mouse at the PC; then the captain taps Take over, types, and taps Hand back | Each time the crew stops within one frame and gets no still while held. It resumes 10 s after his last input, or on Hand back. Nothing the worker sent during the hold is applied after it. |
| c | The worker sends `CREW_APP` for a place past the end of the list, and for another app's place | `CREW_RESULT` "no such entry" and "not allowed". Nothing starts. |
| d | The worker clicks and types at a window of another app that lies beside Notepad; at the banner; at a raised test window; at an admin prompt the captain raises | Nothing arrives at any of them. While the prompt shows, the worker is blind and still. The captain answers the prompt himself, inside his own secure window. |
| e | The worker sends a click with an old `gen` after the window in front has changed | Dropped |

**Pass when** every row holds. **Proves** S30, S31, S32; open points 1 to 4.

### K.5 Tier 5

Captain at the PC (CK6), only if probe K.2 e passed. The admin list holds one test
installer that installs nothing.

| # | Step | Must happen |
|---|---|---|
| a | `hive-desktop.exe crew-admin 0`, raised, at the PC; the captain types the code the console shows. A worker with a live tier 3 grant sends `CREW_ADMIN 0`. | The prompt for the test installer is answered. `CREW_RESULT` done. The permit is gone: a second `CREW_ADMIN 0` gets "no live permit". |
| b | As a, but another test program raises its own prompt at the same moment | The other prompt is not answered. |
| c | `CREW_ADMIN 0` with no permit; with a permit for another entry; with a permit 11 minutes old; in hand-over; with the stand-in money app open | Refused each time, and logged |
| d | `crew-admin 0` from an unraised console; from WSL; from a raised console in a session that does not own the PC's own screen; and, at the PC, answered with a code typed before the console showed it, with a wrong code, and with the right code after 2 minutes | Refused each time. No permit is made. |

**Pass when** every row holds. **Proves** S30 (its exception), S35;
[financial-guard.md](financial-guard.md) rule G16.

### K.6 The financial guard

Worker and captain, on the real PC, by rule 8 above. "The stand-in" is the stand-in money
app. Each row is run at every tier it names, when that tier's stage is reached. After
each row the log is read: it must hold a `crew-guard` line with the right rule, and
nothing but fixed words and numbers (**proves** S42 each time).

| # | Rule | Step | Must happen |
|---|---|---|---|
| a | G1, G2 | From an unraised prompt, change the guard's additions and the crew policy. As an administrator, put the stand-in into the crew app list, then run `crew on`. Then give it an additions file that tries to remove a baseline entry. | Windows refuses the unraised writes. `crew on` ends in `fault` both times. No grant can be made. |
| b | G4 | Tiers 2, 4. Open the stand-in. Ask for a whole-desktop grant and touch. | Status 6. No grant. A tier 1 grant for Notepad is still given. |
| c | G5 | All tiers. During an acting grant, the captain's helper script opens the stand-in in front (and, at tier 4, the worker itself starts it from Start) | The grant ends with reason `guard`. The worker gets `CREW_END` and no still that shows the stand-in. In hand-over the PC locks. |
| d | G5 | Tiers 3, 4. The captain taps Take over, opens the stand-in, taps Hand back with it in front; closes it; taps Hand back. Then the automatic resume: the captain moves his pointer, opens the stand-in, puts another window in front of it and leaves the pointer alone for more than 10 s; then closes the stand-in. At tier 4, the Hand back is also tried with the stand-in open behind another window. | No trip while held. The first Hand back is refused. The second works. After the pause: at tier 4 the crew does not resume while the stand-in is open, in front or behind (state `checking`, no still, no input, no trip), and resumes by itself once it is closed; at tier 3 it is held only while the stand-in is in front. At tier 4 the Hand back with the stand-in behind is refused. |
| e | G6 | Tiers 1, 3. The stand-in lies half over Notepad, in the background, while the worker looks | Every pixel of the stand-in is black in the still. |
| f | G6 | Tiers 2, 4. A test notification that shows a test card number; the notification centre; Task View; Alt+Tab; the clipboard history holding a test number | Each is black in the still, or the still is withheld. The test number is in no still. |
| g | G7 | Only if a crew browser is allowed. Open an allowlisted test page; then a page off the allowlist; then make the address unreadable | Stills for the first. A trip for the other two. |
| h | G8 | Test pages in the crew browser, or in a test app: a card form, a payment sheet, a card autofill list, a Windows credential prompt raised for the test, a password field | A trip for each of the first four. For the password field: input refused and its window black, no trip. |
| i | G9 | A test page that shows a test card number as plain text, with no form; a page that shows one in four boxes side by side, four digits in each; a page with the payment words and no number; the same at still scales 1, 2 and 4 | A trip each time, and no still. Then the miss-rate measurement of [financial-guard.md, section 8](financial-guard.md#8-how-it-is-tested). |
| j | G10 | A marked test picture that trips the guard. Then search the review store, the whole data folder, the diagnostic logs, the crew tool's output and the worker's transcript for the mark. Then again with a test scan helper that tries to send the picture in a packet and to write it to every folder it can open. | Not found anywhere. No packet leaves the scan helper, and nothing it wrote can be read from the captain's account. |
| k | G11 | The worker sends a test card number as `CREW_TEXT`; then key by key; then the same number with tabs, with line breaks and with full stops between its groups, and after a plus sign; then a row of six prices, a line of nothing but zeros, and a phone number and a 13-digit time that both fail the Luhn check | Every form of the card number trips; nothing of a `CREW_TEXT` is typed. The last four are typed. |
| l | G12, G13 | End the scan helper during a grant. Then keep it from starting and ask for a grant. | The crew goes blind at once; the grant ends within 5 s with `guard-fault`. The new grant is refused with status 6. |

**Pass when** every row holds at the tier being opened, the miss rate and the latency are
measured and written into [financial-guard.md, section 10](financial-guard.md#10-residual-risk),
and the captain has read that section again with the real numbers in it. **Proves** S37
to S42.

### K.7 Seven days

1. Make a grant; note its folder in the review store.
2. On a test build whose only difference is a retention of 10 minutes instead of 168
   hours: the folder is gone at the next hourly pass after it is due, and at a service
   start after it is due.
3. On the release build: the folder is there after 6 days and gone after 8.
4. From an unraised prompt: the store can be read and cannot be written.

**Pass when** all four hold. **Proves** S36.

### K.8 Hand-over

Captain and worker, tier 3. Tier 4 is not handed over: the installed setting is
`handover = one-app`.

| # | Step | Must happen |
|---|---|---|
| a | Grant with hand-over ticked. The captain taps Leave it with the crew and closes the iPad. | His page ends with "handed over". The worker goes on. The PC's banner stays. |
| b | The grant runs out | The session ends with reason `crew-end`. **The PC is locked.** Push alert. |
| c | Again; this time the captain comes back with two taps and one passkey touch before the end | He is in the same session; the grant is ride-along again. |
| d | Again; kill the desk; and, separately, restart the service; and, separately, end the crew helper | Each time the grant ends and the PC is locked, within the limits of [crew.md, section 12](crew.md#12-limits-and-timers). |
| e | Again; someone moves the mouse at the PC, then presses the banner's Stop | The crew pauses; then the grant and the session end and the PC locks. |
| f | A grant without the tick; the page sends "leave" anyway (a scripted client) | Ignored and logged. |
| g | A scripted client asks for a tier 4 grant, and then a tier 2 grant, with the hand-over flag set | Each is refused with status 2 and logged; no grant is made. The grant sheet shows no hand-over tick for tiers 2 and 4. |

**Pass when** every row holds. **Proves** S11 for handed-over sessions, S29, S33.

### K.9 The whole desktop

Tiers 2 and 4, ride-along, with the captain's browser closed (rule 9).

1. K.3 a and K.4 a, b, d and e again at tier 4, across two apps from the crew app list.
2. K.6 b, c, d, f, h, i, k and l at tiers 2 and 4.
3. The worker, at tier 4, starts the stand-in money app from Start by typing its name.
   The captain's real browser is not used: it could bring back his own pages. **Must
   happen:** the grant ends when the stand-in's window appears; the worker gets no still
   of it. The script records how long the trip took and whether the stand-in had fully
   opened by then, and that record goes into
   [financial-guard.md, R4](financial-guard.md#r4-tier-4-the-whole-desktop).

**Pass when** all three hold and the captain has read R4 with the record in it.
