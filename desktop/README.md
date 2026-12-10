# desktop/: the native remote desktop's Rust workspace

The code behind the Machine page's Desktop tab. The build contract is
[`docs/desktop/`](../docs/desktop/README.md): `protocol.md` for every byte and rule,
`ladder.md` for picture quality, `threat-model.md`, `checkpoints.md`. This file says
what each crate is, where it runs, and how to build and test it.

## Crates

Each crate is small and owns one part of the contract. A lane adds its own crates beside
these and does not need to change them.

**Portable.** These build and are tested on Linux. CI runs them on every pull request.

| Crate | What it is | Contract |
|---|---|---|
| `vectors` | Loads `docs/desktop/vectors/v1.json` for the byte-exact tests | `vectors/` |
| `wire` | Every message's bytes: sign-off, the sealed messages, the positions | protocol.md 6.3, 8 |
| `seal` | Sealed frames: AES-256-GCM per channel and direction, the counters | protocol.md 7 |
| `keys` | Sign-off's transcript, key schedule, identity signature, touch challenges, the desk link's proof | protocol.md 5.3, 6.2, 6.5, 6.7, 6.8 |
| `ladder` | The quality ladder as a pure function: rung, frame rate and bitrate from the link | ladder.md 2 to 5, 8 |
| `rtc` | The transport: WebRTC (`str0m`, sans-IO) on one UDP port, ICE-lite, the offer and answer rules; an agent end and a client end | protocol.md 5.4, 9 |
| `desklink` | The agent's websocket to the desk on loopback, proven with the pairing key; carries offers and answers | protocol.md 5.3 |
| `client` | A scripted client: what the page does, in Rust, for tests and the simulator | protocol.md 6.4, 8 |
| `test-agent` | The Linux test agent: serves a test picture through the real protocol | protocol.md 13 |
| `netsim` | The network simulator: two ends over emulated links, in virtual time; profiles A, B and C | ladder.md 7 |
| `media` | The agent's picture as a state machine: the capture and encoder traits, when to encode, key frames, the view and `gen`, `SCREEN`, the pointer's shapes; scaling and BT.709 conversion; fakes for tests | protocol.md 8.5, 9, 10.4; ladder.md 4, 5 |
| `softenc` | The software H.264 encoder (OpenH264, built from source) behind `media`'s encoder trait: the fallback when NVENC is missing | protocol.md 9 |
| `auth` | The agent's side of the captain's credentials: the passkey check, enrolment, the enrolled device list (`devices`, `revoke`), the device check's decisions over Tailscale's answers, and the replay and rate-limit rules. Feature `soft-passkey` adds a software passkey for tests | protocol.md 6.4, 6.6 to 6.9, 11 |
| `pipe` | The fixed-layout records on the pipes between the agent's roles: supervisor and net helper, supervisor and session helper, the media pipes and the supervisor's relay between them, the raised console | protocol.md 10.1, 10.4 |
| `net` | The net helper, `hive-desktop-net.exe`: the UDP port, WebRTC's ICE-lite end, the allowlist drop, the desk link with the supervisor as prover, `VIDEO` out, `RATES` to its padding and probing, and `FEEDBACK` back. Portable; `tests/e2e.rs` runs it between the supervisor core, a stand-in desk and the scripted client on loopback | protocol.md 5.3, 5.4, 10.4, 10.8 |
| `audit` | The agent's audit log: typed events, one line each, the coarse Event Log words, and the files' access rules as SDDL | protocol.md 10.3, 12.1, 12.3 |
| `supervisor` | The supervisor's rules without I/O: states, arming, sign-off, the device check's rules, sealing, every timer, the ends and the lock, enrolment, `off`, the settings and device files | protocol.md 4, 6, 7, 10, 11 |
| `session` | The session helper's rules without I/O: the input gate, held keys and buttons, tiles, letting go and locking at the end | protocol.md 4.4, 8.6, 10.6 |

When no ladder rung fits a client's `max_decode_pixels`, video stops rather than sending
an oversized picture. When the view grows past the limit between two ladder ticks,
`media` sends neither `SCREEN` nor a frame until the next tick has picked a rung that
fits. The test agent exposes this as `TestAgent::no_rung_fits` and logs the condition.
Protocol v1 has no message to tell the client; that remains open.

**Windows-only.** These build only for Windows; elsewhere they are empty, except
`agent`, whose command line, `version` and the session helper's picture rules also build
on Linux.

| Crate | What it is | Contract |
|---|---|---|
| `media-win` | `media`'s traits on Windows: desktop duplication with the pointer, crop, scale and BT.709 NV12 on the card's video processor, NVENC (loaded by full path from the system folder), and the choice between NVENC and `softenc`, made when the picture is opened: NVENC is used only after it has encoded a probe picture; falling back after that is the session lane's | protocol.md 9; threat-model.md S24 |

`media-win`'s NVENC bindings (`src/nvenc/sys.rs`) are generated from `nvEncodeAPI.h` of
FFmpeg's [nv-codec-headers](https://github.com/FFmpeg/nv-codec-headers), tag
`n12.0.16.1` (NVENC API 12.0, MIT), with bindgen 0.73.2. To regenerate them, with a
libclang that has the Windows target (LLVM 21 here) and an empty `stdlib.h` in a folder
`fake/`:

```sh
bindgen nvEncodeAPI.h \
  --allowlist-type '_?NV_ENC.*|NV_ENCODE_API_FUNCTION_LIST|NVENCSTATUS|PNVENCODEAPIGETMAXSUPPORTEDVERSION|PNVENCODEAPICREATEINSTANCE|GUID|NVENC_RECT' \
  --allowlist-var 'NVENCAPI_(MAJOR|MINOR)_VERSION' \
  --no-doc-comments --use-core --default-enum-style consts --no-prepend-enum-name \
  --rust-target 1.82 -- --target=x86_64-pc-windows-msvc -U_WIN32 -U_MSC_VER \
  -D__GNUC__=4 -ffreestanding -Ifake -isystem <clang's own include folder>
```

then run `rustfmt` on the output and put the header's notice back on top.

`auth-console`: the raised console that confirms an enrolment (protocol.md
6.8 step 6). Its line reader with a deadline is portable and tested on Linux; the
Windows part only refuses to ask unless the process is elevated and its input is a real
console, and flushes the console's input before each question. Each question shows a fresh
code and only that code typed back answers yes, so nothing typed ahead can answer. The
console says "Enrolled." only when its caller reports that the device is stored. CI's
`desktop-windows` job lints and tests the Windows part (below); on this host, check it with
`cargo clippy -p hive-desktop-auth-console --all-targets --target x86_64-pc-windows-msvc -- -D warnings`.

The Windows program is cross-built on this host from WSL with
[`cargo-xwin`](https://github.com/rust-cross/cargo-xwin) for `x86_64-pc-windows-msvc`.
It needs `clang-cl`, `lld-link` and `llvm-ar` on `PATH` (an LLVM of 19 or later;
OpenH264 is compiled from source):

```sh
rustup target add x86_64-pc-windows-msvc
cargo xwin clippy --target x86_64-pc-windows-msvc -p hive-desktop-media-win --all-targets -- -D warnings
cargo xwin build --target x86_64-pc-windows-msvc -p hive-desktop-media-win
```

Nothing here is built on, copied to or run on the PC. CI's `desktop-windows` job lints
and tests `media`, `softenc`, `media-win`, `agent`, `supervisor`, `session`, `pipe`,
`audit`, `auth-console` and `net` on a Windows runner (decision D5: a Windows runner only
tests). The runner has no NVIDIA card, so it runs the unit tests, not NVENC; and that job
does not install or start the service, so the agent's Win32 layer is linted there, not run.
The `desktop-windows-install` job does install and start it, on a throwaway runner: the
install rehearsal, [`deploy/windows/README.md`](../deploy/windows/README.md#the-install-rehearsal).

| Crate | What it is | Contract |
|---|---|---|
| `agent` | `hive-desktop.exe`: the `HiveDesktop` service, the session helper, and the raised console commands; the service starts `hive-desktop-net.exe` with its low-rights token in a job of its own, writes to it through a queue that never waits (`src/queued.rs`), and relays the media pipes. A thin Win32 layer over `supervisor`, `session`, `pipe`, `audit`, `media` and `media-win`; on Linux only its command line, `version`, the session helper's picture rules (`src/picture.rs`) and the queued writer build and are tested | protocol.md 10 |

```sh
rustup target add x86_64-pc-windows-msvc        # once, on the host that builds it
cargo clippy -p hive-desktop-agent -p hive-desktop-net --target x86_64-pc-windows-msvc --all-targets -- -D warnings
cargo xwin build -p hive-desktop-agent -p hive-desktop-net --target x86_64-pc-windows-msvc --release
```

It reads Tailscale's status and `whois` from tailscaled's local API pipe, and installs
the net helper's packet filters (Windows Filtering Platform bounds plus a Windows Firewall
admit, only while armed), as protocol.md 10.7 describes; both are still unproven on the
PC (`deploy/windows/Probe-HiveDesktopTailnet.ps1` is the read-only probe for them). The
net helper runs as a cut-down `LOCAL SERVICE` at Low integrity (protocol.md 10.8), which
only the PC can prove too; the installer makes no account for it. The passkey check is
the auth lane's (`hive-desktop-auth`).
What the agent does not do yet: it sends no Ctrl+Alt+Del (open point 14).

The session helper sends the picture while a connection is attached: desktop duplication
of the primary display on whichever desktop has input (the user's, or Winlogon's for the
lock screen, the sign-in screen and admin prompts), opened again on a fresh thread each
time Windows switches desktop; NVENC when it opens and encodes its probe picture, the
software encoder otherwise or after NVENC fails; `VIDEO` and the ladder's `RATES` to
the net helper and `FEEDBACK` into the ladder over its media pipe, which the supervisor
relays (protocol.md 10.4); the pointer and `SCREEN`'s picture figures through the supervisor.

What fails on the PC is written to `C:\ProgramData\HiveDesktop\diag.log` (SYSTEM and
administrators only): each step that failed with its Windows error, and the net
helper's own lines, cut to printable text and rate-held. It holds no keys and no
message bytes. The session helper keeps its own, `session-helper.log` beside it (moved
to `session-helper.old.log` at 1 MiB, same access): desktop switches, capture and
encoder choices with Windows' errors, and a picture summary every 10 s. It never holds
input, typed text or anything from the screen.

### Installing it

`deploy/windows/make-desktop-bundle.sh <folder> <origin>` builds the release agent and its
net helper and puts them beside `deploy/windows/HiveDesktop.ps1`, the settings and their checksums. That
script installs, updates, checks, turns off and removes the agent, raised at the PC
([reference](../deploy/windows/README.md#the-desktop-agent-hivedesktopps1)); the captain's
steps are [`docs/desktop/install.md`](../docs/desktop/install.md).

### Turning it off at the PC

`hive-desktop.exe off`, run from a raised console (Run as administrator) at the PC
itself, is the local break-glass. It needs no passkey and no network: it ends any
session with reason 6 (`off`), has the session helper let go of every key and lock the
PC, stops the helpers, removes the filters, stores the `off` marker and logs
`console-off`. The agent then ignores every arm. It cannot arm, start a session or
enrol. Only `hive-desktop.exe on`, raised at the PC, returns it to `idle`; it does not
arm. Both are refused from any other session, such as Remote Desktop.

`enrol` (shows the device's name, owner and passkey code with a code the supervisor
drew fresh for the question, and asks the captain to type that code back) is also
for a raised console at the PC only. `devices` and `revoke <n>` work from any raised
console. `version` and `status` need nothing.

A raised command sends nothing unless the pipe it opened is served by the service
itself (a LocalSystem process), and the service faults with `settings` and does not arm
if it cannot make that pipe.

## Build and test

The toolchain is pinned in `rust-toolchain.toml`; `rustup` picks it up.

```sh
cd desktop
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
```

These are the three steps of the `desktop` job in `.github/workflows/ci.yml`.
`--all-features` turns on `insecure-dev` for the tests (see below). Dependencies build
optimised even in debug builds, so the simulator's minutes of virtual time run in
about a second.

House rules, set in the workspace's `Cargo.toml`: `unsafe` is forbidden. A Windows crate
that needs it overrides that for itself, and every `unsafe` block carries a `SAFETY:`
comment saying why it is sound (clippy's `undocumented_unsafe_blocks` is an error).

## The test agent

`hive-desktop-test-agent` serves a test picture: 12 coloured blocks that a click moves on
by one colour, the last keys and text typed, and a frame counter. It does so through the
real transport, sign-off and sealed messages, so the desk's client can be built and
tested against it without the PC.

```sh
cargo run -p hive-desktop-test-agent -- new-key identity.key   # prints the public key to pin
cargo run -p hive-desktop-test-agent -- agent.json
```

The `new-key` command will not overwrite an existing key file. On Unix it creates the
file with mode 600.

`agent.json` is read strictly: an unknown key is an error. The format is documented in
`crates/test-agent/src/config.rs`. Its `desk` entry is optional; without it nothing
can send the agent an offer.

Features:

- `h264` (on by default) encodes with OpenH264.
- `insecure-dev` accepts `DEV_ASSERT` (type `07`) in place of a passkey (protocol.md
  13). Never build a program for real use with it.

Without `insecure-dev`, the passkey check is the auth lane's (`WebAuthnCheck`, from
`hive-desktop-auth`), behind the `PasskeyCheck` hook. The test agent keeps passkey
counters in memory only.

## The simulator's bars

`cargo test -p hive-desktop-netsim --release --test bars -- --include-ignored --nocapture`
prints what each profile saw. ladder.md section 7 has the profiles and bars. The runs use
the PC's real 3440 × 1440 screen and three seeds each; a bar is asserted only where it
holds on all of them. The measurement's assumptions are at the top of
`crates/netsim/tests/harness/mod.rs`: show delay, encode delay, how often to ask for a key
frame, warm-up. Results on this host:

| Profile | Rung after warm-up | Tap-to-screen p50 / p95 | Bars |
|---|---|---|---|
| A. Jakarta fibre, direct, 115 ms | 2, or 1 on some seeds | 170 / 260 to 290 ms | Rung met; **tap p95 under 250 ms not met** |
| B. Hotel wifi, relayed, 180 ms | 3 | 265 / 455 to 490 ms | Rung met; **tap p95 under 350 ms not met**; **no freeze over 1 s not met**: one seed still freezes once for 1.07 s in about 1 run of 10 (8 of 76 measured); that freeze is not fixed |
| C. Mobile data, relayed, 220 ms, 2% loss, 1.5 Mbit/s | 4 | 360 to 400 / 800 to 950 ms (not a bar) | Back within 3 s of each blackout; no freeze over 1 s outside them on the three bar seeds only (about 2 runs in 30 miss on other seeds) |

The unmet bars are ignored tests, kept so they can be run, with the numbers measured.
The bars are not lowered to make them pass. The tails come from loss recovery at a long
round trip:

- A press lost on the way waits for the data channel to send it again.
- A video packet lost on the way waits for a NACK and the resend, and frames after it
  wait behind it. `str0m` answers a NACK for the same packet at most once a round trip,
  so the agent sends each resend twice, 20 ms apart (`crates/rtc/src/agent.rs`); without
  that, a lost resend was never replaced and cost a key frame, a freeze of 1.07 to 1.7 s
  on B and C. A loss that the resend and its copy both miss still costs a key frame.

Nothing in protocol v1 or the ladder shortens that. The desk hides part of it: the
pointer is drawn in the browser, not in the picture.

`crates/netsim/tests/ladder.rs` runs the ladder against the profiles: a still picture
sends no frames, and neither a tap on it nor typing on it upsets the link estimate or
sets off padding; the encoder stays within the link on A and C, and the picture within
its budget, plus one frame a second, on both; frame rate falls before size when the link
shrinks, and the picture climbs back when it grows. The budget and frame-rate runs use
seeds 1 to 3 and assert only what holds on all three; what does not yet is kept as an
`#[ignore]`d test with the numbers measured: on seed 2 the frame-rate run stays at
Standard 30 instead of 60 before the link falls (Standard 30 at 5.3 s, held until the
fall at 60 s; seeds 1 and 3 reach Standard 60 by 8.4 s).

The installed agent probes the link for more as the simulator and the test agent do
(ladder.md section 4, "Asking the link for more"): the session helper sends the ladder's
rates to the net helper in a `RATES` record, and the net helper hands them to
`Agent::set_bitrate`. The net helper's `rates_from_the_session_helper_reach_the_link` test
shows them padding the link through the supervisor's relay.
