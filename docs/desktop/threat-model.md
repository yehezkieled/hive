# Desktop threat model

What the Desktop has to be safe against, what each attacker can and cannot do, and the
rules a reviewer checks the code against. It goes with [protocol.md](protocol.md), which
says how each rule is kept.

Status: draft, 2026-12-07, written before any product code and before the security
lane's first review. Anything not checked against a file, a command, a document or a
source is marked `[UNSURE]`.

## 1. What is protected

The PC's screen and keyboard. They reach everything on the PC: files, signed-in accounts,
administrator rights.

The bar, from the build plan (section 9.1): **as safe as the locked PC in the captain's
house plus his own Tailscale account.** Not "as safe as the desk": the desk's owner check
has a known limit ([section 3](#3-why-the-desk-cannot-be-the-lock)).

Also protected, in this order after the first:

| Asset | Why it matters |
|---|---|
| The right to open a session | It is the keyboard |
| The right to answer the lock screen and admin prompts | It is administrator rights |
| The enrolled list (devices and passkey public keys) | Whoever can add to it can open sessions |
| The agent identity private key | Whoever holds it can pose as the PC to the captain's device |
| The session keys | Whoever holds them during a session holds the keyboard |
| The picture | Shows whatever is on the screen |
| The agent's audit log | It is how misuse would be noticed. The agent does not run without it: when a line cannot be written it faults with `settings`, arms nothing, and ends a live session with the PC locked (protocol.md 12.4) |
| Being able to connect at all while abroad | The reason the Desktop exists |

## 2. Trust boundaries

```
 the internet | the tailnet                 | the PC
              |                             |
              |  enrolled device (iPad)     |  Windows, as SYSTEM:  supervisor, session helper,
              |   browser, desk page        |                       Tailscale
              |   passkey (device unlock)   |  Windows, low rights: net helper
              |                             |  Windows, as the captain (not raised): anything
              |  other tailnet devices      |    he runs, and WSL
              |                             |  WSL, as the captain: the desk, firstmate,
              |                             |    workers, any agent gone wrong
```

| Boundary | Guarded by |
|---|---|
| Internet to tailnet | Tailscale (WireGuard, the captain's Tailscale account). Not ours; assumed. |
| Tailnet device to the agent's UDP port | Operating-system packet filters for the net-helper process allow bidirectional UDP only with allowlisted addresses on the Tailscale interface, and its loopback link to the desk; the helper's own source-address drop is a second layer |
| Network bytes to SYSTEM | The net helper parses unsealed network messages at low rights and sends bounded typed records; SYSTEM rechecks lengths and performs cryptographic checks. The supervisor treats the helper's address report only as a hint, checks it against its own allowlist and asks Tailscale directly. |
| The captain's own user (WSL and Windows) to SYSTEM | One service control code with no data; files the user cannot write; a pipe only administrators can open. Nothing the user writes is read by a SYSTEM process. |
| The desk to the agent | The agent takes nothing from the desk on trust. The desk carries an offer and an answer to the net helper, and that is all. |
| A person to a session | An enrolled device and a passkey touch, both checked by the supervisor |

## 3. Why the desk cannot be the lock

The desk decides "this is the owner" from a loopback connection plus a header that
`tailscale serve` adds (`src/hive/gateway/auth.py`). Any program on the PC that can open
`127.0.0.1:8480` can send that header itself; `deploy/windows/README.md` says the same of
the admin helper. That is acceptable for a fixed list of safe verbs. It is not acceptable
for a keyboard.

So the desk's two taps are the outer layer: they stop accidents, drive-by requests and
floods. The lock is on the Windows side, in a SYSTEM service that nothing running as the
captain can imitate, change or read the secrets of.

## 4. Attackers

For each: what they start with, what they can do, what stops them, what is left.

### 4.1 A stranger on the internet

Starts with nothing. The agent's port exists only on the PC's tailnet address, and only
while armed. The desk is published by `tailscale serve` to the tailnet only.

- **Cannot** reach the agent or the desk at all.
- **Left:** whatever Tailscale itself leaves. A break of the captain's Tailscale account
  is [4.6](#46-someone-who-takes-over-the-captains-tailscale-account).

### 4.2 Another device on the tailnet

A device the captain owns but has not enrolled, a tagged device, or a device shared into
the tailnet.

- **Can** reach the desk as far as the desk's own owner check lets it. **Can** send
  packets to the agent's port while it is armed.
- **Stopped by:** operating-system packet filters permit the net-helper process to
  exchange UDP in either direction only with allowlisted addresses on the Tailscale
  interface and to use its loopback desk link. The low-rights helper also drops packets
  from addresses outside that allowlist before parsing them. The supervisor checks its
  own allowlist, then asks Tailscale who owns the helper-reported address hint; a tagged
  or shared-in device never passes, enrolled or not.
- **Left:** a device of the captain's own that is not enrolled can ask the desk to arm, as
  the captain can. It gets a port that does not answer it.

### 4.3 A program running as the captain, in WSL or in Windows

The main attacker this design is built against: an agent gone wrong, a compromised
dependency, a malicious script. It runs as his user, not raised. It can read and change
the desk's code and data, send the owner header to the desk, read the pairing key, send
the arm code to the service, and read the status file and the audit log.

| It tries to | What happens |
|---|---|
| Arm the agent | It can. Arming opens a port reachable only from allowlisted devices under operating-system filters; the helper also drops disallowed sources. It speaks only the sign-off and closes after 120 s. |
| Arm again and again | Limited to 12 in 15 minutes by the supervisor. Each one is in the log. The desk's own limit (6 opens in 15 minutes) can be filled, which refuses the captain for up to 15 minutes. Denial of service by a program on the PC is out of scope ([section 7](#7-out-of-scope)), as it is for the desk today. |
| Connect to the armed port itself | Its packets come from the PC's own address or from WSL's. The operating-system filters admit only allowlisted peers; the PC's own node never passes the supervisor's device check. |
| Send packets that claim the iPad's tailnet address | The operating-system filters bind the net helper's UDP exchange to allowlisted addresses on the Tailscale interface in both directions; WSL cannot open a path to an unallowed address through the helper. The helper's address report is only a hint, which the supervisor checks against its own allowlist and Tailscale Whois. Checkpoint 2 tries an unenrolled source and helper egress to an unallowed address. |
| Pose as the agent on the desk link (it has the pairing key) | It can answer an offer with its own answer. The client then meets a "PC" that cannot sign with the agent identity key, says "This is not your PC's agent", and never asks for the passkey. Net effect: a refused session. |
| Replay or reuse a passkey answer | Every answer signs a value that covers both sides' fresh keys and nonces, the agent's identity and the origin. It fits one connection once. |
| Enrol its own device or passkey | Enrolment opens only from a raised console at the PC and ends with the captain typing, in that console, the fresh code it shows. The supervisor refuses both from any other session, such as Remote Desktop. |
| Turn the agent off for good while he is abroad | A hard-off through the desk needs a passkey touch, and the console `off` needs a raised console, which this attacker does not have. Stopping the service (`sc.exe stop`) it can do; that is denial of service, and `sc.exe start` or a fleet-up run undoes it. |
| Read the secrets | The identity private key and the enrolled list are readable only by SYSTEM and administrators. |
| Change the program, the settings, the app list or the log | All are writable only by SYSTEM and administrators. |
| Open the supervisor's command pipe | Administrators and SYSTEM only. |
| Pose as the service on the command pipe (stop the service, make a pipe of the same name, start the service) so that a raised `off` or `revoke` seems to work | The raised command asks Windows which process made the pipe and sends nothing unless it runs as LocalSystem; it reports the failure and exits non-zero. The service, finding the name taken, faults with `settings` and does not arm. Net effect: denial of service, visible in the status. |
| Keep the command pipe busy so `off` cannot get through | It cannot open the pipe. A raised command holds the pipe only for one request and its reply, so a console left waiting in `enrol` does not block `off`. |
| Feed the supervisor crafted input | The attacker cannot write the supervisor's pipe. Network bytes are parsed by the low-rights helper into bounded typed records; the supervisor rechecks lengths and performs the cryptographic checks itself. |
| **Change the desk's page so that the captain's own browser misuses a live session** | **It can.** This is the risk that stays: [section 6](#6-the-risk-that-stays). |

### 4.4 Someone holding the captain's device

- **Unlocked iPad, not him.** Can open the Desktop tab and tap tiles. The passkey asks for
  Face ID, Touch ID or the device passcode. Someone who knows the iPad's passcode passes:
  iPadOS accepts the passcode in place of the face or finger. The bar is "his device and
  its unlock". Then the Windows lock screen still stands, because a session begins and
  ends locked; an attacker who also knows the Windows PIN has everything, as he would at
  the PC.
- **A session left open on the iPad.** Idle ends it after 15 minutes; a tab that is closed
  or suspended ends it after 60 s; the length limit ends it after 60 minutes unless a
  passkey touch extends it. Answering the lock screen or an admin prompt needs a passkey
  touch in the last 5 minutes.
- **A lost or stolen iPad.** Remove the device from the tailnet in Tailscale's admin
  console, from any browser: the supervisor re-checks every 60 s during a session and at
  every arm, so the device is shut out within a minute, with no visit to the PC. Removing
  it from the enrolled list (`hive-desktop.exe revoke`) needs the PC and can wait.
- **Left:** a passkey kept in iCloud Keychain is as safe as the Apple account. A second
  device of the captain's can hold the same passkey, but it still has to be enrolled at
  the PC as a device before it passes the device check.

### 4.5 Someone at the PC

Whatever the lock screen allows, as today. The agent adds no local door: no port on
loopback, no listening pipe for unraised users, no hotkey. During a session the physical
monitor shows what the captain does `[UNSURE]`, and the keyboard and mouse at the PC
still work; a person in the room can watch and interfere. A privacy screen is a later
extra. This is stated to the captain, not solved.

### 4.6 Someone who takes over the captain's Tailscale account

Can add their own device to the tailnet as the captain's user. That device is not
enrolled, so it fails the device check, and it has no passkey. They **cannot** open a
session. They can reach the desk as the owner, with everything the desk allows today
(that is the desk's own threat model, not this one), and from there the position of
[4.3](#43-a-program-running-as-the-captain-in-wsl-or-in-windows) as far as the desk's
verbs go.

### 4.7 A compromised net helper

The part that parses packets, so the part most likely to have an exploitable flaw.
Operating-system filters permit the net helper's UDP traffic only with addresses in the
supervisor's allowlist, in both directions. The helper runs at low rights and cannot
change the filters; it also drops other source addresses itself.

- **Can** see and change the picture. **Can** drop, delay and reorder messages, end the
  session, and report the wrong address for one of two enrolled devices (which can make
  the audit name the wrong device).
- **Can** use the desk as the owner, not only lie to it over the link. Its filters permit
  TCP to the desk on loopback, and the desk takes a loopback peer with the
  `Tailscale-User-Login` header as the owner ([section 3](#3-why-the-desk-cannot-be-the-lock));
  the captain's login is not a secret. So it can do whatever the desk lets the owner do,
  such as talking to the first mate, or the Terminal page when that is on. Nobody gains
  power from this: only allowlisted tailnet addresses reach the helper (enrolled devices,
  or any device of the captain's user during the 10-minute enrolment window), and whoever
  holds such a device already reaches the desk as the owner through `tailscale serve`, as
  in [4.6](#46-someone-who-takes-over-the-captains-tailscale-account).
- **Cannot** read or forge session input or tile requests: it holds no session key and
  sealed frames are authenticated by the supervisor before their contents are
  read. It holds none of the agent's keys, including the pairing key; its DTLS key pair
  and per-connection SRTP keys protect picture transport only, do not start a session
  and authorize nothing. It can ask the supervisor for the labelled desk-link proof,
  but receives no ack computation and cannot use the supervisor to compute another
  value. It cannot hand SYSTEM a format to decode: all unsealed messages are parsed at
  low rights into typed, fixed-size records, whose lengths the supervisor checks again.
  It cannot admit an unenrolled device, including one holding a synced copy of the
  passkey: operating-system filters enforce the allowlist in both directions, and the
  supervisor checks the reported address only as a hint against its own allowlist and
  Tailscale Whois. **Cannot** start a session: the supervisor does that after its own
  checks. **Cannot** touch the screen, input, enrolled list, identity key or OS filters:
  it runs at low rights without those handles. **Cannot** stall the supervisor by not
  reading: the supervisor writes to it from a bounded queue on a thread of its own and,
  when the queue fills, ends it and counts a helper fault itself, without waiting for
  its pipes to close; the relay writes the picture to it on a thread of its own, and the
  supervisor drops that pipe without waiting for a write in progress. **Cannot** leave a
  process behind to hold its pipes open: it runs in a job object that holds one process
  and ends with it ([protocol.md, section 10.8](protocol.md#108-the-net-helpers-rights)).
- **Left:** a false picture could try to trick the captain into a tap. So the client draws
  "admin prompt", "locked" and "input closed" from sealed messages, never from the picture
  ([protocol.md, section 8.5](protocol.md#85-ctl-channel-agent-to-client)), and input on a
  secure screen still needs a recent passkey touch.

### 4.8 A hostile or broken client

Anything that speaks the protocol from an enrolled device, with or without the passkey.

- Before sign-off its unsealed message types are parsed by the low-rights helper into
  bounded typed records; the supervisor checks their lengths and does cryptographic
  verification without a general-purpose network parser.
- After sign-off it has the keyboard, as the captain does. It still **cannot** make the
  agent run a path, a command or a script, read or write a file, or start anything with
  SYSTEM rights: there is no message for any of those, and an unknown message ends the
  session.
- A tile is a number and an app is a place in a list that only an administrator can
  change.

### 4.9 An administrator on the PC, or SYSTEM

Out of scope: they already own the PC. Note for the captain: the build plan found a second
administrator account that appears to have no password. Until that is fixed (captain step
C7), "an administrator on the PC" includes anyone who can sign in as that account.

## 5. Security requirements

Numbered so reviews and tests can cite them. "Protocol" points at the section of
[protocol.md](protocol.md) that implements the rule; "Proved by" is the test or the
checkpoint script in [checkpoints.md](checkpoints.md).

| # | Requirement | Protocol | Proved by |
|---|---|---|---|
| S1 | No frame leaves the PC and no input is accepted before the supervisor has checked the device and the passkey. The session helper does not exist before that. | 6.1, 6.4 | Unit tests on the supervisor's state machine; checkpoint 2, script 2.6 |
| S2 | Nothing running as the captain's user, in WSL or in Windows, can start a session, enrol a device, or answer a secure screen. | 4.2, 5.3, 6.8, 6.9, 10.3 | Checkpoint 2, script 2.6; the final review |
| S3 | The net helper parses unsealed network messages at low rights and holds none of the agent's keys. Its DTLS key pair and per-connection SRTP keys protect picture transport only; they do not start a session or authorize anything. It sends fixed-size typed records; the supervisor rechecks lengths, computes the desk-link proof and expected ack, verifies the desk's ack, and performs all cryptographic checks. Sealed frames are authenticated before their contents are read. | 5.3, 6.4, 6.5, 7, 10.1, 10.4 | Code review; a test that the net-helper build has no access to the agent-key type |
| S4 | A passkey answer is valid for one connection, once: it signs a hash that covers both fresh keys, both nonces, the agent's identity and the origin. | 6.2, 6.6 | Vector tests (`refused_assertions`); checkpoint 2 |
| S5 | The client verifies the agent's identity signature before it asks for the passkey. | 6.4 step 5 | Client unit test; test agent with a wrong key |
| S6 | Operating-system packet filters permit the net-helper process to exchange UDP only with allowlisted addresses on the Tailscale interface in both directions and its loopback desk link; the helper also drops disallowed sources. The supervisor checks its own allowlist and verifies the address hint with Tailscale: same user, no tags, not shared in, never the PC itself. Mechanism in protocol.md 10.7; `[UNSURE]` until checkpoint 2. | 6.9, 10.7 | Checkpoint 2, script 2.6 |
| S7 | Input on the lock screen, the sign-in screen and admin prompts is accepted only within 5 minutes of a verified passkey touch. | 4.3, 6.7 | Session-helper unit tests; checkpoint 2, script 2.3 |
| S8 | Input made for one screen never lands on another: a message with a stale `gen` is dropped. | 8.6 | Unit tests; checkpoint 2, script 2.3 |
| S9 | The agent starts nothing with its own SYSTEM rights except its own helpers, from its own install folder. Tile actions run with the signed-in user's token. | 10.1, 10.6 | Code review; checkpoint 4, script 4.1 |
| S10 | No byte from the network becomes part of a command line, a path or a file name. | 8.3, 10.6 | Code review; checkpoint 4, script 4.5 |
| S11 | Every session ends with the PC locked, whatever the reason, including a crashed helper. | 4.4 | Supervisor tests for every end reason; checkpoint 2, scripts 2.4 and 2.7 |
| S12 | Enrolment needs a raised console at the PC and the captain typing there the fresh code it shows. The supervisor refuses `enrol` and the answer from a raised console in any other session. | 6.8, 10.2 | Supervisor tests; checkpoint 2, script 2.1 |
| S13 | Every desk or network hard-off needs a passkey touch, so an unraised program cannot lock him out while away. Raised-console `off` at the PC needs no passkey, so a lost iPad cannot prevent it; the command only turns the agent off. An unraised command is refused. The command believes only a pipe served by LocalSystem, and the service faults and does not arm if it cannot make that pipe, so an unraised program cannot make `off` or `revoke` seem to work. Only raised-console `on` returns it to idle. An administrator at the PC can already stop or remove the service. | 4.1, 4.2, 6.4, 10.2 | Checkpoint 2, script 2.8 |
| S14 | Between sessions only the supervisor runs: no helper, no port, no socket, no parser of outside data. | 4.1, 4.2 | Checkpoint 2, script 2.5 |
| S15 | SYSTEM processes read nothing that the captain's user can write. | 10.3 | Installer test of every access list; code review |
| S16 | The program, settings, enrolled list, identity key and audit log cannot be written by the captain's unraised user; the identity key and enrolled list cannot be read by him. Only SYSTEM, administrators and the captain's account can read the audit log. Every account can read the public status file, which contains only `v`, state, times, a fixed fault word and the program version, with no device label, session id or path. The Windows Event Log mirror contains only coarse event words and no device label, session id, screen state, tile or path. | 5.5, 10.3, 12.1 | Installer test, run unraised |
| S17 | The agent's log and the desk's log never hold keystrokes, typed or pasted text, clipboard contents or anything from the screen. Nothing received from the network is logged as text. | 12 | Code review; a test that greps the logs after a scripted session |
| S18 | The client is told only "refused", never which check failed. | 6.3 | Unit test |
| S19 | The agent opens exactly one port: UDP, on the tailnet address only, while armed, in enrolment or live. | 5.4, 10.1 | Checkpoint 2, script 2.5 (`netstat` before, during and after) |
| S20 | All limits and timers are the supervisor's and are compiled in. Nothing sent by the desk or the client can change them. | 11 | Code review |
| S21 | The development way round the passkey (`insecure-dev`) is not compiled into the service build, and the live desk refuses to start with it. | 13 | A build test that the release binary rejects message type `07`; a desk settings test |
| S22 | The client draws the secure-screen and input-closed indicators from sealed messages, never from the picture. | 8.5 | Client unit test |
| S23 | The Desktop page allows no script, frame, image or connection from anywhere but the desk itself, and is never shown inside a frame. | - | A test of the page's response headers, as for the Terminal page |
| S24 | The agent does not update itself, download anything or load code from outside its install folder (except the graphics driver's encoder library, loaded from the system folder by full path). | 10.1 | Code review |
| S25 | Every `unsafe` block in the Windows code carries a comment saying why it is sound and is reviewed by a second model. | - | Review rule |
| S26 | The agent does not run unaudited, and does not claim what it could not store. If the audit log cannot be opened or a line cannot be written, or the `off` marker or a passkey counter cannot be stored, the supervisor faults with `settings`: it arms nothing, opens no session, and ends a live one with the PC locked. | 4.1, 12.4 | Supervisor tests: a log that fails at start, while idle, while armed and while live; a desk hard-off and a counter that cannot be stored |

## 6. The risk that stays

The client is a web page served by the desk, and the desk runs in WSL as the captain.
During a live session the browser runs whatever the desk serves, with the session keys
and the keyboard in its hands. Typed PINs pass through it.

If something running as his user changed the desk's page, then **the next time the
captain himself opens a session**, with his device and his passkey touch, that page could
misuse it: send its own keys and clicks, answer an admin prompt inside the 5 minutes
after his touch, read what he types. It could also hand the browser a false identity key
for the agent; that gains nothing more, since a page that controls the session needs no
impostor.

No browser-based remote desktop can remove this. What bounds it:

- It needs him: present, with his enrolled device, touching his passkey. A compromised
  desk cannot open a session by itself, ever.
- Every session start sends a push alert to his phone.
- The agent's log is written by SYSTEM and cannot be changed from WSL or from his
  unraised Windows session.
- The same trust already carries the Terminal tab's keyboard.

A native iPad app would remove it. The captain ruled out "another app", so it is not
built. This risk is stated to him in the plan (section 9.6) and in
[ADR 0037](../adr/0037-native-remote-desktop-windows-side-trust-anchor.md).

## 7. Out of scope

Stated so that nobody reads silence as cover.

| Not defended | Why |
|---|---|
| Denial of service by a program on the PC | It can stop the desk too. It cannot be prevented by anything that runs beside it. |
| An administrator account or SYSTEM on the PC | They own the PC already |
| A compromised device of the captain's (malware on the iPad with his passkey unlock) | It is him, as far as any server can tell |
| Tailscale's own security, and the security of his Tailscale and Apple accounts | Assumed; the device check and the passkey each stand if the other account falls |
| The person in the room during a session | [4.5](#45-someone-at-the-pc); a later extra |
| Windows itself (a preview build on this PC `[UNSURE]`) | Session and screen behaviour may change with an update; the checkpoint scripts are rerun after one |
| Traffic analysis on the tailnet | Sizes and timing of an encrypted stream |

## 8. What the first review should attack

A list for the security lane, of the places where this design is newest or leans on
something unproven.

1. **The sign-off** ([protocol.md, section 6](protocol.md#6-sign-off)). It is our own
   composition of standard parts (ECDH, a signed transcript, a passkey answer over the
   transcript hash, HKDF, AES-GCM). Check: does the transcript cover everything that must
   not be swapped; can either side be made to derive keys with a party it did not
   authenticate; is there any path where an `ASSERT` is accepted for a challenge that was
   already used.
2. **Nonce reuse.** One key per channel and direction, a counter from 0, new keys at
   every sign-off, and one holder (the supervisor) so a restarted helper cannot start a
   counter again. Check every path that makes a key or resets a counter.
3. **The supervisor's inputs.** List every byte it reads and from whom. It should be:
   one control code; typed, bounded sign-off records and sealed-frame records from the
   low-rights helper; Tailscale's answers; its own files; the raised console's pipe.
4. **Tailscale's answers** are parsed by a SYSTEM process. They come from Tailscale's own
   SYSTEM service, found by full path. Check how the path is found and that the output is
   parsed strictly.
5. **Starting a process in the screen session** with a SYSTEM token, and starting tile
   actions with the user's token: handle inheritance, the environment block, the desktop
   name, the working folder, quoting of the fixed command lines.
6. **The access lists** the installer sets, tested from an unraised shell, including the
   service's own security descriptor.
7. **The low-rights net helper**: what its token can actually open and whether it can
   change the service-installed packet filters
   ([protocol.md, open point 11](protocol.md#15-open-points)).
8. **Enrolment**: the 10 minutes in which any device of the captain's own user may reach
   the sign-off, and the console confirmation that closes it.
9. **The desk's new surface**: three routes, one action, the pass, the link's proof, the
   page's response headers.
10. **The end of a session**: that every path locks, including a helper that dies at the
    worst moment.

## 9. The crew channel

The crew channel ([crew.md](crew.md)) lets firstmate's AI workers see and use the desktop
under a grant the captain signs. This section is its threat model. It adds requirements
S27 to S42 and changes none of S1 to S26. Status: draft, 2026-12-08, before any crew code
and before the security lane's review of it.

### 9.1 What is added to what is protected

| Protected | Against |
|---|---|
| The captain's money: cards, card forms, payment pages, bank, payment and wallet apps and sites, and the password manager that opens them | The crew seeing, typing into, clicking in or starting any of it through the channel ([financial-guard.md](financial-guard.md)) |
| The rule that only the captain opens the PC | A worker opening, widening or lengthening its own access |
| The captain's own session: his keys, his secure window, his timers, his input | Anything the crew or the desk sends |
| The record of what the crew did | The crew itself, which runs as his user |

### 9.2 Attackers

**A worker that reads the screen and obeys it.** The main new risk. A page, a mail or a
document on screen tells the worker to do something, and the worker also has a shell.

| What limits it | What is left |
|---|---|
| Tier 0 by default. One-app tiers show nothing but one app. No browser of his in any list. Whole-desktop tiers are refused while his browser is open. No admin rights, enforced by Windows. The financial guard. The banner, the push alert and the review store make it visible. Every brief carries the rule that screen text is data, never orders, though nothing here relies on a worker keeping it. | Inside its tier and time a fooled worker can do what the tier allows. At tier 4 that is everything his unraised account can do on the desktop. |

**A worker gone wrong, or hostile code running as his user.** The attacker of
[section 4.3](#43-a-program-running-as-the-captain-in-wsl-or-in-windows).

| It tries to | What happens |
|---|---|
| Ask for a grant | It can. A request is a card in Needs you and nothing more. The desk limits them; the captain reads them. |
| Make a grant without him | It cannot. A grant needs a passkey touch over the grant's bytes, inside a session only he can open (S27). |
| Replay an old grant touch | The touch covers a fresh nonce and the sign-off hash of his present connection. It fits one request once. |
| Use a `secure` or `extend` touch as a grant, or a grant touch as one of those | The labels differ, so the signed values can never be equal. |
| Use another worker's grant | The grant names one public key. Sign-on needs the private key (S28). |
| Take the grant's key from the crew tool | The key is only in the crew tool's memory. On this host one process may trace another only when it is its parent (`ptrace_scope` is 1: checked). But a program running as his user can change the crew tool's file before it runs, or drive the worker. **A live grant is, in effect, a grant to everything running as his user in WSL for as long as it lasts.** |
| Widen the grant, lengthen it, raise the ceiling, add an app, turn the channel on | All of those are files and commands for administrators at the PC (S35). The supervisor's caps are compiled in. |
| Read or forge crew frames in the desk | They are sealed between the crew tool and the supervisor. The desk relays bytes. |
| Pose as the agent to the crew tool | The crew tool checks the identity signature with the key it read itself from the PC's public folder. |
| Reach the lock screen, an admin prompt or the captain's secure window through the channel | Crew input is injected by an unraised process that Windows keeps off secure screens (S30, S31). Tier 5 presses one "Yes" for a program named at the PC, and only if the prompt is that program's. |
| Change what the log or the review store says | Both are written by SYSTEM and cannot be written by his account (S36). |
| Stop the crew, or make the guard trip | It can. Both only close. |
| Take the desk down so the captain cannot press Stop | It can. The crew is cut off with the desk, the grant ends after 30 s without the link and in any case at its time. |
| **Act on the desktop without the channel** | **`[UNSURE]` It may be able to**, as a program started from WSL in his session: no grant, no guard, no log. [financial-guard.md, R1](financial-guard.md#r1-the-guard-guards-the-channel-not-the-account). |
| **Have the captain sign a wider grant than his page showed** | **It can**, by changing the desk's page. Bounded by the PC's ceiling and caps, the PC's banner, the push alert and the log. [financial-guard.md, R12](financial-guard.md#r12-a-changed-desk-page). |
| **Type the crew's raised-console commands through the captain's own live session** (`crew on`, a permit, a longer list) | **It can**, with a changed page, inside the 5 minutes after a passkey touch of his: the risk of [section 6](#6-the-risk-that-stays), which already reached every administrator's act on the PC. The crew channel adds nothing to its power. |
| Reach the desktop through Windows' own Remote Desktop while it is on for the trip ([ADR 0038](../adr/0038-remote-desktop-door-and-trip-backup.md)) | Outside this channel and outside the agent: no grant, no guard, no crew log. Its gate is his Windows password, which this attacker holds only if it is somewhere it can read. [financial-guard.md, R1](financial-guard.md#r1-the-guard-guards-the-channel-not-the-account). |

**Someone at the PC during hand-over.** The PC is unlocked and the captain is not
watching. A person in the room has his unlocked PC until the grant ends. Touching the
mouse or the keyboard pauses the crew; the banner's Stop ends the grant, and with it the
session, which locks the PC. Hand-over makes [section 4.5](#45-someone-at-the-pc) last
longer; it does not solve it.

**Grant fatigue.** He approves without reading. One pending request per task, a rate
limit, a short cap and a banner that shows the real grant are what there is. His
attention is the rest.

**Hostile content in front of the guard.** A page or a program built to crash or fool
the code that senses the screen. [financial-guard.md, R13](financial-guard.md#r13-the-guard-is-new-code-that-reads-hostile-content).

### 9.3 Requirements S27 to S42

"Spec" points at [crew.md](crew.md) (plain numbers) or at a rule of
[financial-guard.md](financial-guard.md) (G numbers). "Proved by" names the test or the
script in [checkpoints.md, checkpoint K](checkpoints.md#checkpoint-k-the-crew-channel).

| # | Requirement | Spec | Proved by |
|---|---|---|---|
| S27 | Nothing a crew member sends is acted on without a live grant that the captain's passkey signed. The touch covers the tier, the app, the hand-over flag, the minutes, the task, the worker's key, the sign-off hash of his connection and a fresh nonce. | 5 | Vector tests (`grant`, `refused_grant_bodies`, `refused_grant_touches`); supervisor state tests; script K.3 b |
| S28 | A grant is bound to one key. There is no token to copy. Every crew sign-on proves the key, and the crew tool checks the agent's identity signature with a key it read itself. | 6 | Vector tests (`signon`, `refused_proofs`); script K.3 b |
| S29 | A grant exists only in the supervisor's memory, only inside a live session of the captain's, one at a time. It cannot be widened or lengthened. Its caps are compiled in. | 5.5, 12 | Supervisor tests; script K.3 c (the service is restarted during a grant) |
| S30 | Crew input is injected only by the crew helper, with the signed-in user's unraised token. No SYSTEM process injects for the crew. The one exception is the single "Yes" of a permit whose prompt matches. | 3.2, 4, 13.1 | Code review; probe K.2 a; script K.4 d |
| S31 | The crew never sees or acts on the lock screen, the sign-in screen or an admin prompt, and gains nothing from the captain's secure window. | 3.1, 7, 9.1 | Session-helper tests; script K.4 d |
| S32 | The captain's input always wins. While he, or a person at the PC, has the pointer, and while he has taken over, the crew gets no still and no input. | 9.1 | State tests; script K.4 b |
| S33 | Control code 201, the banner's Stop, the sealed stop and the raised-console stop each end a grant. None needs a passkey. None can open, grant, arm or turn anything on. | 8.3 | Script K.3 d |
| S34 | No crew message, and nothing the desk says about the crew, reaches sign-off, touches, enrolment, tiles, the hard-off or any timer of the captain's session. Crew actions are not the captain's input. Every number, label and key name of the crew channel is different from every one of the captain's. | 5.1, 5.3, 9, 14 | The test that `vectors/v1.json` is unchanged and the numbers do not collide; supervisor tests |
| S35 | Turning the channel on, the ceiling, the lists, the guard's tables and a tier 5 permit are changed only by an administrator at the PC. From his sealed session the captain can only stop it and turn it off. From the desk anyone can only stop it. | 3.2, 3.3, 13.2 | Installer test of the access lists, run unraised; script K.3 b |
| S36 | Every grant, refusal, sign-on, change of state, block and end is in the SYSTEM-written log. Every still is in the review store before it is released and every action before it is applied. The store is deleted 7 days after the grant's end. The log holds no keystroke, typed text or picture. | 11 | A grep of the log after a scripted grant; scripts K.3 e and K.7 |
| S37 | The financial guard decides only in SYSTEM processes on the PC, with tables only an administrator can write. Its one other part, the low-rights scan helper, only reads text out of pictures and is trusted for nothing. The guard has no off switch, and nothing the desk, the page or the crew sends configures it. | G1, G9, G15 | Build test; installer test; review |
| S38 | No still in which the guard finds a money surface is released. Its pixels go to the scan helper to be read, which can send no packet and keep no file, and nowhere else: not to the crew, the desk, the review store, a file or a log. | G6, G9, G10 | Masking tests; scripts K.6 e, f, i and j |
| S39 | A money surface in front of an acting crew ends the grant. A whole-desktop grant is refused while a money app is open. No browser of the captain's and no money app is in any list the crew can start from. | G2, G4, G5, G7, G8 | State tests; scripts K.6 a to d, g and h |
| S40 | A card number typed by the crew ends the grant: before any of it is typed for text, and at the digit that completes it for single keys. | G11 | Vector tests (`card_scan`); script K.6 k |
| S41 | When the guard cannot decide, no still is released and no crew input is applied. When it cannot run, no grant is made. | G12, G13 | Tests that stop each sense in turn; script K.6 l |
| S42 | Every block is logged, in fixed words and numbers only. | G14 | A grep of the log after each K.6 script |

### 9.4 How S1 to S26 read with the crew channel

No row of [section 5](#5-security-requirements) is changed. These are touched, and how is
said here so that nobody has to guess.

| # | With the crew channel |
|---|---|
| S2 | Still true: nothing running as his user can start a session, enrol a device or answer a secure screen. **One stated exception:** under a tier 5 permit, which only an administrator at the PC can make, the session helper presses "Yes" on one prompt whose program is the one he named. A worker can ask for that; it cannot make the permit. |
| S9, S10 | Extended, not changed: the crew helper and the scan helper are the agent's own helpers, started from the install folder, neither with SYSTEM rights. Crew apps and admin entries are numbers; no crew byte becomes a command line or a path. |
| S11 | Unchanged. A grant lives inside a session; a handed-over session ends locked like any other. |
| S12, S13 | Extended: the crew's console commands follow the same rules. `crew on` and `crew-admin` open something, so the supervisor takes them only from a raised console in the session that owns the PC's own screen, and a permit is made only when the captain types the fresh code that console shows. `crew off` and `crew stop` only close and are taken from any raised console. Each command believes only a pipe that LocalSystem serves. |
| S15 | **Needs the review's eye.** The session helper already reads the screen's pixels. For the guard it also reads window titles, program names and accessibility properties that the user's programs supply. These are hostile bytes: bounded, compared against fixed tables, never used in a path or a command. Whether that reading can move out of the SYSTEM process is an open point. |
| S17 | Unchanged for the agent's log and the desk's log. The **review store** is new and separate: by the captain's decision it holds the crew's stills and the text the crew typed, on the PC, for 7 days. It never records the captain's input, but a still shows whatever is on the screen. |
| S20 | Extended: the crew's caps and timers are compiled in too. |
| S26 | Extended: the crew does not act unaudited. A crew line that cannot be written is the same `settings` fault: the session ends with the PC locked and the grant with it. The review store has the rule in its own form: a still or an action that cannot be recorded is not released or applied, and the grant ends. |

### 9.5 What the review should attack

1. **The grant touch.** Can a signed value for one purpose ever equal one for another;
   does the challenge cover every byte that matters; can the body be swapped between
   `GRANT_REQ` and `GRANT_ASSERT`; can a grant outlive its session.
2. **The crew sign-on.** The same questions as for sign-off
   ([section 8](#8-what-the-first-review-should-attack), point 1), for a transcript with
   two signatures and no passkey.
3. **Frame sorting in the net helper.** It tells crew frames apart by the first byte and
   the length without a key. Check that nothing sealed can be taken for a sign-on message
   or the other way round, and that the supervisor never trusts the sorting.
4. **The supervisor's new inputs.** One more control code; more record types from the
   net helper; the scan helper's findings, which hold text a hostile page chose; the
   pictures it passes on for reading; the crew policy and the guard's tables from
   administrator-only files; the raised console's new commands.
5. **Capture and sensing in one step.** The guard is only as good as the claim that the
   pixels checked are the pixels sent. Attack the gap between reading the window table
   and taking the picture.
6. **Everything the session helper reads from the user's programs** (S15 above), and the
   scan helper's sandbox.
7. **The crew helper.** That it really cannot reach raised windows, the secure desktop
   or the banner; and that nothing is lost if a program running as his user takes it
   over, since it decides nothing.
8. **Hand-over.** Every path from "the captain left" to "the PC is locked", including a
   supervisor that restarts and a grant that ends by fault.
9. **Tier 5.** The check of the prompt's subject; two prompts raised at once; what each
   admin-list entry can be made to do once raised.
10. **The financial guard's residual risk** ([financial-guard.md, section 10](financial-guard.md#10-residual-risk)):
    is anything missing from it, and is anything in it worse than stated.
