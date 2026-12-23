# Installs the release build for everyday use:
#   - copies ferrulauncher.exe and Everything3_x64.dll to %LOCALAPPDATA%\Programs\FerruLauncher
#   - adds it to the current user's startup programs (HKCU Run, value "FerruLauncher"),
#     written the way the launcher's own "Launch on startup" setting writes it
#   - sets start_with_windows = true in %APPDATA%\FerruLauncher\config.toml so the
#     setting shows as on
#   - starts it (unless -NoStart)
# It also prints any Flow Launcher startup entries, which it leaves alone.
#
# Run it from a normal terminal. From inside the Claude app, writes to AppData and to
# HKCU go to a private copy that only that app sees.
#
#   powershell -NoProfile -File tools\install.ps1 [-NoStart]

param([switch]$NoStart)
$ErrorActionPreference = 'Stop'

$source = Join-Path $PSScriptRoot '..\target\release'
$installFolder = Join-Path $env:LOCALAPPDATA 'Programs\FerruLauncher'
$exe = Join-Path $installFolder 'ferrulauncher.exe'
$runKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$configPath = Join-Path $env:APPDATA 'FerruLauncher\config.toml'

foreach ($file in 'ferrulauncher.exe', 'Everything3_x64.dll') {
    if (-not (Test-Path (Join-Path $source $file))) {
        Write-Host "Missing $file in $source. Build it first: cargo build --release"
        exit 1
    }
}

$running = @(Get-Process ferrulauncher -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $exe })
if ($running.Count -gt 0) {
    Write-Host "The installed launcher is running (process $($running.Id -join ', ')). Close it in Task Manager, then run this again."
    exit 1
}

New-Item -ItemType Directory -Force $installFolder | Out-Null
foreach ($file in 'ferrulauncher.exe', 'Everything3_x64.dll') {
    Copy-Item (Join-Path $source $file) $installFolder -Force
}
Write-Host "Copied to $installFolder"

Set-ItemProperty -Path $runKey -Name 'FerruLauncher' -Value "`"$exe`""
Write-Host "Startup entry: $((Get-ItemProperty $runKey).FerruLauncher)"

# config.toml is read by the toml crate, which needs UTF-8 without a byte order mark.
$utf8 = New-Object System.Text.UTF8Encoding $false
New-Item -ItemType Directory -Force (Split-Path $configPath) | Out-Null
$config = if (Test-Path $configPath) { [System.IO.File]::ReadAllText($configPath) } else { '' }
if ($config -match '(?m)^\s*start_with_windows\s*=') {
    $config = $config -replace '(?m)^(\s*start_with_windows\s*=\s*)\S+', '${1}true'
} elseif ($config -match '(?m)^\[behaviour\]\s*$') {
    $config = $config -replace '(?m)^(\[behaviour\])\s*$', "`$1`nstart_with_windows = true"
} else {
    $config = $config.TrimEnd() + "`n`n[behaviour]`nstart_with_windows = true`n"
}
[System.IO.File]::WriteAllText($configPath, $config.TrimStart(), $utf8)
Write-Host "Settings: start_with_windows = true in $configPath"

$flowRun = (Get-ItemProperty $runKey).PSObject.Properties | Where-Object { $_.Name -like '*Flow*' }
$flowTasks = @(Get-ScheduledTask -ErrorAction SilentlyContinue | Where-Object { $_.TaskName -like '*Flow*' })
$startupFolder = [Environment]::GetFolderPath('Startup')
$flowShortcuts = @(Get-ChildItem $startupFolder -Filter '*Flow*' -ErrorAction SilentlyContinue)
if ($flowRun -or $flowTasks.Count -gt 0 -or $flowShortcuts.Count -gt 0) {
    Write-Host 'Flow Launcher still starts with Windows:'
    $flowRun | ForEach-Object { Write-Host "  startup entry $($_.Name) = $($_.Value)" }
    $flowTasks | ForEach-Object { Write-Host "  scheduled task $($_.TaskPath)$($_.TaskName) ($($_.State))" }
    $flowShortcuts | ForEach-Object { Write-Host "  shortcut $($_.FullName)" }
} else {
    Write-Host 'Flow Launcher has no startup entry.'
}

if (-not $NoStart) {
    Start-Process $exe
    Start-Sleep -Seconds 2
    $started = @(Get-Process ferrulauncher -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $exe })
    if ($started.Count -gt 0) { Write-Host "Started: process $($started.Id -join ', ')" } else { Write-Host 'It did not start.' }
}
