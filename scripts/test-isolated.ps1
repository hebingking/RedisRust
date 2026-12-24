# RedisRust 隔离测试脚本
# - 清理所有可能触发上游清库用例的环境变量
# - 启动仅绑定 127.0.0.1、动态随机端口、无持久化的本地临时 Redis（便携版 Redis 8.12.2，支持 Array）
# - 运行 Rust 单元/隔离集成测试与前端单元测试
# - finally 内按本轮进程 PID 停止实例并清理临时目录
param(
    [switch]$SkipRust,
    [switch]$SkipUnit,
    [string]$RedisServer = '',
    [string]$RedisCli = ''
)

$ErrorActionPreference = 'Continue'
try { [Console]::OutputEncoding = [System.Text.Encoding]::UTF8; $OutputEncoding = [System.Text.Encoding]::UTF8 } catch {}
$repoRoot = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
if (-not $RedisServer) {
    $RedisServer = Join-Path $repoRoot 'tools\redis\Redis-8.12.2-Windows-x64-msys2\redis-server.exe'
}
if (-not $RedisCli) {
    $RedisCli = Join-Path $repoRoot 'tools\redis\Redis-8.12.2-Windows-x64-msys2\redis-cli.exe'
}
if (-not (Test-Path -LiteralPath $RedisServer)) { throw "找不到隔离 Redis 服务端: $RedisServer" }
if (-not (Test-Path -LiteralPath $RedisCli)) { throw "找不到 redis-cli: $RedisCli" }

# 1) 清除会触发清库/外部实例的继承变量
Get-ChildItem Env: | Where-Object {
    $_.Name -match '^(REDIS_TEST_|RM_IT_|REDISRUST_TEST_)' -or $_.Name -eq 'REDIS_MANAGER_KEYCHAIN_TEST'
} | ForEach-Object { Remove-Item -LiteralPath ('Env:\' + $_.Name) }

# 2) 选择本机空闲端口（仅 127.0.0.1）
$listener = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, 0)
$listener.Start()
$port = ($listener.LocalEndpoint).Port
$listener.Stop()

$runId = [Guid]::NewGuid().ToString('N').Substring(0, 10)
$dataDir = Join-Path $repoRoot "tools\tmp\redis-it-$runId"
New-Item -ItemType Directory -Path $dataDir -Force | Out-Null
$logDir = Join-Path $repoRoot 'delivery\logs'
New-Item -ItemType Directory -Path $logDir -Force | Out-Null
$serverLog = Join-Path $logDir "redis-isolated-$runId.log"

$proc = $null
$failed = $false
$summary = @()

try {
    Write-Host "[isolated] 启动临时 Redis（仅 127.0.0.1:$port，数据目录临时，无持久化）"
    $argLine = "--port $port --bind 127.0.0.1 --protected-mode yes --save `"`" --appendonly no --dir `"$dataDir`" --dbfilename dump.rdb --loglevel warning"
    $proc = Start-Process -FilePath $RedisServer -PassThru -WindowStyle Hidden -RedirectStandardOutput $serverLog -RedirectStandardError "$serverLog.err" -ArgumentList $argLine

    $ready = $false
    for ($i = 0; $i -lt 60; $i++) {
        Start-Sleep -Milliseconds 150
        $pong = & $RedisCli -h 127.0.0.1 -p $port PING 2>$null
        if ($LASTEXITCODE -eq 0 -and $pong -eq 'PONG') { $ready = $true; break }
        if ($proc.HasExited) { throw "Redis 进程提前退出，退出码 $($proc.ExitCode)，日志: $serverLog" }
    }
    if (-not $ready) { throw 'Redis 未在超时内就绪' }

    $ver = (& $RedisCli -h 127.0.0.1 -p $port INFO server | Select-String '^redis_version:').ToString().Trim()
    $clientId = (& $RedisCli -h 127.0.0.1 -p $port CLIENT GETNAME 2>$null)
    $arScan = (& $RedisCli -h 127.0.0.1 -p $port COMMAND INFO ARSCAN ARGREP ARINFO ARLEN | Select-String 'arscan|argrep|arinfo|arlen' -CaseSensitive:$false | Measure-Object).Count
    $summary += "[isolated] PID=$($proc.Id) $ver AR_COMMANDS=$arScan"
    $summary | ForEach-Object { Write-Host $_ }

    # 3) 运行 Rust 测试（仅本脚本创建的实例通过环境变量传入；qa_ipc 等上游清库用例保持未触发）
    $env:REDISRUST_TEST_URL = "redis://127.0.0.1:$port/0"
    $env:REDISRUST_TEST_PORT = "$port"
    Push-Location (Join-Path $repoRoot 'app')
    try {
        if (-not $SkipRust) {
            Write-Host '[isolated] cargo test --locked --manifest-path src-tauri/Cargo.toml'
            & cargo test --locked --manifest-path src-tauri/Cargo.toml 2>&1 | ForEach-Object { $_ }
            if ($LASTEXITCODE -ne 0) { $failed = $true; Write-Host "[isolated] Rust 测试失败，退出码 $LASTEXITCODE" }
        }
        if (-not $failed -and -not $SkipUnit) {
            Write-Host '[isolated] npm run test:unit'
            $npmCmd = $null
            $found = Get-Command npm -ErrorAction SilentlyContinue
            if ($found) { $npmCmd = $found.Source }
            if (-not $npmCmd) {
                foreach ($cand in @(
                    ($env:LOCALAPPDATA + '/Author Software/nvm/.nodejs/npm.exe'),
                    ($env:LOCALAPPDATA + '/Author Software/nvm/.nodejs/npm.cmd'),
                    ($env:ProgramFiles + '/nodejs/npm.cmd'),
                    ($env:ProgramFiles + '/nodejs/npm.exe')
                )) {
                    if (Test-Path -LiteralPath $cand) { $npmCmd = $cand; $env:Path = (Split-Path -Parent $cand) + ';' + $env:Path; break }
                }
            }
            if (-not $npmCmd) { throw '找不到 npm.cmd：请安装 Node.js 或在 PATH 中提供 npm' }
            & $npmCmd run test:unit 2>&1 | ForEach-Object { $_ }
            if ($LASTEXITCODE -ne 0) { $failed = $true; Write-Host "[isolated] 前端测试失败，退出码 $LASTEXITCODE" }
        }
    } finally {
        Pop-Location
    }
} catch {
    $failed = $true
    Write-Host "[isolated] 异常: $($_.Exception.Message)"
} finally {
    if ($proc -and -not $proc.HasExited) {
        try { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue } catch {}
        Start-Sleep -Milliseconds 300
    }
    # 只清理本轮创建且名称匹配的临时目录
    if ((Test-Path -LiteralPath $dataDir) -and ($dataDir -match 'redis-it-[0-9a-f]{10}$')) {
        Remove-Item -LiteralPath $dataDir -Recurse -Force -ErrorAction SilentlyContinue
    }
    Write-Host "[isolated] 已停止临时实例并清理 $dataDir"
}

if ($failed) { exit 1 } else { exit 0 }
