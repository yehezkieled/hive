# The crew channel, version 1

How firstmate's AI agents may act on the PC's desktop: a separate channel that the
captain grants with a passkey touch, that the PC audits, and that he can stop with one
tap. It goes with [protocol.md](protocol.md), which it builds on and does not change,
with [financial-guard.md](financial-guard.md), which holds the rule that the channel
never touches his money, and with the test vectors in
[`vectors/crew-v1.json`](vectors/crew-v1.json).

Status: draft, 2026-12-08, stage K0 of the crew channel. No product code exists for it
and nothing here has run on the Windows PC. It has not had its security review yet
([threat-model.md, section 9](threat-model.md#9-the-crew-channel) is what that review
checks it against). Anything not checked against a file, a command, a document or a
source is marked `[UNSURE]` and listed in [section 15](#15-open-points) with the test
that settles it.

Words are used as in [protocol.md](protocol.md): **must**, **must not** and **may**; "the
client" is the desk's Desktop page; "the agent" is the Windows program
`hive-desktop.exe`. Because "agent" already means that program, firstmate's AI agents are
called **the crew** here. All multi-byte integers are big-endian.

## 1. What it is, and the one rule

Today the Desktop is the captain's alone: his enrolled device, his passkey, his keyboard.
The crew channel lets an AI worker see and use the desktop for one task, for a set time,
inside limits he signed.

**The one rule: the captain opens the door and hands over. The crew never opens the
door.** Everything below follows from it.

| The channel must guarantee | Kept by |
|---|---|
| Nothing a crew member sends is acted on without a live grant that the captain's passkey signed | [Section 5](#5-grants), [section 6](#6-the-crew-link) |
| A grant says exactly what is allowed: one tier, one app or the desktop, a number of minutes, one task, one worker's key | [5.2](#52-the-grant-body) |
| The crew cannot unlock the PC, sign off, enrol a device, answer the passkey, or make, widen or lengthen a grant | [Section 3](#3-tiers), [5.5](#55-what-a-grant-is) |
| The crew never touches the captain's financials | [financial-guard.md](financial-guard.md) |
| The captain's own input always wins | [Section 9](#9-beside-the-captains-session) |
| Every grant, every block and every end is in the PC's log; every crew action and every picture the crew was shown is kept on the PC for 7 days | [Section 11](#11-audit-and-review) |
| One tap stops it, with no passkey and no session | [Section 8](#8-how-a-grant-ends) |
| The captain's own path is byte for byte what it was | [Section 14](#14-versions-vectors-and-changing-this-document) |

What the channel is not: it is not a second way into the PC. A grant exists only inside a
session the captain opened himself, with his device and his passkey, on a PC he unlocked.

## 2. Terms

| Term | Meaning |
|---|---|
| **Crew** | Firstmate's AI workers. They run in WSL as the captain's user. |
| **Crew channel** | Everything in this document. Off as installed. |
| **Grant** | The captain's signed permission for one task: a tier, an app or the desktop, minutes, a task label and one worker's public key. It lives in the supervisor's memory and nowhere else. |
| **Tier** | How much a grant allows, 0 to 5 ([section 3](#3-tiers)). |
| **Crew tool** | The program in WSL through which a worker looks and acts. One process per grant. It holds the grant's private key in memory. |
| **Crew link** | The sealed connection between the crew tool and the supervisor. It rides the desk's existing link to the agent; it opens no port. |
| **Crew helper** | A new role of the agent: a process with the signed-in user's unraised token. It injects the crew's input and does nothing else. |
| **Scan helper** | A new, small program beside the agent, `hive-desktop-scan.exe`: a low-rights process that reads text out of pictures for the financial guard. |
| **Still** | One picture of what the crew may see, sent only when asked for. The crew gets no video. |
| **Ride-along** | The captain stays connected while the crew works. The default. |
| **Hand-over** | The captain leaves and the session stays open for the crew until the grant ends. Only when the grant says so. |
| **Permit** | Tier 5: permission to answer one named admin prompt once, made only at the PC ([3.2](#32-tier-5-one-admin-prompt)). |
| **Crew policy** | The file on the PC, writable only by an administrator, that holds the ceiling, the crew app list and the admin list ([3.3](#33-the-pcs-crew-policy)). |
| **Money app, money site, money surface** | What the financial guard keeps the crew away from ([financial-guard.md, section 3](financial-guard.md#3-what-counts-as-money)). |
| **Trip** | The guard ending a grant because a money surface appeared while the crew was acting. |

## 3. Tiers

### 3.1 The tiers

Tier 0 is the installed state and the state between grants. A grant names exactly one
tier from 1 to 4.

| Tier | Name | The crew may | Longest grant |
|---|---|---|---|
| 0 | None | Nothing. No crew process runs and crew frames are dropped unread. | - |
| 1 | Look at one app | Ask for stills of one app from the crew app list | 60 minutes |
| 2 | Look at the desktop | Ask for stills of the whole unlocked desktop | 30 minutes |
| 3 | Work in one app | Tier 1, and pointer, keys and typed text into that app's windows only | 60 minutes |
| 4 | Work on the desktop | Tier 2, and pointer, keys and typed text anywhere on the unlocked desktop that is not raised, and starting entries of the crew app list | 30 minutes |
| 5 | Answer one admin prompt | On top of a live tier 3 or 4 grant: one "Yes" on one named prompt | A permit: one use, 10 minutes |

At no tier, ever:

- the lock screen, the sign-in screen, a PIN or a password;
- typing into an admin prompt or any raised window (tier 5 presses one "Yes" and types
  nothing);
- the captain's tiles, his session keys, his secure window or his connection;
- the clipboard, sound, a video stream, a file, a path or a command line through the
  channel;
- any money surface ([financial-guard.md](financial-guard.md)).

| Ability | How it is given | Limits |
|---|---|---|
| Seeing | Stills, one per request, at most 2 a second. PNG. | Only the user's own desktop. In one-app tiers only the pixels of that app's windows; the rest of the still is blank. Every still passes the financial guard before it leaves the PC. |
| Input | The captain's message shapes under the crew's own type numbers ([7.1](#71-crew-tool-to-agent)), each with the crew's `gen` | Only while the grant is `acting`. Never on a secure screen. In tier 3, only when the target is a window of the granted app. Typed text passes the guard before a character is typed. |
| Starting an app | A number: a place in the crew app list | Tier 4 any entry; tier 3 only its own app. Started with the signed-in user's token, not raised. |
| Files | Not in the channel | The crew already has the captain's unraised file access through WSL |

A one-app tier is a guard rail for a confused worker, not a wall against a hostile one.
An app can open a file dialog, follow a link or start another program, and an app with a
terminal in it is as wide as a shell. The crew app list should hold apps for which that
is acceptable ([financial-guard.md, section 10](financial-guard.md#10-residual-risk)).

Looking is not harmless. What is in a still goes into the worker's context and so to the
AI provider, as code already does. Text on the screen can also try to give the worker
orders ([threat-model.md, 9.2](threat-model.md#92-attackers)).

### 3.2 Tier 5: one admin prompt

Tier 5 is not a grant and cannot be given from the desk, the page or the iPad. It is a
**permit** made at the PC.

1. In a raised console at the PC the captain runs `hive-desktop.exe crew-admin <n>`,
   where *n* is a place in the **admin list** of the crew policy. The console prints that
   entry's label and program and, with them, a short code drawn fresh for this question.
   He types the code back within 2 minutes. It is the rule of enrolment's console
   ([protocol.md, 6.8](protocol.md#68-enrolment)): the supervisor draws the code and
   judges the answer, and nothing typed before the code was shown can answer.
2. The supervisor then holds one permit: entry *n*, one use, 10 minutes. One permit at a
   time. It is in memory only.
3. A crew tool with a live tier 3 or 4 grant sends `CREW_ADMIN` with that entry. The
   session helper starts the entry's fixed command with the signed-in user's token
   through Windows' "run as administrator" verb, exactly as tile 2 does
   ([protocol.md, 10.6](protocol.md#106-tiles)), so Windows shows its own admin prompt.
4. The session helper reads the prompt's subject (the program and its publisher) and
   compares it with what the admin list says for that entry. **Only if they match
   exactly** does it press "Yes". It types nothing.
5. The permit is used up by step 3, whatever happens next. A prompt that does not match,
   or cannot be read, is left alone: Windows closes it without consent when its own time
   runs out `[UNSURE]`.

Rules:

- **"At the PC"** has the meaning of
  [protocol.md, 10.2](protocol.md#102-the-command-line): a raised console in the session
  that owns the PC's own screen, keyboard and mouse. The supervisor refuses `crew-admin`
  and its answer from any other session, a Windows Remote Desktop session included, and
  the command believes only a pipe that LocalSystem serves. The captain's own Desktop
  session shows that same screen, so he can open that console from the iPad as well,
  with a passkey touch for the admin prompt that raises it. The crew cannot: its input
  never reaches a raised window or an admin prompt
  ([section 4](#4-the-parts-and-who-enforces-what)).
- The crew never sees the prompt and never sends input to it. The "Yes" is the session
  helper's, for the entry the captain named at the PC.
- Step 4 exists because another program could raise its own admin prompt at the same
  moment and collect the "Yes". A prompt whose subject is not the entry's is never
  answered.
- A permit is void, unused, when it is 10 minutes old, when the channel goes off, when a
  money app is open ([financial-guard.md](financial-guard.md), rule G16), and, unless the
  crew policy says otherwise, while the session is handed over.
- `[UNSURE]` that the session helper can read the prompt's subject on the secure
  desktop. **Tier 5 stays switched off in the crew policy until the Windows probe in
  [section 15](#15-open-points) shows it can.** If it cannot, tier 5 is not built in this
  form and the choice goes back to the captain.

What stays outside every rule once "Yes" is pressed is stated in
[financial-guard.md, section 10](financial-guard.md#10-residual-risk) (R7).

### 3.3 The PC's crew policy

`C:\ProgramData\HiveDesktop\config\crew-policy.json`, written by the installer, readable
and writable only by SYSTEM and administrators, read by the supervisor at service start
and at `crew on`. Nothing sent by the desk, the page or the crew can change it.

| Setting | Values | As installed |
|---|---|---|
| `ceiling` | 0 to 4: the highest tier a grant may name | 4, the captain's decision |
| `handover` | Which grants may allow hand-over: `no`, `one-app` (tiers 1 and 3 only) or `any` | `any`, the captain's decision |
| `tier5` | Whether permits can be made | no, until its probe passes ([3.2](#32-tier-5-one-admin-prompt)) |
| `admin_in_handover` | Whether a permit may be used while handed over | no |
| `money_apps` | `refuse` or `mask` ([financial-guard.md](financial-guard.md), rule G4) | `refuse` |
| `apps` | The crew app list: up to 16 entries, each a label (1 to 32 bytes), a fixed command line and how its windows are recognised | Empty: the captain approves each entry |
| `admin` | The admin list: up to 8 entries, each a label, a fixed command line, the program's full path and its publisher | Empty |
| `browser` | The crew browser, or none ([financial-guard.md](financial-guard.md), rule G7) | None |

The crew app list is separate from the captain's `APPS`
([protocol.md, 8.5](protocol.md#85-ctl-channel-agent-to-client)). It never holds Admin
PowerShell, Unlock, a money app or one of the captain's own browsers; the supervisor
checks every entry against the guard's table at load and treats a hit as a fault, not as
an entry to skip.

The channel itself has its own switch, kept in a file like the agent's `off`:

| State | Meaning | Changed by |
|---|---|---|
| `off` | No grant can be made. The installed state. | `hive-desktop.exe crew on`, raised, at the PC. Nothing else turns it on. |
| `on` | Grants up to the ceiling can be made | `hive-desktop.exe crew off`, raised, at the PC; or the captain's sealed `CREW_CTL` with verb 5 |
| `fault` | The policy or the guard's tables did not load, or the guard's self-test failed | A later `crew on` that finds them sound |

`crew on` opens something, so the supervisor takes it only at the PC, in the sense of
[3.2](#32-tier-5-one-admin-prompt). `crew off` and `crew stop` can only close, so they are
taken from a raised console in any session, as `devices` and `revoke` are
([protocol.md, 10.2](protocol.md#102-the-command-line)).

## 4. The parts and who enforces what

```
 iPad (captain)                          the PC
 Desktop page === his sealed session ==> NET HELPER (low rights) ----+
   grant = one passkey touch               ^ desk link (loopback)    |
                                           |                         v
 WSL: worker -> crew tool -> desk (relay; cannot read) ------> SUPERVISOR (SYSTEM)
        grant key in memory only     crew frames, sealed        the gate: grants, limits,
                                                                the guard's verdicts, the
                                                                log, the review store
                                                                 |                   |
                              SESSION HELPER (SYSTEM token, screen session)   SCAN HELPER (low rights)
                              captures stills, senses the screen for the      reads text out of the
                              guard, draws the banner, answers a permit       pictures it is passed
                                |
                   CREW HELPER (the user's token,
                   not raised): injects input
```

| Part | New? | Job | Enforces |
|---|---|---|---|
| Supervisor | Exists | Checks the grant touch; holds the grant and every timer; opens and seals every crew frame; starts the scan helper and judges what it read; applies the guard's verdicts; writes the log and the review store | Everything in this document that is a rule |
| Session helper | Exists | Takes stills; reads the window table and the fields for the guard at the same instant; masks one-app stills; draws the banner and the Stop button on the PC; tells real input from the crew's; presses "Yes" for a permit | Scope (tier 3), the financial guard's sensing, the banner |
| Crew helper | **New** | Calls Windows' input injection with what the session helper hands it | Nothing. Its rights are the wall: Windows keeps input injected by an unraised process away from raised windows, the secure desktop and the SYSTEM-drawn banner (Microsoft, `SendInput`: "it is only allowed to inject input into applications that are at an equal or lesser integrity level"; `[UNSURE]` until probed on this PC) |
| Scan helper | **New**, its own program | Recognises text in a still and reports fixed-size findings | Nothing. It is treated as untrusted, like the net helper, and is given the same kind of rights ([13.1](#131-rules-for-each-role)) |
| Net helper and desk link | Exist | Carry crew frames as bytes; parse the two unsealed sign-on messages into fixed-size records | Nothing. No key |
| Desk | Exists | Shows requests; relays crew frames it cannot read; shows the chip, the Stop button and the review view | Nothing that the PC relies on |
| Crew tool | **New**, in WSL | Holds the grant key; gives the worker "look", "click", "type" | Nothing. It runs where the AI runs |

Every rule is enforced on the PC by a process the captain's unraised user cannot write to
or signal: the supervisor and the session helper. The crew tool, the desk and the crew
helper all run as his user, where the crew itself runs, and are trusted for nothing.

Capture is done by the SYSTEM session helper, not by the unraised crew helper, for one
reason: the financial guard has to look at the same pixels the crew would get, at the
same instant, from a process the crew cannot reach
([appendix](#appendix-where-this-differs-from-the-design-report)).

## 5. Grants

### 5.1 Labels

Three new labels. Each ends in one zero byte, and none is a label of
[protocol.md, 6.2](protocol.md#62-labels-and-the-transcript) or begins with one.

| Label | Bytes | Used for |
|---|---|---|
| `"hive-desktop/1 grant" 00` | 21 | The value the passkey signs for a grant |
| `"hive-desktop/1 crew" 00` | 20 | The crew link's transcript |
| `"hive-desktop/1 crew-proof" 00` | 26 | What the crew tool signs with the grant's key |

Two new key names, used as in [protocol.md, 6.5](protocol.md#65-keys): `crew c2s` and
`crew s2c`.

### 5.2 The grant body

103 bytes, every field at a fixed place. This is what one passkey touch covers.

| Bytes | Field | Values |
|---|---|---|
| 1 | `u8` version | `1` |
| 1 | `u8` tier | 1 to 4 |
| 1 | `u8` app | Tiers 1 and 3: a place in the crew app list, 0 to 15. Tiers 2 and 4: 255. |
| 1 | `u8` flags | Bit 0: hand-over allowed. Every other bit 0. |
| 2 | `u16` minutes | 1 up to the tier's longest grant |
| 32 | task label | 1 to 32 of ASCII letters, digits, `.`, `_` and `-`, then zero bytes to the end |
| 65 | `crew_key` | The worker's P-256 public key, as an uncompressed point |

The task label is the only text in a grant. Its alphabet is closed so that it can be
shown and logged without care; even so the agent's log writes it as hex
([11.1](#111-the-agents-log)).

### 5.3 Messages on the captain's session

An agent that has the crew channel sets **capability bit 4** (`0x0010`) in `SCREEN`
([protocol.md, 8.5](protocol.md#85-ctl-channel-agent-to-client)). A client **must not**
send any message of this section to an agent that has not set it: such an agent treats
each as the protocol error it is today.

`auth` channel, client to agent, sealed:

| Type | Name | Body |
|---|---|---|
| `16` | `GRANT_REQ` | The 103-byte grant body |
| `17` | `GRANT_ASSERT` | The four fields of `ASSERT` ([protocol.md, 6.3](protocol.md#63-messages)) |
| `18` | `CREW_CTL` | `u8` verb; 16 bytes grant id. 18 bytes in all. |

`auth` channel, agent to client, sealed:

| Type | Name | Body |
|---|---|---|
| `28` | `GRANT_CHALLENGE` | 32 bytes `grant_nonce` |
| `29` | `GRANT_RESULT` | `u8` status; 16 bytes grant id; `u64` the grant's end; `u64` the session's end; `u64` the secure window's end. 42 bytes in all. |
| `2A` | `GRANT_STATE` | 16 bytes grant id; `u8` state; `u8` end reason; `u8` tier; `u8` app; `u8` flags; `u64` the grant's end; `u32` actions; `u16` blocks; 32 bytes task label. 68 bytes in all. |

What the passkey signs:

```
challenge = SHA-256( "hive-desktop/1 grant" 00 || th || grant_nonce || grant_body )
```

`th` is the sign-off hash of the connection the request arrived on
([protocol.md, 6.2](protocol.md#62-labels-and-the-transcript)). The passkey check is that
of [protocol.md, 6.6](protocol.md#66-the-passkey-check) with this challenge. It is not a
touch of [protocol.md, 6.7](protocol.md#67-later-touches): a grant touch can never be
used as a `secure` or `extend` touch, nor the other way round, because the labels differ.

**`GRANT_RESULT` status:**

| Status | Meaning |
|---|---|
| 1 | Granted |
| 2 | Refused by the PC: the channel is off or in fault, the tier is over the ceiling, hand-over is not allowed, or the app is not in the list |
| 3 | The grant body breaks a rule of [5.2](#52-the-grant-body) |
| 4 | A grant is already live or being made |
| 5 | The passkey check failed. It counts as a failed touch ([protocol.md, section 11](protocol.md#11-limits-and-timers)). |
| 6 | Refused by the financial guard: its self-test failed, or a money app is open and the tier is the whole desktop |
| 7 | The screen is not the user's unlocked desktop |
| 8 | Stale: the challenge was not answered in 60 s |

On any status but 1 the grant id is 16 zero bytes and the grant's end is 0. The client
is told the status; it shows fixed words for it.

**`GRANT_STATE`** is sent after every change of state and at least every 5 s while a
grant exists, and once with state 0 or 7 when none does.

| State | Word | Meaning |
|---|---|---|
| 0 | `none` | No grant |
| 1 | `waiting` | Granted; the crew tool has not signed on yet |
| 2 | `acting` | The crew may look and, by its tier, act |
| 3 | `paused` | The captain, or a person at the PC, has the pointer |
| 4 | `held` | The captain took over |
| 5 | `secure` | A secure screen is showing |
| 6 | `checking` | The financial guard is holding the crew: it cannot decide yet, or the resume rule does not hold ([financial-guard.md](financial-guard.md), rule G5) |
| 7 | `ended` | The grant ended; the reason is in the next field ([8.1](#81-end-reasons)) |

Flags: bit 0 hand-over allowed, bit 1 handed over, bit 2 a crew tool is signed on, bit 3
a permit is live. The client draws its "Crew is acting" banner, the time left and the
counts from this sealed message, never from the picture.

**`CREW_CTL` verbs:**

| Verb | Word | Does |
|---|---|---|
| 1 | `stop` | Ends the grant, reason 5 |
| 2 | `take over` | State `held` until verb 3 |
| 3 | `hand back` | Leaves `held`. Refused while the resume rule does not hold ([financial-guard.md](financial-guard.md), rule G5). |
| 4 | `leave` | Hand-over ([9.2](#92-hand-over)). Honoured only when the grant's flags allow it. |
| 5 | `off` | Ends any grant and turns the channel `off` |

The grant id must be the live grant's. For verb 5 with no grant it is 16 zero bytes. A
`CREW_CTL` that names no live grant is ignored and logged, never a protocol error: a
grant may have ended a moment before the tap.

### 5.4 The supervisor's checks, in order

On `GRANT_REQ`:

1. **State.** The channel is `on` (else status 2). No grant is live or being made (4).
   The screen is the user's unlocked desktop (7).
2. **The body**, field by field, in this order, each with its audit word: `length`,
   `version`, `tier`, `app` (a one-app tier with 255 or a place past 15; a whole-desktop
   tier with anything but 255), `flags`, `minutes` (0, or over the tier's longest grant),
   `label`, `crew-key` (not a point on the curve). Any failure is status 3.
3. **The policy.** The tier is not above the ceiling; hand-over is asked for only where
   the policy allows it for that tier; the app's place holds an entry. Else status 2.
4. **The guard.** Its self-test passes and, for tiers 2 and 4 under `money_apps =
   refuse`, no money app is open. Else status 6
   ([financial-guard.md](financial-guard.md), rules G4 and G13).
5. It keeps the body, makes a fresh `grant_nonce` and sends `GRANT_CHALLENGE`. The nonce
   is good for 60 s and one answer.

On `GRANT_ASSERT`:

6. **The passkey check** against the body it kept. The client cannot change the body
   after the challenge. A failure is status 5 and one failed touch.
7. Steps 1, 3 and 4 again, since the desktop may have changed during the touch.
8. It makes the grant: a 16-byte random grant id; the grant's end is the instant the touch
   was verified at step 6 plus the minutes. It starts the scan helper, has the session
   helper start the crew helper and draw the banner; writes `crew-grant`; updates
   `crew.json`; has the net helper `poke` the desk; answers `GRANT_RESULT` 1.

A grant touch is a verified touch like any other
([protocol.md, 4.3](protocol.md#43-timers)): it sets the session's end to 60 minutes from
the touch and starts a secure window. The secure window is the captain's alone. Crew
input is closed on every secure screen, whatever the window says.

The grant's end and the session's new end are counted from the same instant, and no
grant is longer than 60 minutes, so **the grant's end is never later than the session's
end**. When the two fall on the same instant the grant ends first, with reason 2 `time`.
A handed-over session then ends with reason 11 `crew-end` ([9.2](#92-hand-over)); a
session that is not handed over ends with its own reason 2.

`vectors/crew-v1.json` has a whole grant (`grant`), bodies that must be refused with
their words (`refused_grant_bodies`) and sound passkey answers that were made for
something else (`refused_grant_touches`).

### 5.5 What a grant is

- **Inside a session.** A grant can be made only in a live session of the captain's and
  ends when that session ends. Between sessions nothing of the crew channel runs.
- **One at a time.** A second request is refused while one is live.
- **In memory only.** A service restart, a reboot or a crash of the supervisor ends it.
  Nothing on disk can bring a grant back.
- **Bound to one key.** There is no token to copy. A crew tool proves at every sign-on
  that it holds the private key the touch named ([section 6](#6-the-crew-link)).
- **Never widened.** Tier, app, flags, task and key are fixed at the touch. More time or
  another tier is a new request and a new touch.
- **Capped by the build.** The longest grant for each tier, like every timer, is compiled
  into the supervisor ([section 12](#12-limits-and-timers)).

## 6. The crew link

The crew tool and the supervisor agree on keys with the same parts as sign-off
([protocol.md, section 6](protocol.md#6-sign-off)), without a passkey: the agent proves
itself with its identity key, the crew tool proves itself with the grant's key.

### 6.1 The transcript

`Tc`, 361 bytes:

| Bytes | Field |
|---|---|
| 20 | `"hive-desktop/1 crew" 00` |
| 1 | version, `1` |
| 16 | grant id |
| 32 | `crew_nonce` |
| 65 | `crew_eph`, the crew tool's fresh P-256 public key |
| 32 | `server_nonce` |
| 65 | `server_eph`, the supervisor's fresh P-256 public key |
| 65 | the agent's identity public key |
| 65 | `crew_key`, from the grant |

```
tch          = SHA-256(Tc)
identity_sig = ECDSA-P256-SHA256(agent identity key, Tc)                    64 bytes, r || s
grant_sig    = ECDSA-P256-SHA256(grant key, "hive-desktop/1 crew-proof" 00 || tch)
```

The two signatures are over different bytes, so neither can stand in for the other.

### 6.2 Sign-on messages

In the clear, as the sign-off's own first messages are.

| Type | Name | From | Body |
|---|---|---|---|
| `60` | `CREW_HELLO` | Crew tool | `u8` version; 32 bytes `crew_nonce`; 65 bytes `crew_eph`. 99 bytes in all. |
| `61` | `CREW_CHALLENGE` | Agent | `u8` version; 16 bytes grant id; 32 bytes `server_nonce`; 65 bytes `server_eph`; 64 bytes `identity_sig`. 179 bytes in all. |
| `62` | `CREW_PROOF` | Crew tool | 64 bytes `grant_sig`. 65 bytes in all. |
| `63` | `CREW_REFUSE` | Agent | `u8` reason: 1 version, 2 not now, 3 refused |

Steps:

1. The crew tool sends `CREW_HELLO` with a fresh nonce and a fresh key.
2. The supervisor answers only while a grant is live and fewer than 3 `CREW_HELLO`s have
   been answered for it. It makes its own nonce and key, builds `Tc` with the live
   grant's id and key, signs it and sends `CREW_CHALLENGE`. Otherwise `CREW_REFUSE` 2,
   or 1 for an unknown version.
3. The crew tool builds `Tc` with the identity key **it read itself** from
   `identity.pub` through `/mnt/c`
   ([protocol.md, 5.5](protocol.md#55-what-the-desk-reads-from-the-agent)), never one the
   desk handed it, and checks `identity_sig`. If it does not verify it stops: this is not
   the PC's agent.
4. The crew tool sends `CREW_PROOF`.
5. The supervisor checks `grant_sig` with the grant's `crew_key`. On success both sides
   derive the keys and the supervisor sends `CREW_READY`. On failure it sends
   `CREW_REFUSE` 3. Either way the `CREW_HELLO` counts.

A sign-on that succeeds replaces an earlier crew link of the same grant; the old keys are
destroyed. A pending challenge is good for 60 s and one answer.

### 6.3 Keys

```
shared   = ECDH(crew_eph, server_eph), the x coordinate
crew c2s = HKDF-SHA-256(shared, salt = tch, info = "hive-desktop/1 key crew c2s"), 32 bytes
crew s2c = HKDF-SHA-256(shared, salt = tch, info = "hive-desktop/1 key crew s2c"), 32 bytes
```

Only the supervisor and the crew tool hold them. They are not the captain's keys and
cannot be derived from them.

### 6.4 Sealed frames

After sign-on every message is a sealed frame of
[protocol.md, 7.1](protocol.md#71-the-frame): an 8-byte counter, the ciphertext and a
16-byte tag. Counters start at 0 for each key and each frame must carry exactly the next
one ([protocol.md, 7.2](protocol.md#72-counters)); a frame that does not open, or is out
of order, ends the grant with reason 9.

A crew frame is at most **12,288 bytes**, counter and tag included. A counter never
reaches 2<sup>56</sup>, so the first byte of a sealed frame is always `00`.

### 6.5 How frames travel

A crew frame, sealed or not, travels as one JSON text message:

```json
{"t":"crew","d":"<the frame as lower-case hex>"}
```

on the crew tool's websocket to the desk ([10.2](#102-the-crew-tools-websocket)) and on
the desk's existing link to the agent
([protocol.md, 5.3](protocol.md#53-the-agents-link-machinedesktopagent)). At 12,288 bytes
the message stays under that link's 32 KiB.

- The desk relays `d` unchanged in both directions and reads none of it. It sends a
  `crew` message on the agent's link only while `crew.json` shows a grant; an agent
  without the crew channel would close the link on the unknown `t`, as it does today.
- The net helper tells frames apart by the first byte: `60` and `62` are the sign-on
  messages, each with its one exact length; `00` is a sealed frame. Anything else is
  dropped and counted. It passes each on in a fixed-size record
  ([13.4](#134-pipes)) and holds no key.
- The crew link opens no port, no listener and no new path into Windows. It exists only
  while the captain's session keeps the net helper running. No packet filter of
  [protocol.md, 10.7](protocol.md#107-tailscale-and-the-packet-filters) changes: the
  frames ride the one loopback connection to the desk that the net helper is already
  allowed.

## 7. Messages on the crew link

A message that opens correctly but has an unknown type, the wrong length for its type or
a field outside its range is a protocol error and ends the grant with reason 9.
`vectors/crew-v1.json` has one of every message (`messages`) and sealed frames with the
desk-link text they travel as (`sealed`).

### 7.1 Crew tool to agent

| Type | Name | Body | Tier |
|---|---|---|---|
| `64` | `CREW_KEEPALIVE` | None. Every 5 s. | Any |
| `65` | `CREW_LOOK` | `u8` scale: 1, 2 or 4 | Any |
| `66` | `CREW_KEY` | As `KEY`: `u16` gen; `u8` flags; `u8` scancode | 3, 4 |
| `67` | `CREW_BUTTON` | As `BUTTON`: `u16` gen; `u8` button; `u8` down; `u16` x; `u16` y | 3, 4 |
| `68` | `CREW_WHEEL` | As `WHEEL`: `u16` gen; `i16` horizontal; `i16` vertical; `u16` x; `u16` y | 3, 4 |
| `69` | `CREW_MOVE` | As `MOVE`: `u16` gen; `u16` x; `u16` y. At most 30 a second. | 3, 4 |
| `6A` | `CREW_TEXT` | As `TEXT`: `u16` gen; `u16` length (1 to 4096); UTF-8 text | 3, 4 |
| `6B` | `CREW_RELEASE` | None. Let go of every key and button the crew holds down. | 3, 4 |
| `6C` | `CREW_APP` | `u8` place in the crew app list (0 to 15) | 3, 4 |
| `6D` | `CREW_ADMIN` | `u8` place in the admin list (0 to 7) | 3, 4, with a permit |
| `6E` | `CREW_CLOSE` | None. Ends the grant with reason 1. | Any |

The input messages have the bodies and the rules of
[protocol.md, 8.3 and 8.4](protocol.md#83-ctl-channel-client-to-agent), with these
differences:

- A message for a tier the grant does not have is a protocol error. A look-only crew
  tool that sends input ends its own grant.
- The crew has no touch contacts, no tiles, no `VIEW` and no `SAS`.
- Input is applied only while the grant is `acting`, the screen is the user's desktop,
  the `gen` is the crew's current one ([7.4](#74-positions-and-the-crews-gen)), the
  target is inside the grant's scope and the financial guard does not refuse it. A
  message that fails one of these is **dropped**, not an error. The messages that let go
  (`CREW_KEY` up, `CREW_BUTTON` up, `CREW_RELEASE`) are always applied to what the crew
  holds.
- `CREW_TEXT` and the digit keys of `CREW_KEY` pass the guard's card-number rule before
  anything is typed ([financial-guard.md](financial-guard.md), rule G11).
- The supervisor counts an **action** for each `CREW_LOOK` answered with a still, each
  input message applied (a run of `CREW_MOVE`s counts once a second), each `CREW_APP` and
  each `CREW_ADMIN`.

### 7.2 Agent to crew tool

| Type | Name | Body |
|---|---|---|
| `70` | `CREW_READY` | 16 bytes grant id; `u8` tier; `u8` app; `u8` flags; `u64` the agent's clock now; `u64` the grant's end; `u16` idle limit in s; `u16` silence limit in s; `u8` which sign-on this is, 1 to 3. 41 bytes in all. |
| `71` | `CREW_SCREEN` | `u16` crew gen; `u8` desktop; `u8` input (1 open, 0 closed); `u8` hold; `u16` × 2 desktop size; `u16` × 4 view left, top, width, height; `u32` keyboard layout. 22 bytes in all. |
| `72` | `CREW_STILL_HEAD` | `u32` still id; `u16` crew gen; `u64` capture time in ms; `u16` width; `u16` height; `u8` scale; `u32` length in bytes; 32 bytes SHA-256 of the picture. 56 bytes in all. |
| `73` | `CREW_STILL_DATA` | `u32` still id; `u32` offset; `u16` length (1 to 12,000); that many bytes |
| `74` | `CREW_STILL_NONE` | `u16` crew gen; `u8` reason |
| `75` | `CREW_RESULT` | `u8` what (1 app, 2 admin); `u8` the place asked for; `u8` result |
| `76` | `CREW_END` | `u8` reason ([8.1](#81-end-reasons)) |
| `77` | `CREW_APPS` | As `APPS`: `u8` count (0 to 16); each: `u8` length (1 to 32), UTF-8 label |

- **`CREW_READY`** is the first sealed message. Flags are the grant's. Times are Unix
  milliseconds by the agent's clock.
- **`CREW_SCREEN`** follows `CREW_READY` and is sent again whenever a field changes.
  Desktop is as in `SCREEN`. **Hold** says why the crew is blind and still: 0 it is not,
  1 the captain or a person at the PC has the pointer, 2 the captain took over, 3 a
  secure screen is showing, 4 the financial guard is checking. `input` is 1 only when
  hold is 0, the desktop is 0 and the tier is 3 or 4.
- **`CREW_APPS`** is sent once after the first `CREW_SCREEN`: the crew app list's labels.
- **`CREW_STILL_NONE` reasons:** 1 the crew is on hold; 2 a secure screen is showing; 3
  the financial guard withheld the picture; 4 asked too fast, or the last still is still
  being sent; 5 nothing to show (the granted app has no window).
- **`CREW_RESULT` results:** 0 done; 1 not allowed at this tier or in this state; 2 no
  such entry; 3 could not start; 4 refused by the financial guard; 5 no live permit for
  this entry; 6 the prompt was not the expected one or could not be read, and was not
  answered.

### 7.3 Stills

- A still is made only in answer to `CREW_LOOK`. The agent never pushes one.
- It is a PNG: 8-bit RGB, no alpha, no text or other optional chunks.
- **What is in it.** Tiers 2 and 4: the user's desktop. Tiers 1 and 3: only the visible
  pixels of the granted app's windows; every other pixel is black. At every tier the
  financial guard blanks or withholds what it must
  ([financial-guard.md](financial-guard.md), rules G6 and G9). The pointer and the PC's
  banner are not in it.
- **Scale** 1 is desktop pixels; 2 and 4 are half and a quarter in each direction. A
  picture over 8 MiB at the scale asked for is sent at the next smaller one; the head
  says which.
- **Order.** `CREW_STILL_HEAD`, then its `CREW_STILL_DATA` pieces in order of offset with
  no gaps, each at most 12,000 bytes. The crew tool checks the length and the SHA-256.
  One still at a time: a `CREW_LOOK` during a still gets `CREW_STILL_NONE` 4.
- **Rate.** At most 2 a second.
- **Never on hold.** While hold is not 0 every `CREW_LOOK` gets `CREW_STILL_NONE`. The
  crew is blind while the captain types.
- **Recorded first.** The supervisor writes the still to the review store
  ([11.2](#112-the-review-store)) before it seals the head. A still that cannot be
  recorded is not sent.

### 7.4 Positions and the crew's `gen`

`x` and `y` run from 0 to 65535 across the **crew view** of the last `CREW_SCREEN`, with
the formula of [protocol.md, 8.6](protocol.md#86-positions-and-gen). The crew view is the
whole desktop for tiers 2 and 4 and the rectangle around the granted app's windows for
tiers 1 and 3. It is not the captain's view and does not move with it.

The **crew gen** is a counter of its own, starting at 1, with 1 after 65535. The session
helper adds 1 whenever the desktop, the desktop size or the crew view changes, whenever
another top-level window comes to the front, and whenever the guard's verdict changes.
A positional or typing message whose crew gen is not the current one is dropped. So a
click the worker aimed at one window, from a still a second old, cannot land on the
window that has since replaced it.

## 8. How a grant ends

### 8.1 End reasons

| Code | Word | When |
|---|---|---|
| 1 | `closed` | The crew tool sent `CREW_CLOSE` |
| 2 | `time` | The grant's minutes ran out |
| 3 | `idle` | 15 minutes without an action |
| 4 | `silence` | 60 s without a valid crew frame, or no sign-on within 120 s of the grant |
| 5 | `stopped` | `CREW_CTL` stop, control code 201, the banner's Stop button, or `hive-desktop.exe crew stop` |
| 6 | `session` | The captain's session ended, for any reason of [protocol.md, 4.4](protocol.md#44-how-a-session-ends) |
| 7 | `guard` | The financial guard tripped |
| 8 | `guard-fault` | The financial guard could not decide for 5 s, or stopped running |
| 9 | `protocol` | A crew frame did not open or broke a rule; more than 16 unreadable crew frames |
| 10 | `fault` | The crew helper or the scan helper stopped and could not be started again |
| 11 | `locked` | The PC became locked |
| 12 | `off` | The channel was turned off |
| 13 | `link` | The desk's link to the agent was down for 30 s |

### 8.2 What ending does

For every reason the supervisor, in this order:

1. stops applying crew input and stops releasing stills; a still on its way is cut off;
2. has the session helper let go of every key and button the crew holds down, destroy
   any picture still in memory, remove the banner and stop the crew helper; and stops the
   scan helper itself;
3. tells the crew tool (`CREW_END`, when a crew link is up) and the captain
   (`GRANT_STATE` with state 7, when he is connected), then destroys the grant, its
   keys and any permit;
4. writes `crew-end` with the counts; closes the grant's folder in the review store;
   updates `crew.json`; has the desk poked.

If the session was handed over, it then ends the session itself with end reason 11
([9.2](#92-hand-over)), which locks the PC.

An action Windows already received stays done: a key press cannot be called back.
Windows the crew opened are left as they are, so no unsaved work is lost. Going on needs
a new request and a new touch.

### 8.3 Stopping it

| Switch | Where | Needs | How |
|---|---|---|---|
| **Stop crew** | The desk: the chip on every page, the Desktop tab, the push alert | One tap. No passkey, no session. | The desk sends service control code **201** |
| Stop in the Desktop page | The captain's session | One tap | `CREW_CTL` verb 1, sealed |
| Take over | The captain's session | One tap, or simply using the pointer | [Section 9](#9-beside-the-captains-session) |
| Stop on the banner | At the PC | A real click | Drawn by the SYSTEM session helper; the crew's injected input cannot press it |
| Using the PC | At the PC | Touch the mouse or the keyboard | Pauses the crew while it goes on and for 10 s after |
| `hive-desktop.exe crew stop` | On the PC | A raised console, in any session | Ends the grant |
| `hive-desktop.exe crew off`, or `CREW_CTL` verb 5 | On the PC, or the captain's session | A raised console in any session, or his sealed session | Ends the grant and turns the channel off until `crew on` at the PC |
| Locking the PC | At the PC | Win+L | Ends the grant, reason 11 |
| The agent's hard-off, the session's end, a service stop, a reboot | - | - | Ends the grant |

**Control code 201** is "stop the crew". Like code 200 it carries no data, so there is
nothing to parse and nothing to forge. In any state with a live grant it ends that grant
with reason 5; with no grant it is ignored and logged. It cannot arm, start, grant or
turn anything on. Anything running as the captain can send it, the crew included: it can
only close.

A code 201 that finds a live grant is **always acted on**. No count and no limit applies
to it: unlike an arm it opens nothing, so a limit would protect nothing and would let a
program running as the captain use up his Stop. The only bound is on the log: at most 12
`control-ignored` lines in 15 minutes are written for codes that found no grant, and
further ones are ignored without a line.

Stopping needs no passkey for the reason the raised-console `off` needs none
([threat-model.md](threat-model.md), S13): it can only close.

**The limit.** The Stop button lives on the desk, and a program running as the captain
can take the desk down. The crew's frames ride the desk's link, so that cuts the crew off
as well, and the supervisor ends the grant when the link has been down for 30 s. Whatever
happens to the desk, a grant ends at its time and no later.

## 9. Beside the captain's session

### 9.1 Ride-along

The default. The captain stays connected and sees the same desktop in his own picture.

| Question | Answer |
|---|---|
| Who has the pointer? | The captain, always. Any accepted input of his, from the iPad or at the PC, puts the grant in `paused` at once and for 10 s after his last input. It then becomes `acting` again only if the resume rule holds ([financial-guard.md](financial-guard.md), rule G5). |
| What does the crew get while paused or held? | Nothing: no stills, no input. It is blind and still, so it never watches him type. |
| How does he take over for longer? | **Take over** (`CREW_CTL` verb 2) holds the crew until **Hand back** (verb 3) |
| How does the supervisor know his input? | His input from the iPad arrives through the supervisor itself. Input at the PC is seen by the session helper as input that no program injected `[UNSURE]`. |
| An admin prompt or the lock screen appears | State `secure`: the crew is blind and still. The captain answers it or not, as today, inside his own secure window. The crew can never use that window: its input is injected by a process Windows keeps off secure screens. |
| A money surface appears | While the crew is `acting`: a trip, the grant ends. While the crew is not acting: no trip, and the crew stays blind and still (`checking`, or `held` after a take-over) until the resume rule of [financial-guard.md](financial-guard.md), rule G5, holds: nothing of money in front and, at a whole-desktop tier, no money app open at all. The rule is the same for the automatic resume after a pause, for Hand back and for every other way back to `acting`. So the captain can take over, do something of his own, close it and hand back. |
| Whose input counts for the session's idle timer? | Only the captain's. Crew actions do not keep his session alive. |

Leaving `paused`, `held`, `secure` or `checking` for `acting` adds 1 to the crew gen, so
nothing the worker aimed before the hold is applied after it.

### 9.2 Hand-over

Only when the grant's flag allows it, and the flag is off unless the captain ticks it on
the grant sheet for that one grant.

1. The captain taps **Leave it with the crew**: `CREW_CTL` verb 4.
2. The supervisor marks the grant handed over, sends his connection `END` with reason 12
   (`handed-over`) and drops that connection. **The session goes on**, with no client.
3. While handed over the session's silence timer and idle timer are not running. Its
   length still is, and the device is still re-checked every 60 s
   ([protocol.md, section 11](protocol.md#11-limits-and-timers)).
4. When the grant ends, for any reason, the session ends with reason 11 (`crew-end`) and
   **the PC locks**, exactly as at every other session end
   ([protocol.md, 4.4](protocol.md#44-how-a-session-ends)).
5. The captain comes back by opening the Desktop as always: two taps and one passkey
   touch. The sign-off takes the session over
   ([protocol.md, 4.5](protocol.md#45-coming-back)); the grant returns to ride-along and
   the session's own timers start again.

Two new session end reasons, used only by an agent with the crew channel:

| Code | Word | When |
|---|---|---|
| 11 | `crew-end` | A handed-over session ended because its grant ended. No client is connected to be told; it is the log's word. |
| 12 | `handed-over` | Sent to the captain's connection when he leaves it with the crew. Like reason 5, the session itself goes on. |

Hand-over does not change the rule that every session ends with the PC locked
([threat-model.md](threat-model.md), S11). It changes who is present: for up to the
grant's minutes the PC is unlocked with nobody watching. What that means is stated in
[financial-guard.md, section 10](financial-guard.md#10-residual-risk) (R6).

### 9.3 What the captain sees

`ctl` channel, agent to client, sealed:

| Type | Name | Body |
|---|---|---|
| `55` | `CREW_POINTER` | `u16` gen (the captain's); `u16` x; `u16` y, across his view; `u8` flags: bit 0 shown, bit 1 a button is down. 8 bytes in all. At most 30 a second. |

The pointer is not in the picture
([protocol.md, 8.5](protocol.md#85-ctl-channel-agent-to-client)), so the page draws a
second, labelled crew pointer from this message.

| Indicator | Where | Drawn from |
|---|---|---|
| "Crew is acting: *task*, *tier*, 12 min left. Stop" | The captain's Desktop page | `GRANT_STATE`, sealed |
| The crew's pointer | The captain's Desktop page | `CREW_POINTER`, sealed |
| A red chip on every desk page, with Stop | The desk | `crew.json`, written by SYSTEM ([10.4](#104-crewjson)) |
| A border and a banner with the task, the tier, the end time and a Stop button | The PC's own screen | The SYSTEM session helper, from the grant itself |
| A push alert at the start and at the end | His phone | The desk, from `crew.json` and the log |

None of them is drawn from anything a worker says.

## 10. The desk's part

The desk relays and shows. It decides nothing the PC relies on, and it cannot read a
crew frame.

### 10.1 Asking

`POST /machine/desktop/crew/request`, for the crew tool only. The desk accepts it only
from a trusted loopback peer, with **no** `Origin` header and **no**
`Tailscale-User-Login` header, with `Host` `127.0.0.1` or `localhost` and the desk's
port: the rules of the agent's link
([protocol.md, 5.3](protocol.md#53-the-agents-link-machinedesktopagent)). It is never
reachable from a browser or through `tailscale serve`. The body is one JSON object of at
most 2 KiB, known keys only:

| Key | Values |
|---|---|
| `task` | The task label, by the rule of [5.2](#52-the-grant-body) |
| `tier` | 1 to 4 |
| `app` | 0 to 15, or 255 |
| `minutes` | 1 up to the tier's longest grant |
| `handover` | `true` or `false` |
| `reason` | One line, at most 120 printable ASCII characters, shown as text |
| `crew_key` | 130 hex characters: the public key the crew tool just made |

The answer is `{"ok":true,"rid":"<16 hex>","expires":<Unix seconds>}` or a refusal with a
fixed word. A request is a card in Needs you: "*task* asks to work in *app* for 30 min:
*reason*". It expires after 10 minutes. One pending request per task; at most 6 requests
in 15 minutes.

Asking is not guarded and is not meant to be: anything on the PC that can reach the
desk's loopback port can ask. A request holds no secret and gives nothing. Only the
captain's touch, on values the PC then checks and shows on its own banner, makes a
grant.

### 10.2 The crew tool's websocket

`/machine/desktop/crew`, with the same header rules. Text frames, each one JSON object of
at most 32 KiB, known keys only.

| From | Message | Meaning |
|---|---|---|
| Crew tool | `{"t":"attach","rid":"…"}` | First message, within 5 s |
| Desk | `{"t":"wait"}` | The request is pending |
| Desk | `{"t":"go"}` | The PC shows a grant for this request's key: sign on |
| Either | `{"t":"crew","d":"<hex>"}` | One crew frame ([6.5](#65-how-frames-travel)) |
| Desk | `{"t":"end","reason":"<word>"}` | `expired`, `dismissed`, `ended`, `busy` or `off` |

The desk learns that a grant was made from `crew.json` and from the `crew-grant` line of
the agent's log, whose `key` value names the request it answers. It never takes the
page's word for it.

### 10.3 The page and the actions

- **The grant sheet** on the Desktop page shows the request and lets the captain lower
  the tier or the minutes and tick hand-over. Grant asks for one passkey touch. The page
  sends `GRANT_REQ` built from what the sheet shows.
- `POST /act/crew`, with the owner check, same-origin check and CSRF token of every
  `/act` request: `op=stop` sends control code 201 (`sc.exe control HiveDesktop 201`, run
  without a shell); `op=dismiss` with a `rid` drops a pending request.
- **Crew log**, under Machine, Desktop: the grants of the last 7 days from the review
  store, each opening to its timeline of actions and stills ([11.2](#112-the-review-store)).
- The desk's own log gets every request, dismissal, stop and relay start, with fixed
  words, as in [protocol.md, 12.2](protocol.md#122-the-desks-log). It never holds a crew
  frame.

The passkey prompt cannot show what is being signed. A changed page could show "Look, 10
minutes" and send "Work, 30 minutes". That is the existing risk that stays
([threat-model.md, section 6](threat-model.md#6-the-risk-that-stays)), now reaching to
the end of a grant. It is bounded by the PC's ceiling and compiled caps, by the banner
on the PC, the push alert and the log, all of which show the real grant, and by the fact
that tier 5 cannot be given from the page at all.

### 10.4 `crew.json`

A third public file beside `status.json`, written only by the supervisor, at most 2048
bytes, replaced in one step on every change. `status.json` is not changed: the desk reads
it strictly, and a new key there would read as Unknown.

```json
{"v":1,"crew":"on","ceiling":4,"handover":"any","apps":["Notepad","Visual Studio Code"],
 "grant":"acting","tier":3,"app":1,"since":1796600000,"ends":1796601800,"handed":false,
 "guard":"ok","actions":47}
```

| Key | Values |
|---|---|
| `v` | `1` |
| `crew` | `off`, `on`, `fault` |
| `ceiling`, `handover` | From the crew policy |
| `apps` | The crew app list's labels, in order |
| `grant` | `none`, `waiting`, `acting`, `paused`, `held`, `secure`, `checking` |
| `tier`, `app`, `since`, `ends`, `handed`, `actions` | Present while a grant exists |
| `guard` | `ok`, `fault` |

It never holds the task label, the grant id, the key or anything from the screen. The
desk treats a missing file as "no crew channel", and a file it cannot parse, an unknown
key or an unknown value as Unknown: it then shows the chip and the Stop button and
relays nothing.

## 11. Audit and review

Two records on the PC, both written only by SYSTEM.

### 11.1 The agent's log

New event words in `audit.log`
([protocol.md, 12.1](protocol.md#121-the-agents-log)). The rule of that log is kept
unchanged: fixed words, numbers and hex only, nothing from the network as text, never a
keystroke, typed text or anything from the screen.

| Event | Keys |
|---|---|
| `crew-on`, `crew-off` | `source` (`raised-console`, `session`) |
| `crew-grant` | `session`, `grant`, `tier`, `app`, `minutes`, `handover`, `task` (the label as hex), `key` (the first 16 hex characters of the SHA-256 of `crew_key`), `device` |
| `crew-refuse` | `session`, `status`, and for status 3 the word of [5.4](#54-the-supervisors-checks-in-order) |
| `crew-attach` | `grant`, `n`, `result` (`ok`, `proof`, `version`, `tries`) |
| `crew-state` | `grant`, `state`, `why` (`captain`, `person`, `take-over`, `secure`, `guard`, `resume`, `handed-over`, `came-back`) |
| `crew-guard` | `grant`, `rule`, `what`, `act`, `entry` ([financial-guard.md, section 7](financial-guard.md#7-what-is-logged)) |
| `crew-permit` | `entry`, `result` (`made`, `used`, `expired`, `void`) |
| `crew-admin` | `grant`, `entry`, `result` |
| `crew-end` | `grant`, `reason`, `actions`, `stills`, `blocks` |
| `control-ignored` | As today, for code 201 with no grant |

`crew-grant`, `crew-end` and `crew-guard` are mirrored to the Windows Event Log as bare
words, with no keys.

The crew does not act unaudited. A crew line that cannot be written is the fault of
[protocol.md, 12.4](protocol.md#124-when-the-agent-cannot-write): the supervisor faults
with `settings`, the captain's session ends with the PC locked, and the grant ends with
it (reason 6).

The agent's diagnostic logs (`diag.log`, `session-helper.log`,
[protocol.md, 10.3](protocol.md#103-files)) keep their own rule for the crew roles too:
what failed and a Windows error code, never a window title, an address, a word or a
digit that was read, typed text or a picture. The scan helper's standard error is closed,
not kept: anything it wrote could be text read out of a picture.

### 11.2 The review store

By the captain's decision the pictures the crew was shown and the text it typed are kept
for review, **on the PC, for 7 days**.

`C:\ProgramData\HiveDesktop\review\<grant id as hex>\`:

| File | Holds |
|---|---|
| `grant.json` | Tier, app, minutes, hand-over, the task label, the key's fingerprint, the device, start and end, the end reason and the counts |
| `actions.log` | One line per action: time, number, action word, position, scancode, and for `CREW_TEXT` the text typed |
| `stills\<still id>.png` | Every still that was released to the crew, byte for byte |

Rules:

- **Who.** SYSTEM and administrators write; SYSTEM, administrators and the captain's
  account (the settings' `owner_sid`) read, so that the desk, which runs as him, can show
  it. No other account. The service puts that access list on the folder itself, protected
  so that nothing is inherited, as it does for `audit.log`
  ([protocol.md, 10.3](protocol.md#103-files)).
- **Recorded first.** A still is written before it is sent and an action before it is
  applied. If the write fails, the still is not sent or the action not applied, and the
  grant ends with reason 10.
- **Only what was released.** A still the financial guard withheld is never written
  here or anywhere else ([financial-guard.md](financial-guard.md), rule G10). A typed
  text that tripped the guard is recorded as its length only.
- **7 days.** A grant's folder is deleted 168 hours after the grant ended. The supervisor
  deletes what is due at service start and every hour. Nothing lengthens it; the number
  is compiled in.
- **Size.** At most 2 GiB in all. A grant that would pass it ends with reason 10; older
  grants are not deleted early to make room.
- **Not the captain's input.** The store holds what the crew did and saw. The crew is
  blind while the captain has the pointer, so none of his typing is captured as it
  happens; but a still shows whatever was on the screen at that moment, including text
  he typed earlier and left there.

The store holds nothing the crew was not already shown. What keeping it costs is in
[financial-guard.md, section 10](financial-guard.md#10-residual-risk) (R10).

The desk keeps no pictures and no typed text of its own. Its Crew log view reads this
store through `/mnt/c`.

## 12. Limits and timers

All of them are the supervisor's and compiled in, as in
[protocol.md, section 11](protocol.md#11-limits-and-timers). None can be set from the
desk, the page or the crew.

| What | Value | Kept by |
|---|---|---|
| Longest grant, tiers 1 and 3; tiers 2 and 4 | 60 minutes; 30 minutes | Supervisor |
| Grants live at once | 1 | Supervisor |
| Grant challenge | 60 s, one answer | Supervisor |
| Sign-on after a grant | 120 s | Supervisor |
| `CREW_HELLO`s answered | 3 per grant | Supervisor |
| Crew idle end | 900 s without an action | Supervisor |
| Crew silence end; keepalive | 60 s; every 5 s | Supervisor; crew tool |
| Desk link down | 30 s | Supervisor |
| Pause after the captain's or a person's input | 10 s | Supervisor |
| Guard cannot decide | 5 s, then the grant ends | Supervisor |
| The guard's waits: the front window's fields; the scan helper's answer; looking at the front window again | 200 ms, then unknown; 2 s, then unknown; every 100 ms | Session helper; supervisor; session helper |
| Window rectangles sent with a picture to be read | 64; a picture with more is withheld | Both |
| Unreadable crew frames | 16 per grant | Supervisor |
| Stop code 201 with a live grant | Always acted on; no limit | Supervisor |
| Log lines for stop codes that found no grant | 12 per 15 minutes | Supervisor |
| Permit | One at a time; one use; 10 minutes; console answer 2 minutes | Supervisor |
| Crew frame | 12,288 bytes | Both |
| Still piece; still | 12,000 bytes; 8 MiB | Both |
| Stills | 2 a second, one at a time | Session helper |
| `CREW_MOVE` rate | 30 a second | Crew tool; more are dropped |
| `CREW_TEXT` | 4096 bytes | Both |
| Task label | 32 bytes | Both |
| Crew app list; admin list; label | 16; 8; 32 bytes | Both |
| Review store | 168 hours after the grant's end; 2 GiB | Supervisor |
| `crew.json` | 2048 bytes | Supervisor |
| Request; requests; pending per task; expiry | 2 KiB; 6 per 15 minutes; 1; 10 minutes | Desk |

## 13. Inside the agent

### 13.1 Rules for each role

These are added to [protocol.md, 10.1](protocol.md#101-rules-for-each-role).

| Role | Must | Must not |
|---|---|---|
| Supervisor | Check every grant and every crew frame itself; hold the grant, the crew keys and the permit in memory only; start the scan helper from the install folder; pass each picture to it whole and keep no copy; apply the guard's text rules to what it read; apply every guard verdict; write the log and the review store | Read a crew frame's contents before authenticating it; start anything for the crew but its own helpers; write a grant, a key or a permit to disk; write a picture that was not released, or a word read from one, anywhere |
| Session helper | Start the crew helper with the signed-in user's token, from the install folder, as it starts a tile action; take the still and read the screen for the guard in one step; destroy a withheld picture in memory; draw the banner | Inject crew input itself; hand a picture to anything but the supervisor; read a byte the scan helper wrote; press anything on a secure screen for the crew except the one "Yes" of a matching permit; write anything read from the screen to a log |
| Crew helper | Inject exactly the input records it is handed | Run raised or as SYSTEM; open a socket or a file; hold a key; decide anything |
| Scan helper | Read text from the pixels it is handed; answer in fixed-size records; exit when its pipe closes | Run as SYSTEM, as an administrator or as the captain; send or receive a packet; write a file; keep a picture after answering |
| Net helper | Turn the two unsealed crew sign-on messages into fixed-size records; pass sealed crew frames on unread | Hold a crew key; tell the desk anything about a crew frame |

**The scan helper's rights.** It reads pixels a web page chose, so it gets what the net
helper gets and less. It is its own program, `hive-desktop-scan.exe`, in the install
folder, so that packet filters can be keyed on it. The supervisor starts it for the life
of a grant with the cut-down `LOCAL SERVICE` token at Low integrity of
[protocol.md, 10.8](protocol.md#108-the-net-helpers-rights), inheriting only the two ends
of its pipe to the supervisor. Before it starts, and for as long as it runs, the
supervisor holds a hard block on every packet of that program, in and out, made the way
the net helper's bounds are
([protocol.md, 10.7](protocol.md#107-tailscale-and-the-packet-filters)) but with no
permit at all. If the block cannot be made, or the helper will not start, that is a
guard fault and no grant is made. `[UNSURE]` on three counts, all in
[open point 12](#15-open-points): that this token starts it; that the block holds; and
that such a token can write nowhere the captain's account can read.

### 13.2 The command line

| Command | Needs | Does |
|---|---|---|
| `hive-desktop.exe crew` | - | Prints `crew.json` |
| `hive-desktop.exe crew on` | Raised console at the PC ([3.2](#32-tier-5-one-admin-prompt)) | Loads the policy and the guard's tables, runs the guard's self-test, turns the channel `on` |
| `hive-desktop.exe crew off` | Raised console, any session | Ends any grant, turns the channel `off` |
| `hive-desktop.exe crew stop` | Raised console, any session | Ends any grant |
| `hive-desktop.exe crew-admin <n>` | Raised console at the PC; the captain types the code it shows | Makes one permit ([3.2](#32-tier-5-one-admin-prompt)) |

### 13.3 Files

| Path | Holds | Write | Read |
|---|---|---|---|
| `C:\ProgramData\HiveDesktop\config\crew-policy.json` | The crew policy | SYSTEM, administrators | SYSTEM, administrators |
| `C:\ProgramData\HiveDesktop\config\crew-guard.json` | Additions to the guard's tables | SYSTEM, administrators | SYSTEM, administrators |
| `C:\ProgramData\HiveDesktop\devices\crew-off` | The channel's `off` marker | SYSTEM, administrators | SYSTEM, administrators |
| `C:\ProgramData\HiveDesktop\public\crew.json` | [10.4](#104-crewjson) | SYSTEM, administrators | Everyone |
| `C:\Program Files\Hive\Desktop\hive-desktop-scan.exe` | The scan helper | SYSTEM, administrators | Everyone, and `LOCAL SERVICE` read and execute |
| `C:\ProgramData\HiveDesktop\review\` | [11.2](#112-the-review-store) | SYSTEM, administrators | SYSTEM, administrators, the captain's account (`owner_sid`); not the net-helper or scan-helper account |

No grant, key, permit or picture in the making is ever in a file.

### 13.4 Pipes

Added to the pipes of [protocol.md, 10.4](protocol.md#104-pipes), under the same rules:
inherited handles, typed frames, fixed sizes, every length checked again by the reader.

**Supervisor and net helper**

| Direction | Message | Body |
|---|---|---|
| From helper | `RX_CREW_HELLO` | The fixed 98 bytes after the type |
| From helper | `RX_CREW_PROOF` | Fixed 64-byte `r || s` |
| From helper | `RX_CREW_SEALED` | Counter, ciphertext length, a 12,264-byte zero-padded ciphertext slot and the 16-byte tag |
| From helper | `RX_CREW_BAD` | None: a crew message that was none of the three. Like `RX_BAD`, no byte of the message itself; counted towards the 16 unreadable frames. |
| To helper | `CREW_OUT` | The bytes of one crew frame to send on the desk link |

**Supervisor and session helper**

| Direction | Message | Body |
|---|---|---|
| To helper | `CREW_START` | Tier, app, flags, the grant's end, the crew app list and the guard's tables |
| To helper | `CREW_INPUT` | One opened input message of [7.1](#71-crew-tool-to-agent), already past the guard's text rule |
| To helper | `CREW_LOOK` | Scale |
| From helper | `SCAN` | A picture to be read, after masking: width, height, the rectangles of its windows (at most 64) and the pixels, in pieces that fit this pipe's frames |
| To helper | `SCAN_VERDICT` | Written by the supervisor: clean, a hit and its rule, or unknown |
| To helper | `CREW_APP`, `CREW_ADMIN` | A place in the list |
| To helper | `CREW_HOLD` | The hold the supervisor decided (take-over, pause) or 0 |
| To helper | `CREW_STOP` | Reason: release, destroy, remove the banner, stop the crew helper |
| From helper | `CREW_OUT` | One message of [7.2](#72-agent-to-crew-tool) for the supervisor to record, seal and send |
| From helper | `CREW_POINTER` | For the captain's `ctl` channel |
| From helper | `CREW_DONE` | An input record was applied, or dropped and why (a fixed number) |
| From helper | `GUARD` | Rule, what, act and table entry, as fixed numbers |
| From helper | `PERSON` | Real input was seen at the PC. At most once a second. |
| From helper | `BANNER_STOP` | The banner's Stop was pressed by real input |

**Session helper and crew helper**: `INJECT` (one key, button, wheel, move or character,
with desktop pixel positions already worked out) and `RELEASE`, to the helper; `DONE` and
`FAULT` from it.

**Supervisor and scan helper**: `SCAN` to the helper, passed on whole from the session
helper; `FOUND` from it: a fixed-size list of findings, each a rectangle with the
recognised text in a bounded slot.

The session helper and the scan helper share no pipe, for the reasons the two helpers of
the captain's path share none ([protocol.md, 10.4](protocol.md#104-pipes)): the scan
helper starts in the middle of a session, and a SYSTEM helper should not read what an
untrusted one wrote. The supervisor checks every length of `FOUND`. It then joins the
findings that lie on the same line into one text, by their rectangles, from left to
right, with one space between them, and applies the card-number rule to each line's
text, so that a card number drawn in four boxes or read as four words is one number;
"on the same line" is defined in [financial-guard.md](financial-guard.md), rule G9. It
applies the payment-word rule to the findings, destroys the text and the pixels it
passed on, and writes its own `SCAN_VERDICT`. No answer within 2 s is the verdict
unknown.

## 14. Versions, vectors and changing this document

- The crew channel is an optional ability of protocol version 1, announced by capability
  bit 4, as [protocol.md, section 14](protocol.md#14-versions-and-changing-this-document)
  asks. It has its own version byte (in the grant body, `CREW_HELLO` and
  `CREW_CHALLENGE`) and its own `1` in every label. A change to any byte layout, label,
  check or key derivation here is a new crew version.
- **The captain's own path is not changed.** No message, label, key, timer or check of
  protocol.md is altered. The numbers this document takes were unused and are listed in
  [protocol.md, section 16](protocol.md#16-numbers-kept-for-the-crew-channel).
  `vectors/v1.json` is byte for byte what it was; a test proves the crew's numbers,
  labels and key names collide with none of the captain's.
- The vectors are in [`vectors/crew-v1.json`](vectors/crew-v1.json), built by
  `tests/desktop_protocol/make_crew_vectors.py` from the reference in
  `tests/desktop_protocol/crew_reference.py`. Sections: `grant`, `refused_grant_bodies`,
  `refused_grant_touches`, `signon` (with `refused_proofs`), `sealed`, `messages` and
  `card_scan`. The supervisor, the crew tool and the page each need a test that reads
  this file and gets the same bytes.
- A change is one pull request that edits this document, the reference and the vectors
  together (`uv run python -m tests.desktop_protocol.make_crew_vectors`).
  `uv run pytest tests/desktop_protocol` fails if they disagree.
- Every change to sections 3 to 9 and 13.1, and every change to
  [financial-guard.md](financial-guard.md), needs the security lane's review.

## 15. Open points

**Open decision 1, for the captain, before any crew code is written.** "Never touch my
financials" is not fully met with hand-over `any`, the installed setting. At tier 4 the
crew can start a browser of his, and the page it opens can load and run, signed in as him,
before the guard trips
([financial-guard.md](financial-guard.md#r4-tier-4-the-whole-desktop), R4); in hand-over
nobody is watching when that happens ([R6](financial-guard.md#r6-hand-over)). Recommended:
hand-over for one-app tiers only
([C5b](financial-guard.md#11-choices-and-a-recommendation), `handover = one-app`),
together with keeping money off this PC (C1). The installed setting stays `any` and the
ceiling stays 4 until he answers: it is his call. Nothing of the crew channel is built
until he has answered it. The channel does not wait for the earlier checkpoints; its first
code waits for this one answer.

**Open decision 2, for the captain, wanted together with open decision 1.** The
card-number rule strict, as written, or a narrower rule that stops less ordinary work on
tables of numbers. As written, one line of six prices on screen ends the grant about 84%
of the time, and rows of plain numbers a fifth to a half of the time
([financial-guard.md, section 5](financial-guard.md#5-the-card-number-rule)). Until he
answers, the rule stays strict as written; it is not changed without him. Recommended:
the narrower rule, which adds two conditions to rule 5: (a) a stretch of nothing but
zeros is not a card number; (b) every group of the stretch but the last has four or more
digits. It takes rows of prices to about 0% and newly misses a card number written in
groups shorter than four digits; neither rule helps rows of numbers of four or more
digits. The measured figures for both, and the one `card_scan` vector that would stop
being a hit, are at the top of
[financial-guard.md, section 11](financial-guard.md#11-choices-and-a-recommendation).

Nothing in this document has run on Windows. Each row is `[UNSURE]` until its test is
done. The tests marked "probe" read and change nothing on the PC beyond their own
window and are captain steps like every other Windows run
([checkpoints.md, K.2](checkpoints.md#k2-windows-probes)). The financial guard's own
open points are in [financial-guard.md, section 9](financial-guard.md#9-not-verified-on-windows).

| # | Not known yet | Settled by | If the answer is no |
|---|---|---|---|
| 1 | Windows keeps input injected by the unraised crew helper away from raised windows, the secure desktop and a window drawn by the SYSTEM session helper | Probe K.2 a | The crew helper is no wall; tiers 3 and 4 wait for another one |
| 2 | The session helper can tell real keyboard and mouse input at the PC from input a program injected (Microsoft documents an "injected" flag for low-level hooks; whether a hook set by the session helper sees it on this build is not known) | Probe K.2 b | "A person at the PC pauses the crew" is dropped; the banner's Stop and Win+L remain |
| 3 | The session helper can list the top-level windows of the user's desktop with their process, including Store-packaged apps, and can tell which pixels belong to which window | Probe K.2 c | One-app tiers are not built; whole-desktop tiers lose window-level blanking |
| 4 | Starting a crew app inside a Windows job object keeps track of its windows when the app hands off to a process that was already running | Probe K.2 d | That app is recognised by its fixed program path instead, or left off the list |
| 5 | A still can be captured for the crew while the captain's video stream runs, without disturbing it | Checkpoint K.3 | Stills are taken from the frames the video already captures |
| 6 | The session helper can read the subject of an admin prompt on the secure desktop | Probe K.2 e | Tier 5 is not built in this form ([3.2](#32-tier-5-one-admin-prompt)) |
| 7 | This PC's admin prompts are at Windows' default or stricter (a prompt on the secure desktop for every raise) | Probe K.2 f | "Not raised" means less than this document assumes; it goes back to the captain before any tier above 2 |
| 8 | An unanswered admin prompt closes without consent when its time runs out | Probe K.2 e | The session helper closes a prompt it will not answer |
| 9 | A program a worker starts from its WSL shell runs in the captain's own Windows session and can read the screen and inject input there without this channel | Probe K.2 g | See [financial-guard.md](financial-guard.md), R1: the answer decides how much the channel's limits are worth |
| 10 | The captain's account can send control code 201 with the rights the installer sets for code 200 | Checkpoint K.3 | Stop goes through the same fallback as arming ([protocol.md, open point 5](protocol.md#15-open-points)) |
| 11 | How long a scanned still takes at full size, and so whether 2 a second holds | Checkpoint K.3 | The rate is lowered; nothing else changes |
| 12 | The scan helper's rights, proposed in [13.1](#131-rules-for-each-role): that the cut-down `LOCAL SERVICE` token at Low integrity starts it ([protocol.md, open point 11](protocol.md#15-open-points)); that a hard block on its program stops every packet; and that such a token can write nowhere the captain's account can read | The security lane reviews; checkpoint K.6, script j | It runs in an app container with no capabilities instead; if no sandbox holds a picture in, the text reading is not built and tiers 2 and 4 go with it |
| 13 | What a Windows Remote Desktop connection (the trip backup of [ADR 0038](../adr/0038-remote-desktop-door-and-trip-backup.md)) does to a live grant. Expected: the PC's own screen stops showing the user's desktop, so the grant ends with reason 11 | Checkpoint K.3, row d, while Remote Desktop is still switched on | The supervisor ends the grant itself when the screen's owner changes |

## Appendix: where this differs from the design report

The design the captain was shown (firstmate's crew channel report, 7 Dec 2026) left the
byte layouts to this document. His answer to it, verbatim: "just go all in BUT never
touch my financials like credit cards and debit". These are the places where this
document decides something the report did not, or decides it differently.

| # | The report | This document | Why |
|---|---|---|---|
| 1 | The unraised crew helper takes the stills | The SYSTEM session helper takes them; the crew helper only injects input | The financial guard has to check the same pixels the crew would get, at the same instant, from a process the crew cannot reach. A helper running as his user is where the crew itself runs. |
| 2 | A third touch purpose, `3 grant`, on `TOUCH_REQ` | Its own messages and its own label | `TOUCH_REQ` carries one byte; a grant has a body. A separate label also means a grant touch can never be read as a `secure` or `extend` touch. The captain's messages stay untouched. |
| 3 | The desk keeps a journal with the crew's pictures and typed text | The PC keeps them, in a SYSTEM-written review store, for 7 days | His decision: kept on the PC. A journal in WSL could be changed by the crew it records. |
| 4 | The Windows log holds the task name as text, and a line per action with key numbers | The log holds the task label as hex and no per-action line; actions are in the review store | Keeps the log's rule whole: nothing from the network as text, never a keystroke |
| 5 | "The PC locks when the last of the two ends", a change to S11 | A grant lives inside the session. Hand-over hands the session to the crew, and that session ends locked like any other. | S11 stays as written |
| 6 | Tier 5 designed, recommended not built | Tier 5 specified, as a permit made only at the PC, switched off until its probe passes | His decision |
| 7 | Crew status in the status file | A separate `crew.json` | The desk reads `status.json` strictly; a new key would read as Unknown on every desk not yet updated |
| 8 | Nothing about money | A financial guard that is enforced on the PC, with its own document | His one hard requirement |
