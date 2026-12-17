$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot
cargo build --release --offline
New-Item -ItemType Directory -Path (Join-Path $PSScriptRoot 'dist') -Force | Out-Null
Copy-Item (Join-Path $PSScriptRoot 'target\release\muse-proxy-launcher.exe') (Join-Path $PSScriptRoot 'dist\muse-proxy-launcher.exe') -Force
$size = (Get-Item (Join-Path $PSScriptRoot 'dist\muse-proxy-launcher.exe')).Length
Write-Host ("built: " + (Join-Path $PSScriptRoot 'dist\muse-proxy-launcher.exe') + " (" + [math]::Round($size/1KB) + " KB)")
