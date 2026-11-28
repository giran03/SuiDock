<#
  Watches the source and rebuilds and restarts SuiDock whenever something changes.
  Started by "SuiDock Dev.bat"; press Ctrl+C here to stop.

  A running exe is locked, so a build over it would fail. The app therefore runs from a copy in
  target\dev-run and the build goes to the normal target folder. A failed build leaves the
  running copy alone. Only one SuiDock can run at a time, so a copy running from somewhere else
  is closed first and reopened when this script stops.
#>
param([switch]$Release)

Set-Location (Split-Path $PSScriptRoot -Parent)
$root = (Get-Location).Path
$profileDir = if ($Release) { 'release' } else { 'debug' }
$cargoArgs = @('build')
if ($Release) { $cargoArgs += '--release' }
$builtExe = Join-Path $root "target\$profileDir\suidock.exe"
$runDir = Join-Path $root 'target\dev-run'
$runExe = Join-Path $runDir 'suidock.exe'

# Changes to these mean a rebuild.
$dirs = @('src', 'assets', 'changelogs') | Where-Object { Test-Path -LiteralPath $_ }
$files = @('Cargo.toml', 'Cargo.lock', 'build.rs') | Where-Object { Test-Path -LiteralPath $_ }

function Get-Stamp {
    $items = @(Get-ChildItem -LiteralPath $dirs -Recurse -File -ErrorAction SilentlyContinue) + @(Get-Item -LiteralPath $files -ErrorAction SilentlyContinue)
    $sb = [System.Text.StringBuilder]::new()
    foreach ($it in ($items | Sort-Object FullName)) {
        [void]$sb.Append($it.FullName).Append('|').Append($it.Length).Append('|').Append($it.LastWriteTimeUtc.Ticks).Append("`n")
    }
    $bytes = [System.Text.Encoding]::UTF8.GetBytes($sb.ToString())
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try {
        [BitConverter]::ToString($sha.ComputeHash($bytes))
    } finally {
        $sha.Dispose()
    }
}

function Write-Step($text, $color) {
    Write-Host ("[{0}] {1}" -f (Get-Date -Format 'HH:mm:ss'), $text) -ForegroundColor $color
}

# Closes every SuiDock and waits until they are really gone: Windows can hold an exe locked for a
# moment after its process ends.
function Stop-Running {
    for ($i = 0; $i -lt 20; $i++) {
        $running = @(Get-Process suidock -ErrorAction SilentlyContinue)
        if ($running.Count -eq 0) { return }
        $exe = $running[0].Path
        $running | Stop-Process -Force -ErrorAction SilentlyContinue
        Start-Sleep -Milliseconds 250
        # Force-killing skips SuiDock's cleanup and its watchdog: put the taskbar back.
        if ($exe) { & $exe --restore | Out-Null }
    }
}

# Copies the new build over the one that was running, retrying while the old file is still locked.
function Copy-Build {
    for ($i = 0; $i -lt 20; $i++) {
        try {
            Copy-Item -LiteralPath $builtExe -Destination $runExe -Force -ErrorAction Stop
            return $true
        } catch {
            Start-Sleep -Milliseconds 250
        }
    }
    return $false
}

function Invoke-Build {
    Write-Step 'Building...' Cyan
    & cargo @cargoArgs
    if ($LASTEXITCODE -ne 0) {
        Write-Step 'Build failed; the running SuiDock was left alone. Waiting for the next change.' Red
        return
    }
    Stop-Running
    New-Item -ItemType Directory -Force -Path $runDir | Out-Null
    if (-not (Copy-Build)) {
        Write-Step 'Could not replace the old copy (still locked); starting the previous build again.' Red
        if (Test-Path -LiteralPath $runExe) { Start-Process -FilePath $runExe -ArgumentList '--dev' }
        return
    }
    Start-Process -FilePath $runExe -ArgumentList '--dev'
    Write-Step 'Running the new build. Waiting for changes (Ctrl+C to stop).' Green
}

# A copy running from outside this folder (an installed one) is reopened at the end.
$outside = (Get-Process suidock -ErrorAction SilentlyContinue | Select-Object -First 1).Path
if ($outside -and $outside.StartsWith("$root\target\", [System.StringComparison]::OrdinalIgnoreCase)) { $outside = $null }

try {
    $stamp = Get-Stamp
    Invoke-Build
    while ($true) {
        Start-Sleep -Milliseconds 700
        $now = Get-Stamp
        if ($now -eq $stamp) { continue }
        # Editors save in bursts: wait until the files stop changing before building.
        do {
            $stamp = $now
            Start-Sleep -Milliseconds 500
            $now = Get-Stamp
        } while ($now -ne $stamp)
        Write-Step 'Change detected.' Yellow
        $stamp = $now
        Invoke-Build
    }
} finally {
    Write-Host ''
    Stop-Running
    if ($outside) {
        Write-Step "Reopening $outside" Cyan
        Start-Process -FilePath $outside
    }
}
