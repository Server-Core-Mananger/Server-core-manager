# 构建 Rust 核心并复制到运行位置
# 用法：powershell -File core\build.ps1
$ErrorActionPreference = 'Stop'
$here = $PSScriptRoot
$root = Split-Path -Parent $here
Push-Location $here
try {
    cargo build --release
    if ($LASTEXITCODE -ne 0) { throw ('cargo build 失败，退出码 ' + $LASTEXITCODE) }
    $relDir = Join-Path $here 'target\release'
    $dll = Join-Path $relDir 'scm_core.dll'
    $exe = Join-Path $relDir 'scm.exe'
    $inst = Join-Path $relDir 'scm-install.exe'
    if (-not (Test-Path -LiteralPath $dll)) { throw ('找不到构建产物：' + $dll) }
    $dstDir = Join-Path $root 'ui\bin'
    if (-not (Test-Path -LiteralPath $dstDir)) { New-Item -ItemType Directory -Path $dstDir -Force | Out-Null }
    Copy-Item -LiteralPath $dll -Destination (Join-Path $dstDir 'scm_core.dll') -Force
    Write-Host ('已更新 ' + (Join-Path $dstDir 'scm_core.dll')) -ForegroundColor Green
    if (Test-Path -LiteralPath $exe) {
        Copy-Item -LiteralPath $exe -Destination (Join-Path $root 'scm.exe') -Force
        Write-Host ('已更新 ' + (Join-Path $root 'scm.exe')) -ForegroundColor Green
    }
    if (Test-Path -LiteralPath $inst) {
        Copy-Item -LiteralPath $inst -Destination (Join-Path $root 'scm-install.exe') -Force
        Write-Host ('已更新 ' + (Join-Path $root 'scm-install.exe')) -ForegroundColor Green
    }
} finally {
    Pop-Location
}
