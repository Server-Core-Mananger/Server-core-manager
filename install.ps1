#Requires -Version 5.1
<#
  Server Core Manager —— 命令行一行安装（Rust 安装器引导）

  安装逻辑本体已经迁到 Rust（scm-install.exe）。本文件只负责：
    1) 从 GitHub Releases / Gitee Releases 下载 scm-install.exe（带 SHA256 校验）
    2) 把环境变量（SCM_DEST / SCM_VERSION / SCM_TIER / SCM_NO_COMMAND / ...）原样传给它并执行

  ⚠ 本文件【绝对不能】带 UTF-8 BOM：irm 会把 BOM 当正文第一个字符，导致 #Requires 解析失败。

  推荐用法（管理员 PowerShell）：
      irm https://gitee.com/orangearc655743/server-core-manager/raw/main/install.ps1 | iex
      irm https://raw.githubusercontent.com/Server-Core-Mananger/Server-core-manager/main/install.ps1 | iex

  可用环境变量（与旧版一致）：
      SCM_DEST / SCM_VERSION / SCM_TIER / SCM_NO_COMMAND / SCM_NO_PROMPT /
      SCM_MIRROR_GITHUB / SCM_MIRROR_GITEE / SCM_EXPECT_SHA256
#>

$ErrorActionPreference = 'Stop'
try { [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12 } catch { }

$owner = 'Server-Core-Mananger'
$repo  = 'Server-core-manager'
$asset = 'scm-install.exe'
$ScmVer = 'v3.0'
$version = if ($env:SCM_VERSION) { [string]$env:SCM_VERSION } else { $ScmVer }
$runAsFile = [bool]$PSCommandPath

function Write-Step { param([string]$Text) Write-Host ('  ' + $Text) -ForegroundColor Cyan }
function Write-Err  { param([string]$Text) Write-Host ('  ' + $Text) -ForegroundColor Red }

$isAdmin = $false
try {
    $id = [Security.Principal.WindowsIdentity]::GetCurrent()
    $isAdmin = (New-Object Security.Principal.WindowsPrincipal -ArgumentList $id).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
} catch { }
if (-not $isAdmin) {
    Write-Err '需要管理员权限。请用【以管理员身份运行】打开 PowerShell 后重试。'
    if ($runAsFile) { exit 1 } else { return }
}

$tmpRoot = Join-Path $env:TEMP ('scm-bootstrap-' + (Get-Date -Format 'yyyyMMdd-HHmmss'))
New-Item -ItemType Directory -Path $tmpRoot -Force | Out-Null
$exePath = Join-Path $tmpRoot $asset

function Save-RemoteFile {
    param([string]$Url, [string]$Path)
    try { if (Test-Path -LiteralPath $Path) { Remove-Item -LiteralPath $Path -Force -ErrorAction SilentlyContinue } } catch { }
    $curl = Join-Path (Join-Path $env:windir 'System32') 'curl.exe'
    if (Test-Path -LiteralPath $curl) {
        $prev = $ErrorActionPreference
        $ErrorActionPreference = 'Continue'
        try { & $curl -L --fail --connect-timeout 15 --retry 3 --retry-delay 3 --ssl-no-revoke -s -S -o $Path $Url 2>$null } finally { $ErrorActionPreference = $prev }
        if ($LASTEXITCODE -eq 0 -and (Test-Path -LiteralPath $Path) -and (Get-Item -LiteralPath $Path).Length -gt 0) { return $true }
    }
    try {
        Invoke-WebRequest -Uri $Url -OutFile $Path -UseBasicParsing -TimeoutSec 300 -ErrorAction Stop
        return ((Test-Path -LiteralPath $Path) -and (Get-Item -LiteralPath $Path).Length -gt 0)
    } catch { return $false }
}

function Test-ExeFile {
    param([string]$Path)
    try {
        if (-not (Test-Path -LiteralPath $Path)) { return $false }
        $fi = Get-Item -LiteralPath $Path
        if ($fi.Length -lt 4096) { return $false }
        $fs = [System.IO.File]::OpenRead($Path)
        try { $b = New-Object byte[] 2; if ($fs.Read($b, 0, 2) -lt 2) { return $false } } finally { $fs.Dispose() }
        return ($b[0] -eq 0x4D -and $b[1] -eq 0x5A)
    } catch { return $false }
}

$ghBase = if ($env:SCM_MIRROR_GITHUB) { ([string]$env:SCM_MIRROR_GITHUB).TrimEnd('/') } else { ('https://github.com/' + $owner + '/' + $repo) }
$gtBase = if ($env:SCM_MIRROR_GITEE) { ([string]$env:SCM_MIRROR_GITEE).TrimEnd('/') } else { 'https://gitee.com/orangearc655743/server-core-manager' }
$urls = @(
    ($ghBase + '/releases/download/' + $version + '/' + $asset),
    ($gtBase + '/releases/download/' + $version + '/' + $asset)
)

Write-Host ''
Write-Host '  ============================================================' -ForegroundColor White
Write-Host '    Server Core Manager  ·  命令行安装' -ForegroundColor White
Write-Host ('    版本 ' + $version) -ForegroundColor DarkGray
Write-Host '  ============================================================' -ForegroundColor White
Write-Host ''
Write-Step '下载 Rust 安装器 scm-install.exe ...'

$ok = $false
foreach ($u in $urls) {
    Write-Step ('试 ' + $u)
    if (-not (Save-RemoteFile -Url $u -Path $exePath)) { Write-Host '    下载失败，换下一条线路。' -ForegroundColor Yellow; continue }
    if (-not (Test-ExeFile -Path $exePath)) { Write-Host '    拿到的不是有效 exe，换下一条线路。' -ForegroundColor Yellow; continue }

    $expected = ''
    if ($env:SCM_EXPECT_SHA256) { $expected = (([string]$env:SCM_EXPECT_SHA256) -replace '[^0-9A-Fa-f]', '').ToUpperInvariant() }
    if (-not $expected) {
        try {
            $side = Join-Path $tmpRoot 'scm-install.exe.sha256'
            if (Save-RemoteFile -Url ($u + '.sha256') -Path $side) {
                $hex = ((Get-Content -LiteralPath $side -Raw -ErrorAction SilentlyContinue) -replace '[^0-9A-Fa-f]', '')
                if ($hex.Length -ge 64) { $expected = $hex.Substring(0, 64).ToUpperInvariant() }
            }
        } catch { }
    }
    if ($expected) {
        $actual = (Get-FileHash -LiteralPath $exePath -Algorithm SHA256).Hash.ToUpperInvariant()
        if ($actual -ne $expected) {
            Write-Err ('安装器哈希不匹配！期望 ' + $expected + '，实际 ' + $actual)
            Write-Err '已中止（不会执行）。请换网络重下或核对发布页 SHA256。'
            Remove-Item -LiteralPath $tmpRoot -Recurse -Force -ErrorAction SilentlyContinue
            if ($runAsFile) { exit 1 } else { return }
        }
        Write-Host ('    哈希校验通过: ' + $actual) -ForegroundColor Green
    }
    $ok = $true
    break
}

if (-not $ok) {
    Write-Err '所有下载线路都失败。'
    Write-Err ('手工下载 ' + $asset + ' 后直接运行，或使用 ServerCoreManager.zip 压缩包安装。')
    Remove-Item -LiteralPath $tmpRoot -Recurse -Force -ErrorAction SilentlyContinue
    if ($runAsFile) { exit 1 } else { return }
}

try {
    & $exePath @args
    $code = $LASTEXITCODE
} finally {
    Remove-Item -LiteralPath $tmpRoot -Recurse -Force -ErrorAction SilentlyContinue
}
if ($runAsFile) { exit $code }
if ($code -ne 0) { Write-Err ('安装器退出码: ' + $code) }
