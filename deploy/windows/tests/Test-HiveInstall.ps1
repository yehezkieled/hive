<#
.SYNOPSIS
  Plain-assert tests for the pure helpers inside Install-HiveAnywhere.ps1.

.DESCRIPTION
  Loads only the named function definitions from the syntax tree; the
  installer's steps never run. Runs on pwsh (Linux CI) and Windows PowerShell 5.1.

  Run: pwsh -NoProfile -File deploy/windows/tests/Test-HiveInstall.ps1
#>
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 2.0

$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$installPath = Join-Path (Split-Path -Parent $here) 'Install-HiveAnywhere.ps1'

$tokens = $null; $errors = $null
$ast = [System.Management.Automation.Language.Parser]::ParseFile($installPath, [ref]$tokens, [ref]$errors)
if ($errors.Count -gt 0) { throw "parse errors in installer: $($errors | ForEach-Object { $_.Message })" }

$wanted = @(
  'ConvertTo-WindowsArgument', 'Merge-IniLines', 'Get-HiveAccountSid',
  'Get-TaskFingerprint', 'Test-HiveTaskMatches', 'Get-HiveTaskFolder',
  'Initialize-HiveTaskFolder', 'Add-Result', 'Get-HiveFileHash', 'Test-HiveHelperTaskAccess',
  'New-HiveAutologonStartInfo', 'Test-HiveRegistryValueMatches',
  'Test-HiveTaskEnabled', 'Test-HiveAutologonConfigured'
)
$installAccountSidText = $null
foreach ($stmt in $ast.EndBlock.Statements) {
  if ($stmt -is [System.Management.Automation.Language.FunctionDefinitionAst] -and $wanted -contains $stmt.Name) {
    if ($stmt.Name -eq 'Get-HiveAccountSid') { $installAccountSidText = $stmt.Extent.Text }
    . ([scriptblock]::Create($stmt.Extent.Text))
  }
}

$registerPath = Join-Path (Split-Path -Parent $here) 'Register-HiveWsl.ps1'
$registerAst = [System.Management.Automation.Language.Parser]::ParseFile($registerPath, [ref]$tokens, [ref]$errors)
if ($errors.Count -gt 0) { throw "parse errors in keepalive script: $($errors | ForEach-Object { $_.Message })" }
$registerAccountSidText = $null
foreach ($stmt in $registerAst.EndBlock.Statements) {
  if ($stmt -isnot [System.Management.Automation.Language.FunctionDefinitionAst]) { continue }
  if ($stmt.Name -eq 'Get-HiveAccountSid') {
    $registerAccountSidText = $stmt.Extent.Text
    . ([scriptblock]::Create('function Get-HiveKeepaliveAccountSid' + $registerAccountSidText.Substring('function Get-HiveAccountSid'.Length)))
  } elseif ($stmt.Name -in @('Test-HiveTaskAccountMatches', 'Get-HiveTriggerFingerprint', 'Test-HiveKeepaliveTaskEnabled')) {
    . ([scriptblock]::Create($stmt.Extent.Text))
  }
}

$script:testAccountSids = @{
  'PC\captain' = 'S-1-5-21-10-20-30-1001'
  'captain' = 'S-1-5-21-10-20-30-1001'
  'PC\other' = 'S-1-5-21-10-20-30-1002'
  'PC\hezki' = 'S-1-5-21-10-20-30-2001'
  'hezki' = 'S-1-5-21-10-20-30-2001'
  'OTHER\hezki' = 'S-1-5-21-10-20-30-2002'
}
$testAccountResolver = { param($Account) $script:testAccountSids[$Account] }

$script:failures = 0
$script:passes = 0
function Assert-Equal($Expected, $Actual, [string]$Message) {
  if ([string]$Expected -ceq [string]$Actual) { $script:passes++ }
  else { $script:failures++; Write-Output "FAIL: $Message`n  expected: $Expected`n  actual:   $Actual" }
}

Assert-Equal $installAccountSidText $registerAccountSidText 'installer and keepalive Get-HiveAccountSid definitions are identical'
Assert-Equal 'S-1-5-18' (Get-HiveAccountSid 'SYSTEM') 'SYSTEM resolves to its well-known SID'
Assert-Equal 'S-1-5-18' (Get-HiveKeepaliveAccountSid 'SYSTEM') 'keepalive SYSTEM resolves to its well-known SID'
Assert-Equal 'S-1-5-21-10-20-30-2001' (Get-HiveKeepaliveAccountSid 'PC\hezki' $testAccountResolver) 'keepalive resolves a qualified name to its SID'
Assert-Equal 'S-1-5-21-10-20-30-2001' (Get-HiveKeepaliveAccountSid 's-1-5-21-10-20-30-2001' $testAccountResolver) 'keepalive accepts a SID string'
Assert-Equal $null (Get-HiveKeepaliveAccountSid 'PC\nobody' $testAccountResolver) 'keepalive treats an untranslatable name as no SID'

# CommandLineToArgvW quoting (what Autologon64.exe receives as one argument).
Assert-Equal 'hezki' (ConvertTo-WindowsArgument 'hezki') 'plain word stays bare'
Assert-Equal '""' (ConvertTo-WindowsArgument '') 'empty is quoted'
Assert-Equal '"a b"' (ConvertTo-WindowsArgument 'a b') 'space is quoted'
Assert-Equal '"a\"b"' (ConvertTo-WindowsArgument 'a"b') 'quote is escaped'
Assert-Equal '"a\\\"b c"' (ConvertTo-WindowsArgument 'a\"b c') 'backslash before quote is doubled'
Assert-Equal '"a b\\"' (ConvertTo-WindowsArgument 'a b\') 'trailing backslash is doubled when quoted'
Assert-Equal 'a\b' (ConvertTo-WindowsArgument 'a\b') 'inner backslash without quote or space stays'
Assert-Equal "`"tab`there`"" (ConvertTo-WindowsArgument "tab`there") 'tab is quoted'
$fixturePassword = New-Object System.Security.SecureString
foreach ($character in 'fixture password'.ToCharArray()) { $fixturePassword.AppendChar($character) }
$fixturePassword.MakeReadOnly()
$startInfoOutput = @(& { New-HiveAutologonStartInfo 'autologon.exe' 'captain' 'PC' $fixturePassword } *>&1)
$fixturePassword.Dispose()
Assert-Equal 1 $startInfoOutput.Count 'Autologon argument builder emits only its result object'
Assert-Equal 'System.Diagnostics.ProcessStartInfo' $startInfoOutput[0].GetType().FullName 'Autologon argument builder emits no password text'
Assert-Equal 'captain PC "fixture password" /accepteula' $startInfoOutput[0].Arguments 'password is confined to the process argument'

$trigger = [pscustomobject]@{ CimClass = [pscustomobject]@{ CimClassName = 'MSFT_TaskLogonTrigger' }; UserId = 'PC\captain' }
$task = [pscustomobject]@{
  Actions = @([pscustomobject]@{ Execute = 'lock.exe'; Arguments = 'lock' })
  Triggers = @($trigger)
  Principal = [pscustomobject]@{ UserId = 'PC\captain'; LogonType = 'Interactive'; RunLevel = 'Limited' }
  State = 'Ready'
}
$fingerprint = Get-TaskFingerprint $task $testAccountResolver
Assert-Equal $fingerprint (Get-TaskFingerprint $task $testAccountResolver) 'same logon trigger and user keep task unchanged'
$task.Triggers = @([pscustomobject]@{ CimClass = [pscustomobject]@{ CimClassName = 'MSFT_TaskLogonTrigger' }; UserId = 'PC\other' })
Assert-Equal $false ($fingerprint -ceq (Get-TaskFingerprint $task $testAccountResolver)) 'different logon trigger user changes task fingerprint'
$task.Triggers = @([pscustomobject]@{ CimClass = [pscustomobject]@{ CimClassName = 'MSFT_TaskBootTrigger' }; UserId = '' })
Assert-Equal $false ($fingerprint -ceq (Get-TaskFingerprint $task)) 'different trigger type changes task fingerprint'
Assert-Equal $true (Test-HiveTaskEnabled $task) 'enabled scheduled task is eligible to match'
$task.State = 'Disabled'
Assert-Equal $false (Test-HiveTaskEnabled $task) 'disabled scheduled task does not match'

# The lock task the captain registered by hand (Register-ScheduledTask -TaskPath '\Hive\'),
# as Get-ScheduledTask reads it on the PC: System32 capitalised, the principal unqualified.
$lockExpected = 'C:\Windows\system32\rundll32.exe|user32.dll,LockWorkStation|S-1-5-21-10-20-30-2001|Interactive|Limited|MSFT_TaskLogonTrigger|S-1-5-21-10-20-30-2001'
$handLockTask = [pscustomobject]@{
  Actions = @([pscustomobject]@{ Execute = 'C:\Windows\System32\rundll32.exe'; Arguments = 'user32.dll,LockWorkStation' })
  Triggers = @([pscustomobject]@{ CimClass = [pscustomobject]@{ CimClassName = 'MSFT_TaskLogonTrigger' }; UserId = 'PC\hezki' })
  Principal = [pscustomobject]@{ UserId = 'hezki'; LogonType = 'Interactive'; RunLevel = 'Limited' }
  State = 'Ready'
}
Assert-Equal $true (Test-HiveTaskMatches $handLockTask $lockExpected $testAccountResolver) 'lock task registered by hand under \Hive\ is unchanged'
Assert-Equal $false (Test-HiveTaskMatches $null $lockExpected $testAccountResolver) 'missing lock task is registered'
$handLockTask.State = 'Disabled'
Assert-Equal $false (Test-HiveTaskMatches $handLockTask $lockExpected $testAccountResolver) 'disabled lock task is registered again'

# The admin helper has no trigger: Get-ScheduledTask gives $null Triggers.
$helperTask = [pscustomobject]@{
  Actions = @([pscustomobject]@{ Execute = 'helper.exe'; Arguments = '-File x' })
  Triggers = $null
  Principal = [pscustomobject]@{ UserId = 'SYSTEM'; LogonType = 'ServiceAccount'; RunLevel = 'Highest' }
  State = 'Ready'
}
Assert-Equal 'helper.exe|-File x|S-1-5-18|ServiceAccount|Highest|' (Get-TaskFingerprint $helperTask) 'task with no trigger fingerprints without error'
Assert-Equal $true (Test-HiveTaskMatches $helperTask 'helper.exe|-File x|S-1-5-18|ServiceAccount|Highest|') 'registered admin helper task is unchanged'

# Task Scheduler folders. The fake answers as Schedule.Service did on the PC: a path with a
# doubled backslash ('\\Hive' or '\\') is 0x8007007B, a missing folder 0x80070002.
$script:taskFolderPattern = '^\\(?:[^\\]+(?:\\[^\\]+)*)?$'
$script:taskFolders = @{ '\' = $true }
$script:createdTaskFolders = New-Object System.Collections.Generic.List[string]
$taskService = New-Object psobject
$taskService | Add-Member ScriptMethod GetFolder {
  param([string]$Path)
  if ($Path -notmatch $script:taskFolderPattern) {
    throw (New-Object System.Runtime.InteropServices.COMException -ArgumentList 'The filename, directory name, or volume label syntax is incorrect.', -2147024773)
  }
  if (-not $script:taskFolders.ContainsKey($Path)) {
    throw (New-Object System.Runtime.InteropServices.COMException -ArgumentList 'The system cannot find the file specified.', -2147024894)
  }
  $folder = [pscustomobject]@{ Path = $Path }
  $folder | Add-Member ScriptMethod CreateFolder {
    param([string]$Name)
    $created = $this.Path.TrimEnd('\') + '\' + $Name
    $script:taskFolders[$created] = $true
    $script:createdTaskFolders.Add($created)
  }
  $folder
}
Assert-Equal '\' (Get-HiveTaskFolder $taskService '\').Path 'root task folder is found'
Assert-Equal $null (Get-HiveTaskFolder $taskService '\Hive') 'missing \Hive task folder reads as absent'
$script:taskFolders['\Hive'] = $true
Assert-Equal '\Hive' (Get-HiveTaskFolder $taskService '\Hive').Path 'existing \Hive task folder is found'
$folderError = ''
try { [void](Get-HiveTaskFolder $taskService '\\Hive') } catch { $folderError = $_.Exception.Message }
Assert-Equal $true ($folderError -like '*syntax is incorrect*') 'invalid task folder path is an error, not absent'

# b3's folder setup, driven through a real ShouldProcess so -WhatIf is the installer's own.
function Invoke-TestTaskFolderSetup {
  [CmdletBinding(SupportsShouldProcess)]
  param()
  Initialize-HiveTaskFolder $taskService 'b3. Lock at logon' 6>$null
}
$script:Results = New-Object System.Collections.Generic.List[object]

$script:taskFolders = @{ '\' = $true }
Invoke-TestTaskFolderSetup
Assert-Equal '\Hive' ($script:createdTaskFolders -join ',') 'missing \Hive task folder is created under the root folder'
Assert-Equal 'b3. Lock at logon=changed' (($script:Results | ForEach-Object { "$($_.Step)=$($_.Status)" }) -join ',') 'creating the \Hive task folder is reported as changed'

$script:createdTaskFolders.Clear(); $script:Results.Clear()
Invoke-TestTaskFolderSetup
Assert-Equal 0 $script:createdTaskFolders.Count 'existing \Hive task folder is not created again'
Assert-Equal 0 $script:Results.Count 'existing \Hive task folder reports nothing'

$script:taskFolders = @{ '\' = $true }
Invoke-TestTaskFolderSetup -WhatIf
Assert-Equal 0 $script:createdTaskFolders.Count '-WhatIf creates no task folder'
Assert-Equal $false $script:taskFolders.ContainsKey('\Hive') '-WhatIf leaves the \Hive task folder absent'
Assert-Equal 'b3. Lock at logon=would change' (($script:Results | ForEach-Object { "$($_.Step)=$($_.Status)" }) -join ',') '-WhatIf reports the \Hive task folder as would change'

$identityTask = [pscustomobject]@{
  Actions = @([pscustomobject]@{ Execute = 'keepalive.exe'; Arguments = 'loop' })
  Triggers = @([pscustomobject]@{ CimClass = [pscustomobject]@{ CimClassName = 'MSFT_TaskLogonTrigger' }; UserId = 'PC\hezki' })
  Principal = [pscustomobject]@{ UserId = 'PC\hezki'; LogonType = 'Interactive'; RunLevel = 'Limited' }
}
$identityFingerprint = Get-TaskFingerprint $identityTask $testAccountResolver
$identityTask.Principal.UserId = 'OTHER\hezki'
Assert-Equal $false ($identityFingerprint -ceq (Get-TaskFingerprint $identityTask $testAccountResolver)) 'same username under a different domain does not match task principal'
$identityTask.Principal.UserId = 'hezki'
Assert-Equal $identityFingerprint (Get-TaskFingerprint $identityTask $testAccountResolver) 'same account as an unqualified name matches task principal'
$identityTask.Principal.UserId = 'S-1-5-21-10-20-30-2001'
Assert-Equal $identityFingerprint (Get-TaskFingerprint $identityTask $testAccountResolver) 'same account as a SID matches task principal'
$identityTask.Principal.UserId = 'PC\hezki'
$identityTask.Triggers[0].UserId = 'OTHER\hezki'
Assert-Equal $false ($identityFingerprint -ceq (Get-TaskFingerprint $identityTask $testAccountResolver)) 'same username under a different domain does not match logon trigger'
$identityTask.Triggers[0].UserId = 'hezki'
Assert-Equal $identityFingerprint (Get-TaskFingerprint $identityTask $testAccountResolver) 'same account as an unqualified name matches logon trigger'
$identityTask.Triggers[0].UserId = 'S-1-5-21-10-20-30-2001'
Assert-Equal $identityFingerprint (Get-TaskFingerprint $identityTask $testAccountResolver) 'same account as a SID matches logon trigger'
Assert-Equal $true (Test-HiveTaskAccountMatches 'PC\hezki' 'hezki' $testAccountResolver) 'qualified and unqualified same-account names match'
Assert-Equal $false (Test-HiveTaskAccountMatches 'OTHER\hezki' 'PC\hezki' $testAccountResolver) 'same username in another domain does not match'

$logon = [pscustomobject]@{ CimClass = [pscustomobject]@{ CimClassName = 'MSFT_TaskLogonTrigger' }; UserId = 'PC\captain' }
$otherLogon = [pscustomobject]@{ CimClass = [pscustomobject]@{ CimClassName = 'MSFT_TaskLogonTrigger' }; UserId = 'PC\other' }
$startup = [pscustomobject]@{ CimClass = [pscustomobject]@{ CimClassName = 'MSFT_TaskBootTrigger' }; UserId = '' }
Assert-Equal (Get-HiveTriggerFingerprint @($logon) $testAccountResolver) (Get-HiveTriggerFingerprint @($logon) $testAccountResolver) 'same keepalive logon trigger matches'
Assert-Equal $false ((Get-HiveTriggerFingerprint @($logon) $testAccountResolver) -ceq (Get-HiveTriggerFingerprint @($otherLogon) $testAccountResolver)) 'different keepalive logon user does not match'
Assert-Equal $false ((Get-HiveTriggerFingerprint @($logon)) -ceq (Get-HiveTriggerFingerprint @($startup))) 'different keepalive trigger type does not match'
Assert-Equal $true (Test-HiveKeepaliveTaskEnabled ([pscustomobject]@{ State = 'Ready' })) 'enabled keepalive task matches'
Assert-Equal $false (Test-HiveKeepaliveTaskEnabled ([pscustomobject]@{ State = 'Disabled' })) 'disabled keepalive task is re-registered'

Assert-Equal $true (Test-HiveRegistryValueMatches 0 0 'DWord' 'DWord') 'matching registry value and kind are unchanged'
Assert-Equal $false (Test-HiveRegistryValueMatches '0' 0 'String' 'DWord') 'matching registry text with wrong kind is changed'
Assert-Equal $false (Test-HiveRegistryValueMatches 1 0 'DWord' 'DWord') 'different registry data is changed'

$winlogon = [pscustomobject]@{ AutoAdminLogon = '1'; DefaultUserName = 'captain'; DefaultDomainName = 'PC' }
Assert-Equal $true (Test-HiveAutologonConfigured $winlogon 'captain' 'PC') 'matching Autologon account is configured'
Assert-Equal $false (Test-HiveAutologonConfigured $winlogon 'captain' 'OTHER') 'different Autologon domain is not configured'

$want = [ordered]@{ 'wsl2' = [ordered]@{ 'vmIdleTimeout' = '-1' }; 'general' = [ordered]@{ 'instanceIdleTimeout' = '-1' } }

# No file yet.
$r = Merge-IniLines @() $want
Assert-Equal "[wsl2]|vmIdleTimeout=-1||[general]|instanceIdleTimeout=-1" ($r.Lines -join '|') 'new file'
Assert-Equal 2 @($r.Changed).Count 'new file changes both'

# Already right: nothing changes (idempotent).
$again = Merge-IniLines $r.Lines $want
Assert-Equal 0 @($again.Changed).Count 'second merge changes nothing'
Assert-Equal ($r.Lines -join '|') ($again.Lines -join '|') 'second merge keeps lines'

# Existing file: other keys kept, value updated in place, missing key appended to its section.
$existing = @('# mine', '[wsl2]', 'memory=32GB', 'vmIdleTimeout = 60000', '', '[experimental]', 'autoMemoryReclaim=gradual')
$r = Merge-IniLines $existing $want
Assert-Equal '# mine|[wsl2]|memory=32GB|vmIdleTimeout=-1||[experimental]|autoMemoryReclaim=gradual||[general]|instanceIdleTimeout=-1' ($r.Lines -join '|') 'update and append'

$existing = @('[General]', 'foo=1', '', '[wsl2]', 'swap=0')
$r = Merge-IniLines $existing $want
Assert-Equal '[General]|foo=1|instanceIdleTimeout=-1||[wsl2]|swap=0|vmIdleTimeout=-1' ($r.Lines -join '|') 'insert into existing sections, section names case-insensitive'

# A key with the same name in another section is not touched.
$existing = @('[other]', 'vmIdleTimeout=5')
$r = Merge-IniLines $existing $want
Assert-Equal '[other]|vmIdleTimeout=5||[wsl2]|vmIdleTimeout=-1||[general]|instanceIdleTimeout=-1' ($r.Lines -join '|') 'other section untouched'

# Admin helper task permissions. $stored is what Task Scheduler on the PC returned after the
# installer set "D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;GRGX;;;<user>)".
$me = 'S-1-5-21-10-20-30-1001'
$stored = "D:(A;;FA;;;SY)(A;;FA;;;BA)(A;;0x1200a9;;;$me)(A;;FR;;;SY)"
Assert-Equal $true (Test-HiveHelperTaskAccess $stored $me) 'helper task permissions as Task Scheduler stores them are unchanged'
Assert-Equal $true (Test-HiveHelperTaskAccess "D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;GRGX;;;$me)" $me) 'helper task permissions as the installer writes them are unchanged'
Assert-Equal $false (Test-HiveHelperTaskAccess 'D:(A;;FA;;;SY)(A;;FA;;;BA)' $me) 'helper task this user cannot start is changed'
Assert-Equal $false (Test-HiveHelperTaskAccess "D:(A;;FA;;;SY)(A;;FA;;;BA)(A;;FA;;;$me)" $me) 'helper task this user can rewrite is changed'
Assert-Equal $false (Test-HiveHelperTaskAccess "$stored(A;;GRGX;;;S-1-5-21-10-20-30-1002)" $me) 'helper task another user can start is changed'
Assert-Equal $false (Test-HiveHelperTaskAccess "D:(D;;FA;;;$me)(A;;FA;;;SY)(A;;FA;;;BA)(A;;0x1200a9;;;$me)" $me) 'helper task with a deny entry is changed'
Assert-Equal $false (Test-HiveHelperTaskAccess "D:(A;;FR;;;SY)(A;;FA;;;BA)(A;;0x1200a9;;;$me)" $me) 'helper task without SYSTEM full control is changed'
Assert-Equal $false (Test-HiveHelperTaskAccess '' $me) 'empty task permissions are changed'

# Under -WhatIf, Windows PowerShell 5.1's Get-FileHash returns nothing; step e compares hashes.
$plainHash = Get-HiveFileHash $installPath
$WhatIfPreference = $true
try { $previewHash = Get-HiveFileHash $installPath } finally { $WhatIfPreference = $false }
Assert-Equal 64 "$plainHash".Length 'file hash is a SHA-256 hex string'
Assert-Equal (Get-FileHash -LiteralPath $installPath -Algorithm SHA256).Hash $plainHash 'file hash matches Get-FileHash outside -WhatIf'
Assert-Equal $plainHash $previewHash 'file hash is the same under -WhatIf'

Write-Output "passed=$script:passes failed=$script:failures"
if ($script:failures -gt 0) { exit 1 }
exit 0
