# Build Windows + Linux/arm64 artifacts into dist/
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$rs = Join-Path $root "nexus-rs"
$dist = Join-Path $root "dist"
$win = Join-Path $dist "win-x64"
$arm = Join-Path $dist "linux-arm64"
New-Item -ItemType Directory -Force -Path $win, $arm | Out-Null

Write-Host "==> Windows release"
Push-Location $rs
cargo build --release -p nexusd -p nexus-agentd
if ($LASTEXITCODE -ne 0) { throw "build failed" }
Pop-Location

Copy-Item (Join-Path $rs "target\release\nexusd.exe") $win -Force
Copy-Item (Join-Path $rs "target\release\nexus-agentd.exe") $win -Force
Copy-Item (Join-Path $root "app\install.sh") $dist -Force
Copy-Item (Join-Path $root "DIST.md") $dist -Force

Write-Host "==> Linux/arm64 cross"
wsl -d Ubuntu-26.04-LTS -- bash "/mnt/c/Users/dongy/Documents/Deepseek Project/tmp/nexus-prd/app/build-arm64.sh"
if ($LASTEXITCODE -ne 0) { throw "cross build failed" }

$wslBin = "\\wsl.localhost\Ubuntu-26.04-LTS\root\nexus-rs\target\aarch64-unknown-linux-gnu\release\nexus-agentd"
Copy-Item $wslBin (Join-Path $arm "nexus-agentd") -Force

Write-Host ""
Write-Host "artifacts:"
Get-ChildItem -Recurse $dist -File | ForEach-Object {
    $rel = $_.FullName.Substring($dist.Length + 1)
    $mb = [math]::Round($_.Length / 1MB, 2)
    Write-Host ("  {0,-30} {1,7} MB" -f $rel, $mb)
}
