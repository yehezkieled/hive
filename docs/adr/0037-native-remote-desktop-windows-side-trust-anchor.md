# Native remote desktop: the lock is on the Windows side, and there is no second door

## Status

Accepted, 2026-12-07, with the captain's go-ahead on the build plan. Builds on
[ADR 0030](0030-firstmate-implemented-in-hive.md) (the desk is the front door),
[ADR 0027](0027-web-delegators-desk.md) (the gateway and its owner check) and
[ADR 0023](0023-https-via-tailscale-serve-for-pwa.md) (the desk as a Home Screen app).

This records the architecture he approved. The protocol detail is a draft in
[`docs/desktop/`](../desktop/README.md) and changes there by pull request, without a new
ADR, as long as it stays inside what is decided here. No product code exists yet.

## Context

The captain wants to use the PC's real screen from the desk: from an iPad, from
Indonesia, while the PC is locked, with admin PowerShell and WSL terminals and his apps.
His words: build it in Rust, from scratch, security first, seamless, part of Hive and
not another app. His note on the go-ahead: it must be able to control and change things
on the desktop, not only show them.

Three facts shape the design.

- **A remote desktop is the keyboard, admin included.** The admin helper keeps a fixed
  list of verbs because, in its own README's words, a general "run anything as admin"
  helper "cannot be made safe on this PC". A remote desktop cannot be a fixed list.
- **The desk's owner check cannot guard a keyboard.** It trusts a loopback connection
  plus a header that `tailscale serve` adds. Any program on the PC that can open the
  desk's port can send that header itself. That is acceptable for a fixed list of safe
  verbs and for nothing wider.
- **Only SYSTEM can see the lock screen, the sign-in screen and admin prompts**, and
  only a process in the screen's own session can capture and inject. Microsoft documents
  both.

## Decision

Build a Rust program on Windows, `hive-desktop.exe`, reached only through the desk's
Machine page (tabs Health, Terminal, Desktop; the Desktop tab opens with six tiles).

- **One program, three roles.** A **supervisor** (Windows service, SYSTEM) holds the
  rules, the enrolled devices and the session's keys, makes every check and writes the
  log; it opens no network port and touches no screen. A **session helper** (SYSTEM
  token, in the screen's session, only during a session) captures, encodes, injects
  input, follows the lock screen and admin prompts, and locks the PC. A **net helper**
  (low rights, only while armed or in a session) holds the one UDP port and speaks
  WebRTC.
- **The lock is on the Windows side.** A session starts only when the supervisor itself
  has checked that the packets come from an enrolled Tailscale device and that the
  captain touched a passkey on it, tied to that one connection. Nothing running as his
  user, in WSL or in Windows, can pass or imitate those checks. The desk's two taps stay
  as an outer layer against accidents and floods. Input on the lock screen or an admin
  prompt needs a passkey touch within the last 5 minutes.
- **No second door.** The page, the sign-in and the connection's set-up come from the
  desk that exists today. The picture then runs straight between the browser and the PC
  over the tailnet: one UDP port on the tailnet address, no server on the internet. The
  agent has no page and no login of its own. An emergency door for when the desk is down
  is not built.
- **Armed on demand, with a hard-off.** Between sessions only the idle supervisor runs:
  no helper, no port. A desk request can only ask it to arm, and arming alone opens
  nothing. Turning it off for good through the desk needs a passkey touch. From a
  raised console at the PC, `hive-desktop.exe off` turns it off without one, so a lost
  iPad cannot keep him from switching it off; that command can only turn it off.
  Turning it on again is only possible from a raised console at the PC.
- **What the keyboard sends is sealed past the network part.** After sign-off every
  message between the page and the agent is encrypted and authenticated between the
  page and the supervisor. The net helper, which parses what arrives from the network,
  holds none of the agent's keys. Its DTLS key pair and per-connection SRTP keys protect
  picture transport only; they do not start a session and authorize nothing. The
  supervisor computes the desk-link proof and expected ack, verifies the desk's ack,
  and gives no pairing key to the helper. A flaw in the helper can expose the picture
  but cannot hand over the keyboard.
- **Full control, by a fixed vocabulary.** The page can send positions, keys, text to
  type and a tile number. It cannot send a path, a command or a script. The agent starts
  nothing with its own SYSTEM rights: tiles run as the signed-in user from a list only
  an administrator can change, and "Admin PowerShell" goes through Windows' own admin
  prompt, which he answers in the picture. The admin helper is not touched and gets no
  new verb.
- **Every session ends with the PC locked.** A session lasts 60 minutes and is extended
  by one passkey touch without dropping the picture. It ends after 15 minutes without
  input, or 60 seconds without a sign of the page.
- **Enrolment happens at the PC.** A device and its passkey are added only from a raised
  console, with the captain typing `yes` there.
- **Opening the Terminal and opening the Desktop are confirmed separately**, and each
  Desktop tile has its own confirm.
- **The Windows program is built on this host** with `cargo-xwin`. A Windows runner in
  CI only tests.
- **One written protocol.** [`docs/desktop/protocol.md`](../desktop/protocol.md), its
  reference in `tests/desktop_protocol/` and the vectors in `docs/desktop/vectors/` are
  the contract every part is built against. They change together, in one pull request,
  and a test fails when they disagree.

## Consequences

- **A SYSTEM service is always installed and idle, and anything that runs as the captain
  can ask it to arm.** Its safety rests on the Windows-side checks, not on a shut door.
  He chose this over a switch at the PC, which could lock him out abroad.
- **One risk stays and cannot be removed with a browser client.** The Desktop page is
  served by the desk, which runs as his user in WSL. If that page were changed, the next
  session *he* opens could be misused, admin prompts included for 5 minutes after his
  touch. It cannot open a session without him, every start alerts his phone, and the
  agent's log cannot be changed from WSL. The Terminal tab already carries the same
  trust. Stated in the
  [threat model](../desktop/threat-model.md#6-the-risk-that-stays).
- **The Desktop shares the desk's fate.** With WSL or the desk down, or Windows at a real
  sign-in screen after a failed automatic sign-in, it cannot be reached. The "anywhere"
  sitting ([anywhere-sitting.md](../anywhere-sitting.md)) is therefore a prerequisite of
  go-live, not an extra.
- **The bar is "his device and its unlock".** iPadOS accepts the device passcode in place
  of Face ID. A passkey kept in iCloud Keychain is as safe as his Apple account. A lost
  device is shut out by removing it from the tailnet, from any browser.
- **The repository gains Windows code.** It needs its own CI job, and every `unsafe`
  block carries its reason and a second review. The parts that hold no Windows call
  (protocol, rules, ladder, passkey check, transport) are tested on Linux.
- **The passkey belongs to the desk's host name.** Renaming the PC or the tailnet means
  enrolling every device again.
- **The captain's time sets the pace**: a firewall rule, the installer and enrolment, a
  router setting if the measurements ask for one, and a link test on his first evening
  away. Each is a step he approves on its own
  ([`docs/desktop/checkpoints.md`](../desktop/checkpoints.md)).
- **The protocol differs from the plan in seven places**, each listed with its reason in
  [`protocol.md`](../desktop/protocol.md#appendix-where-this-differs-from-the-build-plan).
  The largest: arming is a Windows service control code, so the idle agent has no socket
  and reads nothing the desk wrote; and sign-off is a key exchange that ends in the
  supervisor, so the low-rights helper never holds an agent key.
- **Much is not proven yet**, and each item has a test before the stage that depends on
  it: iPad Safari reaching the PC's port through Tailscale, passkeys inside the Home
  Screen app, typing a Windows Hello PIN by injected keys, capture with the monitor
  asleep, and how good a relayed path is for video.
- The earlier idea of opening Windows' own Remote Desktop through the desk is replaced by
  this and is not to be resumed.
