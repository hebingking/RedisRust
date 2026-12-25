#Requires -Version 5.1
# 在项目根目录生成 Windows x64 免安装版与 NSIS 安装包。
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
$toolchain = 'stable-x86_64-pc-windows-msvc'
$target = Join-Path $PSScriptRoot 'src-tauri\target'
$output = Join-Path $PSScriptRoot 'dist'
$config = Join-Path $PSScriptRoot 'scripts\windows-bundle.json'
$originalEnv = @{}
foreach ($name in 'PATH','RUSTUP_HOME','CARGO_HOME','RUSTUP_TOOLCHAIN','CARGO_TARGET_DIR') {
    $originalEnv[$name] = [Environment]::GetEnvironmentVariable($name, 'Process')
}

function Invoke-BuildStep([string]$Program, [string[]]$Arguments) {
    & $Program @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "$Program $($Arguments -join ' ') 执行失败，退出码 $LASTEXITCODE"
    }
}

function Get-BuildDigest([string]$FilePath) {
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try {
        $stream = [IO.File]::OpenRead($FilePath)
        try { return [BitConverter]::ToString($sha.ComputeHash($stream)) }
        finally { $stream.Dispose() }
    } finally { $sha.Dispose() }
}

function Publish-Exe([string]$Source, [string]$Destination) {
    $file = Get-Item -LiteralPath $Source
    if ($file.Length -eq 0) { throw "生成的文件为空 $Source" }
    Copy-Item -LiteralPath $Source -Destination $Destination -Force
    if ((Get-BuildDigest $Destination) -ne (Get-BuildDigest $Source)) {
        throw "文件复制校验失败 $Destination"
    }
    Write-Host ('  {0}  ({1:N2} MiB)' -f $Destination, ($file.Length / 1MB)) -ForegroundColor Green
}

Push-Location -LiteralPath $PSScriptRoot
try {
    Write-Host '[1/3] 检查 Node.js、Tauri 和 Rust MSVC 环境'
    if (!(Get-Command npm.cmd -ErrorAction SilentlyContinue)) { throw '请先安装 Node.js 和 npm。' }

    # 优先沿用已有工具链，也兼容这台机器上的自定义安装目录。
    if (!(Get-Command rustup.exe -ErrorAction SilentlyContinue)) {
        foreach ($homeDir in @($env:CARGO_HOME, "$env:USERPROFILE\.cargo", 'E:\rustEnv\cargo')) {
            if ($homeDir -and (Test-Path -LiteralPath "$homeDir\bin\rustup.exe")) {
                $env:PATH = "$homeDir\bin;$env:PATH"
                if (!$env:CARGO_HOME) { $env:CARGO_HOME = $homeDir }
                break
            }
        }
    }
    if (!(Get-Command rustup.exe -ErrorAction SilentlyContinue)) { throw '请先安装 rustup。' }
    if (!$env:RUSTUP_HOME -and (Test-Path -LiteralPath "E:\rustEnv\rustup\toolchains\$toolchain") -and
            !(Test-Path -LiteralPath "$env:USERPROFILE\.rustup\toolchains\$toolchain")) {
        $env:RUSTUP_HOME = 'E:\rustEnv\rustup'
    }
    $env:RUSTUP_TOOLCHAIN = $toolchain
    $env:CARGO_TARGET_DIR = $target
    if (!(rustup.exe toolchain list | Select-String "^$toolchain( |$)")) {
        throw "缺少 Rust MSVC 工具链，请运行 rustup toolchain install $toolchain"
    }
    Invoke-BuildStep 'cargo.exe' @('--version')
    # 先统一项目版本，再由 Tauri 读取清单并以 --locked 编译。
    Invoke-BuildStep 'node.exe' @('scripts/sync-version.mjs')
    if (!(Test-Path -LiteralPath 'node_modules\.bin\tauri.cmd')) {
        Invoke-BuildStep 'npm.cmd' @('ci')
    }
    $tauri = Join-Path $PSScriptRoot 'node_modules\.bin\tauri.cmd'
    $app = Get-Content -LiteralPath 'src-tauri\tauri.conf.json' -Encoding UTF8 -Raw | ConvertFrom-Json
    $label = "$($app.productName)-$($app.version)-x64"
    $release = Join-Path $target 'release'
    $installer = Join-Path $release "bundle\nsis\$($app.productName)_$($app.version)_x64-setup.exe"

    Write-Host '[2/3] 编译前端和 Release 免安装版'
    # tauri.conf.json 的 beforeBuildCommand 已包含 npm run build。
    Invoke-BuildStep $tauri @('build', '--ci', '--no-bundle', '--config', $config, '--', '--locked')
    [void][IO.Directory]::CreateDirectory($output)
    Publish-Exe "$release\redisrust.exe" "$output\$label.exe"

    Write-Host '[3/3] 用相同的 Release 产物制作 NSIS 安装包'
    Invoke-BuildStep $tauri @('bundle', '--ci', '--bundles', 'nsis', '--config', $config)
    Publish-Exe $installer "$output\$label-setup.exe"
    Write-Host "打包完成，输出目录 $output" -ForegroundColor Green
} finally {
    Pop-Location
    foreach ($name in $originalEnv.Keys) {
        [Environment]::SetEnvironmentVariable($name, $originalEnv[$name], 'Process')
    }
}
