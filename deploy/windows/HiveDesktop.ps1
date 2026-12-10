<#
.SYNOPSIS
  Install, update, check, turn off or remove the Hive Desktop agent (hive-desktop.exe and
  its net helper, hive-desktop-net.exe).

.DESCRIPTION
  One script for every sitting at the PC. Run it from PowerShell opened with
  "Run as administrator", except "verify", which also runs unraised.

    install    Everything the agent needs: the program folder, the data folders
               and their access rules, the identity and pairing keys, the
               settings (from desktop-settings.json), the Event Log source and
               the HiveDesktop service and its permissions. It makes no firewall
               rule: the service adds its own, for the net helper and the
               enrolled devices only, while armed (protocol.md, Tailscale and the packet filters), and this
               step removes any other rule for the agent's programs. Then it
               starts the service (stops and starts it when the settings or keys
               changed, since the agent reads them only when it starts) and checks
               the door. Safe to run again: every
               step checks first and changes only what differs. Keys that
               already exist are kept.
    update     Stops the service, replaces the two programs and this script,
               starts the service again. About a minute. Settings, keys and
               enrolled devices are kept. A service that is Disabled (after
               "off") is left Disabled and stopped: only "install" enables it.
    verify     Prints the service, the firewall rules, the packet filters, the
               port and the access rules, then one line: the door is shut,
               tailnet-only or OPEN. Changes nothing. Exit code 0 only when the
               door is shut or tailnet-only and nothing is wrong.
    off        Break-glass: hive-desktop.exe off (ends any session, locks the PC,
               stores "off"), then stops the service, sets it to Disabled and
               removes the service's armed firewall rule if one was left.
               "install" again, then "hive-desktop.exe on" at the PC, undoes it.
    uninstall  Stops and deletes the service, the firewall rules for the agent's
               programs, the Event Log source, the program folder and the data
               folder (keys, enrolled devices, logs). Leaves nothing behind.

  Nothing here downloads anything. The programs come from the folder this
  script is in (or -Binary, with hive-desktop-net.exe beside it), and both must
  be there; their SHA-256 is checked against SHA256SUMS when that file is beside
  them. The steps for
  each sitting are in docs/desktop/install.md;
  the contract is docs/desktop/protocol.md section 10.

.EXAMPLE
  powershell -NoProfile -ExecutionPolicy Bypass -File .\HiveDesktop.ps1 install
  powershell -NoProfile -ExecutionPolicy Bypass -File .\HiveDesktop.ps1 update
  powershell -NoProfile -ExecutionPolicy Bypass -File "C:\Program Files\Hive\Desktop\HiveDesktop.ps1" verify
#>
[CmdletBinding()]
param(
  [Parameter(Position = 0)]
  [ValidateSet('install', 'update', 'verify', 'off', 'uninstall')]
  [string]$Action = 'verify',
  # The settings to install. Default: desktop-settings.json beside this script.
  [string]$Settings = '',
  # The program to install. Default: hive-desktop.exe beside this script. The net
  # helper, hive-desktop-net.exe, is taken from the same folder.
  [string]$Binary = '',
  # The captain's Windows account (name or SID): the one account besides SYSTEM
  # and administrators that may read the audit log and the pairing key, and send
  # the service its arm code. Default: the account running this script, which must
  # also be the one signed in at the PC's screen.
  [string]$Owner = ''
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

# ---- the layout (protocol.md 10.3, 10.5) -----------------------------------------------------

function Get-HiveDesktopLayout {
  $data = 'C:\ProgramData\HiveDesktop'
  $program = 'C:\Program Files\Hive\Desktop'
  [ordered]@{
    Service      = 'HiveDesktop'
    DisplayName  = 'Hive Desktop'
    Description  = 'The Hive desk''s remote desktop agent. Closed unless the desk arms it; see docs/desktop.'
    EventSource  = 'HiveDesktop'
    ProgramDir   = $program
    Exe          = "$program\hive-desktop.exe"
    NetExe       = "$program\hive-desktop-net.exe"
    Script       = "$program\HiveDesktop.ps1"
    DataDir      = $data
    Settings     = "$data\config\settings.json"
    IdentityKey  = "$data\secret\identity.key"
    IdentityPub  = "$data\public\identity.pub"
    PairingKey   = "$data\pairing\pairing.key"
    Status       = "$data\public\status.json"
    OffMarker    = "$data\devices\off"
    AuditLog     = "$data\audit.log"
    DiagLog      = "$data\diag.log"
    # The one firewall rule there may be: the service's own, made while armed and removed
    # when it disarms or starts (protocol.md, Tailscale and the packet filters). The installer makes none.
    ArmedRule    = 'Hive Desktop net helper (armed)'
    RuleGroup    = 'Hive Desktop'
    Tailnet      = '100.64.0.0/10'
  }
}

# Well-known SIDs.
$script:SidSystem = 'S-1-5-18'
$script:SidAdmins = 'S-1-5-32-544'

# ---- pure helpers: tested on Linux by tests/Test-HiveDesktop.ps1 ------------------------------

function Test-HiveUserSid([string]$Sid) {
  # The agent's own rule (audit crate, acl::check_user_sid): S-1-5-21- then exactly four
  # numbers that fit in 32 bits, so the SID cannot change the meaning of an SDDL string.
  if ($null -eq $Sid -or $Sid.Length -gt 184 -or -not $Sid.StartsWith('S-1-5-21-', [System.StringComparison]::Ordinal)) { return $false }
  $parts = $Sid.Substring(9).Split('-')
  if ($parts.Count -ne 4) { return $false }
  foreach ($p in $parts) {
    if ($p -cnotmatch '^[0-9]{1,10}$') { return $false }
    if ([decimal]$p -gt [decimal][uint32]::MaxValue) { return $false }
  }
  return $true
}

function Get-HiveDesktopFolderSddl([string]$OwnerSid) {
  # The access rules of protocol.md 10.3, as the audit crate's acl.rs spells them (a test
  # keeps the two the same). Every one is protected: nothing is inherited from above.
  if (-not (Test-HiveUserSid $OwnerSid)) { throw "not a user account SID: $OwnerSid" }
  [ordered]@{
    # The data folder itself: SYSTEM and administrators; everyone may list it (only its
    # names, never a file below), so the desk can walk to public\ through /mnt/c.
    ''        = 'D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;;0x1200a9;;;WD)'
    'config'  = 'D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)'
    'devices' = 'D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)'
    'secret'  = 'D:P(A;OICI;FA;;;SY)(A;OICI;FR;;;BA)'
    'pairing' = "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FR;;;$OwnerSid)"
    'public'  = 'D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FR;;;WD)'
  }
}

function Get-HiveProgramSddl {
  # The program folder: written by SYSTEM and administrators, read and run by everyone,
  # and by name by LOCAL SERVICE, the net helper's account (protocol.md 10.3; protocol.md, the net helper rights).
  'D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;WD)(A;OICI;0x1200a9;;;LS)'
}

function Get-HiveDesktopServiceSddl([string]$OwnerSid) {
  # Windows' default service rules, less the entries for every interactive, service and
  # authenticated user, plus the captain's account: query (CC LC LO RC), start (RP), stop
  # (WP) and user-defined control (CR), which is how the desk arms it (protocol.md 4.2,
  # 10.5). DT (pause and continue) is there too because sc.exe may ask for it when it
  # sends a control code [UNSURE]; the service accepts no pause, so it grants nothing.
  if (-not (Test-HiveUserSid $OwnerSid)) { throw "not a user account SID: $OwnerSid" }
  'D:(A;;CCLCSWRPWPDTLOCRRC;;;SY)(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;BA)' +
  "(A;;CCLCRPWPDTLOCRRC;;;$OwnerSid)" +
  'S:(AU;FA;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;WD)'
}

function ConvertTo-HiveAccessMeaning([string]$Sddl) {
  # An access list (and the audit list after it, as sc.exe sdshow prints one) as what it
  # means: whether each is protected, and its entries. AI and AR only record how the list
  # was set, so a protected list Windows reads back as D:PAI is the D:P written. The
  # entries are sorted: Windows hands a folder's entries back in its own order (by
  # account), and the order of a list decides nothing unless it mixes deny with allow,
  # which no list wanted here does. $null when the text is not such a list.
  if ($null -eq $Sddl -or $Sddl -cnotmatch '^D:(?<df>(?:P|AI|AR)*)(?<da>(?:\([^()]*\))*)(?:S:(?<sf>(?:P|AI|AR)*)(?<sa>(?:\([^()]*\))*))?$') { return $null }
  $m = $Matches
  $sorted = {
    param([string]$Entries)
    [string[]]$list = @(foreach ($e in [regex]::Matches($Entries, '\([^()]*\)')) { $e.Value })
    [Array]::Sort($list, [System.StringComparer]::Ordinal)
    -join $list
  }
  $out = 'D:'
  if ($m['df'].Contains('P')) { $out += 'P' }
  $out += & $sorted $m['da']
  if ($m.ContainsKey('sa')) {
    $out += 'S:'
    if ($m['sf'].Contains('P')) { $out += 'P' }
    $out += & $sorted $m['sa']
  }
  return $out
}

function ConvertFrom-HiveAdminAlias([string]$Sddl, [string]$OwnerSid) {
  # Windows reads the PC's built-in Administrator account (the one ending in -500) back
  # as LA. When that account is the captain's, LA is put back as the SID that was written.
  if ($OwnerSid -cmatch '-500$') { return $Sddl -creplace ';LA\)', ";$OwnerSid)" }
  return $Sddl
}

function Test-HiveSameAccess([string]$Have, [string]$Want) {
  $admin = [regex]::Match($Want, ';(S-1-5-21-[0-9]+-[0-9]+-[0-9]+-500)\)')
  if ($admin.Success) { $Have = ConvertFrom-HiveAdminAlias $Have $admin.Groups[1].Value }
  $h = ConvertTo-HiveAccessMeaning $Have
  $null -ne $h -and $h -ceq (ConvertTo-HiveAccessMeaning $Want)
}

function Get-HiveServiceSddlProblems([string]$Sddl, [string]$OwnerSid) {
  # What is wrong with the service's rules as sc.exe sdshow prints them: any allow entry
  # for an account other than SYSTEM, administrators and the captain; and the captain
  # missing the rights the desk needs (query status, user-defined control).
  $problems = @()
  if ([string]::IsNullOrWhiteSpace($Sddl)) { return @('the service has no access rules to read') }
  $dacl = ConvertFrom-HiveAdminAlias $Sddl $OwnerSid
  $s = $dacl.IndexOf('S:')
  if ($s -ge 0) { $dacl = $dacl.Substring(0, $s) }
  $owner = $false
  foreach ($m in [regex]::Matches($dacl, '\(([^)]*)\)')) {
    $f = $m.Groups[1].Value.Split(';')
    if ($f.Count -lt 6) { $problems += "unreadable entry ($($m.Groups[1].Value))"; continue }
    if ($f[0] -ne 'A') { continue }
    $who = $f[5]
    if ($who -in @('SY', $script:SidSystem, 'BA', $script:SidAdmins)) { continue }
    if ($who -eq $OwnerSid) {
      $owner = $true
      foreach ($need in @('LC', 'CR')) {
        if (-not (Test-HiveRightsHave $f[2] $need)) { $problems += "the captain's account lacks $need" }
      }
      foreach ($never in @('DC', 'SD', 'WD', 'WO')) {
        if (Test-HiveRightsHave $f[2] $never) { $problems += "the captain's account has $never" }
      }
      continue
    }
    $problems += "account $who is allowed $($f[2])"
  }
  if (-not $owner) { $problems += "the captain's account $OwnerSid has no entry" }
  return $problems
}

function Test-HiveRightsHave([string]$Rights, [string]$Right) {
  # SDDL rights are two-letter codes run together.
  for ($i = 0; $i + 1 -lt $Rights.Length; $i += 2) {
    if ($Rights.Substring($i, 2) -ceq $Right) { return $true }
  }
  return $false
}

function Get-HiveOriginHost([string]$Origin) {
  # The host of an https origin with no path and no trailing slash; $null if it is not one.
  if ($null -eq $Origin -or $Origin -cnotmatch '^https://([a-z0-9]([a-z0-9-]*[a-z0-9])?(\.[a-z0-9]([a-z0-9-]*[a-z0-9])?)*)(:[0-9]{1,5})?$') { return $null }
  return $Matches[1]
}

function Test-HiveFullPath([string]$Path) {
  $Path -cmatch '^[A-Za-z]:\\[^"\x00-\x1f]+$'
}

function Get-HiveDesktopSettingsProblems($S) {
  # The agent's own settings rules (supervisor crate, files.rs), checked before the file is
  # written, so a mistake is found at the PC and not as a "settings" fault afterwards.
  # owner_sid may be absent: the installer fills it in.
  $problems = @()
  if ($null -eq $S -or $S -isnot [System.Management.Automation.PSCustomObject]) { return @('the settings are not a JSON object') }
  $known = @('v', 'origin', 'rp_id', 'port', 'desk', 'owner_sid', 'admin_shell', 'wsl', 'firstmate_window', 'firstmate', 'apps')
  $names = @($S.PSObject.Properties | ForEach-Object { $_.Name })
  foreach ($n in $names) { if ($known -cnotcontains $n) { $problems += "unknown key: $n" } }
  foreach ($n in @('v', 'origin', 'rp_id', 'desk')) { if ($names -cnotcontains $n) { $problems += "missing key: $n" } }
  if ($problems.Count) { return $problems }
  if ($S.v -isnot [int] -and $S.v -isnot [long] -or $S.v -ne 1) { $problems += 'v must be 1' }
  $hostName = Get-HiveOriginHost ([string]$S.origin)
  if ($S.origin -isnot [string] -or $null -eq $hostName) { $problems += 'origin must be https://<host>[:port], lower case, with no trailing slash' }
  elseif ($S.rp_id -cne $hostName) { $problems += "rp_id must be the origin's host name ($hostName)" }
  if ($names -ccontains 'port') {
    if (($S.port -isnot [int] -and $S.port -isnot [long]) -or $S.port -lt 1 -or $S.port -gt 65535) { $problems += 'port must be 1 to 65535' }
  }
  if ($S.desk -isnot [string] -or $S.desk -cnotmatch '^127\.([0-9]{1,3})\.([0-9]{1,3})\.([0-9]{1,3}):([0-9]{1,5})$' -or [int]$Matches[4] -lt 1 -or [int]$Matches[4] -gt 65535 -or [int]$Matches[1] -gt 255 -or [int]$Matches[2] -gt 255 -or [int]$Matches[3] -gt 255) {
    $problems += 'desk must be a loopback address and port, such as 127.0.0.1:8480'
  }
  if ($names -ccontains 'owner_sid' -and -not ($S.owner_sid -is [string] -and (Test-HiveUserSid $S.owner_sid))) { $problems += 'owner_sid must be a user account SID (or left out)' }
  foreach ($tile in @('admin_shell', 'wsl', 'firstmate')) {
    if ($names -ccontains $tile -and $null -ne $S.$tile) { $problems += Get-HiveCommandProblems $S.$tile $tile @() }
  }
  if ($names -ccontains 'firstmate_window' -and $null -ne $S.firstmate_window) {
    $w = $S.firstmate_window
    if ($w -isnot [string] -or $w.Length -eq 0 -or [System.Text.Encoding]::UTF8.GetByteCount($w) -gt 256) { $problems += 'firstmate_window must be 1 to 256 bytes' }
  }
  if ($names -ccontains 'apps') {
    $apps = @($S.apps)
    if ($apps.Count -gt 16) { $problems += 'at most 16 apps' }
    $i = 0
    foreach ($a in $apps) {
      $i++
      if ($a -isnot [System.Management.Automation.PSCustomObject]) { $problems += "app $i is not an object"; continue }
      $label = $a.PSObject.Properties['label']
      if ($null -eq $label -or $label.Value -isnot [string] -or $label.Value.Length -eq 0 -or [System.Text.Encoding]::UTF8.GetByteCount($label.Value) -gt 32) { $problems += "app $i needs a label of 1 to 32 bytes" }
      $problems += Get-HiveCommandProblems $a "app $i" @('label')
    }
  }
  return $problems
}

function Get-HiveCommandProblems($C, [string]$Name, [string[]]$Extra) {
  $problems = @()
  if ($C -isnot [System.Management.Automation.PSCustomObject]) { return @("$Name must be an object") }
  $names = @($C.PSObject.Properties | ForEach-Object { $_.Name })
  foreach ($n in $names) { if (@('program', 'args', 'elevate') + $Extra -cnotcontains $n) { $problems += "$Name has an unknown key: $n" } }
  $program = $C.PSObject.Properties['program']
  if ($null -eq $program -or $program.Value -isnot [string] -or -not (Test-HiveFullPath $program.Value) -or $program.Value.Length -le 3 -or [System.Text.Encoding]::UTF8.GetByteCount($program.Value) -gt 1024) {
    $problems += "$Name's program must be a full path such as C:\Windows\System32\notepad.exe, with no quotes"
  }
  $cargs = $C.PSObject.Properties['args']
  if ($null -ne $cargs -and ($cargs.Value -isnot [string] -or $cargs.Value -match '[\x00-\x1f\x7f]' -or [System.Text.Encoding]::UTF8.GetByteCount($cargs.Value) -gt 2048)) { $problems += "$Name's args must be text of at most 2048 bytes" }
  $elevate = $C.PSObject.Properties['elevate']
  if ($null -ne $elevate -and $elevate.Value -isnot [bool]) { $problems += "$Name's elevate must be true or false" }
  return $problems
}

function ConvertTo-HiveDesktopSettingsJson($S, [string]$OwnerSid) {
  # The settings as the agent reads them, with the captain's SID filled in. Keys keep the
  # order of the file the captain read.
  if (-not (Test-HiveUserSid $OwnerSid)) { throw "not a user account SID: $OwnerSid" }
  $out = [ordered]@{}
  foreach ($p in $S.PSObject.Properties) { $out[$p.Name] = $p.Value }
  if (-not $out.Contains('port')) { $out['port'] = 48446 }
  $out['owner_sid'] = $OwnerSid
  return ($out | ConvertTo-Json -Depth 6)
}

function ConvertTo-HiveHex([byte[]]$Bytes) {
  -join ($Bytes | ForEach-Object { $_.ToString('x2') })
}

function Test-HiveKeyText([string]$Text) {
  # A key file: 64 hex digits, white space around them allowed (the agent's key_from_text).
  $null -ne $Text -and $Text.Trim() -match '^[0-9a-fA-F]{64}$'
}

function Test-HiveIdentityPubText([string]$Text) {
  # identity.pub: an uncompressed P-256 point as 130 hex digits, and a line end.
  $null -ne $Text -and $Text -cmatch '^04[0-9a-fA-F]{128}\r?\n$'
}

function ConvertTo-HiveFixedBytes([byte[]]$Bytes, [int]$Length) {
  # Big-endian, left-padded with zeros to $Length.
  if ($Bytes.Length -gt $Length) { throw 'value is longer than the field' }
  $out = New-Object byte[] $Length
  [Array]::Copy($Bytes, 0, $out, $Length - $Bytes.Length, $Bytes.Length)
  return , $out
}

function New-HiveIdentityKey {
  # A fresh P-256 key pair from the operating system's generator: the private scalar as 64
  # hex digits (identity.key) and the uncompressed public point as 130 (identity.pub).
  $ec = [System.Security.Cryptography.ECDsa]::Create([System.Security.Cryptography.ECCurve+NamedCurves]::nistP256)
  try {
    $p = $ec.ExportParameters($true)
    $d = ConvertTo-HiveFixedBytes $p.D 32
    $x = ConvertTo-HiveFixedBytes $p.Q.X 32
    $y = ConvertTo-HiveFixedBytes $p.Q.Y 32
    $result = [pscustomobject]@{ Private = (ConvertTo-HiveHex $d); Public = '04' + (ConvertTo-HiveHex $x) + (ConvertTo-HiveHex $y) }
    [Array]::Clear($d, 0, $d.Length)
    if ($null -ne $p.D) { [Array]::Clear($p.D, 0, $p.D.Length) }
    return $result
  } finally { $ec.Dispose() }
}

function New-HivePairingKey {
  $bytes = New-Object byte[] 32
  $rng = [System.Security.Cryptography.RandomNumberGenerator]::Create()
  try { $rng.GetBytes($bytes) } finally { $rng.Dispose() }
  $hex = ConvertTo-HiveHex $bytes
  [Array]::Clear($bytes, 0, $bytes.Length)
  return $hex
}

function Test-HiveTailnetAddress([string]$Address) {
  # In Tailscale's IPv4 range, 100.64.0.0/10.
  $ip = $null
  if (-not [System.Net.IPAddress]::TryParse($Address, [ref]$ip)) { return $false }
  if ($ip.AddressFamily -ne [System.Net.Sockets.AddressFamily]::InterNetwork) { return $false }
  $b = $ip.GetAddressBytes()
  return ($b[0] -eq 100 -and ($b[1] -band 0xC0) -eq 64)
}

function Select-HiveOwnedBy($Connections, $Processes) {
  # The connections whose OwningProcess is one of $Processes. $Processes may be empty.
  $ids = @($Processes | ForEach-Object { $_.Id })
  return @($Connections | Where-Object { $ids -contains $_.OwningProcess })
}

function Get-HiveDoorVerdict($Endpoints, [bool]$RuleScoped, [string]$State) {
  # The door from what is listening on the agent's UDP port: shut (nothing), tailnet-only
  # (only on tailnet addresses, while the agent is armed, enrolling or live, and every
  # inbound allow for its programs is scoped to tailnet addresses) or open (anything
  # else). $Endpoints: objects with LocalAddress.
  $list = @($Endpoints | Where-Object { $null -ne $_ })
  if ($list.Count -eq 0) { return 'shut' }
  foreach ($e in $list) {
    if (-not (Test-HiveTailnetAddress ([string]$e.LocalAddress))) { return 'open' }
  }
  if (-not $RuleScoped) { return 'open' }
  if ($State -notin @('armed', 'enrol', 'live', 'ending')) { return 'open' }
  return 'tailnet-only'
}

function Test-HiveTailnetRemote([string]$Entry) {
  # One remote-address entry of a firewall rule, as Windows prints it, inside the tailnet:
  # a single address (bare, /32 or /255.255.255.255) or the tailnet range itself.
  if ($Entry -in @('100.64.0.0/10', '100.64.0.0/255.192.0.0')) { return $true }
  $ip = $Entry -replace '/(32|255\.255\.255\.255)$', ''
  return (Test-HiveTailnetAddress $ip)
}

function Get-HiveArmedRuleProblems($Rule, [string]$NetExe, [int]$Port) {
  # The service's armed rule (protocol.md, Tailscale and the packet filters, "the admit") against what it must be:
  # inbound allow, UDP on the agent's port, for the net helper only, every profile, and
  # remote addresses the enrolled devices' tailnet addresses. $Rule: Direction, Action,
  # Enabled, Protocol, LocalPort, RemoteAddress, Program, Profile, as plain strings or
  # string arrays.
  $problems = @()
  $want = [ordered]@{
    Direction = 'Inbound'; Action = 'Allow'; Enabled = 'True'; Protocol = 'UDP'
    LocalPort = [string]$Port; Program = $NetExe; Profile = 'Any'
  }
  foreach ($k in $want.Keys) {
    $have = (@($Rule.$k) | ForEach-Object { [string]$_ }) -join ','
    if ($have -ne $want[$k]) { $problems += "rule ${k} is '$have', not '$($want[$k])'" }
  }
  $remote = @($Rule.RemoteAddress | ForEach-Object { [string]$_ } | Where-Object { $_ })
  if ($remote.Count -eq 0) { $problems += 'rule RemoteAddress is empty' }
  $wide = @($remote | Where-Object { -not (Test-HiveTailnetRemote $_) })
  if ($wide.Count) { $problems += "rule RemoteAddress has '$($wide -join ',')', outside the tailnet" }
  return $problems
}

# ---- reporting ------------------------------------------------------------------------------

$script:Failed = 0
function Write-HiveStep([string]$Status, [string]$Step, [string]$Detail = '') {
  if ($Status -eq 'failed' -or $Status -eq 'problem') { $script:Failed++ }
  $color = switch ($Status) {
    'changed' { 'Green' } 'unchanged' { 'Gray' } 'ok' { 'Gray' } 'info' { 'Gray' }
    'skipped' { 'Yellow' } default { 'Red' }
  }
  $line = '  [{0}] {1}' -f $Status, $Step
  if ($Detail) { $line += ": $Detail" }
  Write-Host $line -ForegroundColor $color
}

function Invoke-HiveStep([string]$Step, [scriptblock]$Body) {
  try {
    $r = & $Body
    if ($r -is [string] -and $r) { Write-HiveStep $r $Step }
    elseif ($r -is [array] -and $r.Count -ge 1) { Write-HiveStep ([string]$r[0]) $Step ([string]($r[1..($r.Count - 1)] -join ' ')) }
  } catch {
    Write-HiveStep 'failed' $Step $_.Exception.Message
  }
}

# ---- Windows: everything below acts on the PC ---------------------------------------------------

function Test-HiveRaised {
  $id = [System.Security.Principal.WindowsIdentity]::GetCurrent()
  (New-Object System.Security.Principal.WindowsPrincipal $id).IsInRole([System.Security.Principal.WindowsBuiltInRole]::Administrator)
}

function Assert-HiveRaised {
  if (-not (Test-HiveRaised)) {
    throw 'Run this from PowerShell opened with "Run as administrator".'
  }
}

function Resolve-HiveOwnerSid([string]$Owner) {
  if ($Owner) {
    if ($Owner -match '^S-1-') { $sid = $Owner.ToUpperInvariant() }
    else { $sid = (New-Object System.Security.Principal.NTAccount $Owner).Translate([System.Security.Principal.SecurityIdentifier]).Value }
  } else {
    $sid = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    # The account at the screen must be the one running this: a different administrator's
    # elevation would otherwise make that administrator the captain.
    $console = (Get-CimInstance Win32_ComputerSystem).UserName
    if ($console) {
      $consoleSid = (New-Object System.Security.Principal.NTAccount $console).Translate([System.Security.Principal.SecurityIdentifier]).Value
      if ($consoleSid -ne $sid) {
        throw "This runs as $([System.Security.Principal.WindowsIdentity]::GetCurrent().Name), but $console is signed in at the screen. Run it as $console, or name the captain's account with -Owner."
      }
    }
  }
  if (-not (Test-HiveUserSid $sid)) { throw "the captain's account must be a local or Microsoft user account, not $sid" }
  return $sid
}

function Get-HiveDataFolder($L, [string]$Name) {
  # A folder of the folder-rules map: '' is the data folder itself. Windows PowerShell 5.1's
  # Join-Path refuses an empty child path.
  if ($Name) { return $L.DataDir + '\' + $Name }
  return $L.DataDir
}

function Write-HiveTextFile([string]$Path, [string]$Text) {
  # UTF-8 with no byte order mark: the agent's JSON reader takes nothing else.
  [System.IO.File]::WriteAllText($Path, $Text, (New-Object System.Text.UTF8Encoding $false))
}

function Get-HiveSddl([string]$Path) {
  (Get-Acl -LiteralPath $Path).GetSecurityDescriptorSddlForm([System.Security.AccessControl.AccessControlSections]::Access)
}

function Set-HiveFolder([string]$Path, [string]$Sddl, [switch]$Data) {
  # Makes the folder if needed; gives it to administrators and puts the protected rule on
  # it, which Windows passes down to the files below that inherit. Returns whether it
  # changed anything. With -Data, a folder that was already there and is owned by an
  # account other than SYSTEM and administrators is refused, not taken over: until the
  # data folder has its own rule it inherits C:\ProgramData's, so another account can make
  # one of its folders and keep a handle that may still change its rules after a takeover.
  $changed = $false
  $made = $false
  if (-not (Test-Path -LiteralPath $Path -PathType Container)) {
    New-Item -ItemType Directory -Path $Path -Force | Out-Null
    $changed = $true
    $made = $true
  }
  $acl = Get-Acl -LiteralPath $Path
  $owner = $acl.GetSecurityDescriptorSddlForm([System.Security.AccessControl.AccessControlSections]::Owner)
  if ($Data -and -not $made -and $owner -ne 'O:BA' -and $owner -ne 'O:SY') {
    throw "$Path is owned by $($owner -replace '^O:', ''), not SYSTEM or administrators, so the data folder is not used. Run 'uninstall', then 'install'."
  }
  $now = $acl.GetSecurityDescriptorSddlForm([System.Security.AccessControl.AccessControlSections]::Access)
  if (-not (Test-HiveSameAccess $now $Sddl) -or $owner -ne 'O:BA') {
    # Only the parts that differ are written: the owner needs a right the secret folder's
    # rules do not give administrators, and is set once, when the folder is made.
    $sec = New-Object System.Security.AccessControl.DirectorySecurity
    $sections = [System.Security.AccessControl.AccessControlSections]::Access
    $text = $Sddl
    if ($owner -ne 'O:BA') {
      $sections = $sections -bor [System.Security.AccessControl.AccessControlSections]::Owner
      $text = "O:BA$Sddl"
    }
    $sec.SetSecurityDescriptorSddlForm($text, $sections)
    Set-Acl -LiteralPath $Path -AclObject $sec
    $changed = $true
  }
  return $changed
}

function Get-HiveForeignOwners([string]$Root) {
  # Items under the data folder owned by anyone but SYSTEM and administrators. An account
  # that made a file there first could change its rules later: such a folder is not used.
  $bad = @()
  if (-not (Test-Path -LiteralPath $Root)) { return $bad }
  $items = @(Get-Item -LiteralPath $Root -Force) + @(Get-ChildItem -LiteralPath $Root -Recurse -Force -ErrorAction SilentlyContinue)
  foreach ($i in $items) {
    $o = (Get-Acl -LiteralPath $i.FullName).GetOwner([System.Security.Principal.SecurityIdentifier]).Value
    if ($o -notin @($script:SidSystem, $script:SidAdmins)) { $bad += "$($i.FullName) (owner $o)" }
  }
  return $bad
}

function Get-HiveDataFolderProblems($L, [string]$OwnerSid) {
  # What makes the data folder unsafe to use: a folder of protocol.md 10.3 that is missing
  # or lacks its protected rule, and anything owned by an account other than SYSTEM and
  # administrators (a new folder inherits C:\ProgramData's rule until its own is put on it).
  $problems = @()
  $want = Get-HiveDesktopFolderSddl $OwnerSid
  foreach ($k in $want.Keys) {
    $path = Get-HiveDataFolder $L $k
    $have = ''
    try { $have = Get-HiveSddl $path } catch { $have = "(unreadable: $($_.Exception.Message))" }
    if (-not (Test-HiveSameAccess $have $want[$k])) { $problems += "$path has the rules $have, not $($want[$k])" }
  }
  foreach ($f in @(Get-HiveForeignOwners $L.DataDir)) { $problems += "$f is not owned by SYSTEM or administrators" }
  return $problems
}

function Get-HiveBinaryCheck([string]$Exe) {
  # The program's version line and SHA-256, after checking SHA256SUMS when it is beside it.
  if (-not (Test-Path -LiteralPath $Exe -PathType Leaf)) { throw "not found: $Exe" }
  $hash = (Get-FileHash -LiteralPath $Exe -Algorithm SHA256).Hash.ToLowerInvariant()
  $sums = Join-Path (Split-Path -Parent $Exe) 'SHA256SUMS'
  if (Test-Path -LiteralPath $sums) {
    $line = Get-Content -LiteralPath $sums | Where-Object { $_ -match '^([0-9a-fA-F]{64})\s+\*?hive-desktop\.exe$' } | Select-Object -First 1
    if (-not $line) { throw "SHA256SUMS has no line for hive-desktop.exe" }
    $want = ([regex]::Match($line, '^[0-9a-fA-F]{64}')).Value.ToLowerInvariant()
    if ($want -ne $hash) { throw "hive-desktop.exe is not the one SHA256SUMS names ($hash)" }
  }
  $version = (& $Exe version 2>&1 | Out-String).Trim()
  if ($LASTEXITCODE -ne 0 -or $version -notmatch '^hive-desktop \S+$') { throw "hive-desktop.exe version printed '$version'" }
  return [pscustomobject]@{ Hash = $hash; Version = $version }
}

function Get-HiveNetCheck([string]$NetExe) {
  # The net helper's SHA-256, after checking SHA256SUMS when it is beside it. It is never
  # run here: it refuses an administrator's token.
  if (-not (Test-Path -LiteralPath $NetExe -PathType Leaf)) { throw "not found: $NetExe (the agent cannot open a session without its net helper)" }
  $hash = (Get-FileHash -LiteralPath $NetExe -Algorithm SHA256).Hash.ToLowerInvariant()
  $sums = Join-Path (Split-Path -Parent $NetExe) 'SHA256SUMS'
  if (Test-Path -LiteralPath $sums) {
    $line = Get-Content -LiteralPath $sums | Where-Object { $_ -match '^([0-9a-fA-F]{64})\s+\*?hive-desktop-net\.exe$' } | Select-Object -First 1
    if (-not $line) { throw "SHA256SUMS has no line for hive-desktop-net.exe" }
    $want = ([regex]::Match($line, '^[0-9a-fA-F]{64}')).Value.ToLowerInvariant()
    if ($want -ne $hash) { throw "hive-desktop-net.exe is not the one SHA256SUMS names ($hash)" }
  }
  return [pscustomobject]@{ Hash = $hash }
}

function Test-HiveSameFile([string]$From, [string]$To) {
  (Test-Path -LiteralPath $To) -and (Get-FileHash -LiteralPath $From).Hash -eq (Get-FileHash -LiteralPath $To).Hash
}

function Get-HiveService([string]$Name) {
  Get-CimInstance Win32_Service -Filter "Name='$Name'" -ErrorAction SilentlyContinue
}

function Wait-HiveService([string]$Name, [string]$State, [int]$Seconds) {
  $deadline = (Get-Date).AddSeconds($Seconds)
  while ((Get-Date) -lt $deadline) {
    $s = Get-Service -Name $Name -ErrorAction SilentlyContinue
    if ($null -eq $s -or [string]$s.Status -eq $State) { return $true }
    Start-Sleep -Milliseconds 500
  }
  return $false
}

function Stop-HiveService($L) {
  # Stops the service (a live session ends and the PC locks) and waits for its helpers.
  $s = Get-Service -Name $L.Service -ErrorAction SilentlyContinue
  if ($null -eq $s) { return 'unchanged' }
  if ([string]$s.Status -ne 'Stopped') {
    Stop-Service -Name $L.Service -Force -ErrorAction SilentlyContinue
    if (-not (Wait-HiveService $L.Service 'Stopped' 40)) { throw 'the service did not stop within 40 s' }
  }
  $left = @(Get-Process -Name 'hive-desktop', 'hive-desktop-net' -ErrorAction SilentlyContinue | Where-Object { $_.Path -and ($_.Path -ieq $L.Exe -or $_.Path -ieq $L.NetExe) })
  foreach ($p in $left) { Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue }
  return 'changed'
}

function Copy-HiveFile([string]$From, [string]$To) {
  if (Test-HiveSameFile $From $To) { return $false }
  for ($i = 0; ; $i++) {
    try { Copy-Item -LiteralPath $From -Destination $To -Force; return $true }
    catch { if ($i -ge 9) { throw } ; Start-Sleep -Seconds 1 }
  }
}

function Read-HiveStatus($L) {
  try {
    $text = [System.IO.File]::ReadAllText($L.Status)
    return ($text | ConvertFrom-Json)
  } catch { return $null }
}

function Install-HiveProgram($L, [string]$Exe, [string]$NetExe) {
  $changed = Set-HiveFolder $L.ProgramDir (Get-HiveProgramSddl)
  if (Copy-HiveFile $Exe $L.Exe) { $changed = $true }
  if (Copy-HiveFile $NetExe $L.NetExe) { $changed = $true }
  if ($PSCommandPath -and $PSCommandPath -ne $L.Script) {
    if (Copy-HiveFile $PSCommandPath $L.Script) { $changed = $true }
  }
  if ($changed) { return 'changed' } else { return 'unchanged' }
}

function Install-HiveKeys($L, [string]$OwnerSid) {
  $sddl = Get-HiveDesktopFolderSddl $OwnerSid
  $writable = $sddl['config']
  $done = @()
  # The identity key: kept when both halves are there and well formed. Made with the
  # folder writable by administrators only, then closed to SYSTEM-only writing.
  $haveKey = (Test-Path -LiteralPath $L.IdentityKey) -and (Test-HiveKeyText ([System.IO.File]::ReadAllText($L.IdentityKey)))
  $havePub = (Test-Path -LiteralPath $L.IdentityPub) -and (Test-HiveIdentityPubText ([System.IO.File]::ReadAllText($L.IdentityPub)))
  if (-not ($haveKey -and $havePub)) {
    $secret = Split-Path -Parent $L.IdentityKey
    [void](Set-HiveFolder $secret $writable -Data)
    $k = New-HiveIdentityKey
    Write-HiveTextFile $L.IdentityKey $k.Private
    Write-HiveTextFile $L.IdentityPub ($k.Public + "`n")
    $k = $null
    $done += 'identity key made'
  }
  [void](Set-HiveFolder (Split-Path -Parent $L.IdentityKey) $sddl['secret'] -Data)
  if (-not ((Test-Path -LiteralPath $L.PairingKey) -and (Test-HiveKeyText ([System.IO.File]::ReadAllText($L.PairingKey))))) {
    Write-HiveTextFile $L.PairingKey (New-HivePairingKey)
    $done += 'pairing key made'
  }
  if ($done.Count) { return @('changed', ($done -join ', ')) }
  return @('unchanged', 'identity and pairing keys kept')
}

function Install-HiveService($L, [string]$OwnerSid) {
  $path = '"{0}" service' -f $L.Exe
  $done = @()
  $svc = Get-HiveService $L.Service
  if ($null -eq $svc) {
    New-Service -Name $L.Service -BinaryPathName $path -DisplayName $L.DisplayName -Description $L.Description -StartupType Automatic | Out-Null
    $done += 'created'
    $svc = Get-HiveService $L.Service
  }
  if ($svc.PathName -ne $path -or $svc.StartMode -ne 'Auto' -or $svc.StartName -ne 'LocalSystem') {
    $r = Invoke-CimMethod -InputObject $svc -MethodName Change -Arguments @{ PathName = $path; StartMode = 'Automatic'; StartName = 'LocalSystem'; StartPassword = '' }
    if ($r.ReturnValue -ne 0) { throw "the service's settings could not be changed (Win32_Service.Change returned $($r.ReturnValue))" }
    $done += 'program, start and account set'
  }
  # Windows starts it again 5 s after a failure, twice, then after 60 s; the count resets daily.
  $out = & sc.exe failure $L.Service reset= 86400 actions= restart/5000/restart/5000/restart/60000 2>&1 | Out-String
  if ($LASTEXITCODE -ne 0) { throw "sc.exe failure: $out" }
  $want = Get-HiveDesktopServiceSddl $OwnerSid
  $have = (& sc.exe sdshow $L.Service 2>&1 | Out-String).Trim()
  if (-not (Test-HiveSameAccess $have $want)) {
    $out = & sc.exe sdset $L.Service $want 2>&1 | Out-String
    if ($LASTEXITCODE -ne 0) { throw "sc.exe sdset: $out" }
    $done += 'permissions set'
  }
  if ($done.Count) { return @('changed', ($done -join ', ')) }
  return 'unchanged'
}

function Get-HiveRuleView($Rule) {
  # One rule and its filters, as plain values.
  $port = $Rule | Get-NetFirewallPortFilter
  $addr = $Rule | Get-NetFirewallAddressFilter
  $app = $Rule | Get-NetFirewallApplicationFilter
  [pscustomobject]@{
    Name = $Rule.Name; DisplayName = $Rule.DisplayName; Group = $Rule.Group
    Direction = [string]$Rule.Direction; Action = [string]$Rule.Action; Enabled = [string]$Rule.Enabled
    Profile = [string]$Rule.Profile; Protocol = [string]$port.Protocol; LocalPort = @($port.LocalPort)
    RemoteAddress = @($addr.RemoteAddress); LocalAddress = @($addr.LocalAddress); Program = [string]$app.Program
  }
}

function Get-HiveProgramRules($L) {
  # Every firewall rule that names one of the agent's programs, sits in its group or has
  # the armed rule's name.
  @(Get-NetFirewallApplicationFilter -ErrorAction SilentlyContinue | Where-Object { $_.Program -and ($_.Program -ieq $L.Exe -or $_.Program -ieq $L.NetExe) } | Get-NetFirewallRule -ErrorAction SilentlyContinue) +
  @(Get-NetFirewallRule -Group "$($L.RuleGroup)*" -ErrorAction SilentlyContinue) +
  @(Get-NetFirewallRule -DisplayName $L.ArmedRule -ErrorAction SilentlyContinue) |
    Where-Object { $null -ne $_ } | Sort-Object -Property Name -Unique
}

function Remove-HiveOtherRules($L) {
  # The installer makes no rule (protocol.md, Tailscale and the packet filters). Any rule for the agent's programs but
  # the service's armed one (such as one Windows made when asked to allow a program)
  # could open the port wider: removed. The armed rule is the service's to remove.
  $done = @()
  foreach ($r in (Get-HiveProgramRules $L)) {
    if ($r.DisplayName -ne $L.ArmedRule) {
      Remove-NetFirewallRule -Name $r.Name
      $done += "removed '$($r.DisplayName)'"
    }
  }
  if ($done.Count) { return @('changed', ($done -join ', ')) }
  return @('unchanged', 'no rule but the service''s own while armed')
}

function Remove-HiveArmedRules($L) {
  $rules = @(Get-NetFirewallRule -DisplayName $L.ArmedRule -ErrorAction SilentlyContinue)
  if ($rules.Count -eq 0) { return @('unchanged', 'none left') }
  $rules | ForEach-Object { Remove-NetFirewallRule -Name $_.Name }
  return @('changed', "removed $($rules.Count)")
}

function Start-HiveService($L, [string]$Reload = '') {
  # Starts the service. The agent reads its settings and keys only when it starts, so when
  # $Reload names what changed, a service that runs is stopped and started again.
  $s = Get-Service -Name $L.Service
  $how = 'running'
  if ($Reload -and [string]$s.Status -ne 'Stopped') {
    [void](Stop-HiveService $L)
    $s = Get-Service -Name $L.Service
    $how = "restarted for the new $Reload, running"
  }
  if ([string]$s.Status -ne 'Running') {
    Start-Service -Name $L.Service
    if (-not (Wait-HiveService $L.Service 'Running' 30)) { throw 'the service did not start within 30 s' }
  }
  Start-Sleep -Seconds 2
  $st = Read-HiveStatus $L
  if ($null -eq $st) { return @('problem', "$how, but public\status.json could not be read") }
  if ($st.state -eq 'fault') { return @('problem', "$how, state fault ($($st.fault)); see the audit log") }
  return @('ok', "$how, state $($st.state), version $($st.version)")
}

function Invoke-HiveInstall([string]$SettingsPath, [string]$Exe, [string]$NetExe, [string]$Owner) {
  Assert-HiveRaised
  $L = Get-HiveDesktopLayout
  Write-Host 'Hive Desktop: install'
  $ownerSid = Resolve-HiveOwnerSid $Owner
  Write-HiveStep 'info' "captain's account" $ownerSid
  $raw = [System.IO.File]::ReadAllText($SettingsPath)
  $s = $raw | ConvertFrom-Json
  $problems = @(Get-HiveDesktopSettingsProblems $s)
  if ($problems.Count) { throw "$SettingsPath`: $($problems -join '; ')" }
  $bin = Get-HiveBinaryCheck $Exe
  Write-HiveStep 'ok' 'program' "$($bin.Version), sha256 $($bin.Hash)"
  $net = Get-HiveNetCheck $NetExe
  Write-HiveStep 'ok' 'net helper' "hive-desktop-net.exe, sha256 $($net.Hash)"
  $foreign = @(Get-HiveForeignOwners $L.DataDir)
  if ($foreign.Count) { throw "these are not owned by SYSTEM or administrators, so the data folder is not used: $($foreign -join '; '). Run 'uninstall', then 'install'." }

  $svc = Get-Service -Name $L.Service -ErrorAction SilentlyContinue
  $differs = ((Test-Path -LiteralPath $L.Exe) -and -not (Test-HiveSameFile $Exe $L.Exe)) -or
    ((Test-Path -LiteralPath $L.NetExe) -and -not (Test-HiveSameFile $NetExe $L.NetExe))
  if ($null -ne $svc -and $differs) {
    Invoke-HiveStep 'stop the service to replace the programs' { Stop-HiveService $L }
  }
  Invoke-HiveStep 'program folder' { Install-HiveProgram $L $Exe $NetExe }
  Invoke-HiveStep 'data folders' {
    $sddl = Get-HiveDesktopFolderSddl $ownerSid
    $changed = $false
    foreach ($k in $sddl.Keys) {
      if ($k -eq 'secret') { continue } # made by the keys step, which needs it writable first
      if (Set-HiveFolder (Get-HiveDataFolder $L $k) $sddl[$k] -Data) { $changed = $true }
    }
    if ($changed) { 'changed' } else { 'unchanged' }
  }
  $reload = New-Object System.Collections.Generic.List[string]
  Invoke-HiveStep 'keys' {
    $r = Install-HiveKeys $L $ownerSid
    if ($r[0] -eq 'changed') { $reload.Add('keys') }
    $r
  }
  $unsafe = @(Get-HiveDataFolderProblems $L $ownerSid)
  if ($unsafe.Count) { throw "the data folder is not safe to use, so nothing more is installed and the service is not started: $($unsafe -join '; '). Run 'uninstall', then 'install'." }
  Write-HiveStep 'ok' 'data folder owners' 'every folder has its rules; everything in them is owned by SYSTEM or administrators'
  Invoke-HiveStep 'settings' {
    $json = ConvertTo-HiveDesktopSettingsJson $s $ownerSid
    $now = $null
    if (Test-Path -LiteralPath $L.Settings) { $now = [System.IO.File]::ReadAllText($L.Settings) }
    if ($now -ceq $json) { return 'unchanged' }
    Write-HiveTextFile $L.Settings $json
    $reload.Add('settings')
    foreach ($tile in @('admin_shell', 'wsl', 'firstmate')) {
      $t = $s.PSObject.Properties[$tile]
      if ($t -and $null -ne $t.Value -and -not (Test-Path -LiteralPath $t.Value.program)) { Write-HiveStep 'problem' "tile $tile" "$($t.Value.program) does not exist" }
    }
    'changed'
  }
  Invoke-HiveStep 'event log source' {
    if ([System.Diagnostics.EventLog]::SourceExists($L.EventSource)) { return 'unchanged' }
    [System.Diagnostics.EventLog]::CreateEventSource($L.EventSource, 'Application')
    'changed'
  }
  Invoke-HiveStep 'service' { Install-HiveService $L $ownerSid }
  Invoke-HiveStep 'firewall' { Remove-HiveOtherRules $L }
  Invoke-HiveStep 'start the service' { Start-HiveService $L ($reload -join ' and ') }
  Write-Host ''
  Invoke-HiveVerify | Out-Null
}

function Invoke-HiveUpdate([string]$Exe, [string]$NetExe) {
  Assert-HiveRaised
  $L = Get-HiveDesktopLayout
  Write-Host 'Hive Desktop: update'
  if ($null -eq (Get-Service -Name $L.Service -ErrorAction SilentlyContinue)) { throw "the service is not installed: run 'install'" }
  $bin = Get-HiveBinaryCheck $Exe
  $before = '(none)'
  if (Test-Path -LiteralPath $L.Exe) { $before = (& $L.Exe version 2>&1 | Out-String).Trim() }
  Write-HiveStep 'info' 'installed' $before
  Write-HiveStep 'ok' 'new program' "$($bin.Version), sha256 $($bin.Hash)"
  $net = Get-HiveNetCheck $NetExe
  Write-HiveStep 'ok' 'new net helper' "hive-desktop-net.exe, sha256 $($net.Hash)"
  $same = (Test-HiveSameFile $Exe $L.Exe) -and (Test-HiveSameFile $NetExe $L.NetExe)
  if ($same) {
    Write-HiveStep 'unchanged' 'programs' 'the installed programs are already these'
    if ($PSCommandPath -and $PSCommandPath -ne $L.Script) { [void](Copy-HiveFile $PSCommandPath $L.Script) }
  } else {
    Invoke-HiveStep 'stop the service' { Stop-HiveService $L }
    Invoke-HiveStep 'replace the programs' { Install-HiveProgram $L $Exe $NetExe }
  }
  if ((Get-HiveService $L.Service).StartMode -eq 'Disabled') {
    Invoke-HiveStep 'start the service' {
      [void](Stop-HiveService $L)
      @('skipped', "it is Disabled (break-glass 'off'): left Disabled and stopped; 'install' enables it again")
    }
  } else {
    Invoke-HiveStep 'start the service' { Start-HiveService $L }
  }
  Write-Host ''
  Invoke-HiveVerify | Out-Null
}

function Invoke-HiveOff {
  Assert-HiveRaised
  $L = Get-HiveDesktopLayout
  Write-Host 'Hive Desktop: off (break-glass)'
  Invoke-HiveStep 'hive-desktop.exe off' {
    if (-not (Test-Path -LiteralPath $L.Exe)) { return @('skipped', 'the program is not installed') }
    $out = (& $L.Exe off 2>&1 | Out-String).Trim()
    if ($LASTEXITCODE -eq 0) { @('changed', $out) } else { @('problem', "$out (going on: the service is stopped next)") }
  }
  Invoke-HiveStep 'service stopped and disabled' {
    if ($null -eq (Get-Service -Name $L.Service -ErrorAction SilentlyContinue)) { return @('skipped', 'not installed') }
    Set-Service -Name $L.Service -StartupType Disabled
    [void](Stop-HiveService $L)
    'changed'
  }
  # A service that stopped while armed leaves its rule until it next starts, which a
  # disabled service never does.
  Invoke-HiveStep 'armed firewall rule removed' { Remove-HiveArmedRules $L }
  Write-Host ''
  Write-Host "To undo: run 'install' again, then 'hive-desktop.exe on' in a raised console at this PC."
  Invoke-HiveVerify | Out-Null
}

function Get-HiveLinks([string]$Root) {
  # Every link (junction, symbolic link) at or under a folder, found without going through
  # any of them: what a link points at is never listed.
  $links = @()
  $todo = New-Object System.Collections.Stack
  $todo.Push((Get-Item -LiteralPath $Root -Force))
  while ($todo.Count -gt 0) {
    $i = $todo.Pop()
    if ($i.Attributes -band [System.IO.FileAttributes]::ReparsePoint) { $links += $i }
    elseif ($i.PSIsContainer) { foreach ($c in @(Get-ChildItem -LiteralPath $i.FullName -Force)) { $todo.Push($c) } }
  }
  return $links
}

function Remove-HiveDataFolder([string]$Dir) {
  if (-not (Test-Path -LiteralPath $Dir)) { return 'unchanged' }
  # takeown /r, icacls /t and Remove-Item -Recurse may go through a link to the folder it
  # points at. Each link is deleted first, as a link: what it points at is left alone.
  foreach ($link in @(Get-HiveLinks $Dir)) { $link.Delete() }
  if (-not (Test-Path -LiteralPath $Dir)) { return 'changed' }
  # Administrators may only read the identity key's folder; take the folder back first.
  & takeown.exe /f $Dir /a /r | Out-Null
  & icacls.exe $Dir /grant '*S-1-5-32-544:(OI)(CI)F' /t /c /q | Out-Null
  Remove-Item -LiteralPath $Dir -Recurse -Force
  'changed'
}

function Invoke-HiveUninstall {
  Assert-HiveRaised
  $L = Get-HiveDesktopLayout
  Write-Host 'Hive Desktop: uninstall'
  Invoke-HiveStep 'stop the service' { Stop-HiveService $L }
  Invoke-HiveStep 'delete the service' {
    if ($null -eq (Get-Service -Name $L.Service -ErrorAction SilentlyContinue)) { return 'unchanged' }
    $out = & sc.exe delete $L.Service 2>&1 | Out-String
    if ($LASTEXITCODE -ne 0) { throw "sc.exe delete: $out" }
    'changed'
  }
  Invoke-HiveStep 'firewall rules' {
    $rules = @(Get-HiveProgramRules $L)
    if ($rules.Count -eq 0) { return 'unchanged' }
    $rules | Sort-Object -Property Name -Unique | ForEach-Object { Remove-NetFirewallRule -Name $_.Name }
    'changed'
  }
  Invoke-HiveStep 'event log source' {
    if (-not [System.Diagnostics.EventLog]::SourceExists($L.EventSource)) { return 'unchanged' }
    [System.Diagnostics.EventLog]::DeleteEventSource($L.EventSource)
    'changed'
  }
  Invoke-HiveStep 'program folder' {
    if (-not (Test-Path -LiteralPath $L.ProgramDir)) { return 'unchanged' }
    Remove-Item -LiteralPath $L.ProgramDir -Recurse -Force
    $parent = Split-Path -Parent $L.ProgramDir
    if ((Test-Path -LiteralPath $parent) -and -not (Get-ChildItem -LiteralPath $parent -Force)) { Remove-Item -LiteralPath $parent -Force }
    'changed'
  }
  Invoke-HiveStep 'data folder' { Remove-HiveDataFolder $L.DataDir }
  Write-Host ''
  $left = @()
  if (Get-Service -Name $L.Service -ErrorAction SilentlyContinue) { $left += 'the service (Windows deletes it once nothing holds it open; restart if it stays)' }
  if (Test-Path -LiteralPath $L.ProgramDir) { $left += $L.ProgramDir }
  if (Test-Path -LiteralPath $L.DataDir) { $left += $L.DataDir }
  if (@(Get-HiveProgramRules $L).Count) { $left += 'a firewall rule' }
  if ($left.Count) {
    Write-Host ("Left behind: " + ($left -join '; ')) -ForegroundColor Red
    $script:Failed++
  } else {
    Write-Host 'Removed: nothing of the Hive Desktop is left on this PC.' -ForegroundColor Green
  }
}

function Test-HiveCanRead([string]$Path) {
  # Shares everything, so a file the service holds open (the audit log) is refused only by
  # its access rule, never by how it is shared.
  try { ([System.IO.File]::Open($Path, 'Open', 'Read', 'ReadWrite, Delete')).Dispose(); return $true } catch { return $false }
}

function Test-HiveCanWrite([string]$Path) {
  # Opens for writing without changing a byte (or makes and removes a probe file in a folder).
  try {
    if (Test-Path -LiteralPath $Path -PathType Container) {
      $probe = Join-Path $Path ('.hive-probe-' + [guid]::NewGuid().ToString('N'))
      [System.IO.File]::WriteAllText($probe, '')
      Remove-Item -LiteralPath $probe -Force
      return $true
    }
    $fs = [System.IO.File]::Open($Path, 'Open', 'Write', 'ReadWrite')
    $fs.Dispose()
    return $true
  } catch { return $false }
}

function Invoke-HiveVerify {
  # Prints the service, the rule, the filters, the port and the access rules, then the
  # door. Changes nothing. Returns the door word.
  $L = Get-HiveDesktopLayout
  $raised = Test-HiveRaised
  $who = 'unraised'
  if ($raised) { $who = 'raised' }
  Write-Host "Hive Desktop: verify ($who)"

  # The service.
  $state = ''
  $svc = Get-HiveService $L.Service
  $ownerSid = ''
  # No Test-Path first: unraised it throws on a file in a folder the account may not list.
  try { $ownerSid = ([System.IO.File]::ReadAllText($L.Settings) | ConvertFrom-Json).owner_sid } catch { $ownerSid = '' }
  if (-not $ownerSid -and -not $raised) { $ownerSid = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value }
  if ($null -eq $svc) {
    $installed = (Test-Path -LiteralPath $L.ProgramDir) -or (Test-Path -LiteralPath $L.DataDir)
    if ($installed) { Write-HiveStep 'problem' 'service' 'not installed, but its folders are here' }
    else { Write-HiveStep 'info' 'service' 'not installed' }
  } else {
    $s = Get-Service -Name $L.Service
    $detail = "$($s.Status), start $($svc.StartMode), as $($svc.StartName), $($svc.PathName)"
    $bad = ($svc.StartName -ne 'LocalSystem') -or ($svc.PathName -ne ('"{0}" service' -f $L.Exe))
    if ($bad) { Write-HiveStep 'problem' 'service' $detail } else { Write-HiveStep 'ok' 'service' $detail }
    $sd = (& sc.exe sdshow $L.Service 2>&1 | Out-String).Trim()
    if ($LASTEXITCODE -ne 0) { Write-HiveStep 'skipped' 'service permissions' 'could not be read from this account' }
    elseif (-not (Test-HiveUserSid $ownerSid)) { Write-HiveStep 'skipped' 'service permissions' "no captain's account to check against: $sd" }
    else {
      $p = @(Get-HiveServiceSddlProblems $sd $ownerSid)
      if ($p.Count) { Write-HiveStep 'problem' 'service permissions' ($p -join '; ') } else { Write-HiveStep 'ok' 'service permissions' 'SYSTEM, administrators, and the captain: query, start, stop, arm' }
    }
    if ([string]$s.Status -eq 'Running') {
      $st = Read-HiveStatus $L
      if ($null -eq $st) { Write-HiveStep 'problem' 'agent' 'public\status.json could not be read' }
      else {
        $state = [string]$st.state
        $since = [DateTimeOffset]::FromUnixTimeSeconds([int64]$st.since).LocalDateTime.ToString('yyyy-MM-dd HH:mm')
        $line = "state $state since $since, version $($st.version)"
        if ($st.fault) { $line += ", fault $($st.fault)" }
        if ($state -eq 'fault') { Write-HiveStep 'problem' 'agent' $line } else { Write-HiveStep 'ok' 'agent' $line }
      }
    }
  }
  $port = 48446
  if ($raised -and (Test-Path -LiteralPath $L.Settings)) {
    try { $sp = ([System.IO.File]::ReadAllText($L.Settings) | ConvertFrom-Json).port; if ($sp) { $port = [int]$sp } } catch { }
  }

  # The programs.
  foreach ($f in @($L.Exe, $L.NetExe)) {
    if (Test-Path -LiteralPath $f -PathType Leaf) {
      $h = (Get-FileHash -LiteralPath $f -Algorithm SHA256).Hash.ToLowerInvariant()
      Write-HiveStep 'ok' 'program' "$f, sha256 $h"
    } elseif ($null -ne $svc) { Write-HiveStep 'problem' 'program' "$f is missing" }
  }

  # The firewall: the profiles and every rule for the agent's programs. The installer makes
  # none; the service makes one, for the net helper, only while armed (protocol.md, Tailscale and the packet filters).
  $ruleScoped = $true
  $armed = $state -in @('armed', 'enrol', 'live', 'ending')
  try {
    foreach ($p in @(Get-NetFirewallProfile -PolicyStore ActiveStore)) {
      $line = "$($p.Name): enabled $($p.Enabled), inbound by default $($p.DefaultInboundAction)"
      if ([string]$p.Enabled -ne 'True') { Write-HiveStep 'problem' 'firewall profile' "$line (nothing is blocked while it is off)" }
      else { Write-HiveStep 'ok' 'firewall profile' $line }
    }
    $rules = @(Get-HiveProgramRules $L)
    if ($rules.Count -eq 0) {
      if ($armed) { Write-HiveStep 'problem' 'firewall rule' "none, while the agent is $state" }
      else { Write-HiveStep 'ok' 'firewall rule' 'none (the service adds its own only while armed)' }
    }
    foreach ($r in $rules) {
      $v = Get-HiveRuleView $r
      $line = "$($v.DisplayName): $($v.Direction) $($v.Action), enabled $($v.Enabled), $($v.Protocol) port $($v.LocalPort -join ','), remote $($v.RemoteAddress -join ','), program $($v.Program), profile $($v.Profile)"
      $allows = $v.Direction -eq 'Inbound' -and $v.Action -eq 'Allow' -and $v.Enabled -eq 'True'
      if ($v.DisplayName -eq $L.ArmedRule) {
        $p = @(Get-HiveArmedRuleProblems $v $L.NetExe $port)
        if ($p.Count) { $ruleScoped = $false; Write-HiveStep 'problem' 'firewall rule' ($line + '; ' + ($p -join '; ')) }
        elseif (-not $armed) { Write-HiveStep 'problem' 'firewall rule' "$line (left while the agent is not armed; the service removes it when it starts, 'off' removes it too)" }
        else { Write-HiveStep 'ok' 'firewall rule' $line }
      } elseif ($allows -and @($v.RemoteAddress | Where-Object { -not (Test-HiveTailnetRemote ([string]$_)) }).Count) {
        $ruleScoped = $false
        Write-HiveStep 'problem' 'other firewall rule' "$line (wider than the tailnet; 'install' removes it)"
      } else {
        Write-HiveStep 'problem' 'other firewall rule' "$line (not the service's; 'install' removes it)"
      }
    }
  } catch {
    $ruleScoped = $false
    Write-HiveStep 'skipped' 'firewall' "could not be read: $($_.Exception.Message)"
  }

  # The packet filters the agent itself sets while armed (protocol.md 6.9 step 4).
  if ($raised) {
    $tmp = Join-Path ([System.IO.Path]::GetTempPath()) ('hive-wfp-' + [guid]::NewGuid().ToString('N') + '.xml')
    try {
      & netsh.exe wfp show filters file=$tmp | Out-Null
      [xml]$x = Get-Content -LiteralPath $tmp -Raw
      $names = @($x.SelectNodes('//filters/item') | Where-Object { $_.displayData.name -match 'Hive' -or $_.displayData.description -match 'Hive' } | ForEach-Object { $_.displayData.name })
      if ($names.Count -eq 0) { Write-HiveStep 'info' 'packet filters' 'none set (expected while the agent is not armed, in enrolment or live)' }
      else { Write-HiveStep 'info' 'packet filters' ("$($names.Count): " + (($names | Sort-Object -Unique) -join ', ')) }
      if ($names.Count -eq 0 -and $armed) { Write-HiveStep 'problem' 'packet filters' "none, while the agent is $state" }
    } catch {
      Write-HiveStep 'skipped' 'packet filters' "could not be listed: $($_.Exception.Message)"
    } finally { Remove-Item -LiteralPath $tmp -Force -ErrorAction SilentlyContinue }
  } else {
    Write-HiveStep 'skipped' 'packet filters' 'listed only from a raised console'
  }

  # The port, and any TCP listener of the agent.
  $endpoints = @()
  try {
    $endpoints = @(Get-NetUDPEndpoint -LocalPort $port -ErrorAction SilentlyContinue)
    foreach ($e in $endpoints) {
      $proc = (Get-Process -Id $e.OwningProcess -ErrorAction SilentlyContinue).ProcessName
      $line = "bound on $($e.LocalAddress) by $proc ($($e.OwningProcess))"
      if ($proc -eq 'hive-desktop-net') { Write-HiveStep 'info' "UDP $port" $line }
      else { Write-HiveStep 'problem' "UDP $port" "$line, not the net helper" }
    }
    if ($endpoints.Count -eq 0) { Write-HiveStep 'ok' "UDP $port" 'nothing bound' }
    $agents = @(Get-Process -Name 'hive-desktop', 'hive-desktop-net' -ErrorAction SilentlyContinue)
    $nets = @($agents | Where-Object { $_.ProcessName -eq 'hive-desktop-net' })
    Write-HiveStep 'info' 'processes' "$($agents.Count - $nets.Count) hive-desktop.exe, $($nets.Count) hive-desktop-net.exe"
    if ($nets.Count -and -not $armed) { Write-HiveStep 'problem' 'processes' "a net helper runs while the agent is not armed ($state)" }
    $tcp = @(Select-HiveOwnedBy @(Get-NetTCPConnection -State Listen -ErrorAction SilentlyContinue) $agents)
    if ($tcp.Count) { Write-HiveStep 'problem' 'TCP' ("the agent listens on " + (($tcp | ForEach-Object { "$($_.LocalAddress):$($_.LocalPort)" }) -join ', ')) }
  } catch {
    Write-HiveStep 'skipped' 'port' "could not be read: $($_.Exception.Message)"
  }

  # The access rules: compared from a raised console; tried from an unraised one (S16).
  if (Test-Path -LiteralPath $L.DataDir) {
    if ($raised) {
      if (Test-HiveUserSid $ownerSid) {
        $want = Get-HiveDesktopFolderSddl $ownerSid
        foreach ($k in $want.Keys) {
          $path = Get-HiveDataFolder $L $k
          $have = ''
          try { $have = Get-HiveSddl $path } catch { $have = "(unreadable: $($_.Exception.Message))" }
          $name = "folder $($L.DataDir)"
          if ($k) { $name = "folder $k" }
          if (Test-HiveSameAccess $have $want[$k]) { Write-HiveStep 'ok' $name 'access rules as protocol.md 10.3' } else { Write-HiveStep 'problem' $name "rules are $have, not $($want[$k])" }
        }
        $have = ''
        try { $have = Get-HiveSddl $L.ProgramDir } catch { $have = "(unreadable: $($_.Exception.Message))" }
        if (Test-HiveSameAccess $have (Get-HiveProgramSddl)) { Write-HiveStep 'ok' 'program folder' 'access rules as protocol.md 10.3' } else { Write-HiveStep 'problem' 'program folder' "rules are $have" }
        try {
          $foreign = @(Get-HiveForeignOwners $L.DataDir)
          if ($foreign.Count) { Write-HiveStep 'problem' 'owners' ($foreign -join '; ') }
        } catch { Write-HiveStep 'problem' 'owners' "could not be read: $($_.Exception.Message)" }
      } else {
        Write-HiveStep 'problem' 'access rules' 'the settings name no captain account'
      }
    } else {
      $checks = @(
        @($L.IdentityKey, 'read', $false), @((Join-Path $L.DataDir 'devices\devices.json'), 'read', $false),
        @($L.Settings, 'read', $false), @($L.PairingKey, 'read', $true), @($L.Status, 'read', $true),
        @($L.AuditLog, 'read', $true), @($L.Exe, 'write', $false), @($L.NetExe, 'write', $false), @($L.ProgramDir, 'write', $false),
        @($L.Settings, 'write', $false), @($L.AuditLog, 'write', $false), @($L.PairingKey, 'write', $false),
        @((Join-Path $L.DataDir 'public'), 'write', $false), @((Join-Path $L.DataDir 'devices'), 'write', $false)
      )
      if (Test-Path -LiteralPath $L.DiagLog) { $checks += , @($L.DiagLog, 'read', $false) }
      foreach ($c in $checks) {
        $path, $verb, $allowed = $c
        if ($verb -eq 'read') { $can = Test-HiveCanRead $path } else { $can = Test-HiveCanWrite $path }
        $word = 'refused'
        if ($can) { $word = 'allowed' }
        if ($can -eq $allowed) { Write-HiveStep 'ok' "$verb $path" $word } else { Write-HiveStep 'problem' "$verb $path" "$word, which it must not be" }
      }
    }
  }

  $door = Get-HiveDoorVerdict $endpoints $ruleScoped $state
  Write-Host ''
  $color = 'Green'
  if ($door -eq 'open') { $color = 'Red'; $script:Failed++ }
  Write-Host ("door: {0}" -f $door.ToUpperInvariant()) -ForegroundColor $color
  Write-Host ("problems: {0}" -f $script:Failed)
  return $door
}

# ---- main ---------------------------------------------------------------------------------------

if ($MyInvocation.InvocationName -ne '.') {
  $here = Split-Path -Parent $PSCommandPath
  if (-not $Settings) { $Settings = Join-Path $here 'desktop-settings.json' }
  if (-not $Binary) { $Binary = Join-Path $here 'hive-desktop.exe' }
  $NetBinary = Join-Path (Split-Path -Parent $Binary) 'hive-desktop-net.exe'
  try {
    switch ($Action) {
      'install' { Invoke-HiveInstall $Settings $Binary $NetBinary $Owner }
      'update' { Invoke-HiveUpdate $Binary $NetBinary }
      'verify' { [void](Invoke-HiveVerify) }
      'off' { Invoke-HiveOff }
      'uninstall' { Invoke-HiveUninstall }
    }
  } catch {
    Write-Host ("hive-desktop: " + $_.Exception.Message) -ForegroundColor Red
    exit 1
  }
  if ($script:Failed) { exit 1 }
  exit 0
}
