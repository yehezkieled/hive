# A crew channel for the Desktop, and a financial guard the PC enforces

## Status

Accepted, 2026-12-08, with the captain's answer to the crew channel design. Builds on
[ADR 0037](0037-native-remote-desktop-windows-side-trust-anchor.md) (the native remote
desktop, with the lock on the Windows side) and
[ADR 0030](0030-firstmate-implemented-in-hive.md) (firstmate and its workers as the
fleet). It stands beside
[ADR 0038](0038-remote-desktop-door-and-trip-backup.md) (Windows' own Remote Desktop as
the trip backup), which it does not change.

This records what he approved and the shape that follows from it. The detail is a draft
in [`docs/desktop/crew.md`](../desktop/crew.md) and
[`docs/desktop/financial-guard.md`](../desktop/financial-guard.md) and changes there by
pull request, without a new ADR, as long as it stays inside what is decided here. No
crew code exists yet and nothing has run on the Windows PC.

## Context

ADR 0037 gives the captain the PC's real desktop from his iPad. Firstmate's AI workers
have no such thing: they work in WSL and cannot see or use a Windows app. He asked for a
way for them to act on the desktop.

"Agent" already means the Windows program, so the AI workers are **the crew** and the
thing decided here is **the crew channel**.

The design he was shown offered six forks. Asked to approve it, he answered, verbatim:

> just go all in BUT never touch my financials like credit cards and debit

Three facts shape what "all in, but never his money" can mean.

- **The crew already runs as him.** A worker is a program with a shell under the
  captain's own user. It can read his files and start Windows programs from WSL today,
  with no channel at all. Anything the channel refuses, a worker gone wrong may be able
  to do around it.
- **A rule a worker is asked to keep is not a control.** Text on the screen can tell a
  worker what to do, and the worker passes what it sees to an AI provider. So "never
  touch my financials" has to be enforced by something the worker cannot reach or
  configure.
- **Money on a screen cannot be recognised with certainty.** A list of apps and sites,
  the kind of field that has the keyboard, and text read out of a picture can each be
  checked, and each can miss.

## Decision

Build a crew channel into `hive-desktop.exe`, separate from the captain's own path, with
a financial guard that the PC enforces.

- **The captain opens the door and hands over. The crew never opens the door.** A worker
  can ask. Only a passkey touch of the captain's, inside a session he opened himself on a
  PC he unlocked, makes a **grant**. The touch signs the grant's bytes: one tier, one app
  or the desktop, a number of minutes, one task and one worker's public key.
- **A grant is small and short.** It lives only in the supervisor's memory, one at a
  time, inside the captain's session. It is bound to a key, so there is no token to
  copy. It cannot be widened or lengthened; its longest life (60 minutes for one app, 30
  for the whole desktop) is compiled in. A restart, a lock or the end of his session
  ends it.
- **Tiers 0 to 5.** 0 nothing, the installed state. 1 look at one app. 2 look at the
  desktop. 3 work in one app. 4 work on the desktop. 5 answer one admin prompt. The PC
  holds a ceiling that only an administrator at the PC can change; by his decision it is
  4.
- **Tier 5 is a permit made only at the PC**, in a raised console on the PC's own
  screen, by typing back a fresh code that console shows, for one named program, one
  use, 10 minutes. The SYSTEM session helper presses "Yes" only if the prompt on screen
  is that program's. It stays switched off until a Windows probe shows the prompt can be
  checked.
- **Hand-over is available; ride-along is the default for each grant.** In ride-along
  the captain stays connected and his input always wins: the crew is blind and still
  while he has the pointer. In hand-over he leaves and the session stays open for the
  crew until the grant ends, and then the PC locks as at every session end.
- **The crew sees stills, not video, and its input is injected by an unraised process.**
  Windows itself keeps that process away from raised windows, the lock screen and admin
  prompts.
- **Everything is recorded on the PC by SYSTEM.** The agent's log gets every grant,
  block and end, in fixed words. A separate review store keeps every still the crew was
  shown and everything it typed, for 7 days, by his decision. The crew cannot write
  either.
- **One tap stops it.** A service control code that carries no data ends a grant, from
  any desk page, with no passkey and no session. So do a button on the PC's own banner,
  his sealed session and a raised console. Stopping can only close.
- **The financial guard is enforced, not asked for.** It runs in the SYSTEM supervisor
  and the SYSTEM session helper, with tables only an administrator can write, and has no
  off switch. Every browser of his is a money app, as are bank, payment, wallet and store
  apps and password managers. The guard refuses a whole-desktop grant while one is open;
  ends the grant when a money surface comes in front of an acting crew; blanks money
  windows and Windows' own overview surfaces out of stills; scans every still and every
  typed text for card numbers and payment pages before anything is released or typed;
  destroys a blocked picture where it was made, so it reaches neither the crew nor the AI
  provider nor the review store; logs every block; and answers "no" whenever it cannot
  decide or cannot run.
- **The captain's own path is not changed.** The crew channel is an optional ability
  with its own message numbers, labels, keys and test vectors
  (`docs/desktop/vectors/crew-v1.json`). No message, check or timer of the existing
  protocol is altered, and a test proves the two sets of numbers do not meet.
- **It is built now, and switched on in steps.** Its code and its tests do not wait for
  the lanes still in progress. Nothing of it runs on the real PC before the captain's own
  path is proven there, the channel is off as installed, and the ceiling is raised at
  the PC one tier at a time as each tier's scripts pass. The first crew code waits for
  one thing only: his answer to the open decision below on hand-over.

## Consequences

- **The guard guards the channel, not his account.** This is the largest limit and it is
  stated first. A worker runs as his user and may be able to read his files, start
  programs and, not yet tested on Windows, look at and click on his desktop without the
  channel, with no grant, no guard and no log. The guard makes sure the channel is not a
  new road to his money. It cannot make a hostile worker harmless. The only full answer
  is a separate Windows account for the crew, which is a later decision of its own.
  While Windows' own Remote Desktop is on for the trip (ADR 0038) it is one more road
  outside the channel, gated by his Windows password.
- **"Never" becomes "never through the channel, as far as the guard can tell".** The
  guard works from a list and from reading the screen. An unlisted bank app, a card shown
  as a picture, a payment in a language it does not know or a balance with no card number
  can pass. The miss rate is to be measured on the real PC, not assumed, and written into
  the residual-risk section before any tier is switched on.
- **Tier 4 is the widest and the weakest.** There the crew can start his browser itself.
  The guard then ends the grant and the crew sees nothing, but the browser has opened,
  signed in as him. The whole desktop is therefore granted only while his browser is
  closed, and the recommendation is to keep hand-over to one-app grants.
- **Tier 5 ends every rule at the "Yes".** A program with administrator rights can change
  the guard itself. The list of programs a permit may name has to be short and
  single-purpose.
- **Hand-over leaves the PC unlocked with nobody watching** for up to the grant's
  minutes. That is his choice per grant; it is off unless he ticks it.
- **The PC keeps 7 days of pictures of his desktop**, readable by his account. They hold
  nothing the crew was not already shown.
- **A SYSTEM process now reads more of what the user's programs supply** (window titles,
  program names, field types) to sense the screen. That is new attack surface next to
  SYSTEM rights and gets its own review.
- **Two decisions are open. The first comes before any crew code.** "Never touch my
  financials" is not fully met with hand-over allowed at any tier, the installed
  setting: a browser the crew starts at tier 4 can run a page before the guard trips,
  and in hand-over nobody is watching. The recommendation is hand-over for one-app
  grants only, with money kept off this PC. The installed setting stays as it is until
  he answers, and nothing of the crew channel is built until he has. The second is
  wanted with it: the card-number rule strict, as written, or narrower. As written it
  ends a grant on about 84% of lines holding six prices and on a fifth to a half of rows
  of plain numbers; nothing leaks, the cost is stopped work. The recommendation is the
  narrower rule (a stretch of nothing but zeros is not a card number, and every group
  but the last has four or more digits), which newly misses a card number written in
  groups shorter than four digits. The rule stays strict as written until he answers.
  Both are at the top of
  [`financial-guard.md`, section 11](../desktop/financial-guard.md#11-choices-and-a-recommendation).
- **He has choices to answer**, listed with a recommendation in
  [`financial-guard.md`, section 11](../desktop/financial-guard.md#11-choices-and-a-recommendation):
  keep saved cards and bank sign-ins off this PC; no browser of his for the crew, ever;
  hand-over for one-app grants only; raise the ceiling one tier at a time as each tier's
  scripts pass.
- **Much is not proven yet.** Nothing here has run on Windows. Each open point has a
  probe or a script in
  [`checkpoints.md`, checkpoint K](../desktop/checkpoints.md#checkpoint-k-the-crew-channel),
  and several can stop a tier from being built at all.
- **The design he was shown is changed in eight places**, each listed with its reason in
  [`crew.md`](../desktop/crew.md#appendix-where-this-differs-from-the-design-report). The
  largest: the stills are taken by the SYSTEM session helper, not by a helper running as
  his user, because the guard has to check the very pixels the crew would get.
