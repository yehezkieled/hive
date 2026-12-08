# Remote Desktop as the backup, and an optional door the desk opens

## Status

Accepted, 2026-12-08. Sits beside [ADR 0037](0037-native-remote-desktop-windows-side-trust-anchor.md)
(Hive's own remote desktop, the Desktop tab) as its fallback.

## Context

The owner wants to drive the PC from the iPad while away, with nobody at home.
Hive's own remote desktop (ADR 0037) is still being built. Windows 11 Pro has
Remote Desktop built in, and Microsoft's Windows App on the iPad is a good
client for it. Out of the box, switching Remote Desktop on also switches on
Windows' own firewall rules, which open port 3389 to every network the PC is on,
home Wi-Fi included.

Two ways to limit it to the owner's devices were weighed: a firewall rule that
lets only tailnet addresses (100.64.0.0/10) in, always on; or no rule at all and
a short-lived `tailscale serve` forward ("door") that the desk opens after the
step-up. The rule works when WSL or the desk is down and at the Windows sign-in
screen after a restart; the door needs a running desk, but leaves nothing open
between uses.

## Decision

- **The backup is the rule.** The owner sets it up at the PC
  ([anywhere-sitting.md](../anywhere-sitting.md#remote-desktop-from-the-ipad-the-trip-backup)):
  Remote Desktop on with Network Level Authentication, Windows' own rules off,
  one tailnet-only rule for TCP and UDP. No Hive code is involved and Hive
  changes nothing on Windows.
- **The desk reads it.** The Machine page's Remote Desktop line and the Desktop
  tab's card show the switch and who the firewall lets in, unelevated, and warn
  when Windows' own rules are on or a rule on port 3389 lets more than the
  tailnet in.
- **The door is an optional extra, off by default** (`HIVE_GATEWAY_RDP`,
  independent of the Desktop tab's own switch; [rdp.md](../rdp.md)). When on:
  two taps, one request id, three fixed `tailscale serve` commands and no page
  text on a command line, 30 minutes at most, shut on Close, on every desk start
  and stop and by a systemd timer that works when the desk has died, 6 opens in
  15 minutes across restarts, one door at a time, and a fixed-word audit log.

## Consequences

- With the rule in place, every device on the tailnet can reach Remote
  Desktop's sign-in at all times. The Windows password (not the PIN) is the gate,
  with Windows' lock-out after 10 wrong tries. A device the PC is shared with in
  Tailscale may reach it too unless an access rule limits the share.
- Neither path reaches the internet: the rule lists tailnet addresses only and
  the door is a serve map, never Funnel.
- A stolen, unlocked iPad or a compromised tailnet device can reach the sign-in
  (and, with the door on, open the door), but not the desktop without the
  password. Removing the device in Tailscale's admin console cuts it off.
- With the door switched off, the default, the desk cannot run any
  `tailscale serve` command for it; tested.
- Not verified until the owner's sitting: the Windows App over the rule from a
  phone hotspot, the door's forward to `localhost:3389` beside the existing serve
  maps, and how the registry writes the rule's addresses (the desk accepts three
  spellings of 100.64.0.0/10 and warns on anything else).
