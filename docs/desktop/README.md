# Desktop: the specification

The Desktop is Hive's own remote desktop: the PC's real screen, keyboard and pointer
inside the desk's Machine page, from an iPad, over the tailnet, also while the PC is
locked. It is a Rust program on Windows (`hive-desktop.exe`), a tab in the desk and a
written protocol between them.

**The Windows program is not built yet.** This directory is stage 0 of the build: the one
protocol every lane builds against, what it has to be safe against, how the picture adapts
to the link, and the script for each checkpoint. The code built against it so far is the
Rust workspace in [`desktop/`](../../desktop/README.md), which lists its crates. The
decision behind it is
[ADR 0037](../adr/0037-native-remote-desktop-windows-side-trust-anchor.md).

Status: draft, 2026-12-07. Not yet reviewed by the security lane. Anything not checked
against a file, a command, a document or a source is marked `[UNSURE]`, with the test
that settles it.

Since 2026-12-08 the directory also holds stage K0 of the **crew channel**: the separate,
captain-granted way for firstmate's AI agents to act on the desktop, and the financial
guard that keeps it away from his money. It is a specification only; no crew code exists.
It adds to the contract and changes nothing in the captain's own path. The decision
behind it is
[ADR 0039](../adr/0039-crew-channel-and-financial-guard.md), amended by
[ADR 0040](../adr/0040-crew-hand-over-one-app-and-narrower-card-rule.md).

## What is here

| Document | Holds | Normative? |
|---|---|---|
| [protocol.md](protocol.md) | States, the set-up path through the desk, sign-off, sealing, every message, the picture, the contract between the agent's three roles, limits, audit | Yes |
| [threat-model.md](threat-model.md) | What is protected, each attacker, requirements S1 to S26, the risk that stays, what a review should attack; and in section 9 the crew channel's attackers and requirements S27 to S42 | Yes: the requirements |
| [ladder.md](ladder.md) | The rungs, when to step down and up, repair, the simulator's profiles and bars | The rules, yes; every number is a starting point |
| [checkpoints.md](checkpoints.md) | The script for each stage's checkpoint, and the captain's steps they need | Yes: a stage is done when its scripts pass |
| [install.md](install.md) | The captain's steps: install, switch on, enrol the iPad, test from a hotspot, update, check the door, turn off, remove | No: it follows protocol.md 10 |
| [f1-key-test.md](f1-key-test.md) | A one-minute unraised test for the PC, before the first install: whether a Low-integrity process can make the net helper's DTLS certificate, with the probe's source and the fix it needed (RustCrypto on Windows) | No: a runbook |
| [vectors/v1.json](vectors/v1.json) | Test vectors for every byte-exact part of the protocol | Yes. Generated; do not edit by hand. |
| `tests/desktop_protocol/reference.py` | A small Python reference of those parts, written to be compared with protocol.md section by section | It produces the vectors |
| [crew.md](crew.md) | The crew channel: tiers 0 to 5, grants, every new message, the crew link, living beside the captain's session, hand-over, audit, the 7-day review store, stopping it | Yes |
| [financial-guard.md](financial-guard.md) | The rule that the crew channel never touches his money: rules G1 to G16 with who enforces each and how it is tested, what is not verified on Windows, the residual risk, the choices and a recommendation | Yes: the rules. Section 10 is the honest limit of them. |
| [vectors/crew-v1.json](vectors/crew-v1.json) | Test vectors for every byte-exact part of the crew channel | Yes. Generated; do not edit by hand. |
| `tests/desktop_protocol/crew_reference.py` | The Python reference of those parts, built on `reference.py` and changing nothing in it | It produces the crew vectors |

The rules page for the finished feature is [`docs/desktop.md`](../desktop.md). The
captain's steps to install, enrol, test, update and remove the agent are in
[install.md](install.md); the installer is
[`deploy/windows/HiveDesktop.ps1`](../../deploy/windows/HiveDesktop.ps1).

## What to read

| Lane | Read first | Then |
|---|---|---|
| B. Machine tabs | protocol.md section 5 (routes and names) | - |
| C. Transport | protocol.md 5.4, 7, 9, 10.4, 13 | ladder.md |
| D. Windows media | protocol.md 8.5, 9, 10.4 | ladder.md |
| E. Windows session | protocol.md 4, 8, 10 | threat-model.md section 5 |
| F. Security | threat-model.md | protocol.md 4 to 8, 10.1, 13 |
| G. Desk client | protocol.md 5 to 8; the vectors | ladder.md section 6 |
| H. Auth | protocol.md 6; the vectors | threat-model.md 4.3, 4.4 |
| I. Integration | protocol.md 5.5, 10.2, 10.3, 10.5, 12 | checkpoints.md, checkpoint 5 |
| J. Link testing | ladder.md 7 to 9 | checkpoints.md, checkpoint 3 |
| K. Crew channel | crew.md; financial-guard.md, starting with section 10 | threat-model.md section 9; checkpoints.md, checkpoint K; the crew vectors |

## The captain's decisions, and where each is kept

Given with his go-ahead on the build plan, 7 Dec 2026.

| # | He decided | Kept in |
|---|---|---|
| D1 | Build it as planned | This directory |
| D2 | Armed on demand, with a passkey-guarded hard-off | protocol.md 4.1, 4.2, 6.4, 10.2 |
| D3 | Enrolled device plus passkey, checked on Windows; the PC locks at the end | protocol.md 6, 4.4 |
| D4 | No emergency door | Nothing in the protocol serves a page or a login from the agent |
| D5 | The Windows program is built on this host with `cargo-xwin`; a Windows runner in CI only tests | checkpoints.md 0.4 |
| D6 | Sessions of 60 minutes, extended by one touch; 15 minutes idle ends | protocol.md 4.3, 6.7 |
| D7 | Separate confirms for Terminal and Desktop | protocol.md 5.1 |
| - | A standing go for unraised prototype runs in his session | protocol.md 13; checkpoints.md, rule 1 |
| - | Probes C1 and C2 approved | checkpoints.md 0.2, 0.3 |
| - | "It must be able to make changes on the desktop": full control, not view only | protocol.md 8.3, 8.4, 10.6 |
| - | The crew channel, in his words: "just go all in BUT never touch my financials like credit cards and debit". So: the channel is built, and built now; up to tier 4; tier 5 only by a permit at the PC; hand-over available, ride-along the default for each grant; review pictures and typed text kept 7 days on the PC; and it never touches his financials. His two later answers, 2026-12-09: hand-over is for one-app grants only, with money kept off this PC, and the card-number rule is the narrower one ([financial-guard.md, section 11](financial-guard.md#11-choices-and-a-recommendation)). | crew.md 3, 9.2, 11.2; financial-guard.md; checkpoints.md, checkpoint K; ADR 0039, ADR 0040 |

## Where this differs from the build plan

The plan left the protocol to this lane. Seven things are decided here that the plan did
not decide or stated differently; none changes what the captain approved. The table and
the reasons are in
[protocol.md's appendix](protocol.md#appendix-where-this-differs-from-the-build-plan).
In short:

1. Arming is a Windows service control code. The link to the desk exists only while
   armed, and the desk reads the agent's state from a file.
2. Sign-off is a key exchange that ends in the supervisor; everything after it is sealed
   between the page and the supervisor.
3. Packets from devices that are not enrolled are dropped before they are read.
4. The passkey check needs no CBOR and no JSON parser.
5. "Extended by one touch" means a passkey touch, not a tap.
6. The plan's administrators-only log is readable by SYSTEM, administrators and the
   captain's account so the desk can show it; only SYSTEM and administrators can write
   it. No other account can read it.
7. Input reaches the session helper from the supervisor, not from the net helper.

## The vectors

`vectors/v1.json` has one section for each byte-exact part: `signoff` (a whole exchange
with its transcript, signature, passkey answer and keys), `refused_assertions` (each
with the reason the supervisor must log), `touch`, `enrol`, `sealed`, `messages` (one of
every message), `positions` and `link`. Values are hex. The keys in it are test keys made
from readable labels; they protect nothing.

The Rust agent and the page's JavaScript each need a test that reads this file and gets
the same bytes. That is how two code bases that share no code are known to agree.

`vectors/crew-v1.json` does the same for the crew channel, in a file of its own so that
`v1.json` stays byte for byte what the Rust crates and the page are already tested
against. Its sections: `grant` (a whole grant with its passkey answer),
`refused_grant_bodies`, `refused_grant_touches`, `signon` (the crew link's transcript,
both signatures, the keys and `refused_proofs`), `sealed`, `messages` and `card_scan`
(the financial guard's card-number rule). It reuses the agent identity key and the
passkey of `v1.json`, and a test checks that no number, label or key name of the crew
channel is one of the captain's.

## Changing the specification

1. Edit protocol.md, `tests/desktop_protocol/reference.py` and, if a byte changed, the
   generator, in one pull request.
2. Rebuild the vectors: `uv run python -m tests.desktop_protocol.make_vectors`.
3. `uv run pytest tests/desktop_protocol` fails if the committed vectors are not what the
   reference produces.
4. A change to any byte layout, label, check or key is a new protocol version
   ([protocol.md, section 14](protocol.md#14-versions-and-changing-this-document)).
5. Changes to sign-off, sealing, the messages, the roles' rules or the profiles need the
   security lane's review.
6. The crew channel changes the same way, with its own three files: crew.md,
   `tests/desktop_protocol/crew_reference.py` and
   `uv run python -m tests.desktop_protocol.make_crew_vectors`
   ([crew.md, section 14](crew.md#14-versions-vectors-and-changing-this-document)). Every
   change to financial-guard.md needs the security lane's review.

## Words

The terms used across these documents are defined once, in
[protocol.md, section 2](protocol.md#2-terms). They join `CONTEXT.md` when the feature
ships.
