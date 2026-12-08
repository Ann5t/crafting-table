param([int]$Port = 8765)
$ErrorActionPreference = 'Stop'
if ($Port -le 0 -or $Port -gt 65535) { throw '端口应为 1 至 65535。' }
$profileData = Join-Path $env:LOCALAPPDATA 'Crafting Table'
$legacyDir = Join-Path $env:LOCALAPPDATA 'Antou\center'
$binCenter = Join-Path $PSScriptRoot 'crafting-table-center.exe'
$binWorker = Join-Path $PSScriptRoot 'crafting-table-worker.exe'
[void](New-Item -ItemType Directory -Path $profileData -Force)
$profileData = (Resolve-Path -LiteralPath $profileData).ProviderPath
$dataDir = Join-Path $profileData 'center'
$pairFile = Join-Path $dataDir 'center.device.json'
$endpoint = "http://127.0.0.1:$Port"

function Initialize-CenterDirectory {
    if (Test-Path -LiteralPath $dataDir -PathType Container) { return }
    if (!(Test-Path -LiteralPath $legacyDir -PathType Container)) {
        [void](New-Item -ItemType Directory -Path $dataDir)
        return
    }

    $staging = Join-Path $profileData ('center-migration-' + [guid]::NewGuid().ToString('N'))
    [void](New-Item -ItemType Directory -Path $staging)
    $staging = (Resolve-Path -LiteralPath $staging).ProviderPath
    if ((Split-Path -Parent $staging) -ne $profileData) { throw '暂存目录不在工作台数据目录中。' }
    $databaseGuard = $null
    try {
        # The legacy launcher lock is already held. Also exclude direct writers during the copy.
        $database = Join-Path $legacyDir 'desk.sqlite3'
        if (Test-Path -LiteralPath $database -PathType Leaf) {
            try {
                $databaseGuard = [IO.File]::Open($database, 'Open', 'Read', 'Read')
            } catch [IO.IOException] {
                throw '旧版本机数据库正在使用。请关闭正在使用旧数据的中心，再启动新版。'
            }
        }
        Get-ChildItem -LiteralPath $legacyDir -Force | Where-Object Name -ne 'launcher.lock' | ForEach-Object {
            Copy-Item -LiteralPath $_.FullName -Destination $staging -Recurse -Force
        }
        [IO.Directory]::Move($staging, $dataDir)
        Write-Host '已迁移旧版本机中心数据。'
    } finally {
        if ($null -ne $databaseGuard) { $databaseGuard.Dispose() }
        if (Test-Path -LiteralPath $staging -PathType Container) {
            $pending = Get-Item -LiteralPath $staging -Force
            if ($pending.Parent.FullName -eq $profileData -and
                !($pending.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
                Remove-Item -LiteralPath $pending.FullName -Recurse -Force
            }
        }
    }
}

try {
    $lock = [IO.File]::Open((Join-Path $profileData 'center-launcher.lock'), 'OpenOrCreate', 'ReadWrite', 'None')
} catch [IO.IOException] {
    throw '工作台本机中心已经启动或正在迁移。'
}
$legacyLock = $null
$hub = $null
$agent = $null
try {
    $used = Get-NetTCPConnection -LocalAddress '127.0.0.1' -LocalPort $Port -State Listen -ErrorAction SilentlyContinue
    if ($used) { throw "本机 $Port 端口已在使用，请连接已有中心，或另选端口。" }
    if (Test-Path -LiteralPath $legacyDir -PathType Container) {
        try {
            $legacyLock = [IO.File]::Open((Join-Path $legacyDir 'launcher.lock'), 'OpenOrCreate', 'ReadWrite', 'None')
        } catch [IO.IOException] {
            throw '旧版本机中心仍在运行。请关闭旧版启动窗口，再启动新版。'
        }
    }
    Initialize-CenterDirectory
    if (-not (Test-Path -LiteralPath $pairFile)) {
        & $binCenter --data $dataDir pair center --server $endpoint --out $pairFile
        if ($LASTEXITCODE -ne 0) { throw '本机执行端配对失败。' }
    } else {
        $recordedServer = (Get-Content -LiteralPath $pairFile -Raw | ConvertFrom-Json).server
        if ($recordedServer -ne $endpoint) { throw "已配对本机中心的地址为 $recordedServer，请使用它的端口。" }
    }
    $hub = Start-Process -FilePath $binCenter -ArgumentList @('--data', ('"{0}"' -f $dataDir), 'serve', '--port', $Port) -WindowStyle Hidden -PassThru
    $ready = $false
    foreach ($attempt in 1..40) {
        if ($hub.HasExited) { throw '本机中心未能启动。' }
        try {
            $health = Invoke-RestMethod -Uri "$endpoint/api/health" -TimeoutSec 1
            if ($health.service -eq 'crafting-table' -and $health.ok) { $ready = $true; break }
        } catch { Start-Sleep -Milliseconds 200 }
    }
    if (-not $ready) { throw '等待本机中心就绪超时。' }
    $agent = Start-Process -FilePath $binWorker -ArgumentList ('"{0}"' -f $pairFile) -WindowStyle Hidden -PassThru
    $ownerKeyPath = Join-Path $dataDir 'owner.key'
    Write-Host "本机中心已就绪 $endpoint"
    if (-not [Console]::IsOutputRedirected -and -not [Console]::IsInputRedirected) {
        $ownerToken = (Get-Content -LiteralPath $ownerKeyPath -Raw).Trim()
        if ($ownerToken -notmatch '\A[!-~]{1,256}\z') { throw '本机管理凭据无效。' }
        $connectionJson = ConvertTo-Json -InputObject @{url = $endpoint; token = $ownerToken} -Compress
        $encoded = [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($connectionJson))
        $code = 'ct-connect-v1:' + $encoded.TrimEnd('=').Replace('+', '-').Replace('/', '_')
        Write-Host '把下面一整行粘贴到新版工作台的「管理凭据或连接码」，再点「连接中心」。'
        Write-Host $code
    }
    Write-Host "已有版本可手动填本机地址，管理凭据保存在 $ownerKeyPath"
    Write-Host '保持这个窗口运行。按 Enter 停止本次启动的中心和执行端。'
    [void](Read-Host)
} finally {
    try {
        foreach ($process in @($agent, $hub)) {
            if ($null -ne $process -and -not $process.HasExited) { $process.Kill(); $process.WaitForExit() }
        }
    } finally {
        if ($null -ne $legacyLock) { $legacyLock.Dispose() }
        $lock.Dispose()
    }
}
