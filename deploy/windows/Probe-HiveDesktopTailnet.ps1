<#
.SYNOPSIS
  Read-only probe for the Hive desktop agent's Tailscale reading and packet filters
  (docs/desktop/protocol.md 6.9 and 10.7, open points 6 and 12).

.DESCRIPTION
  Asks Windows and Tailscale what the HiveDesktop service will rely on, and prints only
  names, types, counts and yes/no answers: no device names, addresses, logins or keys.
  It changes nothing: it installs, starts, stops and writes nothing except its own
  report file, and one temporary WFP state dump that it deletes again.

  What it checks:
   1. Who serves tailscaled's local API pipe
      (\\.\pipe\ProtectedPrefix\Administrators\Tailscale\tailscaled): the program path
      and whether it runs as LocalSystem.
   2. The exact requests the service sends (GET /localapi/v0/status and
      GET /localapi/v0/whois?addr=<the PC's own tailnet IPv4>): the HTTP status, the
      framing headers, and the JSON field names and types the device check reads.
   3. Which interface holds the PC's tailnet address, and its network category.
   4. Windows Firewall's state per profile, and its default inbound action.
   5. The WFP sublayers with the highest weight, so the agent's sublayer (weight 65535)
      is known not to sit under a hard permit of someone else's.

  It runs as the captain in a raised PowerShell, not as LocalSystem: whether tailscaled
  lets the service's LocalSystem client in is still settled only at checkpoint 2.

  Run it raised:
    powershell -ExecutionPolicy Bypass -File .\Probe-HiveDesktopTailnet.ps1
  and send back the report file it names at the end.
#>
[CmdletBinding()]
param(
  [string]$Report = (Join-Path $PWD 'hive-desktop-tailnet-probe.txt')
)

$ErrorActionPreference = 'Continue'
$lines = New-Object System.Collections.Generic.List[string]
function Say([string]$text) { $lines.Add($text); Write-Host $text }

$PipeName = 'ProtectedPrefix\Administrators\Tailscale\tailscaled'
$Tailscaled = 'C:\Program Files\Tailscale\tailscaled.exe'

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class HiveProbePipe {
  [DllImport("kernel32.dll", SetLastError = true)]
  public static extern bool GetNamedPipeServerProcessId(IntPtr pipe, out uint pid);
}
'@

function Get-LocalApi([string]$path) {
  # The same bytes the service sends; the answer is read until tailscaled closes.
  $request = "GET $path HTTP/1.1`r`nHost: local-tailscaled.sock`r`nAccept: application/json`r`nConnection: close`r`n`r`n"
  $pipe = New-Object System.IO.Pipes.NamedPipeClientStream('.', $PipeName,
    [System.IO.Pipes.PipeDirection]::InOut, [System.IO.Pipes.PipeOptions]::None,
    [System.Security.Principal.TokenImpersonationLevel]::Identification)
  try {
    $pipe.Connect(5000)
    $serverPid = [uint32]0
    $server = $null
    if ([HiveProbePipe]::GetNamedPipeServerProcessId($pipe.SafePipeHandle.DangerousGetHandle(), [ref]$serverPid)) {
      $server = $serverPid
    }
    $bytes = [System.Text.Encoding]::ASCII.GetBytes($request)
    $pipe.Write($bytes, 0, $bytes.Length)
    $pipe.Flush()
    $buffer = New-Object byte[] 65536
    $out = New-Object System.IO.MemoryStream
    while ($true) {
      $n = $pipe.Read($buffer, 0, $buffer.Length)
      if ($n -le 0) { break }
      $out.Write($buffer, 0, $n)
      if ($out.Length -gt 4MB) { break }
    }
    return @{ Server = $server; Raw = $out.ToArray() }
  } finally {
    $pipe.Dispose()
  }
}

function Find-Bytes([byte[]]$hay, [byte[]]$needle, [int]$from) {
  for ($i = $from; $i -le $hay.Length - $needle.Length; $i++) {
    $ok = $true
    for ($j = 0; $j -lt $needle.Length; $j++) { if ($hay[$i + $j] -ne $needle[$j]) { $ok = $false; break } }
    if ($ok) { return $i }
  }
  return -1
}

function Split-Http([byte[]]$raw) {
  # Chunk sizes count bytes, so the body is decoded as bytes before it becomes text.
  $crlf = [byte[]](13, 10)
  $at = Find-Bytes $raw ([byte[]](13, 10, 13, 10)) 0
  if ($at -lt 0) { return @{ Head = [System.Text.Encoding]::ASCII.GetString($raw); Body = '' } }
  $head = [System.Text.Encoding]::ASCII.GetString($raw, 0, $at)
  $pos = $at + 4
  $body = New-Object System.IO.MemoryStream
  if ($head -match '(?im)^transfer-encoding:\s*chunked') {
    while ($true) {
      $eol = Find-Bytes $raw $crlf $pos
      if ($eol -lt 0) { break }
      $sizeText = [System.Text.Encoding]::ASCII.GetString($raw, $pos, $eol - $pos)
      $size = [Convert]::ToInt32(($sizeText -split ';')[0].Trim(), 16)
      if ($size -eq 0) { break }
      $body.Write($raw, $eol + 2, $size)
      $pos = $eol + 2 + $size + 2
    }
  } else {
    $body.Write($raw, $pos, $raw.Length - $pos)
  }
  return @{ Head = $head; Body = [System.Text.Encoding]::UTF8.GetString($body.ToArray()) }
}

function Describe([string]$label, $object) {
  if ($null -eq $object) { Say "  $label`: (absent)"; return }
  $names = @($object.PSObject.Properties | ForEach-Object {
    $v = $_.Value
    $type = if ($null -eq $v) { 'null' } elseif ($v -is [array]) { "array[$($v.Count)]" } else { $v.GetType().Name }
    "$($_.Name):$type"
  })
  Say "  $label`: $($names -join ', ')"
}

function Want([string]$label, $object, [string[]]$fields) {
  foreach ($f in $fields) {
    $has = ($null -ne $object) -and ($object.PSObject.Properties.Name -contains $f)
    Say ("  {0}.{1}: {2}" -f $label, $f, $(if ($has) { 'present' } else { 'MISSING' }))
  }
}

Say "Hive desktop tailnet probe, $(Get-Date -Format s)"
Say "Windows: $([System.Environment]::OSVersion.VersionString)"
Say ''

# 1 and 2: the pipe and the answers.
Say '1. The local API pipe'
$status = $null
$selfAddr = $null
try {
  $answer = Get-LocalApi '/localapi/v0/status'
  if ($answer.Server) {
    $proc = Get-CimInstance Win32_Process -Filter "ProcessId=$($answer.Server)"
    $owner = Invoke-CimMethod -InputObject $proc -MethodName GetOwner
    Say "  served by: $($proc.ExecutablePath)"
    Say "  is $Tailscaled`: $([string]::Equals($proc.ExecutablePath, $Tailscaled, 'OrdinalIgnoreCase'))"
    Say "  runs as: $($owner.Domain)\$($owner.User)"
  } else {
    Say '  served by: (GetNamedPipeServerProcessId failed)'
  }
  $http = Split-Http $answer.Raw
  Say ''
  Say '2. GET /localapi/v0/status'
  $headLines = $http.Head -split "`r`n"
  Say "  status line: $($headLines[0])"
  Say "  framing: $(@($headLines | Where-Object { $_ -match '^(content-length|transfer-encoding):' }) -join '; ')"
  $status = $http.Body | ConvertFrom-Json
  Describe 'top level' $status
  Want 'Status' $status @('BackendState', 'Self', 'Peer', 'User')
  Say "  BackendState value: $($status.BackendState)"
  Describe 'Self' $status.Self
  Want 'Self' $status.Self @('ID', 'UserID', 'TailscaleIPs', 'DNSName', 'HostName')
  $peers = @()
  if ($status.Peer) { $peers = @($status.Peer.PSObject.Properties | ForEach-Object { $_.Value }) }
  Say "  peers: $($peers.Count)"
  if ($peers.Count -gt 0) {
    Describe 'a peer' $peers[0]
    Want 'Peer' $peers[0] @('ID', 'UserID', 'TailscaleIPs', 'DNSName', 'CurAddr', 'Relay')
    $fields = @{}
    foreach ($p in $peers) { foreach ($n in $p.PSObject.Properties.Name) { $fields[$n] = $true } }
    Say "  fields seen on any peer: $(@($fields.Keys | Sort-Object) -join ', ')"
    Say "  peers with Tags: $(@($peers | Where-Object { $_.Tags }).Count); with ShareeNode: $(@($peers | Where-Object { $_.ShareeNode }).Count); with PeerRelay: $(@($peers | Where-Object { $_.PeerRelay }).Count)"
  }
  if ($status.User) {
    $u = @($status.User.PSObject.Properties | ForEach-Object { $_.Value })
    if ($u.Count -gt 0) { Describe 'a User entry' $u[0] }
  }
  $selfAddr = @($status.Self.TailscaleIPs | Where-Object { $_ -match '^\d+\.\d+\.\d+\.\d+$' })[0]
} catch {
  Say "  FAILED: $($_.Exception.Message)"
}

Say ''
Say '   GET /localapi/v0/whois?addr=<the PC''s own tailnet IPv4>'
if ($selfAddr) {
  try {
    $http = Split-Http (Get-LocalApi "/localapi/v0/whois?addr=$selfAddr").Raw
    Say "  status line: $(($http.Head -split "`r`n")[0])"
    $whois = $http.Body | ConvertFrom-Json
    Describe 'top level' $whois
    Describe 'Node' $whois.Node
    Want 'Node' $whois.Node @('StableID', 'User', 'Name', 'Addresses')
    Say "  Node.Addresses forms: $(@($whois.Node.Addresses | ForEach-Object { if ($_ -match '/(\d+)$') { "/$($Matches[1])" } else { 'no prefix' } }) -join ', ')"
    Describe 'UserProfile' $whois.UserProfile
    Want 'UserProfile' $whois.UserProfile @('ID', 'LoginName')
    Say "  UserProfile.ID equals Node.User: $($whois.UserProfile.ID -eq $whois.Node.User)"
  } catch {
    Say "  FAILED: $($_.Exception.Message)"
  }
} else {
  Say '  skipped: no tailnet IPv4 address from the status'
}

# 3: the interface.
Say ''
Say '3. The interface holding the tailnet address'
if ($selfAddr) {
  $ip = Get-NetIPAddress -IPAddress $selfAddr -ErrorAction SilentlyContinue
  if ($ip) {
    $adapter = Get-NetAdapter -InterfaceIndex $ip.InterfaceIndex -ErrorAction SilentlyContinue
    Say "  alias: $($ip.InterfaceAlias); description: $($adapter.InterfaceDescription); status: $($adapter.Status)"
    $netProfile = Get-NetConnectionProfile -InterfaceIndex $ip.InterfaceIndex -ErrorAction SilentlyContinue
    Say "  network category: $($netProfile.NetworkCategory)"
  } else {
    Say '  no interface holds it'
  }
}

# 4: Windows Firewall.
Say ''
Say '4. Windows Firewall'
Get-NetFirewallProfile | ForEach-Object {
  Say "  $($_.Name): enabled $($_.Enabled), default inbound $($_.DefaultInboundAction), default outbound $($_.DefaultOutboundAction)"
}
$left = @(Get-NetFirewallRule -DisplayName 'Hive Desktop net helper (armed)' -ErrorAction SilentlyContinue)
Say "  rules named 'Hive Desktop net helper (armed)': $($left.Count) (0 expected while not armed)"

# 5: WFP sublayers.
Say ''
Say '5. WFP sublayers, highest weight first'
$dump = Join-Path $env:TEMP ("hive-wfp-{0}.xml" -f [guid]::NewGuid())
try {
  & netsh.exe wfp show state file="$dump" | Out-Null
  [xml]$state = Get-Content -LiteralPath $dump -Raw
  $subs = @($state.SelectNodes('//sublayers/item') | ForEach-Object {
    [pscustomobject]@{ Name = $_.displayData.name; Weight = [int]$_.weight }
  } | Sort-Object Weight -Descending)
  Say "  sublayers: $($subs.Count)"
  $subs | Select-Object -First 8 | ForEach-Object { Say "  $($_.Weight)  $($_.Name)" }
  Say "  others at 65535: $(@($subs | Where-Object { $_.Weight -eq 65535 }).Count)"
} catch {
  Say "  FAILED: $($_.Exception.Message)"
} finally {
  Remove-Item -LiteralPath $dump -ErrorAction SilentlyContinue
}

$lines | Set-Content -LiteralPath $Report -Encoding UTF8
Write-Host ''
Write-Host "Report written to $Report"
