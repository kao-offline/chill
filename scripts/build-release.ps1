<#
.SYNOPSIS
  Builds ChillSetup.exe and puts it (plus the installer demo) into website/ for Cloudflare.

.EXAMPLE
  .\scripts\build-release.ps1
  .\scripts\build-release.ps1 -SiteUrl https://chill.kaooffline.top
#>
param([string]$SiteUrl)
$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot

function Invoke-Cargo($dir) {
  Push-Location (Join-Path $Root $dir)
  try { cargo build --release; if ($LASTEXITCODE) { throw "cargo build failed in $dir" } } finally { Pop-Location }
}

Write-Host "1/3  Chromium host"
Invoke-Cargo 'host'

Write-Host "2/3  Installer (embeds the host and browser/ files)"
if ($SiteUrl) { $env:CHILL_SITE_URL = $SiteUrl }
Invoke-Cargo 'installer'

Write-Host "3/3  Website assets"
$site = Join-Path $Root 'website'
New-Item -ItemType Directory -Force (Join-Path $site 'download') | Out-Null
Copy-Item (Join-Path $Root 'installer\target\release\ChillSetup.exe') (Join-Path $site 'download\ChillSetup.exe') -Force
Copy-Item (Join-Path $Root 'installer\ui\index.html') (Join-Path $site 'installer-demo.html') -Force

$exe = Get-Item (Join-Path $site 'download\ChillSetup.exe')
$hash = (Get-FileHash $exe -Algorithm SHA256).Hash.ToLower()
"$hash  ChillSetup.exe" | Set-Content -Encoding ascii (Join-Path $site 'download\ChillSetup.exe.sha256')
Write-Host ("Done. ChillSetup.exe {0:N1} MB, sha256 {1}" -f ($exe.Length / 1MB), $hash)
Write-Host "Deploy: npx wrangler deploy   (serves website/ at https://chill.kaooffline.top)"
