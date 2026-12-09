# Machine page

`/machine` on the desk shows, in one screen, the chain that has to hold for the
iPad to reach firstmate, and the dated risks coming up. It is read-only: it has
no buttons and adds no endpoint that writes. The fixes the desk can do itself
(restart a service, re-run fleet-up, restart WSL, Tailscale or the PC) are
buttons on the Run page ([run-queue.md](run-queue.md)). The firstmate chip in the
header is the same one every desk page carries. Its first line links to the
[Sign-ins page](signins.md), where a sign-in is renewed.

Each row has a state chip with a word (OK, Warning, Down or Unknown), a short
headline and one line of detail. When the page last checked is in its first line;
a row whose reading is older says when it was checked. A row is **Unknown**
when its check did not answer, timed out, is switched off or returned something
not understood. Unknown never means fine. A date inside 3 days is marked in
red.

Every date and time is local: the zone of the device you are reading on, or
`HIVE_GATEWAY_TZ` (Australia/Sydney by default) when the page script is off. A
key that expires at 13:49 UTC on 16 Dec reads 17 Dec in Sydney.

When Tailscale on the PC is down the desk cannot be reached at all. Use the
Telegram bot's `/health` then ([telegram.md](telegram.md)).

## The chain

| Row | What it shows | When it is not OK |
|---|---|---|
| PC power | How long Windows has been up, and when it started. | Unknown only: the Windows read failed. See "Unknown rows" below. |
| Windows session | Signed in, Locked (signed in with the screen locked; both are OK), Remote session (signed in and used over Remote Desktop; the PC's own screen shows the lock screen meanwhile; OK) or Nobody signed in. | **Nobody signed in:** sign in at the PC. Tailscale, WSL and the desk start with that sign-in. |
| Tailscale | Whether the PC's Tailscale is connected, and when its key expires. | **Key expired:** use the admin page's temporary extension to reach the PC, then turn off key expiry; see [Sign-ins](signins.md#tailscale). **Logged out:** sign in at the PC. **Turned off:** turn it on at the PC. **Waiting for approval:** approve the PC in Tailscale's admin page. **Running, offline:** check the PC's internet. **Starting:** wait a minute. A key inside 14 days is a Warning: turn key expiry off for the PC in Tailscale's admin page ([signins.md](signins.md#tailscale)). |
| WSL | How long the Linux side has been up. | Unknown only. A WSL that is down cannot serve this page. |
| Desk | How long this desk has been up, and whether it runs as its service. | **Not installed as a service / its service is failed:** the desk was started by hand and will not come back after a restart. Reinstall the service ([fleet-up.md](fleet-up.md#windows-wsl-install)). |
| Fleet-up timer | Whether the timer that restarts firstmate and the desk is on, and its last run. | **Not installed / Off:** install or enable it ([fleet-up.md](fleet-up.md)). **Last run failed:** read `journalctl --user -u hive-fleet-up.service -n 30` on the PC. **Overdue / No run yet:** it should run every 5 minutes; check the timer on the PC. |
| Firstmate | Whether firstmate's session is alive, its last activity, and whether automatic recovery (the watchdog) is on. | **Down:** tap the firstmate chip, then Wake firstmate. **Watcher silent:** tap the chip, then Restart session. **Watchdog halted or its config unusable:** see [fleet-up.md](fleet-up.md#automatic-recovery-watchdog-ladder). |
| Claude sign-in | Days left on the PC's Claude sign-in, and the date it ends. | **Warning (inside 14 days) or Expired:** tap Renew on the [Sign-ins page](signins.md), open the link and paste the code back. If that fails, run `claude auth login` in a terminal at the PC. Once it expires every agent stops, firstmate included. |
| Internet | One outbound connection from the PC (it sends nothing). | **Not reachable:** check the router or the provider. Agents cannot reach Claude until it is back. |

Below the chain, one **Gone-dark alarm** line (not a link in the chain, not counted in
the summary). It shows only whether the outbound ping is on and how its last tick went,
never the address: **Off** (nothing alerts your phone when the PC goes dark), **On**,
**Ping skipped** or **Last ping failed** with the reason, **On, no ping yet**, or **On,
not running** (no tick for two intervals: check `hive-gonedark.service`). See
[gone-dark.md](gone-dark.md).

Above it, one **Remote Desktop** line (also outside the chain): Windows' own Remote Desktop
switch and who its firewall lets in. **Off**; **On for the trip, tailnet only** (the trip
backup, an exposure the owner approved for the trip only, with its undo:
[anywhere-sitting.md](anywhere-sitting.md#remote-desktop-from-the-ipad-the-trip-backup);
Tailscale's own `Tailscale-In` rules count here too, as they let only the tailnet reach the
PC's tailnet address); **On, firewall shut** (no rule the desk reads lets a network in, so
only the Desktop tab's optional door reaches it, [rdp.md](rdp.md)); **On, door open** (with
the time it shuts). A Warning when Windows' own Remote Desktop firewall rules are on or any
rule lets more than the tailnet reach port 3389 (**firewall open**: switch them off, the
backup's step 4), or when the rules cannot be read. A rule counts when it is on, inbound and
allowing, has no port or a port list or range holding 3389, and is not tied to another
program, app package or service; the local and the policy store are both read. Read
unelevated from the registry; nothing on Windows is changed.

Below that, one **Desktop agent** line (also not a link in the chain), read with an
unraised `sc.exe query HiveDesktop` and the agent's `public/status.json`. It shows when
the Desktop tab is switched on or the agent is installed: **Ready** (closed until a tile
opens it), **Opening**, **Setting up a device**, **In use** (with when the session ends),
**Closing**, **Turned off** (only `hive-desktop.exe on`, raised at the PC, turns it on),
**Fault** with the reason in plain words, **Stopped** (its service is not running) or
**Not installed**, plus the agent's version. Installing, updating and checking it:
[desktop/install.md](desktop/install.md).

## Upcoming risks

Sorted nearest first.

| Risk | What it means | What to do |
|---|---|---|
| Windows restart | **Now:** Windows has a restart pending and will take it outside active hours. **Within days:** this month's updates are out (second Tuesday) and not installed yet. Otherwise the date of the next monthly updates. | Expect the PC to restart. Afterwards someone has to sign in at the PC, unless automatic sign-in is set up. |
| Tailscale key, this PC | The date the PC's key expires. After it the desk is unreachable. | Turn key expiry off for the PC in Tailscale's admin page; the Sign-ins page links to it ([signins.md](signins.md#tailscale)). |
| Tailscale key, *device* | The same for your other devices on the tailnet, such as the iPad. | Open Tailscale on that device and sign in again before the date. |
| Claude sign-in | The date the PC's Claude sign-in ends. | Renew it on the Sign-ins page before the date. |

## Unknown rows

| Detail | Cause |
|---|---|
| PowerShell was not found | The desk is not on Windows (WSL), or `HIVE_GATEWAY_POWERSHELL` points nowhere. PC power, Windows session and Windows restart stay Unknown on any other host. |
| Tailscale's command was not found | Set `HIVE_TAILSCALE_BIN`. |
| The systemctl command was not found | No systemd on this host: Desk shows "Service state unknown" and Fleet-up timer is Unknown. |
| Its record was not found | The Claude credentials file is missing (`HIVE_GATEWAY_CLAUDE_CREDENTIALS`), or `/proc/uptime` is on a non-Linux host. |
| The check did not answer in time | The command took longer than 2.5 s and was stopped. It is tried again on the next round. |
| This check is switched off | Its setting is `off`. |
| Checking | The last readings are over 2 minutes old; a new round is running. |

## How it reads

Every check is an unelevated, read-only command or file read with a time-out
under 3 seconds: `powershell.exe` (boot time, which sessions hold a desktop or
a lock screen, the two restart-pending registry keys, the newest installed
update), `tailscale status --json`, `systemctl --user show`, `/proc/uptime`,
the expiry date in Claude Code's credentials file, and one TCP connect. They
run off the request: the page answers from the last readings and starts a new
round behind it when they are over 15 seconds old (boot time and installed
updates at most every 10 minutes). Apart from one round when the desk starts,
nothing runs while nobody has the page open. An open page refreshes itself
when a round finishes and asks again every 30 seconds.

From the credentials file only the sign-in's expiry date is read. From
Tailscale only the state, the key dates and device names of your own account
are kept. Anything token-like, an e-mail address or a link is replaced by
`[redacted]` before it is shown.

Settings are in [DEPLOYMENT.md](DEPLOYMENT.md#gateway-desk-adr-0030).
