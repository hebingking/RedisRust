# 启动一个本地临时 Redis（仅 127.0.0.1），用于开发调试与实机截图；不接触用户现有 Redis。
param(
    [int]$Port = 6399,
    [string]$DataDir = '',
    [switch]$Stop
)
$ErrorActionPreference = 'Continue'
$repoRoot = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$redisServer = Join-Path $repoRoot 'tools\redis\Redis-8.12.2-Windows-x64-msys2\redis-server.exe'
$redisCli = Join-Path $repoRoot 'tools\redis\Redis-8.12.2-Windows-x64-msys2\redis-cli.exe'
if (-not $DataDir) { $DataDir = Join-Path $repoRoot "tools\tmp\redis-dev-$Port" }
$pidFile = Join-Path $DataDir 'redis.pid'

if ($Stop) {
    if (Test-Path -LiteralPath $pidFile) {
        $oldPid = [int](Get-Content -LiteralPath $pidFile -Raw).Trim()
        try { Stop-Process -Id $oldPid -Force -ErrorAction SilentlyContinue; Write-Host "已停止临时 Redis PID=$oldPid" } catch { Write-Host "停止失败/已退出: $oldPid" }
        Remove-Item -LiteralPath $pidFile -Force -ErrorAction SilentlyContinue
    } else { Write-Host '未找到 PID 文件' }
    exit 0
}

if (-not (Test-Path -LiteralPath $redisServer)) { throw "找不到 $redisServer" }
New-Item -ItemType Directory -Path $DataDir -Force | Out-Null
$pong = & $redisCli -h 127.0.0.1 -p $Port PING 2>$null
if ($LASTEXITCODE -eq 0 -and $pong -eq 'PONG') {
    Write-Host "127.0.0.1:$Port 已有 Redis 在运行：$pong"
    exit 0
}
$log = Join-Path $DataDir 'redis.log'
$argLine = "--port $Port --bind 127.0.0.1 --protected-mode yes --save `"`" --appendonly no --dir `"$DataDir`" --loglevel notice"
$p = Start-Process -FilePath $redisServer -PassThru -WindowStyle Hidden -RedirectStandardOutput $log -RedirectStandardError "$log.err" -ArgumentList $argLine
Set-Content -LiteralPath $pidFile -Value $p.Id
for ($i = 0; $i -lt 40; $i++) {
    Start-Sleep -Milliseconds 150
    $pong = & $redisCli -h 127.0.0.1 -p $Port PING 2>$null
    if ($LASTEXITCODE -eq 0 -and $pong -eq 'PONG') { Write-Host "临时 Redis 已启动 127.0.0.1:$Port PID=$($p.Id)"; exit 0 }
}
throw 'Redis 启动超时'
