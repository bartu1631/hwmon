# Installs hwmon.exe (next to this script) into Program Files and starts it at every logon,
# elevated and without a UAC prompt. Run as administrator. Re-run to update.
# Uninstall: Unregister-ScheduledTask hwmon -Confirm:$false; Remove-Item "$env:ProgramFiles\hwmon" -Recurse
param([string]$User = [Security.Principal.WindowsIdentity]::GetCurrent().Name)
$ErrorActionPreference = 'Stop'

# Program Files, not a user folder: an exe that auto-runs elevated must not be writable without admin.
$dir = Join-Path $env:ProgramFiles 'hwmon'
Get-Process hwmon -ErrorAction SilentlyContinue | Stop-Process -Force -PassThru | Wait-Process
New-Item -ItemType Directory -Force $dir | Out-Null
Copy-Item (Join-Path $PSScriptRoot 'hwmon.exe') $dir -Force

$task = @{
    TaskName  = 'hwmon'
    Action    = New-ScheduledTaskAction -Execute (Join-Path $dir 'hwmon.exe')
    Trigger   = New-ScheduledTaskTrigger -AtLogOn -User $User
    Principal = New-ScheduledTaskPrincipal -UserId $User -LogonType Interactive -RunLevel Highest
    # Zero time limit: the default (72 h) would kill the overlay after three days.
    Settings  = New-ScheduledTaskSettingsSet -ExecutionTimeLimit ([TimeSpan]::Zero) -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
}
Register-ScheduledTask @task -Force | Out-Null
Start-ScheduledTask -TaskName hwmon
"hwmon kuruldu: $dir (her oturum açılışında başlar)"
