# Desktop protocol, version 1

The one protocol every part of the Desktop build shares: the desk's page, the desk, and
the Windows agent's three roles. A lane builds against this document and the test
vectors in [`vectors/v1.json`](vectors/v1.json), not against another lane's code.

Status: draft, 2026-12-07, written before any product code. It has not had its security
review yet ([threat-model.md](threat-model.md) is what that review checks it against).
Anything not checked against a file, a command, a document or a source is marked
`[UNSURE]` and listed in [section 15](#15-open-points) with the checkpoint that settles it.

Words used with a fixed meaning: **must** and **must not** are requirements; **may** is a
permitted choice. "The client" is the desk's Desktop page running in the browser. "The
agent" is the Windows program. All multi-byte integers are big-endian. `u8`, `u16`, `u32`
and `u64` are unsigned integers of that many bits; `i16` is signed.

## 1. What the protocol has to guarantee

These are the rules the rest of the document exists to keep. Each has a number in
[threat-model.md](threat-model.md#5-security-requirements).

1. No frame of the screen leaves the PC, and no input is accepted, before the agent has
   checked the device and the passkey itself.
2. Nothing running as the captain's user, in WSL or in Windows, can pass those checks or
   forge input, even if it controls the desk.
3. The part of the agent that reads packets from the network holds none of the agent's
   keys. A flaw in it shows an attacker the picture at worst; it does not hand over the
   keyboard.
4. The client can send positions, keys, text to type and a tile number. It cannot send a
   path, a command or a script, and the agent never starts anything with its own SYSTEM
   rights.
5. A session always ends with the PC locked.

## 2. Terms

| Term | Meaning |
|---|---|
| **Agent** | `hive-desktop.exe` on Windows, in its three roles. |
| **Supervisor** | The Windows service (LocalSystem, session 0). Holds the rules, the enrolled devices, the session's keys and every timer; checks the device and the passkey; writes the audit log. Opens no network port and touches no screen. |
| **Session helper** | A SYSTEM-token process in the session that owns the physical screen. Captures, encodes, injects input, follows the lock screen and admin prompts, locks the PC. Runs only during a session. |
| **Net helper** | A low-rights process that holds the UDP port, speaks WebRTC and holds the link to the desk. Runs only while armed or during a session. It is treated as untrusted by the other two roles. |
| **Arm** | Asking the supervisor to start the net helper so that a sign-off can happen. Arming alone opens nothing. |
| **Sign-off** | The exchange in which the agent proves it is the agent, the captain proves he is holding an enrolled device and touches his passkey, and both sides get the session's keys ([section 6](#6-sign-off)). |
| **Enrolled device** | A Tailscale device, together with a passkey, that the captain approved at the PC. |
| **Session** | From a successful sign-off to the lock at the end. One at a time. |
| **Sealed** | Encrypted and authenticated with a session key that only the client and the supervisor hold ([section 7](#7-sealing)). |
| **Tile** | One of the six fixed actions on the Desktop tab. |
| **View** | The rectangle of the desktop that is being sent: the whole screen, or the focus region. |
| **Rung** | One step of the quality ladder ([ladder.md](ladder.md)). |
| **Desk** | Hive's gateway in WSL, which serves the page and relays the set-up. |

## 3. The parts and who trusts whom

```
 browser (iPad)                                  the PC
 +------------------+   HTTPS, tailnet    +-----------------------------------------------+
 | Desktop page     |-------------------->| tailscale serve -> desk (WSL, as the user)    |
 |                  |  page, taps,        |          ^ websocket, loopback                |
 |                  |  offer and answer   |          |                                    |
 |                  |                     |  NET HELPER (low rights): UDP port, WebRTC.   |
 |  session keys    |<===================>|  Parses network at low rights; sends typed    |
 |                  |                     |  records; cannot open sealed bytes.           |
 |                  |  WebRTC, tailnet:   |     | sealed bytes            ^ encoded       |
 +------------------+  picture + sealed   |     v                         | picture       |
                       messages           |  SUPERVISOR (SYSTEM,       SESSION HELPER     |
                                          |  session 0): session ----> (SYSTEM, screen    |
                                          |  keys, rules, checks,      session): screen,  |
                                          |  audit            opened   input, lock        |
                                          |                   input                       |
                                          +-----------------------------------------------+
```

| Part | Runs as | Trusted for | Not trusted for |
|---|---|---|---|
| Supervisor | LocalSystem service | Everything the agent decides | - |
| Session helper | SYSTEM token, screen session | Screen, input, lock, tile actions | Deciding who may connect |
| Net helper | Low-rights account | Parsing bounded network messages; moving bytes | Authorization, agent keys, or anything its reports claim |
| Desk | The captain's user, in WSL | Serving the page; relaying offer and answer; the outer two taps | Deciding who may connect. Anything running as the captain can imitate or change it. |
| Client page | The browser, from the desk's origin | Holding the session keys and the keyboard during a session (the risk that stays: [threat-model.md](threat-model.md#6-the-risk-that-stays)) | - |
| Tailscale on Windows | Its own SYSTEM service | Saying which device owns a tailnet address | - |

Every unsealed network message is decoded and bounds-checked by the low-rights net
helper. It sends typed, fixed-layout records to the supervisor; the supervisor checks
their lengths again and performs every cryptographic and authorization check itself.
For sealed frames the helper sends the typed header and ciphertext, and the supervisor
authenticates the frame before reading its contents. No network-provided self-describing
format is decoded as SYSTEM. The supervisor computes the desk-link proof and expected
ack, then verifies the desk's ack; the helper receives no pairing key. The helper's
WebRTC DTLS key pair and per-connection SRTP keys protect picture transport only, do
not start a session and authorize nothing.

Two paths, as in the build plan:

- **Set-up path.** Page, taps, and the exchange of one offer and one answer go through
  the desk ([section 5](#5-set-up-path)).
- **Picture path.** Video and every sealed message go straight between the browser and
  the net helper's UDP port over the tailnet ([sections 6 to 9](#6-sign-off)). Once it is
  up the desk is not involved: a desk restart does not end a session.

## 4. Lifecycle

### 4.1 States

The supervisor is always in exactly one state. It publishes the state in the status file
([section 5.5](#55-what-the-desk-reads-from-the-agent)).

| State | Running | Port | Leaves by |
|---|---|---|---|
| `off` | Supervisor only | Closed; filters removed | `hive-desktop.exe on`, raised, at the PC. Nothing else. |
| `idle` | Supervisor only | Closed; filters removed | Arm; enrolment at the PC; raised-console `off` |
| `armed` | Supervisor, net helper | Open only under OS filters | Sign-off succeeds (`live` or `off`); 120 s pass (`idle`); raised-console `off` |
| `enrol` | Supervisor, net helper | Open only under OS filters for the enrolment allowlist | Enrolment ends or 10 minutes pass (`idle`); raised-console `off` |
| `live` | All three | Open only under OS filters | Any end reason of [section 4.4](#44-how-a-session-ends) (`ending`) |
| `ending` | Being stopped | Closing; filters removed | Done (`idle`, or `off` for reason 6) |
| `fault` | Supervisor only | Closed; filters removed | Fault clears on a later arm, service restarts, or raised-console `off` |

`off` is kept in a file and survives a restart of the service and of the PC. The agent
says `off`, and answers `OFF_DONE`, only once that file is written; if it cannot be
written the agent faults with `settings` instead
([section 12.4](#124-when-the-agent-cannot-write)). At service start a marker that cannot
be looked at counts as set.

### 4.2 Arming

The supervisor is armed by one Windows service control code: **200**. The desk sends it
with a fixed command, `sc.exe control HiveDesktop 200`, run without a shell. The installer
gives the captain's account the right to send user-defined control codes to this one
service, next to start, stop and query.

- The request carries no data. There is nothing to parse and nothing to forge: every
  other code in 128 to 255 is ignored and logged.
- In `idle`, code 200 installs the operating-system filters, then starts the net helper
  and moves to `armed`. If filter installation fails, it removes any partial filters,
  starts no helper and moves to `fault`. In `fault` it repeats the checks, so a fault
  that has passed clears at the next try. In `armed`, `enrol`, `live` and `ending` it is
  ignored. In `off` it is ignored and logged.
- The supervisor accepts at most **12 arms in any 15 minutes**. Further ones are ignored,
  with one audit line for the burst.
- Arming is not a secret-guarded act and is not meant to be. Anything running as the
  captain can arm. What arming gives is a port reachable only from allowlisted devices
  under operating-system filters ([section 6.9](#69-the-device-check)); it speaks only
  the sign-off.
- From a raised console at the PC, `hive-desktop.exe off` uses the administrators-only
  pipe to end a live session with reason 6, stop the helpers, remove the filters and set
  the `off` marker. It needs no passkey. This command carries no other request: it cannot
  arm, start a session, enrol a device or turn the agent on. A remote or desk hard-off
  still requires the passkey check in [section 6.4](#64-steps). Only the raised-console
  `hive-desktop.exe on` can return `off` to `idle`, and it does not arm.

Why a control code and not a standing link from the agent to the desk: between sessions
only the supervisor runs, with no socket and no parser of any kind
([appendix](#appendix-where-this-differs-from-the-build-plan)).

### 4.3 Timers

All timers are the supervisor's. Values are in [section 11](#11-limits-and-timers).

- **Arm window.** 120 s from arming to a successful sign-off, else back to `idle`.
- **Session length.** 60 minutes from the sign-off that opened the session. A passkey
  touch with purpose `extend` sets the end to 60 minutes from that touch. The picture is
  not interrupted.
- **Idle.** 15 minutes without input ends the session. Input is any accepted message of
  [sections 8.3 and 8.4](#83-ctl-channel-client-to-agent).
- **Silence.** 60 s without a valid sealed message on the `auth` channel ends the session.
  The client sends `KEEPALIVE` every 5 s. A page that iPadOS has suspended falls silent.
- **Secure window.** Input on the lock screen, the sign-in screen or an admin prompt is
  accepted only within 5 minutes of a verified passkey touch. Every verified touch,
  including the one at sign-off, starts a new 5 minutes.

### 4.4 How a session ends

| Code | Word | When |
|---|---|---|
| 1 | `closed` | The client sent `CLOSE` |
| 2 | `time` | The session length ran out |
| 3 | `idle` | 15 minutes without input |
| 4 | `silence` | 60 s without a valid `auth` message |
| 5 | `replaced` | Sent to the old connection when a new sign-off takes the session over; the session itself goes on |
| 6 | `off` | A passkey-checked sign-off with intent `off`, or raised-console `off` at the PC |
| 7 | `fault` | A helper stopped or failed and could not be restarted, or the agent could not write its audit log or one of its files ([12.4](#124-when-the-agent-cannot-write)) |
| 8 | `stopping` | The service is stopping or Windows is shutting down |
| 9 | `protocol` | A sealed frame did not open, or a message broke a rule of this document |
| 10 | `device` | The device was removed from the enrolled list, or Tailscale no longer vouches for it |

For every reason except 5 the supervisor, in this order: tells the client (`END`, when a
connection is still up); has the session helper release every key and button it holds
down and **lock the PC**; stops both helpers, which closes the port, then removes the
operating-system filters; writes the audit line; updates the status file. If the session
helper is gone, the supervisor starts a fresh one only to lock. Windows' own session
notification confirms the lock. If no confirmation comes within 5 s, the supervisor tries
once more and logs `lock-unconfirmed`. Locking a PC that is already locked changes nothing.

### 4.5 Coming back

When the connection drops (a tab change, a suspended page, a network change) the session
is not ended at once: the silence timer is running. During those 60 s the same or another
enrolled device may connect again and sign off again. That costs one passkey touch and no
new taps. The session, its end time and its session id carry on; the keys are new. After
the 60 s the session has ended and the PC is locked, and opening again is a new session.

### 4.6 When a helper stops, or the screen changes hands

- **The session helper stops.** It crashed, or Windows gave the physical screen to
  another session (sign-out, sign-in, switch user). The supervisor starts a new one in
  the session that now owns the screen. The connection and its keys carry on, because the
  supervisor holds them: the client sees a new `SCREEN` and a fresh key frame. A session
  helper that starts in the middle of a session first lets go of the modifier keys and
  the mouse buttons, in case the old one was holding any. So does one started only to
  lock, before it locks.
- **The session helper stops while no session owns the screen** (between a sign-out and
  the next sign-in). The supervisor starts none and does not end the session: the new
  owner gets a new helper, within the 30 s below.
- **The net helper stops.** The connection is lost. The supervisor starts a new net
  helper and the client comes back as in [section 4.5](#45-coming-back).
- A helper is started again at most 3 times in any 60 s. After that, or when no session
  has owned the screen for 30 s, the session ends with reason 7.

This is what lets the captain sign out and sign in again from the picture. It holds only
while Tailscale on Windows stays connected through the sign-out, which needs Tailscale's
unattended mode (the "anywhere" sitting, `docs/anywhere-sitting.md`).

## 5. Set-up path

Everything in this section is the desk's own HTTP and websocket surface, on its existing
loopback port behind `tailscale serve`. It follows the Terminal page's pattern
(`src/hive/gateway/terminalroutes.py`). The switch `HIVE_GATEWAY_DESKTOP` (off until
go-live) turns all of it off.

### 5.1 The action: `POST /act/desktop`

Owner check, same-origin check and CSRF token as for every `/act` request. Form fields:

| Field | Values |
|---|---|
| `op` | `open`, `off` or `enrol` |
| `tile` | `1` to `6`, with `op=open` only |
| `arg` | `0` to `15`, the app's place in the list, with `tile=5` only |
| `rid`, `step` | The request id and step token of the second tap |

- **First tap** (no valid `step`): the desk reads the agent's status. If the Desktop is
  switched off, or the agent is not installed, stopped or `off`, it refuses with a fixed
  sentence. Otherwise it answers `{"ok":true,"confirm":true,"rid":…,"step":…,"label":…,
  "detail":…}`. The step token is bound to action `desktop` and subject
  `<op>:<tile>:<arg>:<rid>`, lives 180 s and opens once.
- **Second tap** (valid `step`): the desk counts the open (**6 per 15 minutes**, kept on
  disk, counted before anything else is done), writes its audit line, sends the arm code
  when the status is `idle` or `fault` (after waiting up to 5 s for an `ending` to
  finish), and answers `{"ok":true,"pass":…}`.
- For `op=enrol` the desk does not arm: enrolment is opened only at the PC
  ([section 6.8](#68-enrolment)). The desk refuses unless the status is `enrol`.

The tile in the request decides the words on the button and the desk's audit line. It is
not sent to the agent by the desk. The client sends the tile itself, sealed, after
sign-off ([section 8.3](#83-ctl-channel-client-to-agent)). So "one confirm per tile" is
the desk's rule for *opening*; during a session a tile in the strip needs a second tap on
the page and nothing from the desk.

The **pass** is a random token held in the desk's memory. It lets its page use the
signalling websocket, one connection at a time, until the agent leaves `armed`, `enrol`
and `live`, and for 12 hours at most. A desk restart forgets every pass. The pass opens
nothing on the agent.

### 5.2 The page's websocket: `/machine/desktop/ws`

Accepted only from the owner's own desk page (`is_owner_websocket`: loopback peer, owner
login header, allowed `Host` and `Origin`). Text frames, each one JSON object of at most
32 KiB, known keys only.

| From | Message | Meaning |
|---|---|---|
| Client | `{"t":"attach","pass":"…"}` | First message, within 5 s |
| Desk | `{"t":"wait"}` | The pass is good; the agent's link is not up yet |
| Desk | `{"t":"go"}` | The agent's link is up: send the offer |
| Client | `{"t":"offer","sdp":"…"}` | Once per websocket |
| Desk | `{"t":"answer","sdp":"…"}` | The agent's answer, unchanged |
| Desk | `{"t":"end","reason":"<word>","text":"…"}` | Refused or finished, with a fixed word and sentence |

The desk waits 8 s for the agent's link and 8 s for the answer, then ends with
`agent-timeout`. It closes the websocket 30 s after the answer; the client may close it
sooner. Offer and answer are at most 16 KiB each. The desk does not read or change them.

### 5.3 The agent's link: `/machine/desktop/agent`

A websocket the net helper opens from Windows to the desk at `127.0.0.1:8480`, the same
Windows-to-WSL path `tailscale serve` uses. It exists only while the agent is armed, live
or in enrolment.

The desk accepts it only when all of these hold: the peer is a trusted loopback peer;
there is **no** `Origin` header (a browser always sends one); there is **no**
`Tailscale-User-Login` header (`tailscale serve` removes any a caller supplies and adds
its own only for a tailnet user's device, so a request that came through it either has
one or came from a tagged device); the `Host` is `127.0.0.1` or `localhost` with the
desk's port; and the proof below is right.

The header rules shut out browsers and signed-in tailnet users. They cannot prove that a
request did not pass through `tailscale serve`; the proof is what shuts out everything
that does not hold the pairing key.

| From | Message |
|---|---|
| Desk | `{"t":"challenge","nonce":"<64 hex>"}` |
| Agent | `{"t":"hello","v":1,"nonce":"<64 hex>","proof":"<64 hex>"}` within 5 s |
| Desk | `{"t":"ok","ack":"<64 hex>"}` |
| Desk | `{"t":"offer","id":"<16 hex>","sdp":"…"}` |
| Agent | `{"t":"answer","id":"<16 hex>","sdp":"…"}`, or `{"t":"refuse","id":"<16 hex>","reason":"<word>"}` with `busy`, `offer` (the offer could not be used) or `off` |
| Agent | `{"t":"poke"}`: the status file changed, read it now |

```
proof = HMAC-SHA-256(pairing_key, "hive-desktop/1 link" 00 || desk_nonce || agent_nonce)
ack   = HMAC-SHA-256(pairing_key, "hive-desktop/1 link-ack" 00 || agent_nonce || desk_nonce)
```

Both nonces are 32 random bytes. The supervisor generates `agent_nonce`, computes
`proof`, and checks the desk's `ack` in constant time; it tells the helper only whether
the ack was accepted. The helper passes fixed 32-byte nonce and ack values to the
supervisor and relays the returned agent nonce and proof. It cannot ask the supervisor
to compute an ack or any other value. The desk is proven only after the supervisor
accepts the ack. One link at a time: a newer link that proves itself replaces the older. While
the net helper runs it keeps the link up: after a drop it tries again every 2 s. An
unknown `t`, an extra key or a message over 32 KiB closes the link.

The **pairing key** is 32 random bytes made by the installer, in a file the supervisor
and the captain's account can read, written as 64 hex digits like the identity key
([section 10.3](#103-files)). It tells the desk "this is the agent" and nothing
more. Anything running as the captain can read it, so the client never relies on it: the
agent proves itself to the client at sign-off with a key nobody but SYSTEM and
administrators can read ([section 6.4](#64-steps)).

### 5.4 Offer and answer

The client makes the offer; the agent answers. This is ordinary WebRTC offer and answer
with these rules.

**The client's offer** comes from an `RTCPeerConnection` made with no ICE servers and:

- one video transceiver, `recvonly`, with H.264 offered;
- three data channels made with `negotiated: true` ([section 7.3](#73-the-three-channels)).

**The agent's answer:**

- is ICE-lite (`a=ice-lite`) and carries exactly **one** candidate: the PC's tailnet IPv4
  address and the agent's UDP port (default **48446**), type `host`, then
  `a=end-of-candidates`;
- accepts the video line `sendonly` with one H.264 payload type and its retransmission
  type ([section 9](#9-the-picture));
- accepts the data line.

The agent ignores every candidate in the offer; it learns the client's address from the
packets that arrive. The client **must** refuse an answer that does not carry exactly one
candidate, or whose candidate address is outside Tailscale's ranges (`100.64.0.0/10`).

The fingerprints in offer and answer protect the picture's transport. They are not what
lets a session start: sign-off is ([section 6](#6-sign-off)).

`[UNSURE]` that iPad Safari sends to a tailnet address offered this way. It is the first
thing the C2 probe or checkpoint 1 can prove. If either shows Safari cannot send to the
UDP candidate, bring this back to the captain as a decision.

### 5.5 What the desk reads from the agent

Two small files in `C:\ProgramData\HiveDesktop\public\`, which only SYSTEM and
administrators can write and everyone can read. The desk reads them through `/mnt/c`.
They are how the desk learns anything about the agent that it shows or acts on; the
link's `poke` only says "read again". The desk reads the status whenever it serves or
acts on a Desktop request, on every `poke`, and every 5 s while the state it last read
was `armed`, `enrol`, `live` or `ending`.

**`status.json`**, at most 1024 bytes, replaced in one step on every change:

```json
{"v":1,"state":"live","since":1796600000,"ends":1796603600,"fault":"",
 "version":"0.1.0"}
```

| Key | Values |
|---|---|
| `v` | `1` |
| `state` | `off`, `idle`, `armed`, `enrol`, `live`, `ending`, `fault` |
| `since` | When the state began, Unix seconds |
| `ends` | Present in `live` and `ending`; the session end time, Unix seconds |
| `fault` | A fixed word from [section 12.3](#123-fault-words), or empty |
| `version` | The agent's version |

The file says nothing about which device is connected, which session it is or which
path it takes; those details are in the audit log.

The desk treats a missing file, a file it cannot parse, an unknown key or an unknown
value as **Unknown**, never as fine. Together with an unraised `sc.exe query HiveDesktop`
it gives the Health row: not installed, stopped, or the state above. The file is believed
only while that query says the service is running: a stopped service leaves its last
status behind.

**`identity.pub`**: the agent's identity public key, 130 hex characters and a line end.
The desk puts it into the Desktop page so the client can check the agent's signature at
sign-off.

The desk sends a push alert when `state` becomes `live` with a `since` it has not alerted
for, and when that state leaves `live`. The desk takes the device's label for the alert
text, and the session id and path where it shows them, from the audit log's
`session-start` and `session-resume` lines, which it can read as the captain's account.

## 6. Sign-off

### 6.1 The four checks, in order

| # | Check | Where | Section |
|---|---|---|---|
| 1 | Owner sign-in, same origin, two taps, rate limit | Desk | [5.1](#51-the-action-post-actdesktop) |
| 2 | The packets come from an enrolled device | OS packet filters, net helper (drops others unread), then supervisor (checks its Tailscale allowlist and whois) | [6.9](#69-the-device-check) |
| 3 | A passkey touch on that device, tied to this connection | Supervisor | [6.4](#64-steps), [6.6](#66-the-passkey-check) |
| 4 | A touch within the last 5 minutes for input on a secure screen | Supervisor decides, session helper enforces | [6.7](#67-later-touches) |

The session helper is not started until checks 2 and 3 have passed. That is how
"no frame and no input before sign-off" is kept: before sign-off there is no process
that could capture or inject.

Sign-off runs on the `auth` data channel, in the clear inside the WebRTC connection,
until both sides have keys. What it achieves:

- The agent proves it holds the agent identity key, **before** the client asks for the
  passkey.
- The passkey signs a value that covers both sides' fresh public keys. A passkey answer
  cannot be moved to another connection, and nobody in the middle, the net helper
  included, can put their own key in.
- Both sides derive the same keys. The net helper relays every byte of the exchange and
  ends up with none of them.

### 6.2 Labels and the transcript

Every hash, signature and key in this protocol starts from a label, so a value made for
one purpose is never valid for another. Labels are ASCII; `00` is one zero byte.

| Label | Used for |
|---|---|
| `hive-desktop/1 signoff` `00` | The transcript `T` |
| `hive-desktop/1 touch` `00` | A later touch's challenge ([6.7](#67-later-touches)) |
| `hive-desktop/1 enrol-prove` `00` | The proving challenge of a new passkey ([6.8](#68-enrolment)) |
| `hive-desktop/1 key <name>` | A session key ([6.5](#65-keys)) |
| `hive-desktop/1 link` `00`, `hive-desktop/1 link-ack` `00` | The desk link ([5.3](#53-the-agents-link-machinedesktopagent)) |

The transcript `T` is 316 bytes. Every field has a fixed length:

| Bytes | Field |
|---|---|
| 23 | `hive-desktop/1 signoff` `00` |
| 1 | Version: `1` |
| 1 | Intent ([6.3](#63-messages)) |
| 32 | `client_nonce` |
| 65 | `client_eph`: the client's fresh P-256 public key, uncompressed (`04`, X, Y) |
| 32 | `server_nonce` |
| 65 | `server_eph`: the agent's fresh P-256 public key |
| 65 | `agent_identity`: the agent's identity public key |
| 32 | SHA-256 of the origin, as UTF-8 (for example `https://desk.example.ts.net:8446`) |

`th = SHA-256(T)`. It is the passkey's challenge.

### 6.3 Messages

One byte of type, then the body. These six travel unsealed, on `auth` only.

**`HELLO`, `01`, client to agent, 100 bytes**

| Bytes | Field |
|---|---|
| 1 | Version: `1` |
| 1 | Intent: `1` open (a new session, or come back to the one that is live), `2` off (turn the agent off), `3` enrol |
| 32 | `client_nonce`, random |
| 65 | `client_eph` |

**`CHALLENGE`, `02`, agent to client**

| Bytes | Field |
|---|---|
| 1 | Version: `1` |
| 32 | `server_nonce`, random |
| 65 | `server_eph` |
| 64 | `identity_sig`: ECDSA P-256 with SHA-256 over `T`, by the agent identity key, as `r` then `s` |
| 1 | Number of credential ids that follow, 0 to 8 |
| each | 1 byte of length (1 to 255), then the credential id |

For intents 1 and 2 the list holds the credentials enrolled for the connecting device.
For intent 3 it holds every enrolled credential, and may be empty.

**`ASSERT`, `03`, client to agent**: a passkey's answer.

| Bytes | Field |
|---|---|
| 1 + n | Length (1 to 255), credential id |
| 2 + n | Length (1 to 256), authenticator data |
| 2 + n | Length (1 to 1024), client data JSON |
| 1 + n | Length (1 to 72), signature, ASN.1 DER as the authenticator returned it |

**`REFUSE`, `04`, agent to client, 2 bytes**: one reason byte, then the agent drops the
connection.

| Reason | Meaning |
|---|---|
| 1 | Version not supported |
| 2 | Not now: not armed, another sign-off is in progress, or too many tries |
| 3 | Refused |
| 4 | The agent is turned off |
| 5 | Enrolment is not open |

Reason 3 covers every failed check. The client is never told which one; the exact word
goes to the agent's audit log only.

**`ENROL_KEY`, `05`, client to agent**: 1 + n bytes of credential id, then the new
passkey's public key as a 65-byte P-256 point. **`ENROL_PROVE`, `06`, agent to client**:
a 32-byte nonce. Both are used only in [section 6.8](#68-enrolment).

Type `07` is reserved for the development profiles of [section 13](#13-profiles) and
does not exist in the service build.

### 6.4 Steps

```
 client                                            agent (supervisor, through the net helper)
   |  HELLO(intent, client_nonce, client_eph)  ---------->|  device check passed for this
   |                                                      |  address; makes server_eph
   |<---- CHALLENGE(server_nonce, server_eph, identity_sig, credential ids)
   |  builds T; checks identity_sig with the pinned key   |
   |  asks the passkey to sign th                         |
   |  ASSERT(credential id, authenticator data, client data, signature) --->|
   |                                                      |  the passkey check (6.6)
   |                both sides derive the keys (6.5)      |  starts the session helper
   |<==== READY (sealed) ================================ |
```

The net helper decodes `HELLO` and checks its exact size and fixed fields, then passes a
typed record to the supervisor. The supervisor repeats the bounds checks and, on
`HELLO`:

1. Refuses (`REFUSE 1`) a version other than 1; refuses a message that is not exactly 100
   bytes or whose `client_eph` is not a valid uncompressed point on the curve.
2. Refuses (`REFUSE 2`, `4` or `5`) when its state does not allow the intent: `open` and
   `off` need `armed` or `live`; `enrol` needs `enrol`. A connection is answered one
   `HELLO`. At most **3** `HELLO`s are answered per arm window, and per 60 s while live.
3. Has the device check's result for this connection ([6.9](#69-the-device-check)); a
   failed one is `REFUSE 3`.
4. Makes `server_nonce` and a fresh key pair, builds `T`, signs it, sends `CHALLENGE`.
   It keeps one pending challenge per connection, for 60 s.

The client, on `CHALLENGE`:

5. Builds `T` from its own values, the message, the pinned `agent_identity` and its own
   `location.origin`. Verifies `identity_sig`. On failure it stops, shows "This is not
   your PC's agent" and **must not** call the passkey.
6. Calls `navigator.credentials.get` with `challenge` = `th`, `rpId` = the desk's host
   name, `allowCredentials` = the listed ids, `userVerification: "required"`.
7. Sends `ASSERT`.

The net helper checks the bounds of each `ASSERT` field and converts its DER signature
to fixed 64-byte `r || s`, refusing malformed signatures. It passes that typed record
to the supervisor, which checks every bound again and, on `ASSERT`:

8. Uses up the pending challenge, whatever the outcome. A challenge is answered once.
9. Runs the passkey check with challenge `th`. A failure is `REFUSE 3` and an audit line.
10. Derives the keys ([6.5](#65-keys)).
11. For intent `open`: in `armed`, starts the session helper and a new session; in
    `live`, sends `END 5` to the old connection and hands the session to this one. Sends
    `READY`.
    For intent `off`, after the successful passkey check in step 9: stores `off`, sends
    `OFF_DONE`, ends any session (reason 6), and stops the net helper and removes the
    operating-system filters even if no session was live. The raised-console `off` path
    is separate and does not use this sign-off flow.

The client treats the session as open only after it has opened `READY`, which proves the
agent derived the same keys. Sealed frames on other channels may arrive before `READY`; this
is not an error: the client holds a bounded number of them and opens them in order only
after it has opened `READY`, and the session is still open only after `READY`.

### 6.5 Keys

```
shared = ECDH(P-256): the X coordinate, 32 bytes
key(name) = HKDF-SHA-256(input = shared, salt = th, info = "hive-desktop/1 key " || name), 32 bytes
```

| Name | Seals |
|---|---|
| `auth c2s` | `auth`, client to agent |
| `auth s2c` | `auth`, agent to client |
| `ctl c2s` | `ctl`, client to agent |
| `ctl s2c` | `ctl`, agent to client |
| `ptr c2s` | `ptr`, client to agent |

Only the client and the supervisor ever hold these keys. The net helper gets none, and
neither does the session helper: the supervisor opens every sealed frame and hands the
session helper what was inside ([section 7.3](#73-the-three-channels)). Both sides forget
the fresh private keys as soon as the keys are derived. A new sign-off (coming back, or
another device taking over) makes new keys, and the old ones are dropped.

In WebCrypto this is `deriveBits` with `ECDH`, then `deriveKey` with `HKDF` once per
name; the identity signature is checked with `verify` for `ECDSA`, which takes the
64-byte form directly.

### 6.6 The passkey check

The supervisor checks an assertion against a challenge `c`, the configured origin and
host name, and one enrolled credential. The checks run in this order; the word is what
the audit log records when one fails.

| # | Check | Word |
|---|---|---|
| 1 | The credential id is enrolled for this device (for enrolment: is the one being enrolled) | `credential` |
| 2 | The client data JSON begins with exactly `{"type":"webauthn.get","challenge":"<c in base64url, no padding>","origin":"<origin>","crossOrigin":false`, and the next byte is `}` or `,` | `client-data` |
| 3 | The authenticator data is at least 37 bytes | `authenticator-data` |
| 4 | Its first 32 bytes are SHA-256 of the host name (the passkey's RP ID) | `rp-id` |
| 5 | The user-present flag (`01`) is set | `not-present` |
| 6 | The user-verified flag (`04`) is set | `not-verified` |
| 7 | The backed-up flag (`10`) is not set without the backup-eligible flag (`08`) | `backup-flags` |
| 8 | The signature is a valid ECDSA P-256 SHA-256 signature, by the enrolled public key, over the authenticator data followed by SHA-256 of the client data JSON | `signature` |
| 9 | If the stored counter or the counter in bytes 33 to 36 is not zero, the new one is greater than the stored one; then it is stored | `counter` |

Check 2 is the "limited verification algorithm" of the Web Authentication specification
(Level 3, section 5.8.1.2). It compares bytes against a prefix the supervisor builds
itself, so no JSON parser runs as SYSTEM. The page is never shown inside a frame, so
`crossOrigin` must be `false`.

Check 6 means Face ID, Touch ID or the device's passcode: iPadOS accepts the passcode
when the face or finger is not recognised. The bar is "his device and its unlock",
not "his face".

Passkeys kept in iCloud Keychain always report a counter of zero, so check 9 does
nothing for them; it matters for a hardware security key.

### 6.7 Later touches

During a session the client can ask for a passkey touch for one of two purposes:

| Purpose | Effect when verified |
|---|---|
| 1 `secure` | Starts a new 5-minute secure window |
| 2 `extend` | Sets the session's end to 60 minutes from now, and starts a new secure window |

All four messages are sealed on `auth` ([section 8](#8-messages-after-sign-off)):

1. Client: `TOUCH_REQ(purpose)`.
2. Agent: `TOUCH_CHALLENGE(purpose, touch_nonce)`, a fresh 32-byte nonce, good for 60 s
   and for one answer.
3. Client: asks the passkey to sign
   `SHA-256("hive-desktop/1 touch" 00 || th || purpose || touch_nonce)`, where `th` is
   this connection's sign-off hash, and sends `TOUCH_ASSERT`.
4. Agent: runs the passkey check with that challenge and answers `TOUCH_RESULT`.

A failed touch changes nothing and is logged. Three failed touches in a session end it
with reason 9.

### 6.8 Enrolment

Enrolment is opened only at the PC, by the captain, in a raised console:
`hive-desktop.exe enrol`. "At the PC" is checked, not assumed: the supervisor refuses
`enrol`, and the answer of step 6, from a raised console in any session but the one that
owns the PC's own screen (a Remote Desktop session, for example), exactly as it refuses
`off` and `on` ([10.2](#102-the-command-line)). The supervisor moves to `enrol` for at
most 10 minutes. In that state the device check admits every device of the captain's own
Tailscale user (not tagged, not shared in, not the PC itself) instead of only enrolled
ones.

On the device, the Desktop tab offers **Set up this device** while the status is `enrol`.

1. `HELLO` with intent 3, `CHALLENGE` as in [6.4](#64-steps). The client verifies
   `identity_sig` as always.
2. The client calls `navigator.credentials.create` (challenge `th`, algorithm ES256 only,
   `userVerification: "required"`, `residentKey: "required"`, attestation `"none"`,
   `excludeCredentials` = the listed ids).
3. **A new passkey was made.** The client sends `ENROL_KEY` with the new credential's id
   and its public key as a 65-byte point. The browser's `getPublicKey()` gives the key
   wrapped (SubjectPublicKeyInfo); the client imports that with WebCrypto as `spki` and
   exports it as `raw`, and `getPublicKeyAlgorithm()` must be -7 (ES256). The agent
   answers `ENROL_PROVE(prove_nonce)`. The client calls `get` for the new credential with
   challenge `SHA-256("hive-desktop/1 enrol-prove" 00 || th || prove_nonce)` and sends
   `ASSERT`. The agent runs the passkey check with the key it was just given. This proves
   the device holds the private key and that the agent can verify what it signs. No
   attestation is parsed, so no CBOR parser runs as SYSTEM.
4. **The browser says the device already holds one of the listed passkeys**
   (`InvalidStateError`: a passkey made on the iPad reaches the iPhone through iCloud
   Keychain). The client calls `get` with the listed ids and challenge `th`, and sends
   `ASSERT` with no `ENROL_KEY` before it. The agent runs the passkey check with the
   stored key. `[UNSURE]` how iPadOS words the two prompts in this case; the passkey
   probe of stage 0 shows it.
5. Both sides derive the keys. The agent sends `ENROL_WAIT` with the passkey's
   fingerprint: the first 10 bytes of SHA-256 of the 65-byte public key. The page shows
   it as five groups of four hex digits.
6. The console at the PC shows the device's Tailscale name, its owner, the same
   fingerprint, and whether the passkey is new or already enrolled for another device.
   With them it shows a short code, drawn fresh for this question, and waits up to 2
   minutes for the captain to type that code back. Nothing typed before the code was
   shown can answer. The supervisor keeps the time: an answer typed later is told
   "too late" and enrols nothing.
7. The supervisor stores the device and sends `ENROL_DONE(1)`, or `ENROL_DONE(0)` if he
   typed anything else or time ran out. Nothing in WSL and nothing in his unraised
   Windows session can answer the console.

An enrolled device record holds: a label (letters, digits, space, `.`, `_`, `-`, at most
32 characters, approved at the console), the device's Tailscale stable node id, the
credential id, the public key, the counter and the date. `hive-desktop.exe devices` lists
them and `hive-desktop.exe revoke <n>` removes one; both need a raised console, in any
session: they can only show or remove access, never give it.

The passkey belongs to the desk's host name. If the PC or the tailnet is renamed, every
device has to be enrolled again.

`[UNSURE]` that passkeys can be made and used inside the desk's Home Screen app. The iPad
probe of stage 0 answers it. The fallback is to open the Desktop tab in Safari.

### 6.9 The device check

Done by the supervisor with Tailscale on Windows, read-only, through Tailscale's local
API on tailscaled's named pipe; the supervisor starts no program for it
([10.7](#107-tailscale-and-the-packet-filters)).

**When arming:**

1. Read Tailscale's status. If it is not running and connected, do not arm: `fault`
   with the word `tailscale`.
2. For each enrolled device, find the peer whose stable node id matches. Skip it unless
   it belongs to the same Tailscale user as the PC, has no tags and is not a shared-in
   device.
3. The **allowlist** is the tailnet IPv4 addresses of those peers. In `enrol` it is
   instead the addresses of every peer that passes the tests in step 2.
4. Install operating-system packet filters for the net helper's process: allow UDP on
   this port in both directions only with addresses in the allowlist on the Tailscale
   interface, and allow its loopback link to the desk. The helper runs at low rights
   and cannot change the filters. With no filter installed, no packet reaches the port.
   Remove the filters when disarming. How, in
   [10.7](#107-tailscale-and-the-packet-filters): Windows Filtering Platform filters set
   by the service, per application, remote address and Tailscale interface.
5. Give the allowlist to the net helper as a second layer. It **must** drop every
   datagram whose source address is not on it before parsing the message.

**When a connection is up** (the net helper reports a remote-address hint):

6. The hint must match an address on the supervisor's allowlist. The hint only identifies
   which peer to check; it is not proof of source identity.
7. The supervisor asks Tailscale who owns that address (`whois`). The answer's stable
   node id must match the enrolled device; its user must be the PC's user; it must have
   no tags.
8. The PC's own node is never enrollable and never passes, whatever the lists say.

When the supervisor opens enrolment from `idle`, it installs filters for the enrolment
allowlist from step 3 before starting the net helper. When enrolment closes, it stops
the helper and removes the filters. The supervisor removes all filters when disarming.

**During a session** the supervisor repeats step 7 every 60 s. If Tailscale no longer
vouches for the device (it was removed from the tailnet, its key expired, it changed
owner), the session ends with reason 10. Removing a lost device in Tailscale's admin
console therefore shuts it out within a minute, from anywhere.

The supervisor does not authorize from a helper-reported address: the operating-system
filters enforce the address allowlist, and the supervisor independently checks the
hint against its allowlist and Tailscale's answer. The helper's own source drop is a
second layer. What a program on the PC itself can and cannot do here is in
[threat-model.md](threat-model.md#43-a-program-running-as-the-captain-in-wsl-or-in-windows).

The fields read are listed in [10.7](#107-tailscale-and-the-packet-filters). The CLI's
`--json` output of Tailscale 1.104.5 on the PC has them; `[UNSURE]` that the local API
returns the same shape over the pipe to a LocalSystem client, which the read-only probe
and checkpoint 2 settle.

## 7. Sealing

### 7.1 The frame

After sign-off, every data-channel message in both directions is one sealed frame:

| Bytes | Field |
|---|---|
| 8 | Counter |
| n | AES-256-GCM ciphertext of the message |
| 16 | The GCM tag |

The nonce is four zero bytes followed by the counter. There is no associated data: each
key seals one channel in one direction, so a frame cannot be replayed on another. The
message inside is one type byte and its body ([section 8](#8-messages-after-sign-off)).
A frame is at most 16,640 bytes. Data-channel messages are binary; a text message is a
protocol error.

### 7.2 Counters

A sender starts at 0 and adds 1 for each frame on that channel and direction. It never
reuses a counter.

- **`auth` and `ctl`** are ordered and reliable. The receiver accepts only the next
  counter. Anything else, or a frame that does not open, ends the session with reason 9.
- **`ptr`** loses and reorders messages by design. The receiver accepts a frame only if
  its counter is greater than the greatest it has accepted, and silently drops the rest.
  A frame that does not open is dropped and counted; 100 of them in a session end it
  with reason 9.

### 7.3 The three channels

All three are made by both sides with `negotiated: true` and a fixed id, so nothing is
exchanged to open them.

| Id | Label | Delivery | Sealed with | Acted on by |
|---|---|---|---|---|
| 0 | `auth` | Ordered, reliable | `auth c2s`, `auth s2c` | Supervisor |
| 1 | `ctl` | Ordered, reliable | `ctl c2s`, `ctl s2c` | Session helper |
| 2 | `ptr` | Unordered, no retransmission (`maxRetransmits: 0`) | `ptr c2s` | Session helper |

The net helper passes every frame of all three to the supervisor, marked with its
channel, and cannot open any of them. The supervisor opens them and keeps the counters.
It acts on `auth` itself. What was inside a `ctl` or `ptr` frame it hands on to the
session helper without interpreting it, and the session helper checks it by the rules of
[section 8](#8-messages-after-sign-off). In the other direction the session helper gives
the supervisor a `ctl` message and the supervisor seals it.

Before sign-off the supervisor accepts only the unsealed messages of
[section 6.3](#63-messages), on `auth`. A frame on `ctl` or `ptr` then is dropped, and
after 16 of them so is the connection.

## 8. Messages after sign-off

A message that opens correctly but has an unknown type, the wrong length for its type or
a field outside its range is a protocol error and ends the session with reason 9. A
correct client never sends one. Test vectors for every message are in
[`vectors/v1.json`](vectors/v1.json).

### 8.1 `auth` channel, client to agent

| Type | Name | Body |
|---|---|---|
| `10` | `KEEPALIVE` | None. Every 5 s. |
| `11` | `TOUCH_REQ` | `u8` purpose (1 or 2) |
| `12` | `TOUCH_ASSERT` | The four fields of `ASSERT` |
| `13` | `CLOSE` | None. Ends the session with reason 1. |
| `14` | `LINK_REPORT` | `u8` seconds measured, `u16` median round trip in ms, `u16` 95th-percentile round trip in ms, `u16` packets lost per thousand, `u32` kbit/s received, `u8` frames a second, `u8` rung. Written to the audit log as the client's own figures. |
| `15` | `SAS` | None. Asks for Ctrl+Alt+Del. Honoured only inside a secure window and only if the PC's policy allows it. |

### 8.2 `auth` channel, agent to client

| Type | Name | Body |
|---|---|---|
| `20` | `READY` | 16 bytes session id; `u8` 1 new session, 2 came back; `u64` the agent's clock now; `u64` the session's end; `u64` the secure window's end; `u16` idle limit in s; `u16` silence limit in s; `u8` path; `u8` length and the device label |
| `21` | `TOUCH_CHALLENGE` | `u8` purpose; 32 bytes nonce |
| `22` | `TOUCH_RESULT` | `u8` purpose; `u8` 1 verified, 0 not; `u64` the session's end; `u64` the secure window's end |
| `23` | `NOTICE` | `u8` kind; `u64` value. Kind 1: the session ends in *value* seconds (sent at 300). Kind 2: idle ends it in *value* seconds (sent at 60). Kind 3: the path changed to *value*. |
| `24` | `END` | `u8` reason ([section 4.4](#44-how-a-session-ends)) |
| `25` | `OFF_DONE` | None. The agent is now off. |
| `26` | `ENROL_WAIT` | 10 bytes fingerprint |
| `27` | `ENROL_DONE` | `u8` 1 enrolled, 0 not |

Times are Unix milliseconds by the agent's clock. The client works out what is left from
the difference to "the agent's clock now", not from its own clock. Path: 0 unknown, 1
direct, 2 through a Tailscale relay, 3 through a peer relay.

### 8.3 `ctl` channel, client to agent

| Type | Name | Body |
|---|---|---|
| `30` | `KEY` | `u16` gen; `u8` flags (bit 0: down, bit 1: extended key); `u8` scancode, `01` to `7F` |
| `31` | `BUTTON` | `u16` gen; `u8` button (0 left, 1 right, 2 middle, 3 back, 4 forward); `u8` 1 down, 0 up; `u16` x; `u16` y |
| `32` | `WHEEL` | `u16` gen; `i16` horizontal; `i16` vertical (120 is one notch; positive is away from the user); `u16` x; `u16` y |
| `33` | `TOUCH` | `u16` gen; `u8` phase (0 down, 1 up, 2 cancelled); `u8` contact (0 to 9); `u16` x; `u16` y |
| `34` | `TILE` | `u8` tile (1 to 6); `u8` arg |
| `35` | `VIEW` | `u8` 0 whole screen, 1 focus region |
| `36` | `TEXT` | `u16` gen; `u16` length (1 to 4096); UTF-8 text |
| `37` | `RELEASE` | None. Release every key, button and contact held down. |

- **`KEY`** carries a keyboard scancode (set 1, the "make" code) and is injected as a
  scancode, so the PC's own keyboard layout decides the character. The client maps the
  browser's physical key names (`KeyboardEvent.code`) to scancodes; the agent only checks
  the range. Keys that need more than one prefixed code (Pause) are not supported.
- **`TEXT`** is typed as characters, for the on-screen keyboard and the Paste button. A
  line feed is typed as Enter and a tab as Tab. Any other character below U+0020, and
  U+007F, is a protocol error.
- **`TILE`**: 1 Unlock the PC, 2 Admin PowerShell, 3 WSL terminal, 4 Firstmate's window,
  5 An app (arg is its place in `APPS`), 6 Whole screen. Arg is 0 except for tile 5. What
  each one starts is fixed on the PC ([section 10.6](#106-tiles)). A tile is accepted
  whatever the screen shows; one that starts something waits, for 2 minutes at most,
  until the user's own desktop is showing.
- The session helper remembers what it holds down and releases all of it on `RELEASE`,
  when the connection drops, and when the session ends. The client sends `RELEASE` when
  the page loses focus.

### 8.4 `ptr` channel, client to agent

| Type | Name | Body |
|---|---|---|
| `40` | `MOVE` | `u16` gen; `u16` x; `u16` y |
| `41` | `TOUCH_MOVE` | `u16` gen; `u8` contact; `u16` x; `u16` y |

At most 120 a second.

### 8.5 `ctl` channel, agent to client

| Type | Name | Body |
|---|---|---|
| `50` | `SCREEN` | 30 bytes in all: `u16` gen; `u8` desktop; `u8` input (1 open, 0 closed); `u8` view mode; `u16` × 2 desktop size; `u16` × 4 view left, top, width, height; `u16` × 2 encoded width, height; `u8` rung; `u8` frames a second; `u16` capabilities; `u32` keyboard layout |
| `51` | `CURSOR_SHAPE` | `u16` shape id; `u8` hot spot x; `u8` hot spot y (inside the shape); `u8` width; `u8` height (1 to 64 each); width × height × 4 bytes of RGBA, not premultiplied |
| `52` | `CURSOR_USE` | `u16` shape id; `u8` 1 visible, 0 hidden |
| `53` | `TILE_RESULT` | `u8` tile; `u8` arg; `u8` result |
| `54` | `APPS` | `u8` count (0 to 16); each: `u8` length (1 to 32), UTF-8 label |

- **`SCREEN`** is the first message of a connection and is sent again whenever one of
  its fields changes, at most twice a second for rung and frame-rate changes and at once
  for the rest. Desktop: 0 the user's desktop, 1 the lock or sign-in screen, 2 an admin
  prompt or another secure screen. Capabilities: bit 0 touch input, bit 1 Ctrl+Alt+Del,
  bit 2 focus region, bit 3 text input.
- **`SCREEN.input`** is 0 while the desktop is 1 or 2 and the secure window has run out,
  and 1 otherwise. On 0 the client asks for a touch (`TOUCH_REQ`, purpose 1) the next
  time the captain tries to type or tap.
- **The client draws its "admin prompt" and "locked" banners, the input-closed state and
  the time left from these sealed messages, never from what the picture seems to show.**
- **The pointer is not in the picture.** The client draws the shape from `CURSOR_SHAPE`
  at its own pointer or finger position. Shapes are cached by id for the connection;
  larger shapes are scaled down to 64 by the agent.
- **`TILE_RESULT`**: 0 started, 1 waiting for the PC to be unlocked, 2 dropped after
  waiting 2 minutes, 3 no such tile or app, 4 could not start, 5 not available on this
  PC.
- **`APPS`** is sent once after the first `SCREEN`. The labels come from the list on the
  PC that only an administrator can change. The client shows them as text.

### 8.6 Positions and `gen`

`x` and `y` run from 0 to 65535 across the **view**: 0,0 is its top-left pixel and
65535,65535 its bottom-right pixel. The agent maps them to desktop pixels with

```
pixel_x = view_left + (x * (view_width  - 1) + 32767) / 65535     (integer division)
pixel_y = view_top  + (y * (view_height - 1) + 32767) / 65535
```

The encoded size does not enter into it, so a change of rung never moves a click.

`gen` is a counter the session helper adds 1 to whenever the desktop, the view or the
desktop size changes, starting at 1. After 65535 comes 1. A session helper that is
started in the middle of a session carries on from the last value
([section 4.6](#46-when-a-helper-stops-or-the-screen-changes-hands)).

Every positional or typing message carries the `gen` of the `SCREEN` the client was
showing when the input happened. The session helper **drops** a message whose `gen` is
not the current one. The exceptions are the ones that let go: `KEY` up, `BUTTON` up,
`TOUCH` up or cancelled and `RELEASE` are always applied to whatever is held. This is
what stops a click aimed at one screen from landing on the admin prompt that replaced it
a moment later.

While `SCREEN.input` is 0, the same rule applies to everything: only messages that let
go are applied.

## 9. The picture

One video stream, agent to client. No sound in version 1.

| Rule | Value |
|---|---|
| Codec | H.264. The agent picks, from the client's offer, the first of: High profile, Main, Constrained Baseline; `packetization-mode=1` in every case. |
| Stream | No B-frames. Parameter sets are sent in the stream before every key frame. Colour is BT.709, limited range, and says so in the stream. |
| Size | The view scaled by the rung's factor, each side rounded down to an even number. Reported in `SCREEN`. |
| Packets | A UDP datagram is at most 1200 bytes (the tailnet carries 1280). |
| Feedback the agent honours | Transport-wide congestion control, NACK with retransmission, PLI and FIR |
| Key frames | The first frame, and on PLI or FIR at most once a second. Loss is repaired first by retransmission, then by refreshing or invalidating the lost reference where the encoder can, and by a key frame last. No key frames on a timer. |
| Delay | The agent marks frames "play at once" (playout delay 0). The client sets `jitterBufferTarget` to 0 where the browser has it. |
| Still screen | No frames are sent while nothing changes. |
| Queue | The encoder holds at most one waiting frame; a newer one replaces it. |

The first picture must not reach the client before `READY`: the session helper does not
exist earlier.

`[UNSURE]` which H.264 profiles and frame sizes iPad Safari takes over WebRTC (the
largest rung is 3440 × 1440 at 60 frames a second, which is H.264 level 5.2). The
"H.264 playback" iPad probe of stage 0 answers it and may lower the top rung.

## 10. Inside the agent

This section is the contract between the lanes that build the three roles. All three are
one binary of one version, so nothing here has to stay compatible across versions; it
changes by a pull request to this document.

### 10.1 Rules for each role

| Role | Must | Must not |
|---|---|---|
| Supervisor | Start helpers only from its own install folder, with only the pipe handles they need; consume typed, bounded records and recheck every length; perform all cryptographic checks | Open a socket; read a datagram, SDP or JSON from the desk; decode network messages; interpret a `ctl` or `ptr` message before authenticating its sealed frame; start anything but its own helpers |
| Session helper | Start tile actions with the signed-in user's token; drop input by the rules of [8.6](#86-positions-and-gen) | Open a socket; hold a session key; start anything with its own token; accept a path or command from any message |
| Net helper | Parse bounded HELLO, ASSERT, ENROL_KEY and development-only DEV_ASSERT messages; convert signatures to fixed 64-byte `r || s`; emit typed, fixed-size records; pass the desk-link nonce and ack as fixed 32-byte records; relay the supervisor's agent nonce and proof; pass sealed frames in fixed-size records; drop addresses outside the allowlist; bind only the tailnet address | Run as SYSTEM or as the captain; hold any agent key; change OS packet filters; authorize a device; touch the screen, input or files |

### 10.2 The command line

| Command | Needs | Does |
|---|---|---|
| `hive-desktop.exe version` | - | Prints the version |
| `hive-desktop.exe status` | - | Prints the status file |
| `hive-desktop.exe enrol` | Raised console at the PC | Opens enrolment and takes the captain's answer ([6.8](#68-enrolment)): the supervisor draws the question's code and judges the line typed after it; the command asks only from a real console (not a pipe or a file), with its input flushed before the question |
| `hive-desktop.exe devices` | Raised console, any session | Lists enrolled devices |
| `hive-desktop.exe revoke <n>` | Raised console, any session | Removes device *n* and ends its session |
| `hive-desktop.exe off` | Raised console at the PC | Ends any session with reason 6, stops helpers, removes filters and stores `off`; no passkey required. It cannot arm, start a session, enrol or turn the agent on. |
| `hive-desktop.exe on` | Raised console at the PC | Returns `off` to `idle`; does not arm |

The raised commands talk to the supervisor over a named pipe that only administrators
and SYSTEM can open. "At the PC" means the command runs in the session that owns the
PC's own screen, keyboard and mouse; the service reads the client's session from the
pipe, and the supervisor refuses `off`, `on`, `enrol` and the enrolment answer from any
other session. `devices` and `revoke` are accepted from any raised console, because
they can only show or remove access.

Two rules keep an unraised program from standing in for the service on that pipe:

- **The service makes the pipe or faults.** It makes the pipe at start, as the first
  instance of its name. If the name is already taken, or the pipe cannot be made for any
  other reason, the supervisor faults with `settings` and does not arm until the service
  is restarted and makes its pipe: an agent that cannot be turned off at the PC does not
  run. (An agent that was `off` stays `off`.)
- **The command checks who serves the pipe.** Before it sends anything, the command
  asks Windows for the process that made the pipe and continues only if that process
  runs as LocalSystem. Otherwise it says so, sends nothing and exits non-zero; it never
  reports "off" or "removed" on the word of anything but the service.

The pipe serves one connection at a time, and a command opens a connection for each
request and closes it after the reply. A command that is waiting, such as `enrol`
waiting for a device or for the captain to type the code, therefore never keeps `off`
out.

The roles themselves (`service`, `session-helper`) are started by Windows and the
supervisor, and refuse to run when started any other way; so does the net helper, which
is its own program ([10.8](#108-the-net-helpers-rights)).

### 10.3 Files

| Path | Holds | Write | Read |
|---|---|---|---|
| `C:\Program Files\Hive\Desktop\` | The programs: `hive-desktop.exe` and `hive-desktop-net.exe` ([10.8](#108-the-net-helpers-rights)) | SYSTEM, administrators | Everyone, and `LOCAL SERVICE` read and execute |
| `C:\ProgramData\HiveDesktop\config\` | Settings: origin, host name, UDP port, desk address, the captain's account SID (`owner_sid`), the tile commands and the app list | SYSTEM, administrators | SYSTEM, administrators |
| `C:\ProgramData\HiveDesktop\devices\` | Enrolled devices and passkey public keys; the `off` marker | SYSTEM, administrators | SYSTEM, administrators |
| `C:\ProgramData\HiveDesktop\secret\` | The agent identity private key | SYSTEM | SYSTEM, administrators |
| `C:\ProgramData\HiveDesktop\pairing\` | The pairing key | SYSTEM, administrators | SYSTEM, administrators, the captain's account; not the net-helper account |
| `C:\ProgramData\HiveDesktop\public\` | `status.json`, `identity.pub` | SYSTEM, administrators | Everyone |
| `C:\ProgramData\HiveDesktop\audit.log` | The audit log | SYSTEM, administrators | SYSTEM, administrators, the captain's account; not the net-helper account or any other account |
| `C:\ProgramData\HiveDesktop\diag.log` | The diagnostic log: what failed and the Windows error code, for the first runs; started again once it passes 1 MiB | SYSTEM, administrators | SYSTEM, administrators |
| `C:\ProgramData\HiveDesktop\session-helper.log` | The session helper's diagnostic log: desktop switches, capture and encoder choices, a picture summary every 10 s; never input, text or anything from the screen. Moved to `session-helper.old.log` at 1 MiB | SYSTEM, administrators | SYSTEM, administrators |

The identity key and the pairing key files each hold the key's 32 bytes as 64 hex
digits; white space around them (a line end) is allowed. The agent and the desk read the
pairing key file the same way.

The files in those folders are `config\settings.json`, `devices\devices.json`, the `off`
marker `devices\off`, `secret\identity.key`, `pairing\pairing.key`,
`public\status.json` and `public\identity.pub`. The installer makes both keys and
`identity.pub`, and keeps them when it is run again. Text files are UTF-8 with no byte
order mark. The installer and its step list are in
[`deploy/windows/`](../../deploy/windows/README.md) and [install.md](install.md).

The audit log is readable by the captain's account so the desk, which runs as him, can
show its last lines; it never holds a keystroke, clipboard text or anything from the
screen ([section 12](#12-audit)).

The settings key `owner_sid` is required: the captain's Windows account as a SID string
of the form `S-1-5-21-a-b-c-rid`, digits only between the dashes. The installer (lane I)
must write it. Settings without it, or with any other form of SID, are a `settings`
fault. Each time the service opens the audit log, whether the file is new or was already
there, it puts this access list on the open file, protected so that nothing is inherited
from the folder: SYSTEM and administrators full access, the `owner_sid` account read
only. If the settings cannot be read or the list cannot be set, the log counts as not
opened ([section 12.4](#124-when-the-agent-cannot-write)).

### 10.4 Pipes

Three pipes, made by the supervisor and handed to the helpers as inherited handles, not
by name. Each carries frames of `u32` length, `u8` type, body. Every record from the net
helper to the supervisor has one fixed total size for its type. Fields are at fixed
offsets: connection numbers and field lengths are `u32`, channels and record types are
`u8`, counters are `u64`, IPv4 addresses are 4 bytes and ports are `u16`. A variable
field has a length followed by a zero-padded slot at its section 6 or 7 maximum; the
helper checks the bound when decoding, and the supervisor checks it again before use.
No record size depends on network input. No pipe record contains DER, JSON, CBOR or
another self-describing network value.

**Supervisor and net helper** (frames of at most 64 KiB)

| Direction | Message | Body |
|---|---|---|
| To helper | `START` | Tailnet address, UDP port, the allowlist and the desk's address; no agent key |
| From helper | `RX_LINK_NONCE` | Desk nonce, exactly 32 bytes |
| To helper | `LINK_PROOF` | Agent nonce and proof, exactly 32 bytes each |
| From helper | `RX_LINK_ACK` | Desk ack, exactly 32 bytes |
| To helper | `LINK_ACK_RESULT` | One byte: accepted (`1`) or refused (`0`) |
| To helper | `OUT` | Connection number, channel, bytes to send |
| To helper | `PEER_OK` | Connection number: send the picture to this one |
| To helper | `PEER_DROP` | Connection number |
| To helper | `ENROL_PROVE` | Connection number and fixed 32-byte prove nonce; the helper sends wire type `06` |
| To helper | `POKE_DESK` | None: send `poke` on the desk link |
| To helper | `STOP` | None |
| From helper | `LISTENING` | None: the port is bound |
| From helper | `LINK` | 1 up, 0 down; `1` only after the supervisor accepts the desk's ack |
| From helper | `PEER_UP` | Connection number, remote-address hint and port; never authorization evidence |
| From helper | `RX_HELLO` | Connection number and fixed 100-byte HELLO fields |
| From helper | `RX_ASSERT` | Connection number; credential id (length 1 to 255 plus 255-byte zero-padded slot), authenticator data (length 1 to 256 plus 256-byte slot), client data (length 1 to 1024 plus 1024-byte slot); fixed 64-byte `r || s` signature |
| From helper | `RX_ENROL_KEY` | Connection number; credential id (length 1 to 255 plus 255-byte zero-padded slot); fixed 65-byte public point |
| From helper | `RX_DEV_ASSERT` | Connection number; development builds only, no body |
| From helper | `RX_SEALED` | Connection number, channel, counter, ciphertext length, 16,616-byte zero-padded ciphertext slot and 16-byte tag; supervisor checks length and authenticates before opening contents |
| From helper | `PEER_DOWN` | Connection number |
| From helper | `RX_BAD` | Record type `0x8B`. Connection number, channel, and one byte for why: `1` a `HELLO` of another protocol version, `2` an unsealed message that is not well formed, `3` a sealed frame shorter or longer than the bounds of [section 7.1](#7-sealing). No byte of the message itself. |

`RX_BAD` is what lets the supervisor answer and log a message the helper could not turn
into a record; the helper still decides nothing. What the supervisor does with it:

- On the session's connection: why `3` on `ptr` counts as one `ptr` frame that did not
  open (100 in a session end it with reason 9); anything else ends the session with
  reason 9.
- On any other connection, for `ctl` or `ptr`: it counts as one frame before sign-off
  (16, then the connection is dropped).
- On any other connection, for `auth`: `REFUSE 1` for why `1`, otherwise `REFUSE 3`;
  the connection is dropped and a `sign-off` line is written with result `version` or
  `malformed`.

The same holds for any other record that would refuse or reset a connection that carries
something: a second `HELLO`, an `RX_ASSERT` or `RX_ENROL_KEY` that fits no challenge, or
a `PEER_UP` that gives the connection's number again.

- On the session's connection: the session ends with reason 9, in the order of
  [section 4.4](#44-how-a-session-ends). No `REFUSE` is sent.
- On the connection waiting for the enrolment answer: the enrolment ends unenrolled
  (`ENROL_DONE(0)`, an `enrol` audit line) and the opening closes.

`RX_BAD` was added while building the supervisor and is waiting for the security lane's
review ([section 14](#14-versions-and-changing-this-document), open point 15).

The net helper keeps at most two connections: the one that is signed off and one that is
signing off. A third is refused until one of them is gone.

The supervisor holds the helper to that, because the helper is not trusted:

- It keeps at most two connections itself. A `PEER_UP` for a third is a helper fault:
  the helper is stopped and handled as one that stopped by itself
  ([4.6](#46-when-a-helper-stops-or-the-screen-changes-hands)), which counts against
  the three restarts in 60 s.
- A connection it refuses or drops (`PEER_DROP`) is forgotten at once. A later record
  with that number, or with any number it was never given in a `PEER_UP`, is answered
  like any other record that fits nothing, and keeps nothing.
- It writes at most 20 `sign-off` lines for refused sign-offs in any 60 s. Further ones
  are refused and dropped in the same way but not logged, so the helper cannot fill the
  disk through the log.

**Supervisor and session helper** (frames of at most 64 KiB)

| Direction | Message | Body |
|---|---|---|
| To helper | `START` | The first `gen` to use; the tile commands and the app list from the settings; the secure window's end |
| To helper | `ATTACHED` | None: a connection is signed off. Send `SCREEN`, the pointer shape and `APPS`; start the picture with a key frame. |
| To helper | `INPUT` | Channel (`ctl` or `ptr`), one message as opened |
| To helper | `SECURE_UNTIL` | The secure window's end |
| To helper | `PATH` | 0 to 3 as in `READY`: the ladder's ceiling depends on it |
| To helper | `LOCKED` | 1 or 0: Windows' own lock notification for the screen session |
| To helper | `SAS` | None: raise Ctrl+Alt+Del |
| To helper | `DETACHED` | None: the connection dropped. Release everything, stop the picture. |
| To helper | `END` | Reason: release everything, lock, exit |
| From helper | `READY` | None |
| From helper | `OUT` | One `ctl` message for the supervisor to seal and send |
| From helper | `ACTIVITY` | None: input was accepted. At most once a second. |
| From helper | `DESKTOP` | The current `gen`; 0, 1 or 2 as in `SCREEN` |
| From helper | `TILE_DONE` | Tile, arg, result |
| From helper | `REJECT` | None: a message broke a rule of [section 8](#8-messages-after-sign-off). The supervisor ends the session with reason 9. |
| From helper | `LOCK_DONE` | None |
| From helper | `FAULT` | A fault word number |

**Session helper and net helper** (frames of at most 4 MiB)

| Direction | Message | Body |
|---|---|---|
| To net helper | `VIDEO` | Record type `0x01`. `u64` capture time in microseconds; `u8` 1 for a key frame; the encoded frame (Annex B) |
| To net helper | `RATES` | Record type `0x02`. `u32` kbit/s padding tops the sent rate up to; `u32` kbit/s to probe towards ([ladder.md](ladder.md), section 4, "Asking the link for more"). Sent when either changes. |
| To session helper | `FEEDBACK` | Record type `0x81`. `u32` estimated kbit/s; `u16` round trip in ms; `u16` loss per thousand; `u16` milliseconds of picture waiting to be sent; `u8` 1 if a key frame was asked for; `u8` 1 if the link pads the picture now (it does only while the picture moves, or for up to 1 s after a burst of frames shorter than 1 s; [ladder.md](ladder.md), section 4) |

These records do not go straight from one helper to the other. Each helper has its own
media pipe to the supervisor (two anonymous pipes, one each way), made when that helper
starts and inherited by it, with the handle values on its command line:
`hive-desktop.exe session-helper --media <video> <feedback>` and
`hive-desktop-net.exe --media <video> <feedback>`, both decimal, `<video>` the end that
carries `VIDEO` and `RATES`, and `<feedback>` the end that carries `FEEDBACK`. The supervisor relays
between them:

- `VIDEO` and `RATES` from the session helper are passed on whole, and only when well
  formed; a record cut short by a crash is never passed on, and anything else ends the
  relay from that session helper.
- The net helper hands `RATES` to its transport for the connection it sends the picture
  to (`Agent::set_bitrate`). It only steers padding and probing, which stay inside the
  ladder's bounds, and one for a connection that is gone is dropped.
- `FEEDBACK` from the net helper is decoded and the supervisor writes its own copy, so the
  SYSTEM session helper never reads a byte the net helper wrote. A malformed one ends the
  relay from that net helper.
- `FEEDBACK` is advisory and each record replaces the last, so a slow reader never stalls
  the writer: the net helper writes it from a short queue of its own and drops a record
  when the queue is full, and the session helper reads its end even before it uses it.
- Either helper can restart without the other: a new one brings its own pipe, and a
  record for a helper that is gone is dropped.

The net helper answers with H.264 of whatever profile the offer chose
([section 9](#9-the-picture)); the session helper encodes Constrained Baseline unless it is
told otherwise, which every one of those profiles decodes. Telling it the profile is
left for after v1's first run.

`FEEDBACK` is the only thing the session helper takes from the net helper. It only steers
picture quality, and the session helper keeps every value inside the ladder's bounds
([ladder.md](ladder.md)). Input reaches the session helper only from the supervisor,
after the supervisor has opened it.

The session helper encodes nothing for a connection before its first `FEEDBACK`. If none
has come 1 s after `ATTACHED`, it starts from an assumed 1,500 kbit/s and 250 ms round
trip, which the ladder clamps like any estimate. It captures the primary display;
`SCREEN`'s desktop size and every position refer to it. Without media handles on its
command line, or with handles that are not pipes, it runs with input and tiles but no
picture. If its `FEEDBACK` pipe ends or carries anything but `FEEDBACK`, it stops the
picture until it is started again.

`[UNSURE]` whether Windows lets the session helper raise Ctrl+Alt+Del (`SendSAS`) or only
the service process itself. If only the service can, the supervisor makes the call and
the `SAS` message goes away.

### 10.5 The service

The service is `HiveDesktop`, LocalSystem, automatic start, with Windows' restart on
failure. It registers for session-change notifications. Its security descriptor gives
the captain's account query, start, stop and user-defined control, and nothing else.

### 10.6 Tiles

| Tile | The session helper does | As whom |
|---|---|---|
| 1 Unlock the PC | Wakes the display; shows the whole screen | Nothing is run |
| 2 Admin PowerShell | Starts Windows Terminal with PowerShell through Windows' "run as administrator" verb, so Windows shows its own admin prompt | The signed-in user |
| 3 WSL terminal | Starts Windows Terminal with the WSL profile named in the settings | The signed-in user |
| 4 Firstmate's window | Brings the window named in the settings to the front, or starts the one fixed command from the settings | The signed-in user |
| 5 An app | Starts entry *arg* of the app list | The signed-in user |
| 6 Whole screen | Shows the whole screen | Nothing is run |

Every command line comes from the settings file, written by the installer and editable
only by an administrator. No byte of any message becomes part of a command line: a tile
is a number, an app is a place in the list.

After a tile that starts something, the session helper places the new window in the
focus region and changes the view to it when the capability bit says it can. The lock
screen, the sign-in screen and admin prompts are always shown whole.

### 10.7 Tailscale and the packet filters

Settles open points 6 and 12 for the first install; checkpoint 2 proves them. Everything
here is the supervisor's, in the service process. The rules applied to Tailscale's answers
are those of [6.9](#69-the-device-check); this is how the answers are read and how the
filters are made.

**Reading Tailscale.** The supervisor opens tailscaled's local API pipe,
`\\.\pipe\ProtectedPrefix\Administrators\Tailscale\tailscaled` (only administrators and
LocalSystem can make a pipe under that prefix), with identification-only quality of
service. Before it sends anything it asks Windows which process serves the pipe, and
goes on only if that process runs as LocalSystem from
`C:\Program Files\Tailscale\tailscaled.exe`. It sends one fixed request, with
`Host: local-tailscaled.sock` and `Connection: close`, and reads until tailscaled closes
the connection, at most 4 MiB, at most 5 s:

| Request | Used for |
|---|---|
| `GET /localapi/v0/status` | Arming (steps 1 to 3), and read again before each 60 s recheck; the path of a session's device comes from the last one read (a sign-off sees the path at arming, a recheck the current one), so whois itself is one exchange |
| `GET /localapi/v0/whois?addr=<a.b.c.d>` | Steps 6 and 7, at sign-off and every 60 s; the address is formatted by the supervisor from four bytes |

The response must be a `200` whose body is complete by its `Content-Length` or its
chunked framing; anything else is no answer. The JSON is read strictly for the fields
below and any other field is ignored:

| Answer | Field | Becomes |
|---|---|---|
| status | `BackendState` | Running and connected only when it is `Running` |
| status | `Self` and each value of `Peer`: `ID`, `UserID`, `TailscaleIPs`, `DNSName` (else `HostName`), `Tags`, `CurAddr`, `PeerRelay`, `Relay` | Stable node id, user, the first IPv4 address, name, tagged when `Tags` is not empty, never shared in (the status does not say it: `ShareeNode` marks a node shared *to* this one's owner, not in from another tailnet, so it is ignored; a status peer is eligible only by its user, and whois's `Sharer` refuses a shared-in node), the path (direct when `CurAddr` is set, else peer relay, else relay, else unknown) |
| status | `User[<id>].LoginName` | The owner shown at the console |
| whois | `Node.StableID`, `Node.User`, `Node.Addresses`, `Node.Tags`, `Node.Sharer`, `Node.Name` | Stable node id, user, tagged, shared in when `Sharer` is not 0, name. The answer counts only if `Node.Addresses` holds the asked address as a `/32` and `UserProfile.ID` equals `Node.User` |
| whois | `UserProfile.LoginName` | The owner |

The PC's own node without an IPv4 address, or a user id that is not positive, is no
answer; a peer without one is left out and can never be on the allowlist.

**The filters.** All of them apply to the net helper's program only,
`C:\Program Files\Hive\Desktop\hive-desktop-net.exe`, by its Windows Filtering Platform
application id, and exist only while armed or enrolling:

1. **The bounds.** The supervisor opens a WFP *dynamic* session and, in one transaction,
   adds its own sublayer at the highest weight (65535) and these filters at the
   application layer enforcement points:

   | Layer | Action | Matches, besides the program |
   |---|---|---|
   | IPv4 inbound first packet | permit | UDP; local address the PC's tailnet address; local port the agent's; the interface that holds the tailnet address; remote address any one on the allowlist |
   | IPv4 outbound first packet | permit | The same |
   | IPv4 outbound first packet | permit | TCP; remote address and port the desk's, on loopback |
   | IPv4 and IPv6, inbound, outbound and listen | **hard** block | Everything |

   Within the sublayer a permit outweighs the block. The blocks clear their action
   right, so no other sublayer's permit can override them; the permits do not, so they
   never widen what any other filter blocks. The interface is found by the address it
   holds, not by its name. A dynamic session's objects are deleted by Windows when the
   session closes, which the supervisor does to remove them, and also when the service
   process dies, so no filter outlives the process that vouches for it.
2. **The admit.** Windows Firewall blocks unsolicited inbound packets by default, before
   anything of the agent's can permit them. So, after the bounds are in place, the
   supervisor adds one Windows Firewall rule through the firewall's COM interface,
   `Hive Desktop net helper (armed)`: inbound, allow, UDP, the agent's port, remote
   addresses the allowlist, all profiles, for the net helper's program. It widens
   nothing the bounds forbid. It is removed before the bounds when disarming, and any
   rule of that name is removed when the service starts (Windows restarts it on
   failure), so a service that died while armed leaves nothing open for long. The net
   helper must exit when its pipe to the supervisor closes, so it does not outlive the
   bounds either `[UNSURE]` until the net helper is built. The
   installer makes no firewall rule for the net helper; the uninstaller removes any rule
   of that name.

If any step fails, everything made so far is removed, no net helper is started and the
arm faults with `port`.

`[UNSURE]`, settled by the read-only probe
(`deploy/windows/Probe-HiveDesktopTailnet.ps1`) and checkpoint 2: that tailscaled lets a
LocalSystem client read `status` and `whois` over the pipe; that no other sublayer on the
PC sits at weight 65535 with a hard permit for all programs; and that a Windows Firewall
allow rule is what lets the first packet in on this build.

### 10.8 The net helper's rights

Settles open point 11 for the first install; checkpoint 2 proves it. The packet filters
(open point 12) are keyed on this program: they apply to `hive-desktop-net.exe` only.

**The program.** The net helper is its own small program, `hive-desktop-net.exe`, beside
`hive-desktop.exe` in the install folder, of the same version. It has no window code
(it imports nothing from `user32.dll`), so it starts without a desktop it can use. It
refuses to run as SYSTEM, as an administrator, or with standard input that is not a pipe.

**The token.** The supervisor starts it with a token for `NT AUTHORITY\LOCAL SERVICE`
(`LogonUserW` with a service logon, which LocalSystem may do), cut down before use:
every privilege removed (`CreateRestrictedToken` with `DISABLE_MAX_PRIVILEGE`, which
also removes `SeImpersonatePrivilege` and `SeAssignPrimaryTokenPrivilege`) and its
integrity lowered to **Low**. So it cannot read the identity key, the pairing key, the
settings, the devices or the audit log (their access lists do not name `LOCAL SERVICE`),
cannot open or write into any process at a higher integrity level, including other
`LOCAL SERVICE` services, cannot change filters, and holds no right to become anyone
else. It inherits only its pipe ends: two to the supervisor as
standard input and output, and a pipe for its standard error, which the supervisor
writes to `diag.log` as untrusted text (printable ASCII only, one line at most 200
characters, at most 30 lines a minute). Its media pipe ([10.4](#104-pipes)) is two more
inherited handles, named on its command line.
It starts inside a job object of its own that holds one process at most and ends
whatever is in it when the supervisor closes it (`JOB_OBJECT_LIMIT_ACTIVE_PROCESS` of 1
with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, given at creation with
`PROC_THREAD_ATTRIBUTE_JOB_LIST`). So it can start no process to hold its pipe ends open
after it, and when it is ended, or the service dies, its ends of every pipe close.
The supervisor's event loop never waits on the net helper. It writes to its standard
input from a queue of 256 records on a thread of its own; a net helper that lets the
queue fill has stopped reading. That is a helper fault, which the supervisor raises
itself when the queue fills, not when the helper's pipes close: the helper is ended and
handled as one that stopped by itself
([4.6](#46-when-a-helper-stops-or-the-screen-changes-hands)), which counts against the
three restarts in 60 s, once for that helper however its end is then also reported. The
relay's writes of `VIDEO` to its media pipe are on the relay's own thread, and dropping
or replacing that pipe never waits for a write in progress.
`[UNSURE]` that the job attribute is accepted for a process started with
`CreateProcessAsUserW` and this token on this build: the first install shows it, and a
failure is the `helper` fault with the error code in `diag.log`.
`[UNSURE]` that `LogonUserW` gives LocalSystem a `LOCAL SERVICE` token on this build:
checkpoint 2 shows it, and a failure is the `helper` fault with the error code in
`diag.log`. If it fails, the fallback is open point 11's: the net helper as its own
service.

## 11. Limits and timers

One table, so a number is changed in one place. "Agent" values are compiled in; none can
be set from the desk.

| What | Value | Kept by |
|---|---|---|
| Arm window | 120 s | Supervisor |
| Arms | 12 per 15 minutes | Supervisor |
| `HELLO`s answered | 3 per arm window; 3 per 60 s while live | Supervisor |
| Pending challenge; touch nonce | 60 s, one answer | Supervisor |
| Session length; extension | 60 minutes; 60 minutes from the touch | Supervisor |
| "Ending soon" notice | 300 s before the end | Supervisor |
| Idle end; notice | 900 s; 60 s before | Supervisor |
| Silence end; keepalive | 60 s; every 5 s | Supervisor; client |
| Secure window | 300 s from a verified touch | Supervisor, session helper |
| Failed touches | 3 per session | Supervisor |
| Tile wait for unlock | 120 s | Session helper |
| Enrolment window; console answer | 10 minutes; 2 minutes | Supervisor |
| Lock confirmation | 5 s, one retry | Supervisor |
| Helper restarts | 3 in any 60 s | Supervisor |
| No session owns the screen | 30 s | Supervisor |
| Device re-check during a session | Every 60 s | Supervisor |
| Sealed frame | 16,640 bytes | Both |
| `ptr` frames that do not open | 100 per session | Supervisor |
| Frames on `ctl` or `ptr` before sign-off | 16, then the connection is dropped | Supervisor |
| Connections kept | 2: one signed off, one signing off | Net helper; supervisor (a third is a helper fault) |
| Refused sign-offs logged | 20 in any 60 s | Supervisor |
| `MOVE` rate | 120 a second | Client |
| Credential id; credentials listed | 255 bytes; 8 | Both |
| Authenticator data; client data; signature | 256; 1024; 72 bytes | Both |
| `TEXT` | 4096 bytes | Both |
| Cursor shape | 64 × 64 | Both |
| App list; label | 16; 32 bytes | Both |
| UDP port | 48446 unless the settings say otherwise | Agent |
| UDP datagram | 1200 bytes | Net helper |
| Step token | 180 s, opens once | Desk |
| Opens | 6 per 15 minutes, kept on disk | Desk |
| Wait for the agent's link; for the answer | 8 s; 8 s | Desk |
| Offer, answer | 16 KiB each | Desk, net helper |
| Websocket message | 32 KiB | Desk |
| Pass | Until the agent is idle; 12 hours at most | Desk |
| Status re-read | Every 5 s while armed, in enrolment, live or ending | Desk |
| Agent link retry | Every 2 s | Net helper |

## 12. Audit

### 12.1 The agent's log

`C:\ProgramData\HiveDesktop\audit.log` is the full record, with one line per event:
a UTC time, an event word, then `key=value` pairs from fixed sets. The Windows Event Log
mirrors only these event words, with no keys: `service-start`, `service-stop`, `arm`
(only when the agent armed), `disarm`, `session-start`, `session-end`, `off` and
`console-off`. It never carries a device label, session id, screen state, tile or path.
Other accounts on the PC may be able to read the Event Log [UNSURE], so it holds nothing
that `audit.log` restricts.

| Event | Keys |
|---|---|
| `service-start`, `service-stop` | `version` |
| `arm` | `result` (`armed`, `ignored-off`, `ignored-limit`) |
| `disarm` | No keys; written when `armed` returns to `idle` after 120 s with no session |
| `control-ignored` | `code` |
| `device-check` | `result` (`ok`, or the failing step), `device` |
| `sign-off` | `intent`, `result` (`ok`, or a word of [6.6](#66-the-passkey-check), or `version`, `malformed`, `state`, `tries`, `device`), `device`. Refused ones: at most 20 lines in any 60 s ([10.4](#104-pipes)) |
| `session-start`, `session-resume` | `session`, `device`, `path` |
| `touch` | `session`, `purpose`, `result` |
| `desktop` | `session`, `screen` (`user`, `lock`, `secure`) |
| `secure-input` | `session`, `screen`: the first input accepted on a secure screen after each touch |
| `tile` | `session`, `tile`, `arg`, `result` |
| `link-report` | `session`, `path`, and the client's figures |
| `session-end` | `session`, `reason`, `lock` (`confirmed`, `unconfirmed`) |
| `enrol` | `result`, `device`, `fingerprint`, `passkey` (`new`, `existing`) |
| `revoke` | `device` |
| `off` | `source` (`desk`), `device` |
| `console-off` | `source` (`raised-console`) |
| `on` | `source` (`raised-console`) |
| `helper-restart` | `session`, `role` (`session`, `net`), `result` (`started`, `gave-up`) |
| `fault` | `word` |

Values are fixed words, numbers, hex, or an enrolled device's label. Nothing received
from the network is ever written as text. The log never holds keystrokes, typed or
pasted text, clipboard contents or anything from the screen.

### 12.2 The desk's log

`desktop-audit.log` in the desk's data folder (mode 0600) and `gateway-audit
action=desktop` in the journal: every first tap, second tap, refusal and grant, with the
operation, the tile's name and a fixed reason word; the agent link coming up and going
down; each offer relayed; each push alert sent.

### 12.3 Fault words

`tailscale` (not running or not connected), `no-device` (no enrolled device is known to
Tailscale), `port` (the UDP port could not be bound), `helper` (a helper would not start
or kept stopping), `screen` (no session owns the screen, or capture failed), `encoder`
(no encoder could be started), `settings` (the settings or the device list could not be
read, the audit log, the `off` marker or the device list could not be written, or the
raised console's pipe could not be made, [10.2](#102-the-command-line)).

### 12.4 When the agent cannot write

The agent does not run unaudited. If the audit log cannot be opened at service start
(which includes putting its access list on it, [section 10.3](#103-files)), or
any audit line cannot be written, the supervisor faults with `settings`:

- It does not arm, open enrolment, or accept a sign-off that would open or resume a
  session or enrol a device. A sign-off with intent `off` is still honoured: turning off
  is always allowed.
- A live session ends with reason 7, in the order of
  [section 4.4](#44-how-a-session-ends), so the PC is locked; then the state is `fault`.
- `armed` and `enrol` close the port and become `fault`. `off` stays `off`.
- The fault clears only when a later arm, or a later enrolment opened at the PC, first
  writes the `fault` line to the log. If the log could not be opened at all, only a
  restart of the service tries again.

The same holds when the agent cannot store something it must keep across a restart: the
`off` marker of a desk hard-off (no `OFF_DONE` is sent and the connection is dropped), or
a passkey's new counter after a sign-off or a touch. A failed store at the raised console
(`off`, `on`, `revoke`, the right code typed for an enrolment) fails there and changes nothing.

## 13. Profiles

The same messages in every case. What differs is which process holds which role.

| Profile | What it is | Differences |
|---|---|---|
| **Service** | The installed agent. The only profile in a release build. | None: this document. |
| **Prototype** (stage 1) | One unraised process run by hand in the captain's session, to prove the picture and input before the service exists | It cannot see the lock screen or admin prompts. It takes the one allowed device address on its command line and binds only the tailnet address. It runs for 30 minutes at most and never starts by itself. |
| **Test agent** | One process on Linux that sends a test picture, for building the client, the transport and the sign-off without the PC | It reads its allowlist, its identity key and its enrolled passkeys from a file. |

A development build of the prototype or the test agent may be compiled with the feature
`insecure-dev`. Only then does the agent accept message type `07` (`DEV_ASSERT`, no
body) in place of `ASSERT`, skipping the passkey check and nothing else: the key
exchange, the identity signature and the sealing are unchanged. The rules for it:

- The code for type `07` **must not** be compiled into the service build. This is a
  build-time feature, not a setting.
- The client sends `07` only when the desk's page says so, which only a desk started
  with `HIVE_GATEWAY_DESKTOP_AUTH=dev-none` does. A desk on the live desk's port
  refuses to start with that setting: it is for a throwaway desk on its own port. The
  page shows a permanent "DEV: no passkey" banner.
- On the real PC it is allowed only in the prototype, with the single-address allowlist,
  under the captain's standing go for unraised prototype runs.

## 14. Versions and changing this document

- The protocol version is the byte in `HELLO` and `CHALLENGE` and the `1` in every label.
  A change to any byte layout, label, check or key derivation is a new version.
- The page and the agent are updated separately (the agent only at the PC). An agent
  refuses a version it does not know with `REFUSE 1`; the page then says the PC's agent
  needs updating.
- Message types not listed here are protocol errors. New optional abilities are added
  as capability bits in `SCREEN`, not by guessing.
- A change is one pull request that edits this document, the reference in
  `tests/desktop_protocol/reference.py` and the vectors together
  (`uv run python -m tests.desktop_protocol.make_vectors`). A test fails if the three
  disagree. Changes to sections 4 to 8, 10.1 and 13 need the security lane's review.

## 15. Open points

| # | Not known yet | Settled by | If the answer is no |
|---|---|---|---|
| 1 | iPad Safari sends WebRTC to a tailnet address offered as the only candidate | C2 probe or checkpoint 1 | Bring it back to the captain as a decision ([5.4](#54-offer-and-answer)) |
| 2 | Passkeys work inside the Home Screen app | Stage 0 iPad probe | Open the Desktop tab in Safari |
| 3 | Which H.264 profiles and sizes iPad Safari decodes over WebRTC | Stage 0 iPad probe | Lower the top rung |
| 4 | `tailscale serve` passes the websocket upgrade with the owner header (already open for the Terminal page, `docs/terminal.md`) | Checkpoint 1 | The set-up path needs another carrier; this document changes |
| 5 | An unraised `sc.exe control` from WSL reaches the service with the rights the installer sets | Checkpoint 2 | Arm through a one-line request file, as the admin helper does |
| 6 | The field names in Tailscale's status and `whois` output on the Windows build, as the local API gives them to a LocalSystem client. Proposed in [10.7](#107-tailscale-and-the-packet-filters); the CLI's output on the PC has them | The read-only probe, then checkpoint 2 | Adjust [10.7](#107-tailscale-and-the-packet-filters) |
| 7 | Typing a Windows Hello PIN with injected scancodes works on the lock screen | Checkpoint 2 | Use the password box |
| 8 | The low-rights account can bind the UDP port and reach `127.0.0.1:8480` | Checkpoint 2 | The supervisor's installer grants exactly that and no more |
| 9 | Text typed as characters (`TEXT`) is accepted on the lock screen and admin prompts | Checkpoint 2 | The on-screen keyboard maps to scancodes for those screens |
| 10 | The on-screen keyboard of iPadOS reports usable key names to a page | Stage 0 iPad probe | It sends `TEXT` only |
| 11 | Which Windows mechanism gives the net helper its low rights and still lets it be started with inherited pipes. Proposed in [10.8](#108-the-net-helpers-rights): a cut-down `LOCAL SERVICE` token at Low integrity | The security lane reviews, checkpoint 2 proves | The net helper becomes its own Windows service and the pipes get names that only it and SYSTEM can open |
| 12 | Whether service-set Windows Filtering Platform filters can bind the net-helper application and UDP port to the Tailscale interface and allowlisted remote addresses in both directions, with its loopback desk link. Proposed in [10.7](#107-tailscale-and-the-packet-filters): WFP bounds in a dynamic session plus a Windows Firewall admit while armed | Checkpoint 2, forged-request script | Keep the port unreachable unless the filters are installed |
| 13 | Arming to a proved desk link takes well under the desk's 8 s wait | Checkpoint 2 | Raise the wait; the arm window is 120 s |
| 14 | Whether the session helper or only the service may raise Ctrl+Alt+Del | Checkpoint 2 | The supervisor makes the call ([10.4](#104-pipes)) |
| 15 | Whether the net-helper record `RX_BAD` (`0x8B`, [10.4](#104-pipes)) stays. It is security-relevant: it is a record from the untrusted helper that the supervisor acts on (it can end a session with reason 9, drop a connection, and cause a `REFUSE` and a `sign-off` audit line). It carries a connection number, a channel and a one-byte reason, and no network bytes. | The security lane's review ([section 14](#14-versions-and-changing-this-document)) | Remove the record; the helper drops such messages, and a `HELLO` of another version gets no `REFUSE 1` |

## 16. Numbers kept for the crew channel

The crew channel ([crew.md](crew.md)) is an optional ability of this version, announced
by capability bit 4 (`0x0010`) of `SCREEN`. It changes no message, label, key, timer or
check of this document. It takes these numbers and names, which nothing above uses. An
agent that does not set the bit treats each message type as the protocol error it is
today, and ignores and logs code 201 as it does today.

| Kind | Kept for the crew channel |
|---|---|
| Message types | `16` to `18`, `28` to `2A`, `55`, `60` to `6E`, `70` to `77` |
| `SCREEN` capability | Bit 4 |
| Session end reasons | 11 `crew-end`, 12 `handed-over` |
| Service control code | 201, stop the crew |
| Labels | `"hive-desktop/1 grant"`, `"hive-desktop/1 crew"`, `"hive-desktop/1 crew-proof"` |
| Key names | `crew c2s`, `crew s2c` |
| Desk-link message | `{"t":"crew","d":"<hex>"}` |
| Public file | `crew.json`, beside `status.json`, which is not changed |
| Audit event words | Every word that begins with `crew-` |
| Raised-console commands | `crew`, `crew on`, `crew off`, `crew stop`, `crew-admin` |
| Program and files | `hive-desktop-scan.exe` in the install folder; `config\crew-policy.json`, `config\crew-guard.json`, `devices\crew-off` and the `review\` folder under `C:\ProgramData\HiveDesktop\` |

## Appendix: where this differs from the build plan

The plan (`data/hive-rd-native-plan/report.md` in firstmate's home, approved by the
captain on 7 Dec 2026) left the protocol to this document. Seven things here are
decisions the plan did not make or stated differently. None changes what the captain
approved. [ADR 0037](../adr/0037-native-remote-desktop-windows-side-trust-anchor.md)
names the two largest and points here for the rest.

| # | The plan | This document | Why |
|---|---|---|---|
| 1 | The agent "dials out to `127.0.0.1:8480` with a pairing key made at install; retries quietly while the desk is down" (11.5). Yet between sessions there is "only the idle supervisor. No helper, no port." (10), and it is the net helper that "keeps the link to the desk" and "runs only while a session is armed" (3.2). | Arming is a service control code. The link to the desk exists only while armed or live, and is held by the net helper. Status is read from a file. | The three statements cannot all hold. This way the idle agent is one SYSTEM process with no socket and no parser, and the SYSTEM service never reads anything the desk wrote. |
| 2 | "The challenge is tied to this exact encrypted connection" (9.3) | A key exchange that ends in the supervisor, signed by the agent and by the passkey; every later message sealed between the page and the supervisor | Tying the challenge to the WebRTC connection would rest on what the low-rights helper reports. Sealing also makes "a flaw in that parsing does not hand out SYSTEM" (3.2) true for the keyboard, not only for the process. |
| 3 | "The agent asks Tailscale on Windows who owns it" (9.3) | The supervisor builds the allowlist from Tailscale; OS filters enforce it bidirectionally, the net helper drops disallowed source addresses as a second layer, and the supervisor checks the address hint with its own allowlist and Tailscale | The operating system blocks unallowed peers before the helper; a helper-reported address is never authorization evidence. |
| 4 | Passkey check with `p256`, `sha2`, `ciborium` (5.1) | No CBOR: the public key comes from `getPublicKey()` and is proved by an assertion; the client data is checked without a JSON parser | Fewer parsers in a SYSTEM process. |
| 5 | Sessions are "extended by one touch" (D6) | One **passkey** touch | The plan says "tap" for the screen and "touch" for the passkey throughout. A tap would let anyone holding the unlocked iPad extend. |
| 6 | The agent's log is "administrators-only", and "the Desktop tab shows the agent's last entries" (9.7) | Only SYSTEM and administrators can write the log; SYSTEM, administrators and the captain's account can read it. The Windows Event Log carries only the coarse event words. | The desk runs as the captain and has to read the log to show it; no other account can read it. The log holds the events of [section 12](#12-audit) and never a keystroke, text or picture. |
| 7 | The net helper passes "small fixed-size input messages" to the session helper, which "checks again" (3.2, 9.5) | The supervisor opens every sealed message and passes input on to the session helper | One holder of the session keys. A session helper that has to be started again (sign-out, a crash) does not break the connection, and no counter is ever used twice with one key. |
