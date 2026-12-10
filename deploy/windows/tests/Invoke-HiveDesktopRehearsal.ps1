<#
.SYNOPSIS
  The whole cycle of HiveDesktop.ps1 on a throwaway Windows machine: install, verify,
  install again, arm with no Tailscale, the net helper started as the service starts it,
  the captain's unraised checks, uninstall, and that nothing is left.

.DESCRIPTION
  Run only by the desktop-windows-install CI job, on a GitHub-hosted runner, raised. It
  installs a service, writes under C:\Program Files and C:\ProgramData, switches the
  firewall on, makes a local account and removes them all again: it refuses to run
  anywhere else, and never on the captain's PC.

  -Bundle is the folder make-desktop-bundle.sh made (the five files the captain gets).
  -NetTest is the agent's unit-test program, which holds the ignored tests that start the
  installed net helper with start_net, the function the service's arming calls, and that
  answer an offer with the net helper's own token and job (F1, docs/desktop/f1-key-test.md).

  Every check prints PASS or FAIL and goes on; the exit code is 1 if any failed. A table of
  the checks goes to the job summary. What the runner cannot show about the PC is listed in
  deploy/windows/README.md (the install rehearsal).

.EXAMPLE
  powershell -NoProfile -ExecutionPolicy Bypass -File deploy\windows\tests\Invoke-HiveDesktopRehearsal.ps1 -Bundle D:\a\_temp\HiveDesktop -NetTest D:\a\_temp\hive-desktop-tests.exe
#>
[CmdletBinding()]
param(
  [Parameter(Mandatory = $true)][string]$Bundle,
  [Parameter(Mandatory = $true)][string]$NetTest
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
  Write-Host 'This rehearsal installs and removes the Hive Desktop on the machine it runs on: it runs only on a GitHub-hosted runner.' -ForegroundColor Red
  exit 2
}

$Program = 'C:\Program Files\Hive\Desktop'
$Data = 'C:\ProgramData\HiveDesktop'
$Installed = "$Program\HiveDesktop.ps1"
$Work = 'C:\hive-rehearsal'
$NetTestName = 'win::helper::tests::the_net_helper_starts_as_low_local_service_in_its_job'
$OfferTestName = 'win::helper::tests::the_net_helpers_rights_can_answer_an_offer'
$Captain = 'hivecaptain'

$script:Results = New-Object System.Collections.Generic.List[object]
$script:Phase = ''
$script:Sums = @{}

function Write-Phase([string]$Name) {
  $script:Phase = $Name
  Write-Host ''
  Write-Host "==== $Name" -ForegroundColor Cyan
}

function Test-Check([string]$Name, [bool]$Ok, [string]$Detail = '') {
  $word = 'FAIL'
  if ($Ok) { $word = 'PASS' }
  $script:Results.Add([pscustomobject]@{ Phase = $script:Phase; Check = $Name; Result = $word; Detail = $Detail })
  $line = "  $word  $Name"
  if ($Detail) { $line += "  ($Detail)" }
  $color = 'Red'
  if ($Ok) { $color = 'Green' }
  Write-Host $line -ForegroundColor $color
}

function Write-PhaseError($Thrown) {
  Test-Check 'the phase ran to its end' $false "line $($Thrown.InvocationInfo.ScriptLineNumber): $($Thrown.Exception.Message)"
}

function Invoke-Installer([string]$Script, [string]$Action, [string[]]$Extra = @(), [string]$From = $Work) {
  # As the captain runs it: Windows PowerShell 5.1, a new process, from a folder.
  Push-Location $From
  $old = $ErrorActionPreference
  try {
    # Its error output comes back as error records: kept as lines, never thrown.
    $ErrorActionPreference = 'Continue'
    $out = @(& powershell.exe -NoProfile -ExecutionPolicy Bypass -File $Script $Action @Extra 2>&1 | ForEach-Object { [string]$_ })
    $code = $LASTEXITCODE
  } finally {
    $ErrorActionPreference = $old
    Pop-Location
  }
  Write-Host "---- HiveDesktop.ps1 $Action $($Extra -join ' ') (exit $code)" -ForegroundColor DarkGray
  $out | ForEach-Object { Write-Host "  | $_" }
  [pscustomobject]@{ Code = $code; Lines = $out }
}

function Test-Line($Run, [string]$Pattern, [string]$Name) {
  $hit = @($Run.Lines | Where-Object { $_ -match $Pattern })
  $detail = ''
  if ($hit.Count) { $detail = $hit[0].Trim() }
  Test-Check $Name ($hit.Count -gt 0) $detail
}

function Test-NoLine($Run, [string]$Pattern, [string]$Name) {
  $hit = @($Run.Lines | Where-Object { $_ -match $Pattern })
  Test-Check $Name ($hit.Count -eq 0) (($hit | ForEach-Object { $_.Trim() }) -join ' | ')
}

function Read-Status {
  try { return ([System.IO.File]::ReadAllText("$Data\public\status.json") | ConvertFrom-Json) } catch { return $null }
}

function Wait-State([string[]]$States, [int]$Seconds) {
  $deadline = (Get-Date).AddSeconds($Seconds)
  do {
    $st = Read-Status
    if ($null -ne $st -and $States -contains [string]$st.state) { return $st }
    Start-Sleep -Milliseconds 500
  } while ((Get-Date) -lt $deadline)
  return (Read-Status)
}

function Get-HiveWfpFilters {
  $tmp = Join-Path $Work ('wfp-' + [guid]::NewGuid().ToString('N') + '.xml')
  & netsh.exe wfp show filters file=$tmp | Out-Null
  [xml]$x = Get-Content -LiteralPath $tmp -Raw
  Remove-Item -LiteralPath $tmp -Force
  @($x.SelectNodes('//filters/item') | ForEach-Object {
      $said = @($_.SelectNodes('displayData/name | displayData/description') | ForEach-Object { $_.InnerText }) -join ' '
      if ($said -match 'Hive') { $said }
    })
}

function Get-HiveRules {
  @(Get-NetFirewallRule -Group 'Hive Desktop*' -ErrorAction SilentlyContinue) +
  @(Get-NetFirewallRule -DisplayName 'Hive Desktop*' -ErrorAction SilentlyContinue) +
  @(Get-NetFirewallApplicationFilter -ErrorAction SilentlyContinue | Where-Object { $_.Program -like "$Program\*" } | Get-NetFirewallRule -ErrorAction SilentlyContinue) |
    Where-Object { $null -ne $_ }
}

function Test-ClosedDoor([string]$When) {
  # What the door is, read without the installer's own verify.
  $nets = @(Get-Process -Name 'hive-desktop-net' -ErrorAction SilentlyContinue)
  Test-Check "no net helper running $When" ($nets.Count -eq 0) "$($nets.Count) running"
  $rules = @(Get-HiveRules)
  Test-Check "no firewall rule for the agent $When" ($rules.Count -eq 0) (($rules | ForEach-Object { $_.DisplayName }) -join ', ')
  $udp = @(Get-NetUDPEndpoint -LocalPort 48446 -ErrorAction SilentlyContinue)
  Test-Check "nothing bound on UDP 48446 $When" ($udp.Count -eq 0) (($udp | ForEach-Object { "$($_.LocalAddress) pid $($_.OwningProcess)" }) -join ', ')
  try {
    $wfp = @(Get-HiveWfpFilters)
    Test-Check "no Hive packet filter $When" ($wfp.Count -eq 0) ($wfp -join ', ')
  } catch {
    Test-Check "no Hive packet filter $When" $false "the filters could not be listed: $($_.Exception.Message)"
  }
}

function Test-Verify($Run, [string]$State, [int]$Problems, [string]$Who = 'raised') {
  # The lines install.md step 4 says the captain should see.
  Test-Line $Run "^Hive Desktop: verify \($Who\)" "verify runs $Who"
  Test-Line $Run '^\s*\[ok\] service: Running, start Auto, as LocalSystem' 'service: Running, start Auto, as LocalSystem'
  Test-Line $Run '^\s*\[ok\] service permissions: SYSTEM, administrators, and the captain: query, start, stop, arm' 'service permissions: SYSTEM, administrators, the captain'
  if ($State -eq 'fault') { Test-Line $Run '^\s*\[problem\] agent: state fault .*fault tailscale' 'agent: state fault (tailscale)' }
  else { Test-Line $Run "^\s*\[ok\] agent: state $State since" "agent: state $State" }
  foreach ($p in @('Domain', 'Private', 'Public')) { Test-Line $Run "^\s*\[ok\] firewall profile: ${p}: enabled True" "firewall profile $p enabled" }
  Test-Line $Run ([regex]::Escape("[ok] program: $Program\hive-desktop.exe, sha256 $($script:Sums['hive-desktop.exe'])")) 'program: hive-desktop.exe, the bundled checksum'
  Test-Line $Run ([regex]::Escape("[ok] program: $Program\hive-desktop-net.exe, sha256 $($script:Sums['hive-desktop-net.exe'])")) 'program: hive-desktop-net.exe, the bundled checksum'
  Test-Line $Run '^\s*\[ok\] firewall rule: none' 'firewall rule: none'
  if ($Who -eq 'raised') {
    Test-Line $Run '^\s*\[info\] packet filters: none set' 'packet filters: none set'
    foreach ($f in @("folder $Data", 'folder config', 'folder devices', 'folder secret', 'folder pairing', 'folder public', 'program folder')) {
      Test-Line $Run ('^\s*\[ok\] ' + [regex]::Escape("${f}: access rules as protocol.md 10.3")) "$f access rules"
    }
  } else {
    Test-Line $Run '^\s*\[skipped\] packet filters: listed only from a raised console' 'packet filters: skipped unraised'
    $probes = @($Run.Lines | Where-Object { $_ -match '^\s*\[(ok|problem)\] (read|write) ' })
    Test-Check 'unraised read and write probes: 14 or more, all ok' ($probes.Count -ge 14 -and @($probes | Where-Object { $_ -match '\[problem\]' }).Count -eq 0) "$($probes.Count) probes"
  }
  Test-Line $Run '^\s*\[ok\] UDP 48446: nothing bound' 'UDP 48446: nothing bound'
  Test-Line $Run '^\s*\[info\] processes: 1 hive-desktop\.exe, 0 hive-desktop-net\.exe' 'processes: 1 hive-desktop.exe, 0 hive-desktop-net.exe'
  Test-Line $Run '^door: SHUT$' 'door: SHUT'
  Test-Line $Run "^problems: $Problems$" "problems: $Problems"
  $expectCode = 0
  if ($Problems) { $expectCode = 1 }
  Test-Check "verify exits $expectCode" ($Run.Code -eq $expectCode) "exit $($Run.Code)"
}

function Invoke-AsCaptain([System.Security.SecureString]$Password, [string]$File, [string[]]$Arguments) {
  # A new process as the captain's standard account, unraised (Medium integrity).
  $cred = New-Object System.Management.Automation.PSCredential ($Captain, $Password)
  $out = Join-Path $Work ('captain-' + [guid]::NewGuid().ToString('N') + '.txt')
  $err = "$out.err"
  $p = Start-Process -FilePath $File -ArgumentList $Arguments -Credential $cred -WorkingDirectory "$Work\captain" -LoadUserProfile -NoNewWindow -Wait -PassThru -RedirectStandardOutput $out -RedirectStandardError $err
  $lines = @(Get-Content -LiteralPath $out -ErrorAction SilentlyContinue) + @(Get-Content -LiteralPath $err -ErrorAction SilentlyContinue)
  Remove-Item -LiteralPath $out, $err -Force -ErrorAction SilentlyContinue
  Write-Host "---- as $Captain`: $File $($Arguments -join ' ') (exit $($p.ExitCode))" -ForegroundColor DarkGray
  $lines | ForEach-Object { Write-Host "  | $_" }
  [pscustomobject]@{ Code = $p.ExitCode; Lines = $lines }
}

New-Item -ItemType Directory -Path $Work -Force | Out-Null
$installedOk = $false
$svc = $null

# ---- 0. the runner as the PC is ---------------------------------------------------------------
Write-Phase '0. the runner'
try {
  $me = [System.Security.Principal.WindowsIdentity]::GetCurrent()
  $raised = (New-Object System.Security.Principal.WindowsPrincipal $me).IsInRole([System.Security.Principal.WindowsBuiltInRole]::Administrator)
  Test-Check 'this runs raised' $raised "$($me.Name), $($me.User.Value)"
  Write-Host "  console user: '$((Get-CimInstance Win32_ComputerSystem).UserName)'; $((Get-CimInstance Win32_OperatingSystem).Caption) $([Environment]::OSVersion.Version)"
  Test-Check 'nothing of the Hive Desktop is installed yet' (-not (Get-Service HiveDesktop -ErrorAction SilentlyContinue) -and -not (Test-Path $Program) -and -not (Test-Path $Data))
  $off = @(Get-NetFirewallProfile -PolicyStore ActiveStore | Where-Object { [string]$_.Enabled -ne 'True' })
  if ($off.Count) {
    # The PC's firewall is on (install.md step 4); a runner's may not be.
    Write-Host "  the runner's firewall was off for $(($off | ForEach-Object { $_.Name }) -join ', '): switched on, as on the PC" -ForegroundColor Yellow
    Set-NetFirewallProfile -Profile Domain, Private, Public -Enabled True
  }
} catch { Write-PhaseError $_ }

# ---- 1. the bundle ----------------------------------------------------------------------------
Write-Phase '1. the bundle'
try {
  $files = @('hive-desktop.exe', 'hive-desktop-net.exe', 'HiveDesktop.ps1', 'desktop-settings.json', 'SHA256SUMS')
  $have = @(Get-ChildItem -LiteralPath $Bundle -File | ForEach-Object { $_.Name } | Sort-Object)
  Test-Check 'the bundle holds the five files' ((($files | Sort-Object) -join ',') -eq ($have -join ',')) ($have -join ', ')
  foreach ($line in (Get-Content -LiteralPath "$Bundle\SHA256SUMS")) {
    if ($line -match '^([0-9a-f]{64})\s+\*?(\S+)$') { $script:Sums[$Matches[2]] = $Matches[1] }
  }
  foreach ($f in $files | Where-Object { $_ -ne 'SHA256SUMS' }) {
    $h = (Get-FileHash -LiteralPath "$Bundle\$f" -Algorithm SHA256).Hash.ToLowerInvariant()
    Test-Check "SHA256SUMS names $f" ($script:Sums[$f] -eq $h) $h
  }
} catch { Write-PhaseError $_ }

# ---- 2. install -------------------------------------------------------------------------------
Write-Phase '2. install'
try {
  $run = Invoke-Installer "$Bundle\HiveDesktop.ps1" 'install' @() $Bundle
  Test-Check 'install exits 0' ($run.Code -eq 0) "exit $($run.Code)"
  $installedOk = $run.Code -eq 0
  Test-Line $run "^\s*\[info\] captain's account: S-1-5-21-" "captain's account: this account"
  Test-Line $run ([regex]::Escape("[ok] program: hive-desktop 0.1.0, sha256 $($script:Sums['hive-desktop.exe'])")) 'program: hive-desktop 0.1.0, the bundled checksum'
  Test-Line $run ([regex]::Escape("[ok] net helper: hive-desktop-net.exe, sha256 $($script:Sums['hive-desktop-net.exe'])")) 'net helper: the bundled checksum'
  foreach ($step in @('program folder', 'data folders', 'keys: identity key made, pairing key made', 'settings', 'event log source', 'service: created')) {
    Test-Line $run "^\s*\[changed\] $([regex]::Escape($step))" "[changed] $step"
  }
  Test-Line $run '^\s*\[ok\] data folder owners' '[ok] data folder owners'
  Test-Line $run "^\s*\[unchanged\] firewall: no rule but the service's own while armed" "[unchanged] firewall: no rule but the service's own"
  Test-Line $run '^\s*\[ok\] start the service: running, state idle, version 0\.1\.0' 'start the service: running, state idle, version 0.1.0'
  Test-NoLine $run '^\s*\[(failed|problem)\]' 'no [failed] or [problem] line'
  Test-Line $run '^door: SHUT$' 'install ends in door: SHUT'
  Test-Line $run '^problems: 0$' 'install ends in problems: 0'
} catch { Write-PhaseError $_ }

if ($installedOk) {
  # ---- 3. verify ------------------------------------------------------------------------------
  Write-Phase '3. verify'
  try {
    Test-Verify (Invoke-Installer $Installed 'verify') 'idle' 0
    $svc = Get-CimInstance Win32_Service -Filter "Name='HiveDesktop'"
    Test-Check 'the service is LocalSystem, Auto, running' ($svc.StartName -eq 'LocalSystem' -and $svc.StartMode -eq 'Auto' -and $svc.State -eq 'Running') "$($svc.StartName), $($svc.StartMode), $($svc.State)"
    $agents = @(Get-Process -Name 'hive-desktop' -ErrorAction SilentlyContinue)
    Test-Check 'one hive-desktop.exe runs, the service' ($agents.Count -eq 1 -and $agents[0].Id -eq $svc.ProcessId) "$($agents.Count) running"
    $st = Read-Status
    Test-Check 'status.json says idle' ($null -ne $st -and $st.state -eq 'idle' -and $st.version -eq '0.1.0') ($st | ConvertTo-Json -Compress)
    Test-ClosedDoor 'at rest'
  } catch { Write-PhaseError $_ }

  # ---- 4. install again -----------------------------------------------------------------------
  Write-Phase '4. install again'
  try {
    $run = Invoke-Installer "$Bundle\HiveDesktop.ps1" 'install' @() $Bundle
    Test-Check 'a second install exits 0' ($run.Code -eq 0) "exit $($run.Code)"
    foreach ($step in @('program folder', 'data folders', 'keys: identity and pairing keys kept', 'settings', 'event log source', 'service', 'firewall')) {
      Test-Line $run "^\s*\[unchanged\] $([regex]::Escape($step))" "[unchanged] $step"
    }
    Test-NoLine $run '^\s*\[changed\]' 'nothing changed'
    Test-Line $run '^\s*\[ok\] start the service: running, state idle' 'start the service: running, state idle (not restarted)'
    $now = Get-CimInstance Win32_Service -Filter "Name='HiveDesktop'"
    Test-Check 'the service kept its process' ($null -ne $svc -and $null -ne $now -and $now.ProcessId -eq $svc.ProcessId)
  } catch { Write-PhaseError $_ }

  # ---- 5. arm, with no Tailscale ---------------------------------------------------------------
  Write-Phase '5. arm with no Tailscale'
  try {
    $out = (& sc.exe control HiveDesktop 200 2>&1 | Out-String).Trim()
    Test-Check 'sc.exe control HiveDesktop 200 is accepted (raised)' ($LASTEXITCODE -eq 0) ($out -replace '\s+', ' ')
    $st = Wait-State @('fault', 'armed') 15
    Test-Check 'the agent faults with tailscale: no tailnet to open on' ($null -ne $st -and $st.state -eq 'fault' -and $st.fault -eq 'tailscale') ($st | ConvertTo-Json -Compress)
    Test-ClosedDoor 'after the failed arm'
    Test-Verify (Invoke-Installer $Installed 'verify') 'fault' 1
  } catch { Write-PhaseError $_ }
  try {
    Restart-Service HiveDesktop
    $st = Wait-State @('idle') 15
    Test-Check 'a restart brings it back to idle' ($null -ne $st -and $st.state -eq 'idle') ($st | ConvertTo-Json -Compress)
  } catch {
    Test-Check 'a restart brings it back to idle' $false $_.Exception.Message
  }

  # ---- 6. the net helper, started as the service starts it -------------------------------------
  Write-Phase '6. the net helper'
  $copy = "$Program\hive-desktop-rehearsal.exe"
  $log = "$Work\net-helper.txt"
  $task = 'HiveDesktopRehearsalNet'
  try {
    Copy-Item -LiteralPath $NetTest -Destination $copy -Force
    $cmd = "/c `"`"$copy`" --ignored --exact $NetTestName $OfferTestName --nocapture --test-threads=1 > `"$log`" 2>&1`""
    $action = New-ScheduledTaskAction -Execute 'cmd.exe' -Argument $cmd -WorkingDirectory $Work
    $principal = New-ScheduledTaskPrincipal -UserId 'NT AUTHORITY\SYSTEM' -LogonType ServiceAccount -RunLevel Highest
    Register-ScheduledTask -TaskName $task -Action $action -Principal $principal -Force | Out-Null
    Start-ScheduledTask -TaskName $task
    # Done when the task has a result: 267011 is "has not yet run", 267009 "is running".
    $deadline = (Get-Date).AddSeconds(120)
    do {
      Start-Sleep -Seconds 1
      $result = (Get-ScheduledTaskInfo -TaskName $task).LastTaskResult
      $state = [string](Get-ScheduledTask -TaskName $task).State
    } while (($state -eq 'Running' -or $result -in @(267009, 267011)) -and (Get-Date) -lt $deadline)
    $text = @(Get-Content -LiteralPath $log -ErrorAction SilentlyContinue)
    $text | ForEach-Object { Write-Host "  | $_" }
    Test-Check 'the test ran as SYSTEM and passed' ($result -eq 0 -and ($text -match 'test result: ok\. 2 passed')) "task result $result"
    # The test harness prints the test's own line after the test's name, on the same line.
    $said = @($text | Where-Object { $_ -match 'net helper: pid' })
    Test-Check 'the net helper ran as LOCAL SERVICE at Low integrity, alone in its job, and ended with it' ($said.Count -eq 1) (($said -join '') -replace '^.*?(?=net helper: )', '')
    $answered = @($text | Where-Object { $_ -match "net helper's rights: offer answered: " })
    Test-Check "with the net helper's rights an offer is answered: its DTLS certificate is made (F1)" ($answered.Count -eq 1) (($answered -join '') -replace "^.*?(?=net helper's rights: )", '')
  } catch {
    Test-Check 'the net helper test could be run' $false $_.Exception.Message
  } finally {
    Unregister-ScheduledTask -TaskName $task -Confirm:$false -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $copy, $log -Force -ErrorAction SilentlyContinue
  }
  try {
    Test-ClosedDoor 'after the net helper test'
    Test-Verify (Invoke-Installer $Installed 'verify') 'idle' 0
  } catch { Write-PhaseError $_ }

  # ---- 7. the captain, unraised -----------------------------------------------------------------
  Write-Phase '7. the captain, unraised'
  $bytes = New-Object byte[] 24
  [System.Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($bytes)
  $password = New-Object System.Security.SecureString
  foreach ($c in ('Hv1!' + [Convert]::ToBase64String($bytes)).ToCharArray()) { $password.AppendChar($c) }
  $password.MakeReadOnly()
  try {
    New-LocalUser -Name $Captain -Password $password -AccountNeverExpires -PasswordNeverExpires -Description 'Hive Desktop install rehearsal' | Out-Null
    Add-LocalGroupMember -Group 'Users' -Member $Captain -ErrorAction SilentlyContinue
    New-Item -ItemType Directory -Path "$Work\captain" -Force | Out-Null
    & icacls.exe "$Work\captain" /grant "${Captain}:(OI)(CI)M" | Out-Null
    $run = Invoke-Installer "$Bundle\HiveDesktop.ps1" 'install' @('-Owner', $Captain) $Bundle
    Test-Check "install -Owner $Captain exits 0" ($run.Code -eq 0) "exit $($run.Code)"
    Test-Line $run '^\s*\[changed\] service: permissions set' '[changed] service: permissions set'
    Test-Line $run '^\s*\[changed\] settings' '[changed] settings'
    Test-Line $run '^\s*\[ok\] start the service: restarted for the new settings, running, state idle' 'start the service: restarted for the new settings'
    Test-Verify (Invoke-AsCaptain $password 'powershell.exe' @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', "`"$Installed`"", 'verify')) 'idle' 0 'unraised'
    $arm = Invoke-AsCaptain $password 'sc.exe' @('control', 'HiveDesktop', '200')
    Test-Check 'sc.exe control HiveDesktop 200 is let through unraised' ($arm.Code -eq 0) (($arm.Lines -join ' ') -replace '\s+', ' ')
    $st = Wait-State @('fault', 'armed') 15
    Test-Check 'the captain''s arm reached the agent (fault tailscale)' ($null -ne $st -and $st.state -eq 'fault' -and $st.fault -eq 'tailscale') ($st | ConvertTo-Json -Compress)
    $stop = Invoke-AsCaptain $password 'sc.exe' @('config', 'HiveDesktop', 'start=', 'disabled')
    Test-Check 'the captain may not reconfigure the service' ($stop.Code -ne 0) "exit $($stop.Code)"
    Restart-Service HiveDesktop
    [void](Wait-State @('idle') 15)
  } catch {
    Test-Check 'the captain''s checks could be run' $false $_.Exception.Message
  }
}

# ---- 8. uninstall -----------------------------------------------------------------------------
Write-Phase '8. uninstall'
try {
  $uninstaller = $Installed
  if (-not (Test-Path -LiteralPath $uninstaller)) { $uninstaller = "$Bundle\HiveDesktop.ps1" }
  $run = Invoke-Installer $uninstaller 'uninstall' @() $Work
  Test-Check 'uninstall exits 0' ($run.Code -eq 0) "exit $($run.Code)"
  Test-Line $run '^Removed: nothing of the Hive Desktop is left on this PC\.' 'Removed: nothing of the Hive Desktop is left on this PC.'
  Test-NoLine $run '^\s*\[(failed|problem)\]' 'no [failed] or [problem] line'
} catch { Write-PhaseError $_ }

# ---- 9. nothing left --------------------------------------------------------------------------
Write-Phase '9. nothing left'
try {
  Test-Check 'no service' ($null -eq (Get-Service HiveDesktop -ErrorAction SilentlyContinue))
  & sc.exe query HiveDesktop | Out-Null
  Test-Check 'sc.exe knows no HiveDesktop service' ($LASTEXITCODE -eq 1060) "exit $LASTEXITCODE"
  Test-Check 'no C:\Program Files\Hive' (-not (Test-Path 'C:\Program Files\Hive'))
  Test-Check 'no C:\ProgramData\HiveDesktop' (-not (Test-Path $Data))
  Test-Check 'no HiveDesktop event log source' (-not [System.Diagnostics.EventLog]::SourceExists('HiveDesktop'))
  $procs = @(Get-Process -Name 'hive-desktop', 'hive-desktop-net', 'hive-desktop-rehearsal' -ErrorAction SilentlyContinue)
  Test-Check 'no agent process' ($procs.Count -eq 0) "$($procs.Count) running"
  Test-ClosedDoor 'after uninstall'
  $run = Invoke-Installer "$Bundle\HiveDesktop.ps1" 'verify' @() $Work
  Test-Line $run '^\s*\[info\] service: not installed' 'verify: service not installed'
  Test-Line $run '^door: SHUT$' 'verify: door SHUT'
  Test-Check 'verify exits 0' ($run.Code -eq 0) "exit $($run.Code)"
} catch { Write-PhaseError $_ }

try {
  if (Get-LocalUser -Name $Captain -ErrorAction SilentlyContinue) { Remove-LocalUser -Name $Captain }
} catch { Write-PhaseError $_ }
Remove-Item -LiteralPath $Work -Recurse -Force -ErrorAction SilentlyContinue

# ---- the results ------------------------------------------------------------------------------
$failed = @($script:Results | Where-Object { $_.Result -eq 'FAIL' })
Write-Host ''
Write-Host ("rehearsal: {0} checks, {1} passed, {2} failed" -f $script:Results.Count, ($script:Results.Count - $failed.Count), $failed.Count)
$failed | ForEach-Object { Write-Host "  FAIL [$($_.Phase)] $($_.Check)  $($_.Detail)" -ForegroundColor Red }
if ($env:GITHUB_STEP_SUMMARY) {
  $md = New-Object System.Collections.Generic.List[string]
  $md.Add('## Hive Desktop install rehearsal')
  $md.Add('')
  $md.Add(("{0} checks, {1} passed, **{2} failed**. What a runner cannot show about the PC: deploy/windows/README.md, the install rehearsal." -f $script:Results.Count, ($script:Results.Count - $failed.Count), $failed.Count))
  $md.Add('')
  $md.Add('| Phase | Check | Result | Detail |')
  $md.Add('|---|---|---|---|')
  foreach ($r in $script:Results) {
    $d = ([string]$r.Detail -replace '\|', '\|' -replace '[\r\n]+', ' ')
    if ($d.Length -gt 200) { $d = $d.Substring(0, 200) + '...' }
    $md.Add("| $($r.Phase) | $($r.Check -replace '\|', '\|') | $($r.Result) | $d |")
  }
  [System.IO.File]::AppendAllText($env:GITHUB_STEP_SUMMARY, ($md -join "`n") + "`n", (New-Object System.Text.UTF8Encoding $false))
}
if ($failed.Count) { exit 1 }
exit 0
