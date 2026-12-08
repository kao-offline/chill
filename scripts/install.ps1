<#
.SYNOPSIS
  Builds the Chill Chromium core and installs Chill into a Zen Browser install.

.EXAMPLE
  # From an elevated PowerShell (Zen lives in Program Files):
  .\scripts\install.ps1

.EXAMPLE
  .\scripts\install.ps1 -ZenDir "D:\Apps\Zen" -SkipBuild

.EXAMPLE
  .\scripts\install.ps1 -Uninstall
#>
[CmdletBinding()]
param(
  [string]$ZenDir,
  [switch]$SkipBuild,
  [switch]$Uninstall
)
$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot

function Find-Zen {
  $candidates = @(
    "$env:ProgramFiles\Zen Browser",
    "${env:ProgramFiles(x86)}\Zen Browser",
    "$env:LOCALAPPDATA\Zen Browser",
    "$env:LOCALAPPDATA\Programs\Zen Browser"
  )
  foreach ($key in 'HKLM:\SOFTWARE\Mozilla\Zen', 'HKCU:\SOFTWARE\Mozilla\Zen') {
    Get-ChildItem $key -Recurse -ErrorAction SilentlyContinue |
      ForEach-Object { (Get-ItemProperty $_.PSPath -ErrorAction SilentlyContinue).'Install Directory' } |
      Where-Object { $_ } | ForEach-Object { $candidates += $_ }
  }
  $candidates | Where-Object { $_ -and (Test-Path (Join-Path $_ 'zen.exe')) } | Select-Object -First 1
}

if (-not $ZenDir) { $ZenDir = Find-Zen }
if (-not $ZenDir -or -not (Test-Path (Join-Path $ZenDir 'zen.exe'))) {
  throw "Zen Browser not found. Install it from https://zen-browser.app or pass -ZenDir <folder containing zen.exe>."
}
Write-Host "Zen install: $ZenDir"

$files = @{
  'chill.cfg'                        = Join-Path $ZenDir 'chill.cfg'
  'defaults\pref\chill-autoconfig.js' = Join-Path $ZenDir 'defaults\pref\chill-autoconfig.js'
}
$chillDir = Join-Path $ZenDir 'chill'

if ($Uninstall) {
  $files.Values | Where-Object { Test-Path $_ } | Remove-Item -Force
  if (Test-Path $chillDir) { Remove-Item $chillDir -Recurse -Force }
  Write-Host "Chill removed. Restart Zen."
  return
}

# Only one autoconfig file can be active; don't silently clobber another one.
Get-ChildItem (Join-Path $ZenDir 'defaults\pref') -Filter *.js |
  Where-Object { $_.Name -ne 'chill-autoconfig.js' } |
  Where-Object { Select-String -Path $_.FullName -Pattern 'general\.config\.filename' -Quiet } |
  ForEach-Object { Write-Warning "$($_.FullName) also sets general.config.filename (fx-autoconfig/Sine?). Only one bootstrap can win; merge chill.cfg into it if Chill doesn't load." }

$exe = Join-Path $Root 'host\target\release\chill-chromium-host.exe'
if (-not $SkipBuild) {
  Write-Host "Building Chromium core..."
  Push-Location (Join-Path $Root 'host')
  try { cargo build --release; if ($LASTEXITCODE) { throw "cargo build failed" } } finally { Pop-Location }
}
if (-not (Test-Path $exe)) { throw "Missing $exe - build it with: cd host; cargo build --release" }

# Running hosts lock the exe.
Get-Process chill-chromium-host -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue

New-Item -ItemType Directory -Force $chillDir | Out-Null
foreach ($rel in $files.Keys) {
  Copy-Item (Join-Path $Root "browser\$rel") $files[$rel] -Force
}
Copy-Item (Join-Path $Root 'browser\chill\*') $chillDir -Recurse -Force
Copy-Item $exe $chillDir -Force

# The startup cache keeps old chrome code around; make Zen re-read it.
$purge = Join-Path $ZenDir '.purgecaches'
New-Item -ItemType File -Force $purge | Out-Null

Write-Host ""
Write-Host "Chill installed. Restart Zen, then press Ctrl+Alt+E (or click the Gecko/Chromium pill in the address bar)."
Write-Host "Note: Zen updates may remove these files - re-run this script after updating."
