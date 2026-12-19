#Requires -Version 5.1
<#
  打包发布压缩包（给 GitHub Releases 用）

  产出到 dist\ ：
    ServerCoreManager.zip              固定名字。安装引导 install.ps1 按
                                        releases/download/<版本>/ServerCoreManager.zip 取它。
    ServerCoreManager-<版本>.zip       带版本号，给人看的。
    scm-install.exe                    Rust 安装器，作为独立 Release 资产供 install.ps1 引导下载。
    *.sha256                           上述文件的 SHA256 侧车。

  流程：先构建 Rust 核心与安装器（core\），再编译 C# 界面（ui\bin\ScmUi.exe），
  然后把运行时二进制复制进暂存目录。发布包只含运行所需文件与素材，不含源码与 PowerShell 后端。

  用法：
    .\pack.ps1 -Version v1.0.0
    .\pack.ps1 -Version v1.0.0 -Sign -Thumbprint <证书指纹>
    .\pack.ps1 -Version v1.0.0 -Sign -PfxPath .\签名\证书.pfx
#>
[CmdletBinding()]
param(
    [string]$Version = 'v0.0.0',
    [string]$OutDir = '',
    [switch]$KeepStage,
    [switch]$Sign,
    [string]$Thumbprint = '',
    [string]$PfxPath = '',
    [string]$PfxPassword = ''
)

$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
if (-not $OutDir) { $OutDir = Join-Path $root 'dist' }

$files = @(
    'README.md', 'README.en.md', 'LICENSE',
    'install.ps1', 'RELEASE_NOTES.md', 'Sign-GuiReady.ps1',
    'Setup-LegacyPrereq.ps1', 'Setup-LegacyPrereq.cmd',
    '一键运行.bat', '打开命令行菜单.bat', '安装一行命令.bat'
)
$dirs = @('lib', 'launcher', 'setup', 'docs', 'store', 'scripts')

$denyDirs = @('logs', 'reports', 'backup', 'state', 'payload', 'dist', '.git',
              'runtimes', 'databases', 'data', 'reference')
$denyExt  = @('.exe', '.msi', '.zip')
$denyNames = @('catalog.user.json', 'monorepo-polyrepo-plan.md')

# ---------------------------------------------------------------- Rust 核心 + 安装器
Write-Host ''
Write-Host '  构建 Rust 核心 (core) ...' -ForegroundColor Cyan
$coreDir = Join-Path $root 'core'
$cargo = Get-Command cargo -ErrorAction SilentlyContinue
if (-not $cargo) { throw '找不到 cargo：打包需要 Rust 1.77.2 工具链（core\rust-toolchain.toml）' }
Push-Location $coreDir
try {
    & cargo build --release
    if ($LASTEXITCODE -ne 0) { throw ('cargo build --release 失败，退出码 ' + $LASTEXITCODE) }
} finally { Pop-Location }
$relDir = Join-Path $coreDir 'target\release'
$scmExe = Join-Path $relDir 'scm.exe'
$installExe = Join-Path $relDir 'scm-install.exe'
$coreDll = Join-Path $relDir 'scm_core.dll'
foreach ($p in @($scmExe, $installExe, $coreDll)) {
    if (-not (Test-Path -LiteralPath $p)) { throw ('缺少 Rust 构建产物：' + $p) }
}
Write-Host ('  scm.exe ' + [math]::Round((Get-Item -LiteralPath $scmExe).Length / 1KB, 1) + ' KB') -ForegroundColor Gray
Write-Host ('  scm-install.exe ' + [math]::Round((Get-Item -LiteralPath $installExe).Length / 1KB, 1) + ' KB') -ForegroundColor Gray
Write-Host ('  scm_core.dll ' + [math]::Round((Get-Item -LiteralPath $coreDll).Length / 1KB, 1) + ' KB') -ForegroundColor Gray

# ---------------------------------------------------------------- 原生界面（C#）
$uiBuild = Join-Path $root 'ui\build-ui.ps1'
$uiExe   = Join-Path $root 'ui\bin\ScmUi.exe'
if (Test-Path -LiteralPath $uiBuild) {
    Write-Host ''
    Write-Host '  编译原生界面 (ui\*.cs) ...' -ForegroundColor Cyan
    & $uiBuild
    if ($LASTEXITCODE -ne 0) { throw ('原生界面编译失败，退出码 ' + $LASTEXITCODE) }
}

$stage = Join-Path $env:TEMP ('scm-pack-' + (Get-Date -Format 'yyyyMMdd-HHmmss'))
New-Item -ItemType Directory -Path $stage -Force | Out-Null

foreach ($f in $files) {
    $p = Join-Path $root $f
    if (Test-Path -LiteralPath $p -PathType Leaf) {
        Copy-Item -LiteralPath $p -Destination $stage -Force
    } else {
        Write-Warning ('缺少文件，已跳过: ' + $f)
    }
}

foreach ($d in $dirs) {
    $p = Join-Path $root $d
    if (-not (Test-Path -LiteralPath $p -PathType Container)) { Write-Warning ('缺少目录，已跳过: ' + $d); continue }
    Get-ChildItem -LiteralPath $p -Recurse -File | ForEach-Object {
        $rel  = $_.FullName.Substring($root.Length).TrimStart('\')
        $skip = $false
        foreach ($seg in ($rel -split '\\')) { if ($denyDirs -contains $seg) { $skip = $true } }
        if ($denyNames -contains $_.Name) { $skip = $true }
        if ($denyExt -contains $_.Extension.ToLower()) { $skip = $true }
        # 终端美化：第三方程序与字体不内置（安装时下载）
        if ($rel -match '(?i)^setup\\console\\[^\\]+\.(exe|ttf|otf)$') { $skip = $true }
        if ($skip) { return }
        $to = Join-Path $stage $rel
        $toDir = Split-Path -Parent $to
        if (-not (Test-Path -LiteralPath $toDir)) { New-Item -ItemType Directory -Path $toDir -Force | Out-Null }
        Copy-Item -LiteralPath $_.FullName -Destination $to -Force
    }
}

# 运行时二进制
Copy-Item -LiteralPath $scmExe -Destination (Join-Path $stage 'scm.exe') -Force
Copy-Item -LiteralPath $installExe -Destination (Join-Path $stage 'scm-install.exe') -Force
$uiStage = Join-Path $stage 'ui\bin'
New-Item -ItemType Directory -Path $uiStage -Force | Out-Null
if (Test-Path -LiteralPath $uiExe) {
    Copy-Item -LiteralPath $uiExe -Destination (Join-Path $uiStage 'ScmUi.exe') -Force
    Write-Host ('  已纳入原生界面: ui\bin\ScmUi.exe（{0} KB）' -f [math]::Round((Get-Item -LiteralPath $uiExe).Length / 1KB, 1)) -ForegroundColor Green
} else {
    Write-Warning '没有 ui\bin\ScmUi.exe —— 发布包将没有图形界面。'
}
Copy-Item -LiteralPath $coreDll -Destination (Join-Path $uiStage 'scm_core.dll') -Force
Write-Host '  已纳入 Rust 核心: scm.exe / scm-install.exe / ui\bin\scm_core.dll' -ForegroundColor Green

# ---------------------------------------------------------------- 签名（可选）
if ($Sign) {
    $signScript = Join-Path $root 'Sign-GuiReady.ps1'
    if (-not (Test-Path -LiteralPath $signScript)) {
        Write-Warning '找不到 Sign-GuiReady.ps1，跳过签名。'
    } else {
        Write-Host ''
        Write-Host '  给包内脚本签名 ...' -ForegroundColor Cyan
        $signArgs = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $signScript, '-Root', $stage, '-Quiet')
        if ($Thumbprint)   { $signArgs += @('-Thumbprint', $Thumbprint) }
        if ($PfxPath)      { $signArgs += @('-PfxPath', $PfxPath) }
        if ($PfxPassword)  { $signArgs += @('-PfxPassword', $PfxPassword) }
        & powershell @signArgs
        if ($LASTEXITCODE -ne 0) {
            Write-Warning ('签名未成功（退出码 {0}）—— 本次仍会打包，但包内脚本没有签名。' -f $LASTEXITCODE)
        }
    }
}

# ---------------------------------------------------------------- 完整性清单（Rust）
Write-Host ''
Write-Host '  生成完整性清单 manifest.sha256 ...' -ForegroundColor Cyan
$stageScm = Join-Path $stage 'scm.exe'
& $stageScm manifest create $stage (Join-Path $stage 'manifest.sha256')
if ($LASTEXITCODE -ne 0) { throw '生成完整性清单失败' }
& $stageScm manifest verify $stage | Out-Null
if ($LASTEXITCODE -ne 0) { throw '完整性清单自检失败' }

if (-not (Test-Path -LiteralPath $OutDir)) { New-Item -ItemType Directory -Path $OutDir -Force | Out-Null }
$plain   = Join-Path $OutDir 'ServerCoreManager.zip'
$versioned = Join-Path $OutDir ('ServerCoreManager-' + $Version + '.zip')
foreach ($z in @($plain, $versioned)) { if (Test-Path -LiteralPath $z) { Remove-Item -LiteralPath $z -Force } }

Add-Type -AssemblyName System.IO.Compression -ErrorAction SilentlyContinue
Add-Type -AssemblyName System.IO.Compression.FileSystem -ErrorAction SilentlyContinue

function New-ZipFromDirectory {
    param([string]$SourceDir, [string]$ZipPath)
    $fs = [System.IO.File]::Open($ZipPath, [System.IO.FileMode]::CreateNew)
    try {
        $zip = New-Object System.IO.Compression.ZipArchive($fs, [System.IO.Compression.ZipArchiveMode]::Create)
        try {
            $base = (Get-Item -LiteralPath $SourceDir).FullName.TrimEnd('\') + '\'
            Get-ChildItem -LiteralPath $SourceDir -Recurse -File | ForEach-Object {
                $rel = $_.FullName.Substring($base.Length).Replace('\', '/')
                $entry = $zip.CreateEntry($rel, [System.IO.Compression.CompressionLevel]::Optimal)
                $out = $entry.Open()
                try {
                    $in = [System.IO.File]::OpenRead($_.FullName)
                    try { $in.CopyTo($out) } finally { $in.Dispose() }
                } finally { $out.Dispose() }
            }
        } finally { $zip.Dispose() }
    } catch {
        try { $fs.Dispose() } catch { }
        Remove-Item -LiteralPath $ZipPath -Force -ErrorAction SilentlyContinue
        throw
    }
    $fs.Dispose()
}

New-ZipFromDirectory -SourceDir $stage -ZipPath $plain
Copy-Item -LiteralPath $plain -Destination $versioned -Force

# 安装器单独放一份到 dist（install.ps1 引导下载它）
$distInstall = Join-Path $OutDir 'scm-install.exe'
Copy-Item -LiteralPath $installExe -Destination $distInstall -Force

Write-Host ''
Write-Host '  打包完成' -ForegroundColor Green
foreach ($z in @($plain, $versioned, $distInstall)) {
    $kb = [math]::Round((Get-Item -LiteralPath $z).Length / 1KB, 1)
    Write-Host ('    {0,-46} {1,8} KB' -f (Split-Path $z -Leaf), $kb) -ForegroundColor Gray
}
$count = (Get-ChildItem -LiteralPath $stage -Recurse -File).Count
Write-Host ('  包内文件 {0} 个' -f $count) -ForegroundColor Gray

# SHA256 侧车
Write-Host ''
Write-Host '  发布文件 SHA256（上传 Release 时连同 .sha256 一起传）:' -ForegroundColor Cyan
foreach ($z in @($plain, $versioned, $distInstall)) {
    $h = (Get-FileHash -LiteralPath $z -Algorithm SHA256).Hash.ToUpperInvariant()
    $side = $z + '.sha256'
    [System.IO.File]::WriteAllText($side, ($h + '  ' + (Split-Path $z -Leaf) + "`r`n"), (New-Object System.Text.UTF8Encoding($false)))
    Write-Host ('    {0,-46} {1}' -f (Split-Path $z -Leaf), $h) -ForegroundColor Gray
}

# 终端美化文本资产自检
$conDir  = Join-Path $stage 'setup\console'
$conPkgs = @()
if (Test-Path -LiteralPath $conDir) { $conPkgs = @(Get-ChildItem -LiteralPath $conDir -File -ErrorAction SilentlyContinue) }
$conMissing = @()
if (@($conPkgs | Where-Object { $_.Name -match '(?i)\.omp\.json$' }).Count -eq 0) { $conMissing += '*.omp.json' }
if (@($conPkgs | Where-Object { $_.Name -eq 'scm-term.cmd' }).Count -eq 0) { $conMissing += 'scm-term.cmd' }
if (@($conPkgs | Where-Object { $_.Name -eq 'Set-ScmConsoleFont.ps1' }).Count -eq 0) { $conMissing += 'Set-ScmConsoleFont.ps1' }
if ($conMissing.Count -eq 0) {
    Write-Host '  终端美化文本资产: 已包含' -ForegroundColor Green
} else {
    Write-Warning ('setup\console 下缺少文本资产：' + ($conMissing -join '、'))
}

if ($KeepStage) { Write-Host ('  暂存目录保留在: ' + $stage) -ForegroundColor DarkGray }
else { Remove-Item -LiteralPath $stage -Recurse -Force -ErrorAction SilentlyContinue }
Write-Host ''
Write-Host '  Release 需上传：ServerCoreManager.zip、ServerCoreManager.zip.sha256、scm-install.exe、scm-install.exe.sha256' -ForegroundColor Yellow
Write-Host ''
