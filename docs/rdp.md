# Remote Desktop door

An optional extra under the Machine page's **Desktop** tab
(`/machine/desktop/rdp`): two taps open a tailnet-only door to the PC's own
Windows Remote Desktop for 30 minutes, for Microsoft's Windows App on the iPad.
The desk never sees the picture, the keys or the Windows password.

**The trip backup does not need it.** The backup is Windows' Remote Desktop with
one firewall rule that lets only tailnet addresses in, set up at the PC
([anywhere-sitting.md](anywhere-sitting.md#remote-desktop-from-the-ipad-the-trip-backup)):
an exposure the owner approved for the trip only (8 December 2026), superseding the
earlier "shut by default, opened from the desk", and undone after the return. It
works when the desk is down and at the Windows sign-in screen. Nothing here changes
those steps.

On this PC the door also adds no reach while Remote Desktop is on: Tailscale's own
firewall rules (`Tailscale-In`, for the Private profile the Tailscale network is in)
already let the tailnet reach any port on the PC's tailnet address, port 3389
included. The door only keeps Remote Desktop unreachable where those rules do not
apply; the page's firewall check says which case holds.

The Desktop tab always shows a **Backup: Windows Remote Desktop** card whose
chip is Windows' own Remote Desktop, in the Machine page's Remote Desktop row's
words (Unknown until it has been read), and a link to this page with the door's
state beside it as the extra door ("Extra door: off", "shut", "open until" a
time, or "unknown"), whether or not the tab's own
remote desktop (`HIVE_GATEWAY_DESKTOP`, [desktop.md](desktop.md)) is on. The two
switches are independent.

## Off by default

With `HIVE_GATEWAY_RDP` unset the page says the door is switched off and why,
`POST /act/rdp` answers 404, and the desk builds no door service, so it cannot
run any `tailscale serve` command for it. With Remote Desktop also off on the PC
(as it is until the sitting), an open door would lead nowhere.

To switch it on (only after the sitting's part A is done):

```bash
cp ~/apps/hive/deploy/systemd/hive-rdp-shut.{service,timer} ~/.config/systemd/user/
systemctl --user daemon-reload
systemctl --user enable --now hive-rdp-shut.timer
systemctl --user edit hive-gateway.service   # add: Environment=HIVE_GATEWAY_RDP=on
systemctl --user restart hive-gateway.service
```

To switch it off again: remove the line, restart the desk, then
`systemctl --user disable --now hive-rdp-shut.timer`.

## The page

| Shown | Meaning |
|---|---|
| Chip **Off** | The door is switched off on this desk. |
| Chip **Shut** | Tailscale serves nothing on port 3390. |
| Chip **Open until HH:MM** | The desk opened the door; it shuts then. |
| Chip **Connected** | Someone is using the PC over Remote Desktop (`quser` lists an `rdp-tcp#` session). |
| Chip **Unknown** | Tailscale did not answer. Close runs the shut command again. |
| **Open desktop** | First tap arms (**Tap again to open**); the second, within the step-up window, opens. |
| **Open in Windows App** | `rdp://full%20address=s:<pc>.<tailnet>.ts.net:3390&username=s:<user>`. If it does nothing after 2.5 s, the page says **Open the Windows App**. |
| **Close** | Shuts the door now (one tap: the safe direction). |
| Checks | Remote Desktop on or off; its firewall (Windows' own rules on, or a rule letting more than the tailnet reach port 3389, is a warning; the trip backup's rule and Tailscale's own read **Tailnet only, for the trip**); a remote session; the door (**Shutting** while the desk shuts a door past its 30 minutes); the shut timer. |
| Last 20 door events | Who, what (opened, closed, expired, refused), why, when. |

In the Windows App, the door is its own PC entry, `<pc>.<tailnet>.ts.net:3390`,
beside the trip backup's entry with no port. Sign in with the Windows password,
not the PIN. Always disconnect; Start > Sign out ends WSL and the desk.

The Machine page's **Remote Desktop** row (below the chain) shows the same
switch and firewall reading, and the Windows session row reads **Remote
session** while the PC is used over Remote Desktop.

## Limits

- **30 minutes** at most per open. The desk shuts the door then, on Close, on
  every desk start and on a clean desk stop. The shut timer
  (`hive-rdp-shut.timer`, every minute) shuts a due door too, so it closes even
  when the desk has died. An open is refused unless the timer is running.
- **6 opens per 15 minutes**, counted across desk restarts (`rdp-opens`).
- **One door at a time.** A second open while one is open is refused.
- A confirm works for exactly one request id; a repeat of that request gets the
  first answer, never a second open.

## When something goes wrong

| The page says | Cause | What to do |
|---|---|---|
| The shut timer (hive-rdp-shut.timer) is not running … | The timer is not installed or enabled. | The commands under "Off by default". |
| Too many attempts to open the door. Try again in N min. | The open limit. | Wait. |
| The door is already open. Close it first. | One door at a time. | Use it, or Close. |
| Tailscale did not open the door. Nothing was opened. | `tailscale serve` failed; the desk shut it again. | Try once more; then check Tailscale at the PC. |
| Tailscale did not shut the door … | The shut command failed. | It is retried until shut; at the PC: `tailscale serve --tcp=3390 off`. |
| The door is open, but this desk did not open it | Port 3390 was served by hand. It has no time limit. | Close. |
| Tailscale's command was not found. | No `tailscale.exe`. | Check `HIVE_TAILSCALE_BIN`. |
| The desk could not record the attempt … | `rdp-opens` or `rdp-door.json` could not be written. | Check `HIVE_GATEWAY_DATA_DIR`. |

## How the desk does it

- **Three fixed commands, nothing from the page.** Open:
  `tailscale serve --bg --tcp=3390 tcp://localhost:3389`. Shut:
  `tailscale serve --tcp=3390 off`. Read: `tailscale serve status --json`. Started
  without a shell, as the desk's own user; no text a page sends reaches a command
  line.
- **Which Tailscale.** The desk's usual lookup: `HIVE_TAILSCALE_BIN`, else
  `tailscale` on `PATH`, else `/mnt/c/Program Files/Tailscale/tailscale.exe`. On
  this PC that is the Windows Tailscale through WSL's interop (there is no Linux
  Tailscale), the same one the desk's own address is served with. So
  `localhost:3389` is the Windows side's own Remote Desktop, and the door is a
  Tailscale serve map: tailnet only, never Funnel.
- **A record first.** The door's end time goes to `rdp-door.json` before the open
  command runs, so the timer and the next desk start shut whatever a crash left.
- **Audit.** `rdp-audit.log` (mode 0600) in `HIVE_GATEWAY_DATA_DIR`: one line per
  event, `<time> who=<login> event=<open|close|expired|refused> why=<word>`, from a
  fixed list of words; and one journal line, `gateway-audit action=rdp`.
- **Nothing on Windows is changed by Hive.** Remote Desktop, its firewall and the
  accounts are the owner's to set; the desk only reads them (unelevated:
  `fDenyTSConnections`, the firewall rules in the registry, `quser`).
- The page uses the desk's normal page policy and script; nothing is framed.

## Exposure

| | Door shut | Door open |
|---|---|---|
| Tailnet port 3390 | Not served | Forwards to Remote Desktop on the PC, for at most 30 minutes |
| Remote Desktop's own port 3389 | Whatever the PC's firewall allows: for the trip, the tailnet (the trip backup's rule, and Tailscale's own rules) | Same |
| Who gets in | Nobody through the door; for the trip, any tailnet device with the Windows password, directly | A tailnet device that also has the Windows password |

A stolen, unlocked iPad, or another tailnet device taken over, can open the door
as the owner (as it can use the rest of the desk), but still needs the Windows
password to sign in; remove the device in Tailscale's admin console. The door
cannot be put on the internet: it is a serve map, not Funnel.

Not verified without the real PC and iPad: that Remote Desktop accepts a
connection Tailscale forwards from the PC itself; that `serve --tcp` sits beside
the desk's existing serve maps and that shutting it ends a live session; that
the Windows App takes `name:3390` and opens from the `rdp://` link in the desk's
home-screen app.

## Settings

| Variable | Default and meaning |
|---|---|
| `HIVE_GATEWAY_RDP` | off; `on` turns the door on |
| `HIVE_GATEWAY_RDP_USER` | `hezki`: the Windows user name the launch link carries; empty leaves it out |
| `HIVE_TAILSCALE_BIN` | the desk's Tailscale lookup above |
