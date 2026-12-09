# Desktop page

The Desktop tab of Machine (`/machine/desktop`) is Hive's own remote desktop: the PC's
real screen, with full control (mouse, keyboard, touch, paste), inside the desk, from an
iPad, a phone or a browser on the tailnet, also while the PC is locked. The picture and
the input travel over WebRTC straight between the browser and the PC's agent
(`hive-desktop.exe`); the desk only checks who you are, counts the open, wakes the agent
and passes the two set-up messages between them.

The written contract is [desktop/protocol.md](desktop/protocol.md) (the desk's part is
sections 5 to 8); what it must be safe against is
[desktop/threat-model.md](desktop/threat-model.md). This page is the rules of the finished
desk side.

**The backup.** If this tab does not work, Windows' own Remote Desktop in Microsoft's
Windows App reaches the PC over the tailnet, set up at the PC
([anywhere-sitting.md](anywhere-sitting.md#remote-desktop-from-the-ipad-the-trip-backup)).
The tab always shows its card, with a link to the optional Remote Desktop door
([rdp.md](rdp.md)), behind its own switch. A Remote Desktop session takes over the PC's
screen; use one or the other.

**Off by default.** With `HIVE_GATEWAY_DESKTOP` unset the tab says it is switched off,
`POST /act/desktop` answers 404 and both websockets refuse. Turning it on adds no new
door: the page sits behind the desk's own sign-in and tailnet serving.

## Opening it

Six tiles, each with its own two-tap confirm (D7: separate from the Terminal's):

| Tile | Opens |
|---|---|
| **Unlock the PC** | The lock screen, to sign in. |
| **Admin PowerShell** | A Windows prompt with administrator rights. |
| **WSL terminal** | A prompt inside the Linux side of the PC. |
| **Firstmate's window** | The window firstmate is working in. |
| **An app** | One app from the PC's own list: picked first when the page already has the list, else once you are live. |
| **Whole screen** | The PC's whole screen. |

The first tap reads the agent's state and arms the tile (**Tap again to open**). The
second tap, within 20 s, counts the open, wakes the agent and hands the page a pass
for one connection. Then the page checks the PC's identity key, asks for your passkey
(the PC checks it, not the desk), and the screen appears. **Turn the desktop off** sends
the passkey-guarded hard-off: only the PC can turn it on again.

A device is set up once (**Set up this device**, shown while the PC is enrolling): the
PC shows a fingerprint, the page shows its own, and you type the code shown in the
console at the PC only if they match.

## While it is open

| Control | What it does |
|---|---|
| Bar: **Extend** | One passkey touch extends the session (D6). |
| Bar: **Focus view** / **Whole view** | Switches between the opened window and the whole screen; the label says what a tap changes to. |
| Bar: **Full screen** | The browser's full screen. |
| Bar: **Close and lock** | Ends the session; the PC locks. |
| Tile strip | Opens another tile in the same session, two taps each. |
| **Keyboard** | Brings up the device's on-screen keyboard; what you type goes as text. |
| **Paste** | A box with the clipboard's text, to check before **Type it on the PC**. It is typed as characters where the PC's cursor is. |
| Key row: **Ctrl Alt Shift Win** | Sticky: tap one, then a key, for the chord. |
| Key row: **Esc Tab ← ↑ ↓ → ⌫ Del Enter** | Sends that key. |
| **Ctrl+Alt+Del** | The secure attention sequence, when the PC allows it. |
| **Touch mode** | When pressed, touches go to Windows as touch; otherwise they drive the mouse. |
| **Zoom** / **Fit** | Zoom into the picture here (nothing is sent); Fit shows the whole picture. |
| Link meter | Direct or relayed, loss, rate, frames per second, picture rung; updates every 2 s. |
| **Link test** | Measures the link for 30 s and reports it to the PC. |

With a mouse: buttons, wheel and movement go as they are (the wheel at 120 per notch).
With touch, outside touch mode: tap clicks, a long press right-clicks, two-finger tap
right-clicks, one finger drags, two fingers scroll, a pinch zooms the picture here.

Keys go as scancodes, so the PC's own keyboard layout applies. Keys held when the page
loses focus or is hidden are released at once.

## Limits

- **12 hours** at most per pass; a pass not used within **3 minutes** expires. One pass
  serves one connection; it is revoked when the agent leaves armed, enrolling or live.
- **6 opens per 15 minutes**, counted across desk restarts (`desktop-opens`).
- Session length, idle end and the lock at the end are the agent's (protocol.md 4.3).
- If the connection drops, the page tries to come back for **45 seconds** from the drop,
  then returns to the tiles. A short blip that mends itself needs no touch.

## When something goes wrong

| The page says | Cause | What to do |
|---|---|---|
| The PC’s desktop agent is not installed / is not running. | `sc.exe query HiveDesktop` says so; the Machine page's Desktop agent line shows the same. | Install or start the agent at the PC: [desktop/install.md](desktop/install.md). |
| The desktop is turned off at the PC. Only the PC can turn it on again … | Someone used the hard-off. | `hive-desktop.exe on` in an administrator console at the PC. |
| The desk cannot read the PC agent’s identity key … | `public/identity.pub` is missing or malformed. | Check the agent's data folder (`HIVE_GATEWAY_DESKTOP_ROOT`). |
| The desk could not read the PC’s desktop agent … | `status.json` or `sc.exe` did not answer. | A tile checks again when tapped. |
| Too many attempts. Try again in N min. | The open limit above. | Wait. |
| The desk could not record the attempt, so nothing was opened. | `desktop-opens` could not be written. | Check `HIVE_GATEWAY_DATA_DIR`. |
| The PC’s desktop agent did not answer in time. Nothing was opened. | The agent did not link to the desk within 8 s of the arm. | Check the agent at the PC. |
| The PC’s answer did not come from a tailnet address, so nothing was opened. | The agent offered anything but one UDP host candidate in `100.64.0.0/10`. | Check Tailscale on the PC. |
| This is not your PC’s agent. No passkey was asked for. … | The challenge was not signed by the identity key the desk holds. | Stop. Check the PC before trying again. |
| This confirmation is in use in another tab. | One pass, one connection. | Tap the tile again in this tab. |

## How the desk does it

- **Status.** The desk reads the agent's `public/status.json` (strict, at most 1024
  bytes) and `sc.exe query HiveDesktop`, cached 10 s, re-read every 5 s while the agent
  is armed, enrolling or live. A push alert goes out when a session goes live and when
  it leaves live, once each.
- **Arming.** After the second tap's answer, the desk sends `sc.exe control HiveDesktop
  200`. It never waits on the PC inside a `POST /act/*`: every one answers within 1 s.
- **Two websockets.** `/machine/desktop/ws` is the page's (owner only, one per pass);
  `/machine/desktop/agent` is the agent's link, accepted only from the loopback peer with
  no `Origin` and no login header, proven with an HMAC over a fresh challenge with the
  pairing key (protocol.md 5.3). The desk relays the offer and the answer, nothing else.
- **The page.** Its own pinned scripts (by hash), `connect-src` back to this desk only,
  never in a frame (`frame-ancestors 'none'`, `X-Frame-Options: DENY`). No third-party
  script is vendored. Sign-off, sealing and every message follow protocol.md 6 to 8;
  the byte-exact parts are checked against `docs/desktop/vectors/v1.json`.
- **Audit.** `desktop-audit.log` (mode 0600) in `HIVE_GATEWAY_DATA_DIR`, and one journal
  line per event, `gateway-audit action=desktop`.

## Settings

| Variable | Default and meaning |
|---|---|
| `HIVE_GATEWAY_DESKTOP` | off; `on` turns the tab on |
| `HIVE_GATEWAY_DESKTOP_ROOT` | `/mnt/c/ProgramData/HiveDesktop`: the agent's data folder (`public/status.json`, `public/identity.pub`, and `pairing/pairing.key`, the link's pairing key as 64 hex digits, protocol.md 10.3) |
| `HIVE_GATEWAY_DESKTOP_SC` | `sc.exe` on `PATH`, else `/mnt/c/Windows/System32/sc.exe`: reads the service and sends the arm code; `off` never arms |
| `HIVE_GATEWAY_DESKTOP_AUTH` | unset; `dev-none` signs off without a passkey (protocol.md 13) for a throwaway desk. The page then shows a red DEV banner; it still refuses an answer from outside `100.64.0.0/10`. A desk on the live port refuses to start with it. |
| `HIVE_GATEWAY_PORT` | `8480`; the agent's link must name it in its `Host` |
