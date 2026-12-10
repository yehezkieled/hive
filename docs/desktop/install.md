# Installing the Desktop agent: the captain's steps

What to do at each sitting, in order, and what you should see after each step. Nothing
here is installed, switched on or run on the PC without your go at that sitting. A worker
does the steps marked **Worker**; you do the ones marked **You**.

The script for every step is `HiveDesktop.ps1`
([reference](../../deploy/windows/README.md#the-desktop-agent-hivedesktopps1)). It has five
actions: `install`, `update`, `verify`, `off` and `uninstall`.

**A raised PowerShell** below means: Start, type `PowerShell`, right-click **Windows
PowerShell**, **Run as administrator**, then **Yes**. Everything raised is done at the PC
itself, signed in as yourself.

Status: written before the first install, 2026-12-08. The net helper, the passkey
check and the picture are in the agent; none of them has run on the PC yet, so the
first sitting is also their first test there.

---

## Sitting 1: install (about 10 minutes)

### 1. The worker makes the bundle

**Worker**, on this host, after your go to put files in your Downloads folder:

```sh
deploy/windows/make-desktop-bundle.sh "/mnt/c/Users/<you>/Downloads/HiveDesktop" "$HIVE_GATEWAY_ORIGIN"
```

It builds the agent for Windows and puts five files in that folder: `hive-desktop.exe`
(the service), `hive-desktop-net.exe` (its net helper, the only part that talks to the
network, run with almost no rights), `HiveDesktop.ps1`, `desktop-settings.json` and
`SHA256SUMS`. It prints the checksums; the worker sends you the line for
`hive-desktop.exe`. Without both programs it makes no bundle. A `desktop-settings.json`
already in the folder is kept, with only `origin` and `rp_id` set again, so an app list
you edited there stays yours; the shipped settings are written only when the folder has
none.

**You should see** the folder `Downloads\HiveDesktop` with those five files.

### 2. Read the settings

**You**: open `Downloads\HiveDesktop\desktop-settings.json` in Notepad. It is what the
agent will be allowed to start. Check:

- `origin` is your desk's address, the one the iPad opens (`https://…ts.net:8446`).
- `admin_shell` is Windows PowerShell, `elevate: true` (Windows asks you before it runs).
- `wsl` is `wsl.exe`.
- `apps` is the short app list: File Explorer, Notepad, Task Manager. Change or remove
  entries if you want; at most 16. Every program is a full path.

**You should see** nothing you did not expect. Close Notepad.

### 3. Install

**You**, in a raised PowerShell:

```powershell
cd $HOME\Downloads\HiveDesktop
powershell -NoProfile -ExecutionPolicy Bypass -File .\HiveDesktop.ps1 install
```

**You should see**, one line each, `[changed]` the first time and `[unchanged]` on a
second run:

- `[info] captain's account: S-1-5-21-…` (your account)
- `[ok] program: hive-desktop 0.1.0, sha256 …`: compare the start of that number with the
  line the worker sent you. If they differ, stop and tell firstmate.
- `[ok] net helper: hive-desktop-net.exe, sha256 …`
- `program folder`, `data folders`, `keys`, `[ok] data folder owners`, `settings`,
  `event log source`, `service`, `firewall` (`no rule but the service's own while armed`)
- `[ok] start the service: running, state idle, version 0.1.0`
- then the check of step 4, ending in `door: SHUT` and `problems: 0`.

If it says the account at the screen is not the one running it, you opened PowerShell
as a different administrator: close it and open it again signed in as yourself.

If it stops with `the data folder is not safe to use`, another program made a file or
folder in the agent's data folder while it was being set up, or a folder could not be given its
access rules. Nothing more was installed and the service was not started. Tell
firstmate; the way back is `uninstall`, then `install`. It also refuses to start when
`hive-desktop-net.exe` is not beside the script.

What it changed on the PC:

| What | Where |
|---|---|
| The two programs and this script | `C:\Program Files\Hive\Desktop\` (administrators write, everyone reads) |
| Settings, enrolled devices, keys, status, audit log | `C:\ProgramData\HiveDesktop\` (rules of [protocol.md 10.3](protocol.md#103-files)) |
| The service `HiveDesktop` | LocalSystem, starts with Windows, restarts after a crash. You may query, start, stop and arm it; nothing else. |
| An Event Log source, `HiveDesktop` | Windows Logs, Application |

It makes no firewall rule, so at rest nothing can reach the agent. While a session is
being opened or is live, the service itself adds one rule, "Hive Desktop net helper
(armed)", letting only your enrolled devices' Tailscale addresses reach the net helper's
UDP port 48446, and removes it when the session ends ([protocol.md](protocol.md),
Tailscale and the packet filters). `install` removes any other rule
for the agent's programs, such as one Windows made after asking "allow this app?".

It downloads nothing and changes nothing else. Running it again is safe: it keeps the
keys and the enrolled devices, and puts back anything that drifted.

### 4. Check the door

**You**, in the same window (or later, unraised, from any PowerShell):

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File "C:\Program Files\Hive\Desktop\HiveDesktop.ps1" verify
```

**You should see**:

- `service`: Running, start Auto, as LocalSystem
- `service permissions`: SYSTEM, administrators, and the captain: query, start, stop, arm
- `agent`: state idle
- `firewall profile`: Domain, Private and Public all enabled, inbound blocked by default
- `program`: both programs, with their checksums
- `firewall rule`: none (the service adds its own only while armed)
- `packet filters`: none set (they exist only while the agent is armed or live)
- `UDP 48446`: nothing bound
- `processes`: 1 hive-desktop.exe, 0 hive-desktop-net.exe
- the folders' access rules: `ok` each (raised), or a list of `refused` and `allowed`
  reads and writes, all `ok` (unraised)
- **`door: SHUT`** and **`problems: 0`**

While a session is live the same check shows the armed rule with your devices'
addresses, the net helper bound on the PC's Tailscale address, and `door: TAILNET-ONLY`. `door: OPEN` or any
`[problem]` line: tell firstmate before going on.

On the desk, **Machine**, **Health** shows a line **Desktop agent · Ready** with the
version.

---

## Sitting 2: switch on the desk and enrol the iPad (about 10 minutes)

### 5. Switch on the Desktop tab

**Worker**, with your go (this restarts the live desk; the page reloads by itself):

```sh
mkdir -p ~/.config/systemd/user/hive-gateway.service.d
printf '[Service]\nEnvironment=HIVE_GATEWAY_DESKTOP=on\n' \
  > ~/.config/systemd/user/hive-gateway.service.d/desktop.conf
systemctl --user daemon-reload && systemctl --user restart hive-gateway.service
```

**You should see** on the iPad: **Machine**, **Desktop** shows the six tiles and no
"switched off" note.

### 6. Enrol the iPad

You need the PC and the iPad side by side.

1. **You**, in a raised PowerShell at the PC:
   `& "C:\Program Files\Hive\Desktop\hive-desktop.exe" enrol`.
   **You should see** that it is waiting for a device. The Health line says **Setting up
   a device**.
2. On the iPad: **Machine**, **Desktop**, **Set up this device**. Face ID (twice, the
   first time: once to make the passkey, once to use it).
3. **You should see** in PowerShell the iPad's Tailscale name, its owner and a
   fingerprint (five groups of four letters and digits), and the same fingerprint on the
   iPad. Below them PowerShell shows a short code. If the fingerprints match, type that
   code and press Enter within 2 minutes. If they do not, type anything else (or just wait)
   and tell firstmate: nothing is enrolled.
4. `& "C:\Program Files\Hive\Desktop\hive-desktop.exe" devices`.
   **You should see** `1. <your iPad's name>  enrolled <today>  passkey <code>`.

The passkey belongs to your desk's address, so through iCloud Keychain the iPhone may
use it too `[UNSURE]`: it still has to be enrolled the same way to connect.

---

## Sitting 3: test it (about 20 minutes)

### 7. At home first

1. Lock the PC (Windows key + L).
2. On the iPad: **Desktop**, **Unlock the PC**, tap again, Face ID.
   **You should see** the PC's real lock screen on the iPad within a few seconds.
3. Type your PIN on the iPad. **You should see** your desktop.
4. **Admin PowerShell** tile. **You should see** Windows' own "Do you want to allow…"
   prompt; tap **Yes**. In the window, `whoami /groups | findstr Mandatory` shows
   **High Mandatory Level**.
5. **WSL terminal** tile. `whoami` prints your Linux user.
6. **An app…**, then **File Explorer**: it opens.
7. Tap **Close**. **You should see** the PC at its lock screen (on its own monitor, or
   Health says **Ready** again).

### 8. From outside the home network

Same as 7, with the iPad on a phone's hotspot: Wi-Fi off on the iPad, the phone's
hotspot on, Tailscale connected on the iPad.

**You should see** the same as at home, a little slower. The meter on the page shows
**direct** or **relayed** and the round trip; read them to firstmate. Then **Close**, and
check the PC is locked.

---

## When a new build comes: update (about 3 minutes)

**Worker** makes a new bundle in the same folder (step 1); the `desktop-settings.json`
there, with any app list you edited, is kept. **You**, raised:

```powershell
cd $HOME\Downloads\HiveDesktop
powershell -NoProfile -ExecutionPolicy Bypass -File .\HiveDesktop.ps1 update
```

**You should see** `installed: hive-desktop <old>`, `new program: hive-desktop <new>,
sha256 …`, `stop the service`, `replace the programs`, `start the service: running, state
idle`, then the door check ending in `door: SHUT`. A live session ends and the PC locks
when the service stops. Settings, keys and the enrolled iPad are kept. A changed
`desktop-settings.json` needs `install` instead of `update`; it restarts the running
service so the agent reads it (`start the service: restarted for the new settings`).
After a break-glass `off`, `update` still replaces the programs but leaves the service
Disabled and stopped (`[skipped] start the service`): only `install` enables it again.
`update` refuses a bundle without `hive-desktop-net.exe`.

---

## Undo

From the gentlest to the most complete. Each says what you should see.

| Do | Where | You should see |
|---|---|---|
| **Close** on the iPad | iPad | The session ends; the PC locks. |
| **Turn off** on the Desktop tab, tap again, Face ID | iPad, from anywhere | Health: **Turned off**. Tiles refuse. Only the PC can turn it on again. |
| `& "C:\Program Files\Hive\Desktop\hive-desktop.exe" off` | Raised PowerShell at the PC | "The agent is off: any session has ended and the PC is locked." |
| `& "C:\Program Files\Hive\Desktop\hive-desktop.exe" on` | Raised PowerShell at the PC | "The agent is on and idle." (undoes the two above) |
| `… HiveDesktop.ps1 off` (break-glass) | Raised PowerShell | The agent's own `off`, then the service stopped and **Disabled**, and the armed firewall rule removed if one was left; ends in `door: SHUT`. Undo it with `install`, then `hive-desktop.exe on`. |
| `… HiveDesktop.ps1 uninstall` | Raised PowerShell, in a folder other than `C:\Program Files\Hive\Desktop` (Windows cannot delete the folder the console is in) | Each step `[changed]`, then "Removed: nothing of the Hive Desktop is left on this PC." Health: **Not installed**. Your iPad's passkey stays on the iPad; delete it in Settings, Passwords if you like. |

To switch the desk's Desktop tab off again, the worker removes `desktop.conf` (step 5)
and restarts the desk.

Where `…` is `powershell -NoProfile -ExecutionPolicy Bypass -File "C:\Program Files\Hive\Desktop\HiveDesktop.ps1"`.

---

## Not yet checked on the PC

Written and tested on Linux; CI rehearses the install on a throwaway Windows runner
([the install rehearsal](../../deploy/windows/README.md#the-install-rehearsal)), which is
not the PC. The first install settles each of these.

| `[UNSURE]` | The check that settles it |
|---|---|
| Windows PowerShell 5.1 runs every step (`New-Service`, `Set-Acl` with an owner, `ECDsa.Create` for the identity key) | Step 3 ends with `problems: 0` |
| `sc.exe control HiveDesktop 200`, unraised from WSL, is let through by the rights `install` gives your account (query, start, stop, user-defined control, and pause, in case `sc.exe` asks for it) | Checkpoint 2.6 a: the desk's two taps arm the agent |
| The desk reads `public\status.json`, `public\identity.pub` and `pairing\pairing.key` through `/mnt/c` with these access rules | Health shows **Ready**; the Desktop tab opens without "could not read" |
| An unraised `verify` can read the firewall rules and the service's permissions | Step 4 run from an unraised PowerShell shows them instead of `skipped` |
| `netsh wfp show filters` lists the agent's packet filters by a name with "Hive" in it | `verify`, raised, during a live session, shows them |
| The service can start the net helper as a cut-down LOCAL SERVICE ([protocol.md](protocol.md), the net helper rights), which needs nothing more from the installer; if not, the fallback is a second service, and `install` gains it | Checkpoint 2: Health shows **Opening** after the first tap, not **Fault** |
| Windows lists the service's armed rule under its name "Hive Desktop net helper (armed)" (`verify` and `uninstall` look for it by that name and by its group "Hive Desktop") | `verify`, raised, during a live session, shows it |
| Both programs find `VCRUNTIME140.dll` (the PC has it in System32) | Step 3's `start the service` says `running` |
