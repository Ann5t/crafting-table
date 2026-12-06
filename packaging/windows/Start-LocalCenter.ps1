param([int]$Port = 8765)
$ErrorActionPreference = 'Stop'
if ($Port -le 0 -or $Port -gt 65535) { throw '端口应为 1 至 65535。' }
$dataDir = Join-Path $env:LOCALAPPDATA 'Antou\center'
$binCenter = Join-Path $PSScriptRoot 'antou-center.exe'
$binWorker = Join-Path $PSScriptRoot 'antou-worker.exe'
$pairFile = Join-Path $dataDir 'center.device.json'
$endpoint = "http://127.0.0.1:$Port"
[void](New-Item -ItemType Directory -Path $dataDir -Force)
$lock = [IO.File]::Open((Join-Path $dataDir 'launcher.lock'), 'OpenOrCreate', 'ReadWrite', 'None')
$hub = $null
$agent = $null
try {
    $used = Get-NetTCPConnection -LocalAddress '127.0.0.1' -LocalPort $Port -State Listen -ErrorAction SilentlyContinue
    if ($used) { throw "本机 $Port 端口已在使用，请连接已有中心，或另选端口。" }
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
            $health = Invoke-RestMethod -Uri "$endpoint/api/v1/health" -TimeoutSec 1
            if ($health.service -eq 'antou' -and $health.ok) { $ready = $true; break }
        } catch { Start-Sleep -Milliseconds 200 }
    }
    if (-not $ready) { throw '等待本机中心就绪超时。' }
    $agent = Start-Process -FilePath $binWorker -ArgumentList ('"{0}"' -f $pairFile) -WindowStyle Hidden -PassThru
    Write-Host "在工作台应用里连接 $endpoint"
    Write-Host ("本人登录凭据保存在 " + (Join-Path $dataDir 'owner.key'))
    Write-Host '保持这个窗口运行。按 Enter 停止本次启动的中心和执行端。'
    [void](Read-Host)
} finally {
    foreach ($process in @($agent, $hub)) {
        if ($null -ne $process -and -not $process.HasExited) { $process.Kill(); $process.WaitForExit() }
    }
    $lock.Dispose()
}
