<#
.SYNOPSIS
  Plain-assert tests for the pure helpers inside HiveDesktop.ps1.

.DESCRIPTION
  Loads only the function definitions from the syntax tree; no step of the script runs and
  nothing on the machine changes. Runs on pwsh (Linux CI) and Windows PowerShell 5.1.

  Run: pwsh -NoProfile -File deploy/windows/tests/Test-HiveDesktop.ps1
  With HIVE_DESKTOP_KEY_OUT set, also writes one generated identity key pair there (as
  "private public"), so tests/test_windows_deploy.py can check the public half.
#>
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 2.0

$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$scriptPath = Join-Path (Split-Path -Parent $here) 'HiveDesktop.ps1'
$samplePath = Join-Path (Split-Path -Parent $here) 'desktop-settings.json'

$tokens = $null; $errors = $null
$ast = [System.Management.Automation.Language.Parser]::ParseFile($scriptPath, [ref]$tokens, [ref]$errors)
if ($errors.Count -gt 0) { throw "parse errors in HiveDesktop.ps1: $($errors | ForEach-Object { $_.Message })" }
foreach ($stmt in $ast.EndBlock.Statements) {
  if ($stmt -is [System.Management.Automation.Language.FunctionDefinitionAst]) {
    . ([scriptblock]::Create($stmt.Extent.Text))
  }
}
$script:SidSystem = 'S-1-5-18'
$script:SidAdmins = 'S-1-5-32-544'

$script:failures = 0
$script:passes = 0
function Assert-Equal($Expected, $Actual, [string]$Message) {
  if ([string]$Expected -ceq [string]$Actual) { $script:passes++ }
  else { $script:failures++; Write-Output "FAIL: $Message`n  expected: $Expected`n  actual:   $Actual" }
}
function Assert-True($Value, [string]$Message) { Assert-Equal 'True' ([string][bool]$Value) $Message }
function Assert-False($Value, [string]$Message) { Assert-Equal 'False' ([string][bool]$Value) $Message }

$SID = 'S-1-5-21-1004336348-1177238915-682003330-1001'

# ---- the captain's SID: the agent's own rule ----------------------------------------------------
Assert-True (Test-HiveUserSid $SID) 'a user account SID is accepted'
foreach ($bad in @('', 'S-1-1-0', 'S-1-5-18', 'S-1-5-32-544', 'S-1-5-21-1-2-3', 'S-1-5-21-1-2-3-4-5',
    "$SID)(A;;FA;;;WD", 'S-1-5-21-1-2-3-4294967296', 's-1-5-21-1-2-3-4', 'S-1-5-21-1-2-3-a', 'S-1-5-21--2-3-4')) {
  Assert-False (Test-HiveUserSid $bad) "SID refused: '$bad'"
}
Assert-True (Test-HiveUserSid 'S-1-5-21-1-2-3-4294967295') 'the largest 32-bit number is accepted'

# ---- access rules ------------------------------------------------------------------------------
$f = Get-HiveDesktopFolderSddl $SID
Assert-Equal "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FR;;;$SID)" $f['pairing'] 'pairing folder: the captain reads'
Assert-Equal 'D:P(A;OICI;FA;;;SY)(A;OICI;FR;;;BA)' $f['secret'] 'secret folder: administrators only read'
Assert-Equal 'config,devices,secret,pairing,public' (($f.Keys | Where-Object { $_ }) -join ',') 'the folders of protocol.md 10.3'
foreach ($k in $f.Keys) { Assert-True ($f[$k].StartsWith('D:P(')) "folder '$k' inherits nothing" }
$threw = $false
try { Get-HiveDesktopFolderSddl 'S-1-1-0' | Out-Null } catch { $threw = $true }
Assert-True $threw 'folder rules refuse a SID that is not a user account'

# Rules read back from Windows are compared by what they mean, not by their text.
$pairing = $f['pairing']
Assert-True (Test-HiveSameAccess $pairing $pairing) 'the rules written are the rules wanted'
Assert-True (Test-HiveSameAccess ($pairing -replace '^D:P', 'D:PAI') $pairing) 'a protected list read back as D:PAI is the same'
Assert-True (Test-HiveSameAccess ($pairing -replace '^D:P', 'D:PAR') $pairing) 'D:PAR is the same'
Assert-True (Test-HiveSameAccess ($pairing -replace '^D:P', 'D:PARAI') $pairing) 'D:PARAI is the same'
Assert-False (Test-HiveSameAccess ($pairing -replace '^D:P', 'D:AI') $pairing) 'a list that inherits is not the same'
Assert-False (Test-HiveSameAccess ($pairing -replace '^D:P', 'D:') $pairing) 'an unprotected list is not the same'
Assert-False (Test-HiveSameAccess ($pairing + '(A;OICI;FR;;;WD)') $pairing) 'an extra entry is not the same'
Assert-False (Test-HiveSameAccess ($pairing -replace '\(A;OICI;FR;;;S-1-5-21[^)]*\)', '') $pairing) 'a missing entry is not the same'
Assert-False (Test-HiveSameAccess ($pairing -replace 'FR;;;S-1', 'FA;;;S-1') $pairing) 'a wider right is not the same'
Assert-False (Test-HiveSameAccess ($pairing -replace '\(A;OICI;FA;;;SY\)', '(A;OICI;FA;;;SY)(A;OICI;FA;;;SY)') $pairing) 'a repeated entry is not the same'
# What a windows-latest runner read back after the first rehearsed install: a folder's
# entries in Windows' own order, and the built-in Administrator (the runner's account) as LA.
$admin = 'S-1-5-21-3844424287-2097225502-1594716964-500'
$fa = Get-HiveDesktopFolderSddl $admin
Assert-True (Test-HiveSameAccess 'D:PAI(A;;0x1200a9;;;WD)(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)' $fa['']) 'the data folder read back in Windows order is the same'
Assert-True (Test-HiveSameAccess 'D:PAI(A;OICI;FR;;;WD)(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)' $fa['public']) 'the public folder read back in Windows order is the same'
Assert-True (Test-HiveSameAccess 'D:PAI(A;OICI;0x1200a9;;;WD)(A;OICI;FA;;;SY)(A;OICI;0x1200a9;;;LS)(A;OICI;FA;;;BA)' (Get-HiveProgramSddl)) 'the program folder read back in Windows order is the same'
Assert-True (Test-HiveSameAccess 'D:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FR;;;LA)' $fa['pairing']) 'a built-in Administrator captain read back as LA is the same'
Assert-True (Test-HiveSameAccess $fa['pairing'] $fa['pairing']) 'a built-in Administrator captain read back by SID is the same'
Assert-False (Test-HiveSameAccess 'D:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FR;;;LA)' $pairing) 'LA is not a captain with another account'
Assert-False (Test-HiveSameAccess 'D:PAI(A;OICI;FA;;;WD)(A;OICI;FA;;;SY)(A;OICI;FR;;;BA)' $fa['public']) 'the same rights on other accounts are not the same'
Assert-False (Test-HiveSameAccess '' $pairing) 'no rules are not the same'
Assert-False (Test-HiveSameAccess '(unreadable: access denied)' $pairing) 'unreadable rules are not the same'
Assert-False (Test-HiveSameAccess 'D:NO_ACCESS_CONTROL' 'D:NO_ACCESS_CONTROL') 'a list with no access control is never accepted'
Assert-True (Test-HiveSameAccess ((Get-HiveProgramSddl) -replace '^D:P', 'D:PAI') (Get-HiveProgramSddl)) 'the program folder read back as D:PAI is the same'

$svc = Get-HiveDesktopServiceSddl $SID
Assert-True (Test-HiveSameAccess $svc $svc) 'the service rules as sc.exe sdshow prints them'
Assert-True (Test-HiveSameAccess ($svc -replace '^D:', 'D:AI') $svc) 'service rules with AI set are the same'
Assert-False (Test-HiveSameAccess ($svc -replace 'S:.*$', '') $svc) 'service rules without the audit list are not the same'
Assert-False (Test-HiveSameAccess ($svc -replace '^D:', 'D:P') $svc) 'protected service rules are not the same'
Assert-Equal 0 @(Get-HiveServiceSddlProblems $svc $SID).Count 'the installed service rules have no problem'
$default = 'D:(A;;CCLCSWRPWPDTLOCRRC;;;SY)(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;BA)(A;;CCLCSWLOCRRC;;;IU)(A;;CCLCSWLOCRRC;;;SU)S:(AU;FA;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;WD)'
$p = @(Get-HiveServiceSddlProblems $default $SID)
Assert-Equal 3 $p.Count 'Windows default rules: interactive and service users allowed, captain missing'
Assert-True ($p -join ';' -match 'IU') 'the interactive users entry is named'
$p = @(Get-HiveServiceSddlProblems ($svc -replace 'CR(RC;;;S-1-5-21)', '$1') $SID)
Assert-Equal "the captain's account lacks CR" ($p -join ';') 'a captain who cannot arm is a problem'
$p = @(Get-HiveServiceSddlProblems ($svc -replace 'CCLCRPWP', 'CCDCLCRPWP') $SID)
Assert-Equal "the captain's account has DC" ($p -join ';') 'a captain who can change the service is a problem'
$svcAdmin = Get-HiveDesktopServiceSddl $admin
$svcLa = $svcAdmin.Replace($admin, 'LA')
Assert-True (Test-HiveSameAccess $svcLa $svcAdmin) 'service rules naming a built-in Administrator captain as LA are the same'
Assert-Equal 0 @(Get-HiveServiceSddlProblems $svcLa $admin).Count 'a built-in Administrator captain shown as LA has no problem'
Assert-Equal 2 @(Get-HiveServiceSddlProblems $svcLa $SID).Count 'LA is not a captain with another account: an extra account, and the captain missing'
Assert-Equal 'the service has no access rules to read' (@(Get-HiveServiceSddlProblems '' $SID) -join ';') 'empty rules'
Assert-True (Test-HiveRightsHave 'CCLCRP' 'LC') 'rights are read in pairs'
Assert-False (Test-HiveRightsHave 'CCLCRP' 'CL') 'a pair is not read across a boundary'

# ---- settings ----------------------------------------------------------------------------------
$sampleText = [System.IO.File]::ReadAllText($samplePath)
$sample = $sampleText | ConvertFrom-Json
Assert-Equal '' (@(Get-HiveDesktopSettingsProblems $sample) -join '; ') 'the shipped settings are good'
Assert-Equal 'pc.example.ts.net' (Get-HiveOriginHost 'https://pc.example.ts.net:8446') 'origin host'
Assert-Equal 'pc.example.ts.net' (Get-HiveOriginHost 'https://pc.example.ts.net') 'origin host without a port'
foreach ($o in @('http://pc.example.ts.net', 'https://pc.example.ts.net/', 'https://PC.example.ts.net', 'https://pc.example.ts.net:8446/x', 'https://')) {
  Assert-Equal '' ([string](Get-HiveOriginHost $o)) "not an origin: $o"
}
$broken = @(
  @('"v": 1', '"v": 2'),
  @('https://', 'http://'),
  @('127.0.0.1', '100.64.0.1'),
  @('C:\\Windows\\System32\\notepad.exe', 'notepad.exe'),
  @('"v": 1,', '"v": 1, "extra": 0,'),
  @('"rp_id": "pc.example.ts.net"', '"rp_id": "evil"'),
  @('"rp_id": "pc.example.ts.net"', '"rp_id": "pc.example.ts.net:8446"'),
  @('"port": 48446', '"port": 0'),
  @('"port": 48446', '"port": "48446"'),
  @('"desk": "127.0.0.1:8480"', '"desk": "127.0.0.1"'),
  @('"desk": "127.0.0.1:8480"', '"desk": "127.0.0.1:99999"'),
  @('"elevate": true', '"elevate": "yes"'),
  @('"args": "--cd ~"', '"args": "--cd ~\u0007"'),
  @('"label": "Notepad"', '"label": ""'),
  @('"label": "Notepad"', '"label": "A label that is far longer than 32 bytes"'),
  @('"label": "Notepad"', '"label": "Notepad", "path": "x"'),
  @('C:\\Windows\\explorer.exe', 'C:\\Win\"dows\\explorer.exe'),
  @('"v": 1,', '"v": 1, "owner_sid": "S-1-5-18",')
)
foreach ($b in $broken) {
  $text = $sampleText.Replace($b[0], $b[1])
  Assert-True ($text -ne $sampleText) "the mutation applies: $($b[1])"
  Assert-True (@(Get-HiveDesktopSettingsProblems ($text | ConvertFrom-Json)).Count -gt 0) "refused: $($b[0]) -> $($b[1])"
}
$many = $sample.PSObject.Copy()
$many.apps = @(1..17 | ForEach-Object { [pscustomobject]@{ label = "App $_"; program = 'C:\Windows\System32\notepad.exe' } })
Assert-Equal 'at most 16 apps' (@(Get-HiveDesktopSettingsProblems $many) -join ';') '17 apps are refused'
$withSid = ($sampleText.Replace('"v": 1,', "`"v`": 1, `"owner_sid`": `"$SID`",")) | ConvertFrom-Json
Assert-Equal '' (@(Get-HiveDesktopSettingsProblems $withSid) -join ';') 'an owner_sid in the file is allowed'
$noPort = ($sampleText.Replace('"port": 48446,', '')) | ConvertFrom-Json
Assert-Equal '' (@(Get-HiveDesktopSettingsProblems $noPort) -join ';') 'port may be left out'
Assert-Equal 'missing key: desk' (@(Get-HiveDesktopSettingsProblems ($sampleText.Replace('"desk": "127.0.0.1:8480",', '') | ConvertFrom-Json)) -join ';') 'desk is required'

$json = ConvertTo-HiveDesktopSettingsJson $sample $SID
$back = $json | ConvertFrom-Json
Assert-Equal $SID $back.owner_sid 'the written settings carry the captain'
Assert-Equal '' (@(Get-HiveDesktopSettingsProblems $back) -join ';') 'the written settings pass the same check'
Assert-Equal ($sample.apps | ConvertTo-Json -Depth 4 -Compress) ($back.apps | ConvertTo-Json -Depth 4 -Compress) 'apps are kept as they were'
Assert-Equal 'v,origin,rp_id,port,desk,admin_shell,wsl,apps,owner_sid' (($back.PSObject.Properties | ForEach-Object { $_.Name }) -join ',') 'keys keep their order'
Assert-Equal 48446 (ConvertTo-HiveDesktopSettingsJson $noPort $SID | ConvertFrom-Json).port 'a missing port is written as 48446'

# ---- keys --------------------------------------------------------------------------------------
$k = New-HiveIdentityKey
Assert-True ($k.Private -cmatch '^[0-9a-f]{64}$') 'identity.key is 64 lower-case hex digits'
Assert-True ($k.Public -cmatch '^04[0-9a-f]{128}$') 'identity.pub is an uncompressed point'
Assert-True (Test-HiveKeyText $k.Private) 'the key file passes the agent''s rule'
Assert-True (Test-HiveIdentityPubText ($k.Public + "`n")) 'identity.pub with its line end passes the desk''s rule'
Assert-False (Test-HiveIdentityPubText $k.Public) 'identity.pub needs its line end'
Assert-True ($k.Private -ne (New-HiveIdentityKey).Private) 'two keys differ'
if ($env:HIVE_DESKTOP_KEY_OUT) { [System.IO.File]::WriteAllText($env:HIVE_DESKTOP_KEY_OUT, "$($k.Private) $($k.Public)") }
$pk = New-HivePairingKey
Assert-True ($pk -cmatch '^[0-9a-f]{64}$') 'pairing.key is 64 hex digits'
Assert-True (Test-HiveKeyText "  $pk`r`n") 'white space around a key is allowed'
Assert-False (Test-HiveKeyText ($pk.Substring(2))) 'a short key is refused'
Assert-False (Test-HiveKeyText '') 'an empty key is refused'
Assert-Equal '000102ff' (ConvertTo-HiveHex ([byte[]](0, 1, 2, 255))) 'hex'
Assert-Equal '0001ff' (ConvertTo-HiveHex (ConvertTo-HiveFixedBytes ([byte[]](1, 255)) 3)) 'left-padded to the field'

# The program folder: LOCAL SERVICE (the net helper) and everyone read and run; only
# SYSTEM and administrators write (protocol.md 10.3).
Assert-Equal 'D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;WD)(A;OICI;0x1200a9;;;LS)' (Get-HiveProgramSddl) 'program folder rules'
# The net helper's account is named by no private folder (protocol.md, the net helper rights).
foreach ($v in (Get-HiveDesktopFolderSddl 'S-1-5-21-1-2-3-1001').Values) { Assert-False ($v -match ';;;(LS|WD|AU|BU)\)' -and $v -notmatch '^D:P\(A;OICI;FA;;;SY\)\(A;OICI;FA;;;BA\)\((A;;0x1200a9;;;WD|A;OICI;FR;;;WD)\)$') "no wide reader: $v" }

# The folder-rules map's '' is the data folder itself, joined without Join-Path (Windows
# PowerShell 5.1 refuses an empty child path).
$lay = Get-HiveDesktopLayout
Assert-Equal 'C:\ProgramData\HiveDesktop' (Get-HiveDataFolder $lay '') 'the data folder itself'
Assert-Equal 'C:\ProgramData\HiveDesktop\pairing' (Get-HiveDataFolder $lay 'pairing') 'a data subfolder'

# ---- the door ----------------------------------------------------------------------------------
Assert-True (Test-HiveTailnetAddress '100.64.0.1') 'start of the tailnet range'
Assert-True (Test-HiveTailnetAddress '100.127.255.254') 'end of the tailnet range'
foreach ($a in @('100.128.0.1', '100.63.255.255', '0.0.0.0', '127.0.0.1', '192.168.1.5', '::', 'fd7a:115c:a1e0::1', 'x')) {
  Assert-False (Test-HiveTailnetAddress $a) "outside the tailnet: $a"
}
$tail = [pscustomobject]@{ LocalAddress = '100.101.102.103' }
$any = [pscustomobject]@{ LocalAddress = '0.0.0.0' }
Assert-Equal 'shut' (Get-HiveDoorVerdict @() $true 'idle') 'nothing bound: shut'
Assert-Equal 'shut' (Get-HiveDoorVerdict @() $false '') 'nothing bound, no rule: shut'
Assert-Equal 'tailnet-only' (Get-HiveDoorVerdict @($tail) $true 'live') 'bound on the tailnet address while live'
Assert-Equal 'open' (Get-HiveDoorVerdict @($tail) $false 'live') 'no scoped rule: open'
Assert-Equal 'open' (Get-HiveDoorVerdict @($tail, $any) $true 'live') 'bound on every address: open'
Assert-Equal 'open' (Get-HiveDoorVerdict @($tail) $true 'idle') 'bound while the agent says idle: open'

# The service's armed rule (protocol.md, Tailscale and the packet filters), as Get-HiveRuleView reads it.
$net = 'C:\Program Files\Hive\Desktop\hive-desktop-net.exe'
$rule = [pscustomobject]@{ Direction = 'Inbound'; Action = 'Allow'; Enabled = 'True'; Protocol = 'UDP'; LocalPort = @('48446')
  RemoteAddress = @('100.101.102.104', '100.70.1.2/255.255.255.255'); Program = $net; Profile = 'Any' }
Assert-Equal '' (@(Get-HiveArmedRuleProblems $rule $net 48446) -join ';') 'the armed rule: the enrolled devices only'
$range = $rule.PSObject.Copy(); $range.RemoteAddress = @('100.64.0.0/255.192.0.0')
Assert-Equal '' (@(Get-HiveArmedRuleProblems $range $net 48446) -join ';') 'the tailnet range is inside the tailnet'
$wide = $rule.PSObject.Copy(); $wide.RemoteAddress = @('Any')
Assert-Equal "rule RemoteAddress has 'Any', outside the tailnet" (@(Get-HiveArmedRuleProblems $wide $net 48446) -join ';') 'a rule open to any address'
$lan = $rule.PSObject.Copy(); $lan.RemoteAddress = @('100.101.102.104', '192.168.1.0/255.255.255.0', 'LocalSubnet')
Assert-Equal "rule RemoteAddress has '192.168.1.0/255.255.255.0,LocalSubnet', outside the tailnet" (@(Get-HiveArmedRuleProblems $lan $net 48446) -join ';') 'a rule open to the home network'
$none = $rule.PSObject.Copy(); $none.RemoteAddress = @()
Assert-Equal 'rule RemoteAddress is empty' (@(Get-HiveArmedRuleProblems $none $net 48446) -join ';') 'no remote address'
$other = $rule.PSObject.Copy(); $other.Program = 'C:\Program Files\Hive\Desktop\hive-desktop.exe'
Assert-Equal 1 @(Get-HiveArmedRuleProblems $other $net 48446).Count 'for the wrong program'
$tcp = $rule.PSObject.Copy(); $tcp.Protocol = 'Any'; $tcp.LocalPort = @('Any')
Assert-Equal 2 @(Get-HiveArmedRuleProblems $tcp $net 48446).Count 'any protocol, any port'
foreach ($e in @('100.64.0.0/10', '100.64.0.1', '100.64.0.1/32', '100.127.255.254/255.255.255.255')) { Assert-True (Test-HiveTailnetRemote $e) "tailnet remote: $e" }
foreach ($e in @('Any', 'LocalSubnet', '100.64.0.0/9', '100.64.0.0/255.128.0.0', '0.0.0.0/0', '100.128.0.1', '10.0.0.1/32', '')) { Assert-False (Test-HiveTailnetRemote $e) "not a tailnet remote: $e" }

$listen = @([pscustomobject]@{ OwningProcess = 7 }, [pscustomobject]@{ OwningProcess = 9 })
Assert-Equal 0 @(Select-HiveOwnedBy $listen @()).Count 'no agent process: no agent listener'
Assert-Equal 0 @(Select-HiveOwnedBy @() @([pscustomobject]@{ Id = 7 })).Count 'no listener: none of the agent'
Assert-Equal '9' ((Select-HiveOwnedBy $listen @([pscustomobject]@{ Id = 9 }, [pscustomobject]@{ Id = 3 }) | ForEach-Object { $_.OwningProcess }) -join ',') 'the listener of an agent process'

# ---- Set-HiveFolder: a data folder someone else made is refused, not taken over --------------------
# The real function runs; only the disk is pretend: one folder that is already there, with an
# owner and rules, and a record of every rule written to it.
$script:diskOwner = ''
$script:diskAccess = ''
$script:written = @()
$script:pretendDisk = {
  function Test-Path { param([string]$LiteralPath, [string]$PathType) $true }
  function New-Item { throw 'the folder is already there: nothing is made' }
  function Get-Acl {
    param([string]$LiteralPath)
    $o = [pscustomobject]@{ Owner = $script:diskOwner; Access = $script:diskAccess }
    $o | Add-Member -MemberType ScriptMethod -Name GetSecurityDescriptorSddlForm -Value {
      param($Sections)
      if ($Sections -eq [System.Security.AccessControl.AccessControlSections]::Owner) { $this.Owner } else { $this.Access }
    }
    $o
  }
  function New-Object {
    param([string]$TypeName)
    $o = [pscustomobject]@{ Text = '' }
    $o | Add-Member -MemberType ScriptMethod -Name SetSecurityDescriptorSddlForm -Value { param($Text, $Sections) $this.Text = $Text }
    $o
  }
  function Set-Acl { param([string]$LiteralPath, $AclObject) $script:written += $AclObject.Text }
}
. $script:pretendDisk
$devicesRule = (Get-HiveDesktopFolderSddl $SID)['devices']
$devicesPath = 'C:\ProgramData\HiveDesktop\devices'

$script:diskOwner = "O:$SID"; $script:diskAccess = 'D:AI(A;OICIID;0x1301bf;;;BU)'; $script:written = @()
$stopped = ''
try { [void](Set-HiveFolder $devicesPath $devicesRule -Data) } catch { $stopped = $_.Exception.Message }
Assert-True ($stopped.Contains($devicesPath) -and $stopped.Contains($SID)) "a data folder another account made is refused: $stopped"
Assert-Equal 0 $script:written.Count 'and its owner and rules are left as found, for the owners check to see'

$script:diskOwner = 'O:BA'; $script:diskAccess = $devicesRule; $script:written = @()
$stopped = ''
$changed = $null
try { $changed = Set-HiveFolder $devicesPath $devicesRule -Data } catch { $stopped = $_.Exception.Message }
Assert-Equal '' $stopped 'a data folder owned by administrators is used, as on a second install'
Assert-False $changed 'and with its rules already on it nothing is written'
Assert-Equal 0 $script:written.Count 'no rule is put on it again'

$script:diskOwner = 'O:SY'; $script:diskAccess = $devicesRule; $script:written = @()
$stopped = ''
try { [void](Set-HiveFolder $devicesPath $devicesRule -Data) } catch { $stopped = $_.Exception.Message }
Assert-Equal '' $stopped 'a data folder owned by SYSTEM is not refused'
Assert-Equal "O:BA$devicesRule" ($script:written -join ';') 'and is given to administrators, with its rules'
foreach ($f in @('Test-Path', 'New-Item', 'Get-Acl', 'New-Object', 'Set-Acl')) { Remove-Item -LiteralPath "function:\$f" }

# ---- install: the data folder is checked again once it is made and locked down ------------------
# Invoke-HiveInstall runs for real; only what touches Windows is replaced, by a pretend
# disk that records each folder's rules and who owns what. Nothing on the machine changes.
$script:Failed = 0
$script:log = New-Object System.Collections.Generic.List[string]
$script:fakeRules = @{}
$script:fakeForeign = @()
$script:plantIn = ''
$script:refuse = ''
$script:premade = ''
function Reset-FakeDisk { $script:log.Clear(); $script:fakeRules = @{}; $script:fakeForeign = @(); $script:plantIn = ''; $script:refuse = ''; $script:premade = ''; $script:written = @() }
function Assert-HiveRaised { }
function Resolve-HiveOwnerSid([string]$Owner) { $SID }
function Get-HiveBinaryCheck([string]$Exe) { [pscustomobject]@{ Hash = 'aa'; Version = 'hive-desktop 0.0.0' } }
function Get-HiveNetCheck([string]$NetExe) { [pscustomobject]@{ Hash = 'bb' } }
function Get-Service { }
function Test-HiveSameFile([string]$From, [string]$To) { $true }
function Install-HiveProgram($L, [string]$Exe, [string]$NetExe) { 'unchanged' }
$realSetHiveFolder = $ast.EndBlock.Statements | Where-Object { $_ -is [System.Management.Automation.Language.FunctionDefinitionAst] -and $_.Name -eq 'Set-HiveFolder' }
. ([scriptblock]::Create(($realSetHiveFolder.Extent.Text -replace '^function Set-HiveFolder\b', 'function Set-HiveFolderReal')))
function Set-HiveFolder([string]$Path, [string]$Sddl, [switch]$Data) {
  if ($script:refuse -and $Path.EndsWith($script:refuse)) { throw 'access denied' }
  if ($script:premade -and $Path.EndsWith($script:premade)) {
    # Another account made this folder in the moment the data folder had only the rule it
    # inherits. The real Set-HiveFolder meets it on the pretend disk; when it refuses the
    # folder, the folder goes on being owned by that account, which the owners check sees.
    $script:diskOwner = "O:$SID"; $script:diskAccess = 'D:AI(A;OICIID;0x1301bf;;;BU)'
    . $script:pretendDisk
    try { [void](Set-HiveFolderReal $Path $Sddl -Data:$Data) } catch { $script:fakeForeign += "$Path (owner $SID)"; throw }
  }
  if ($script:plantIn -and $Path.EndsWith($script:plantIn) -and -not $script:fakeRules.ContainsKey($Path)) {
    # The folder exists with the rule it inherits until its own is put on it: another
    # account makes a file in it in that moment, and goes on owning the file.
    $script:fakeForeign += "$Path\devices.json (owner $SID)"
  }
  $script:fakeRules[$Path] = $Sddl
  $script:log.Add("lock $Path")
  $true
}
function Install-HiveKeys($L, [string]$OwnerSid) {
  [void](Set-HiveFolder (Get-HiveDataFolder $L 'secret') (Get-HiveDesktopFolderSddl $OwnerSid)['secret'] -Data)
  $script:log.Add('keys')
  @('unchanged', 'identity and pairing keys kept')
}
function Get-HiveSddl([string]$Path) {
  if (-not $script:fakeRules.ContainsKey($Path)) { throw "no such folder: $Path" }
  $script:fakeRules[$Path]
}
function Get-HiveForeignOwners([string]$Root) { $script:log.Add('owners'); $script:fakeForeign }
function Write-HiveTextFile([string]$Path, [string]$Text) { $script:log.Add('write') }
function Install-HiveService($L, [string]$OwnerSid) { $script:log.Add('service'); 'unchanged' }
function Remove-HiveOtherRules($L) { 'unchanged' }
function Start-HiveService($L, [string]$Reload = '') { $script:log.Add('start'); 'ok' }
function Invoke-HiveVerify { 'shut' }

Reset-FakeDisk
$script:plantIn = 'devices'
$stopped = ''
try { Invoke-HiveInstall $samplePath 'hive-desktop.exe' 'hive-desktop-net.exe' '' } catch { $stopped = $_.Exception.Message }
Assert-True ($stopped.Contains('devices.json') -and $stopped.Contains("owner $SID")) "a file planted while a folder was being made stops the install: $stopped"
Assert-Equal 6 @($script:log | Where-Object { $_.StartsWith('lock ') }).Count 'every data folder was made and locked down'
$lastOwners = $script:log.LastIndexOf('owners')
$lastLock = [Math]::Max($script:log.LastIndexOf('keys'), $script:log.FindLastIndex([Predicate[string]] { param($e) $e.StartsWith('lock ') }))
Assert-True ($lastOwners -gt $lastLock) 'the owners are checked after the last folder and the keys are locked down'
Assert-Equal 'owners' $script:log[0] 'and before anything is touched, as on a second install'
foreach ($later in @('write', 'service', 'start')) { Assert-False ($script:log -contains $later) "after the planted file nothing more is done: $later" }

Reset-FakeDisk
$script:refuse = 'public'
$stopped = ''
try { Invoke-HiveInstall $samplePath 'hive-desktop.exe' 'hive-desktop-net.exe' '' } catch { $stopped = $_.Exception.Message }
Assert-True ($stopped.Contains((Get-HiveDataFolder $lay 'public'))) "a folder that could not be locked down stops the install: $stopped"
foreach ($later in @('write', 'service', 'start')) { Assert-False ($script:log -contains $later) "after a folder without its rules nothing more is done: $later" }

Reset-FakeDisk
$script:premade = 'devices'
$stopped = ''
try { Invoke-HiveInstall $samplePath 'hive-desktop.exe' 'hive-desktop-net.exe' '' } catch { $stopped = $_.Exception.Message }
Assert-True ($stopped.Contains("$devicesPath (owner $SID) is not owned by SYSTEM or administrators")) "a data folder another account made first stops the install: $stopped"
Assert-False ($script:log -contains "lock $devicesPath") 'that folder is not taken over'
Assert-Equal 0 $script:written.Count 'and no owner or rule is written to it'
foreach ($later in @('write', 'service', 'start')) { Assert-False ($script:log -contains $later) "after the refused folder nothing more is done: $later" }

Reset-FakeDisk
$rules = Get-HiveDesktopFolderSddl $SID
foreach ($k in $rules.Keys) { [void](Set-HiveFolder (Get-HiveDataFolder $lay $k) $rules[$k]) }
Assert-Equal 0 @(Get-HiveDataFolderProblems $lay $SID).Count 'locked-down folders with no other owner are safe to use'
$script:fakeRules[(Get-HiveDataFolder $lay 'config')] = 'D:AI(A;OICIID;FA;;;SY)(A;OICIID;0x1301bf;;;BU)'
Assert-Equal 1 @(Get-HiveDataFolderProblems $lay $SID).Count 'a folder still on its inherited rules is not'

# ---- uninstall: a link inside the data folder is deleted, never followed ------------------------
# The real Remove-HiveDataFolder runs on a real folder under the temp folder; only takeown
# and icacls are pretend, and note whether a link was still there when they ran.
$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ('hive-test-' + [guid]::NewGuid().ToString('N'))
$data = Join-Path $tmp 'data'
$target = Join-Path $tmp 'target'
$beyond = Join-Path $tmp 'beyond'
$linkType = if ($env:OS -eq 'Windows_NT') { 'Junction' } else { 'SymbolicLink' }
foreach ($d in @((Join-Path $data 'devices'), $target, $beyond)) { [void](New-Item -ItemType Directory -Path $d -Force) }
[System.IO.File]::WriteAllText((Join-Path (Join-Path $data 'devices') 'devices.json'), '{}')
[System.IO.File]::WriteAllText((Join-Path $target 'kept.txt'), 'kept')
[System.IO.File]::WriteAllText((Join-Path $beyond 'kept.txt'), 'kept')
$planted = @((Join-Path $data 'link'), (Join-Path (Join-Path $data 'devices') 'link'))
foreach ($p in $planted) { [void](New-Item -ItemType $linkType -Path $p -Target $target) }
$inner = Join-Path $target 'inner'
[void](New-Item -ItemType $linkType -Path $inner -Target $beyond)
$script:tookBack = @()
function Test-PlantedLink { @($planted | Where-Object { Test-Path -LiteralPath $_ }).Count -gt 0 }
function takeown.exe { $script:tookBack += "takeown link=$(Test-PlantedLink)" }
function icacls.exe { $script:tookBack += "icacls link=$(Test-PlantedLink)" }
try {
  Assert-Equal 3 @(Get-HiveLinks $tmp).Count 'each link is found once: the link inside a link''s target is found from the target only'
  Assert-Equal 'changed' (Remove-HiveDataFolder $data) 'the data folder is removed'
  Assert-Equal 'takeown link=False;icacls link=False' ($script:tookBack -join ';') 'no link is left when the folder is taken back'
  Assert-False (Test-Path -LiteralPath $data) 'the data folder is gone'
  Assert-Equal 'kept' ([System.IO.File]::ReadAllText((Join-Path $target 'kept.txt'))) 'what a link pointed at is not touched'
  Assert-True (Test-Path -LiteralPath $inner) 'and nothing inside it was looked at: a link there is still there'
  Assert-Equal 'kept' ([System.IO.File]::ReadAllText((Join-Path $beyond 'kept.txt'))) 'nor what that link points at'

  $script:tookBack = @()
  $rootLink = Join-Path $tmp 'data'
  [void](New-Item -ItemType $linkType -Path $rootLink -Target $target)
  Assert-Equal 'changed' (Remove-HiveDataFolder $rootLink) 'a data folder that is itself a link is removed'
  Assert-False (Test-Path -LiteralPath $rootLink) 'the link is gone'
  Assert-Equal 0 $script:tookBack.Count 'and nothing is taken back through it'
  Assert-Equal 'kept' ([System.IO.File]::ReadAllText((Join-Path $target 'kept.txt'))) 'what it pointed at is not touched'
  Assert-Equal 'unchanged' (Remove-HiveDataFolder $rootLink) 'no data folder: nothing to do'
} finally {
  foreach ($l in @(Get-HiveLinks $tmp)) { $l.Delete() }
  Remove-Item -LiteralPath $tmp -Recurse -Force
  foreach ($f in @('takeown.exe', 'icacls.exe')) { Remove-Item -LiteralPath "function:\$f" }
}

# ---- the unraised read probe ----------------------------------------------------------------
# The service holds its audit log open for append, sharing it for reading only.
$held = Join-Path ([System.IO.Path]::GetTempPath()) ('hive-held-' + [guid]::NewGuid().ToString('N'))
$holder = [System.IO.File]::Open($held, 'Append', 'Write', 'Read')
try {
  Assert-True (Test-HiveCanRead $held) 'a file its writer holds open can still be read'
} finally {
  $holder.Dispose()
  Remove-Item -LiteralPath $held -Force
}
Assert-False (Test-HiveCanRead $held) 'a file that is not there cannot be read'

Write-Output "passed=$script:passes failed=$script:failures"
if ($script:failures -gt 0) { exit 1 }
