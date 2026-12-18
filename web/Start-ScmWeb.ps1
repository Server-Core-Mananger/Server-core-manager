# SCM 网页面板（Windows Admin Center 风格）
#
# 基于 Pode 2.14.2 + Pode.Web 0.8.3（均为 MIT），跑在 Windows PowerShell 5.1 上：
# 2008 R2 / 2012 R2 装了 .NET 4.x + WMF 5.1 就能用，不需要 Node / Java / IIS。
#
# 启动方式：由 ScmOps-ScmWeb 计划任务开机拉起（见 lib\GuiReady.Web.ps1），
# 也可以手动：powershell -File web\Start-ScmWeb.ps1 -Port 8443 -Listen 127.0.0.1
#
# 登录方式（state\web-panel.json 的 AuthMode）：
#   windows  = 本机管理员账号 + Windows 密码
#   password = 独立面板密码（盐 + SHA256）
#   none     = 免登录，只允许绑定 127.0.0.1

param(
    [int]$Port = 0,
    [string]$Listen = '',
    [switch]$Service
)

$ErrorActionPreference = 'Continue'
try { [Console]::OutputEncoding = [System.Text.Encoding]::UTF8 } catch { }

$root   = Split-Path -Parent $PSScriptRoot
$libDir = Join-Path $root 'lib'

# 后端函数放成模块：Pode 会把导出的模块自动导入每个 web runspace
$env:PSModulePath = (Join-Path $root 'web') + ';' + $env:PSModulePath
try {
    Import-Module 'ScmWeb.Backend' -Force -ErrorAction Stop
} catch {
    Write-Host ('加载后端模块失败：' + $_.Exception.Message) -ForegroundColor Red
    exit 5
}

$cfg = Get-GuiReadyWebConfig
if ($Port -le 0) { $Port = [int]$cfg.Port }
$bind = [string]$cfg.Listen
if ($Listen) { $bind = $Listen }
if (-not $bind) { $bind = '0.0.0.0' }

# 登录方式：none 只允许本机回环；password 需要先设过面板密码
$authMode = [string]$cfg.AuthMode
if (-not $authMode) { $authMode = 'windows' }
$isLoopback = ($bind -eq '127.0.0.1' -or $bind -eq 'localhost')
if ($authMode -eq 'none' -and -not $isLoopback) { $authMode = 'windows' }
if ($authMode -eq 'password' -and -not $cfg.PasswordHash) { $authMode = 'windows' }

$secret = [string]$cfg.SessionSecret
if (-not $secret) {
    $saved = Save-GuiReadyWebConfig -Patch @{}
    $secret = [string]$saved.SessionSecret
}

$mods = Get-GuiReadyWebModuleRoot
if (-not (Test-Path -LiteralPath (Join-Path $mods 'Pode\2.14.2\Pode.psd1'))) {
    Write-Log ('缺少 Pode 模块，请先在 SCM 设置里点「安装依赖」（目标目录：' + $mods + '）') 'ERROR'
    exit 3
}
$env:PSModulePath = $mods + ';' + $env:PSModulePath

try {
    Import-Module Pode -RequiredVersion '2.14.2' -Force -ErrorAction Stop
    Import-Module 'Pode.Web' -Force -ErrorAction Stop
} catch {
    Write-Log ('加载 Pode 失败：' + $_.Exception.Message) 'ERROR'
    exit 4
}

# ---------------------------------------------------------------- 工具函数
# Pode.Web 的页面 / 表单 / 表格脚本在独立的 web runspace 里跑，
# 后端函数由 ScmWeb.Backend 模块提供（setup 里 Export-PodeModule）。
function New-ScmWebBlock {
    param([string]$Body)
    return [scriptblock]::Create($Body)
}

function Add-ScmWebPage {
    param([string]$Name, [string]$DisplayName = '', [string]$Icon = 'file', [scriptblock]$ScriptBlock)
    try {
        $callArgs = @{ Name = $Name; Icon = $Icon; ScriptBlock = $ScriptBlock }
        if ($DisplayName) { $callArgs['DisplayName'] = $DisplayName }
        Add-PodeWebPage @callArgs
        Write-Log ('已注册页面：' + $Name) 'INFO'
    } catch {
        Write-Log ('注册页面失败 ' + $Name + '：' + $_.Exception.Message) 'ERROR'
    }
}

# ---------------------------------------------------------------- 登录页
$loginHtml = @'
<!doctype html>
<html lang="zh-CN"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>SCM · 登录</title>
<style>
  * { box-sizing: border-box; }
  body { margin:0; min-height:100vh; display:flex; align-items:center; justify-content:center;
         background:#f3f2f1; color:#201f1e;
         font-family:"Segoe UI","Microsoft YaHei",sans-serif; }
  .card { width:380px; padding:36px 32px 28px; background:#fff; border:1px solid #edebe9;
          border-radius:4px; box-shadow:0 6px 18px rgba(0,0,0,.08); }
  .brand { display:flex; align-items:center; gap:12px; margin-bottom:4px; }
  .logo { width:36px; height:36px; border-radius:3px; background:#0078d4; color:#fff;
          display:flex; align-items:center; justify-content:center; font-weight:600; font-size:18px; }
  h1 { font-size:18px; margin:0; font-weight:600; }
  .sub { color:#605e5c; font-size:12px; margin:6px 0 24px 48px; }
  label { display:block; font-size:12.5px; color:#201f1e; margin:14px 0 6px; }
  input { width:100%; height:34px; padding:4px 10px; border-radius:2px; border:1px solid #8a8886;
          background:#fff; color:#201f1e; font-size:13px; }
  input:focus { outline:none; border-color:#0078d4; box-shadow:0 0 0 1px #0078d4; }
  button { width:100%; height:34px; margin-top:24px; border:0; border-radius:2px;
           background:#0078d4; color:#fff; font-size:13px; font-weight:600; cursor:pointer; }
  button:hover { background:#106ebe; }
  .err { margin-top:14px; padding:8px 12px; border-radius:2px; font-size:12px;
         background:#fde7e9; color:#a4262c; border:1px solid #f3c0c2; }
  .hint { margin-top:20px; font-size:11.5px; color:#605e5c; line-height:1.7; }
  .foot { margin-top:26px; padding-top:12px; border-top:1px solid #edebe9;
          font-size:11px; color:#8a8886; }
</style></head>
<body><form class="card" method="post" action="/login">
  <div class="brand"><div class="logo">S</div><h1>SCM 服务器管理器</h1></div>
  <div class="sub">Windows Server · 浏览器远程管理</div>
  <label>{USER_LABEL}</label>
  <input name="User" autocomplete="username" autofocus>
  <label>{PW_LABEL}</label>
  <input name="Password" type="password" autocomplete="current-password" required>
  <button type="submit">登录</button>
  {ERR}
  <div class="hint">{HINT}</div>
  <div class="foot">SCM · Windows Server Core GUI Tool</div>
</form></body></html>
'@

$userLabel = '用户名（本机管理员）'
$pwLabel = '密码'
$hintText = '只允许本机 Administrators 组成员登录；面板随系统启动，可在 SCM 桌面端「设置 → 网页面板」关闭。'
if ($authMode -eq 'password') {
    $userLabel = '用户名（可留空，仅用于显示）'
    $pwLabel = '面板密码'
    $hintText = '这台服务器使用独立面板密码，与 Windows 账户密码无关；在 SCM 桌面端「设置 → 网页面板 → 设置面板密码」里修改。'
} elseif ($authMode -eq 'none') {
    $hintText = '本机回环访问，免登录。'
}
$loginPageHtml = $loginHtml.Replace('{USER_LABEL}', $userLabel).Replace('{PW_LABEL}', $pwLabel).Replace('{HINT}', $hintText)

$loginBlock = [scriptblock]::Create(
    $(if ($authMode -eq 'none') { "Move-PodeResponseUrl -Url '/'" } else {
        "`$err = ''" + "`r`n" +
        "if (`$WebEvent.Query['e']) { `$err = '<div class=`"err`">" +
            $(if ($authMode -eq 'password') { '面板密码不正确。' } else { '用户名或密码不正确，或该账号不在本机管理员组。' }) +
            "</div>' }" + "`r`n" +
        "Write-PodeHtmlResponse -Value (@'`r`n" + $loginPageHtml + "`r`n'@).Replace('{ERR}', `$err)"
    })
)

$loginPostBlock = [scriptblock]::Create(
    "`$u = [string]`$WebEvent.Data.User" + "`r`n" +
    "`$p = [string]`$WebEvent.Data.Password" + "`r`n" +
    $(if ($authMode -eq 'none') { "Move-PodeResponseUrl -Url '/'" } elseif ($authMode -eq 'password') {
        "`$ok = Test-GuiReadyWebPanelPassword -Password `$p"
    } else {
        "`$ok = Test-GuiReadyWebCredential -User `$u -Password `$p"
    }) + "`r`n" +
    $(if ($authMode -eq 'none') { '' } else {
        "if (`$ok) {" + "`r`n" +
        "    if (-not `$u) { `$u = 'local' }" + "`r`n" +
        "    `$WebEvent.Session.Data.User = `$u" + "`r`n" +
        "    `$WebEvent.Session.Data.Since = (Get-Date).ToString('s')" + "`r`n" +
        "    Save-PodeSession -Force" + "`r`n" +
        "    Move-PodeResponseUrl -Url '/'" + "`r`n" +
        "} else {" + "`r`n" +
        "    Start-Sleep -Milliseconds 500" + "`r`n" +
        "    Move-PodeResponseUrl -Url '/login?e=1'" + "`r`n" +
        "}"
    })
)

$logoutBlock = New-ScmWebBlock @'
try { $WebEvent.Session.Data.Remove('User') } catch { }
Save-PodeSession -Force
Move-PodeResponseUrl -Url '/login'
'@

# ---------------------------------------------------------------- 文件操作接口
$fileOpBlock = New-ScmWebBlock @'
$op = [string]$WebEvent.Data.op
$dir = [string]$WebEvent.Data.dir
$path = [string]$WebEvent.Data.path
$name = [string]$WebEvent.Data.name
$msgText = ''
$bad = $false
try {
    switch ($op) {
        'mkdir' { $msgText = [string](New-ScmWebFolder -Parent $dir -Name $name) }
        'rename' {
            if (-not $path) { throw '先选中要重命名的项目' }
            $msgText = [string](Rename-ScmWebItem -Path $path -NewName $name)
        }
        'delete' {
            if (-not $path) { throw '先选中要删除的项目' }
            $isDir = Test-Path -LiteralPath $path -PathType Container
            $msgText = [string](Remove-ScmWebItem -Path $path -Recurse:$isDir)
        }
        'delete-many' {
            $paths = [string]$WebEvent.Data.paths
            if (-not $paths) { throw '没有选中任何项目' }
            $n = 0
            foreach ($one in ($paths -split "[\r\n]+")) {
                $t = $one.Trim()
                if (-not $t) { continue }
                $isDir = Test-Path -LiteralPath $t -PathType Container
                Remove-ScmWebItem -Path $t -Recurse:$isDir | Out-Null
                $n++
            }
            $msgText = ('已删除 ' + $n + ' 项')
        }
        'zip' {
            if (-not $path) { throw '先选中要压缩的项目' }
            $msgText = [string](Compress-ScmWebItem -Path $path)
            # 压缩包生成在待压缩项目的旁边，跳到那一层让结果可见
            $pdir = [System.IO.Path]::GetDirectoryName($path.TrimEnd('\'))
            if ($pdir) { $dir = $pdir }
        }
        'unzip' {
            if (-not $path) { throw '先选中 .zip 压缩包' }
            $msgText = [string](Expand-ScmWebArchive -Path $path)
            $pdir = [System.IO.Path]::GetDirectoryName($path.TrimEnd('\'))
            if ($pdir) { $dir = $pdir }
        }
        default { throw ('未知操作：' + $op) }
    }
} catch {
    $msgText = $_.Exception.Message
    $bad = $true
}
$back = '/pages/Files?path=' + [uri]::EscapeDataString($dir)
if ($msgText) {
    $back += '&msg=' + [uri]::EscapeDataString($msgText)
    if ($bad) { $back += '&bad=1' }
}
Move-PodeResponseUrl -Url $back
'@

$uploadBlock = New-ScmWebBlock @'
$dir = [string]$WebEvent.Data.dir
$back = '/pages/Files?path=' + [uri]::EscapeDataString($dir)
$msgText = ''
$bad = $false
try {
    if (-not $WebEvent.Files -or $WebEvent.Files.Count -eq 0) { throw '没有收到文件' }
    $n = 0
    foreach ($k in @($WebEvent.Files.Keys)) {
        $file = $WebEvent.Files[$k]
        if (-not $file) { continue }
        $fileName = Split-Path -Leaf ([string]$file.FileName)
        if (-not $fileName) { $fileName = 'upload.bin' }
        $file.Save((Join-Path $dir $fileName))
        $n++
    }
    $msgText = ('已上传 ' + $n + ' 个文件')
} catch {
    $msgText = $_.Exception.Message
    $bad = $true
}
if ($msgText) {
    $back += '&msg=' + [uri]::EscapeDataString($msgText)
    if ($bad) { $back += '&bad=1' }
}
Move-PodeResponseUrl -Url $back
'@

$downloadBlock = New-ScmWebBlock @'
$path = [string]$WebEvent.Query['path']
if (-not $path) { Set-PodeResponseStatus -Code 400; return }
if (Test-Path -LiteralPath $path -PathType Container) {
    try {
        $zip = Save-ScmWebZipDownload -Path $path
        Set-PodeResponseAttachment -Path $zip
    } catch {
        Set-PodeResponseStatus -Code 500
    }
    return
}
if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { Set-PodeResponseStatus -Code 404; return }
Set-PodeResponseAttachment -Path $path
'@

$fileSaveBlock = New-ScmWebBlock @'
$dir = [string]$WebEvent.Data.dir
$path = [string]$WebEvent.Data.path
$text = [string]$WebEvent.Data.text
$back = '/pages/Files?path=' + [uri]::EscapeDataString($dir) + '&edit=' + [uri]::EscapeDataString($path)
try {
    Save-ScmWebFileText -Path $path -Text $text | Out-Null
} catch {
    $back = '/pages/Files?path=' + [uri]::EscapeDataString($dir) + '&msg=' + [uri]::EscapeDataString($_.Exception.Message)
}
Move-PodeResponseUrl -Url $back
'@

# ---------------------------------------------------------------- 通用动作接口（选中行 → 命令条）
$actBlock = New-ScmWebBlock @'
$op = [string]$WebEvent.Data.op
$a1 = [string]$WebEvent.Data.a1
$a2 = [string]$WebEvent.Data.a2
$back = [string]$WebEvent.Data.back
if ($back -notmatch '^/[^/\\]') { $back = '/pages/Overview' }
$msgText = ''
try {
    switch ($op) {
        'svc-start'    { [void](Set-ScmWebService -Name $a1 -Action 'start') }
        'svc-stop'     { [void](Set-ScmWebService -Name $a1 -Action 'stop') }
        'svc-restart'  { [void](Set-ScmWebService -Name $a1 -Action 'restart') }
        'svc-startup'  { [void](Set-ScmWebService -Name $a1 -Action $a2) }
        'proc-kill'    { [void](Stop-ScmWebProcess -Id ([int]$a1)) }
        'task-run'     { [void](Set-ScmWebSysTask -Name $a1 -TaskPath $a2 -Action 'run'); Clear-ScmWebCache -Key 'tasks' }
        'task-stop'    { [void](Set-ScmWebSysTask -Name $a1 -TaskPath $a2 -Action 'stop'); Clear-ScmWebCache -Key 'tasks' }
        'task-enable'  { [void](Set-ScmWebSysTask -Name $a1 -TaskPath $a2 -Action 'enable'); Clear-ScmWebCache -Key 'tasks' }
        'task-disable' { [void](Set-ScmWebSysTask -Name $a1 -TaskPath $a2 -Action 'disable'); Clear-ScmWebCache -Key 'tasks' }
        'fw-enable'    { [void](Set-ScmWebFirewallRule -Name $a1 -Enabled $true); Clear-ScmWebCache -Key 'firewall' }
        'fw-disable'   { [void](Set-ScmWebFirewallRule -Name $a1 -Enabled $false); Clear-ScmWebCache -Key 'firewall' }
        default { throw ('未知操作：' + $op) }
    }
} catch {
    $msgText = $_.Exception.Message
}
if ($msgText) {
    $sep = '?'
    if ($back.Contains('?')) { $sep = '&' }
    $back = $back + $sep + 'msg=' + [uri]::EscapeDataString($msgText)
}
Move-PodeResponseUrl -Url $back
'@

# ---------------------------------------------------------------- 新版界面 API（Astryx 样板页）
$svcListBlock = New-ScmWebBlock @'
try {
    $rows = @(Get-ScmWebServices | ForEach-Object {
        [pscustomobject]@{
            name        = [string]$_.Name
            displayName = [string]$_.DisplayName
            state       = [string]$_.State
            startMode   = [string]$_.StartMode
        }
    })
    Write-PodeJsonResponse -Value @{ services = @($rows) }
} catch {
    Write-PodeJsonResponse -Value @{ error = $_.Exception.Message } -StatusCode 500
}
'@

$svcActBlock = New-ScmWebBlock @'
$op   = [string]$WebEvent.Data.op
$name = [string]$WebEvent.Data.name
$mode = [string]$WebEvent.Data.mode
try {
    if (-not $name) { throw '缺少服务名' }
    $message = ''
    switch ($op) {
        'start'   { [void](Set-ScmWebService -Name $name -Action 'start');   $message = '已启动 ' + $name }
        'stop'    { [void](Set-ScmWebService -Name $name -Action 'stop');    $message = '已停止 ' + $name }
        'restart' { [void](Set-ScmWebService -Name $name -Action 'restart'); $message = '已重启 ' + $name }
        'startup' {
            if ($mode -notin @('auto', 'manual', 'disabled')) { throw ('无效的启动类型：' + $mode) }
            [void](Set-ScmWebService -Name $name -Action $mode)
            $message = '已设置 ' + $name + ' 的启动类型为 ' + $mode
        }
        default { throw ('未知操作：' + $op) }
    }
    Write-PodeJsonResponse -Value @{ ok = $true; message = $message }
} catch {
    Write-PodeJsonResponse -Value @{ ok = $false; message = $_.Exception.Message } -StatusCode 400
}
'@

# ---------------------------------------------------------------- 新版界面：通用数据 / 动作接口
$toolDataBlock = New-ScmWebBlock @'
$tool = [string]$WebEvent.Parameters['tool']
$q = $WebEvent.Query
$max = 100
$tmp = 0
if ([int]::TryParse([string]$q['max'], [ref]$tmp) -and $tmp -gt 0) { $max = [Math]::Min(500, $tmp) }
try {
    switch ($tool) {
        'live' {
            Write-PodeJsonResponse -Value @{ tool = $tool; data = (Get-ScmWebLiveMetrics) }
        }
        'overview' {
            $ov = Get-ScmWebOverview
            Write-PodeJsonResponse -Value @{
                tool = $tool
                data = [pscustomobject]@{
                    details    = $ov
                    essentials = @(Get-ScmWebEssentials -Overview $ov)
                }
            }
        }
        'processes' {
            Write-PodeJsonResponse -Value @{ tool = $tool; rows = @(Get-ScmWebProcesses -Top 300) }
        }
        'tasks' {
            Write-PodeJsonResponse -Value @{ tool = $tool; rows = @(Get-ScmWebSysTasks) }
        }
        'logs' {
            $source = [string]$q['source']; if (-not $source) { $source = 'System' }
            $level = [string]$q['level']; if (-not $level) { $level = 'All' }
            $keyword = [string]$q['keyword']
            $rows = @(Get-ScmWebLogs -Source $source -Level $level -Keyword $keyword -Max $max)
            Write-PodeJsonResponse -Value @{ tool = $tool; rows = $rows; sources = @(Get-ScmWebLogSources) }
        }
        'accounts' {
            Write-PodeJsonResponse -Value @{ tool = $tool; rows = @(Get-ScmWebAccounts) }
        }
        'apps' {
            Write-PodeJsonResponse -Value @{ tool = $tool; rows = @(Get-ScmWebApps) }
        }
        'roles' {
            $r = Get-ScmWebRoles
            Write-PodeJsonResponse -Value @{
                tool = $tool
                rows = @($r.Items)
                meta = [pscustomobject]@{ installed = $r.Installed; support = $r.Support; error = [string]$r.Error }
            }
        }
        'performance' {
            Write-PodeJsonResponse -Value @{ tool = $tool; data = (Get-ScmWebPerformance) }
        }
        'network' {
            Write-PodeJsonResponse -Value @{ tool = $tool; data = (Get-ScmWebNetwork) }
        }
        'firewall' {
            Write-PodeJsonResponse -Value @{ tool = $tool; data = (Get-ScmWebFirewall) }
        }
        'storage' {
            Write-PodeJsonResponse -Value @{ tool = $tool; data = (Get-ScmWebStorage) }
        }
        'updates' {
            $force = ([string]$q['force'] -eq '1')
            Write-PodeJsonResponse -Value @{ tool = $tool; data = (Get-ScmWebUpdates -Force:$force) }
        }
        'certificates' {
            $store = [string]$q['store']; if (-not $store) { $store = 'My' }
            Write-PodeJsonResponse -Value @{ tool = $tool; data = (Get-ScmWebCertificates -Store $store) }
        }
        'registry' {
            $path = [string]$q['path']; if (-not $path) { $path = 'HKLM:\SOFTWARE' }
            Write-PodeJsonResponse -Value @{ tool = $tool; data = (Get-ScmWebRegistry -Path $path) }
        }
        default {
            Write-PodeJsonResponse -Value @{ error = ('未知工具：' + $tool) } -StatusCode 404
        }
    }
} catch {
    Write-PodeJsonResponse -Value @{ error = $_.Exception.Message } -StatusCode 500
}
'@

$execBlock = New-ScmWebBlock @'
$command = [string]$WebEvent.Data.command
try {
    $r = Invoke-ScmWebCommand -Command $command -TimeoutSeconds 60
    Write-PodeJsonResponse -Value @{ ok = $true; output = [string]$r.Output; exitCode = [int]$r.ExitCode }
} catch {
    Write-PodeJsonResponse -Value @{ ok = $false; message = $_.Exception.Message } -StatusCode 400
}
'@

# ---------------------------------------------------------------- 持久 PowerShell 控制台
$consolePollBlock = New-ScmWebBlock @'
try {
    $since = 0
    [void][int64]::TryParse([string]$WebEvent.Query['since'], [ref]$since)
    $r = Invoke-ScmConsoleHost -Request @{ action = 'poll'; since = $since } -TimeoutMs 8000
    Write-PodeJsonResponse -Value $r
} catch {
    Write-PodeJsonResponse -Value @{ ok = $false; message = $_.Exception.Message } -StatusCode 500
}
'@

$consoleRunBlock = New-ScmWebBlock @'
try {
    $cmd = [string]$WebEvent.Data.command
    $r = Invoke-ScmConsoleHost -Request @{ action = 'run'; command = $cmd } -TimeoutMs 8000
    Write-PodeJsonResponse -Value $r
} catch {
    Write-PodeJsonResponse -Value @{ ok = $false; message = $_.Exception.Message } -StatusCode 500
}
'@

$consoleStopBlock = New-ScmWebBlock @'
try {
    $r = Invoke-ScmConsoleHost -Request @{ action = 'stop' } -TimeoutMs 8000
    Write-PodeJsonResponse -Value $r
} catch {
    Write-PodeJsonResponse -Value @{ ok = $false; message = $_.Exception.Message } -StatusCode 500
}
'@

$consoleResetBlock = New-ScmWebBlock @'
try {
    $r = Invoke-ScmConsoleHost -Request @{ action = 'reset' } -TimeoutMs 10000
    Write-PodeJsonResponse -Value $r
} catch {
    Write-PodeJsonResponse -Value @{ ok = $false; message = $_.Exception.Message } -StatusCode 500
}
'@

$toolActBlock = New-ScmWebBlock @'
$op       = [string]$WebEvent.Data.op
$name     = [string]$WebEvent.Data.name
$taskPath = [string]$WebEvent.Data.path
$id       = 0
[void][int]::TryParse([string]$WebEvent.Data.id, [ref]$id)
try {
    switch ($op) {
        'proc-kill' {
            if ($id -le 0) { throw '缺少进程 ID' }
            [void](Stop-ScmWebProcess -Id $id)
            $message = '已结束进程 ' + $id
        }
        'task-run'     { [void](Set-ScmWebSysTask -Name $name -TaskPath $taskPath -Action 'run');     Clear-ScmWebCache -Key 'tasks'; $message = '已运行 ' + $name }
        'task-stop'    { [void](Set-ScmWebSysTask -Name $name -TaskPath $taskPath -Action 'stop');    Clear-ScmWebCache -Key 'tasks'; $message = '已停止 ' + $name }
        'task-enable'  { [void](Set-ScmWebSysTask -Name $name -TaskPath $taskPath -Action 'enable');  Clear-ScmWebCache -Key 'tasks'; $message = '已启用 ' + $name }
        'task-disable' { [void](Set-ScmWebSysTask -Name $name -TaskPath $taskPath -Action 'disable'); Clear-ScmWebCache -Key 'tasks'; $message = '已禁用 ' + $name }
        'fw-enable'  { [void](Set-ScmWebFirewallRule -Name $name -Enabled $true);  Clear-ScmWebCache -Key 'firewall'; $message = '已启用规则 ' + $name }
        'fw-disable' { [void](Set-ScmWebFirewallRule -Name $name -Enabled $false); Clear-ScmWebCache -Key 'firewall'; $message = '已禁用规则 ' + $name }
        'role-install' { $message = [string](Set-ScmWebRole -Name $name -Action 'install') }
        'role-remove'  { $message = [string](Set-ScmWebRole -Name $name -Action 'remove') }
        'registry-write' {
            $regPath = [string]$WebEvent.Data.path
            $regName = [string]$WebEvent.Data.valueName
            $regValue = [string]$WebEvent.Data.value
            $regType = [string]$WebEvent.Data.valueType
            if (-not $regType) { $regType = 'String' }
            $message = [string](Set-ScmWebRegistryValue -Path $regPath -Name $regName -Value $regValue -Type $regType)
        }
        'update-install' {
            $indexes = [string]$WebEvent.Data.indexes
            $message = [string](Install-ScmWebUpdates -Indexes $indexes)
        }
        default { throw ('未知操作：' + $op) }
    }
    Write-PodeJsonResponse -Value @{ ok = $true; message = $message }
} catch {
    Write-PodeJsonResponse -Value @{ ok = $false; message = $_.Exception.Message } -StatusCode 400
}
'@

# ---------------------------------------------------------------- 新版界面：文件 / 写操作接口
$filesListBlock = New-ScmWebBlock @'
$path = [string]$WebEvent.Query['path']
if (-not $path) { $path = 'C:\' }
try {
    $dir = Get-ScmWebDirectory -Path $path
    Write-PodeJsonResponse -Value @{
        path      = [string]$dir.Path
        parent    = [string]$dir.Parent
        total     = [int]$dir.Total
        truncated = [bool]$dir.Truncated
        drives    = @(Get-ScmWebDrives)
        items     = @($dir.Items | ForEach-Object {
            [pscustomobject]@{
                name     = [string]$_.Name
                fullName = [string]$_.FullName
                isDir    = [bool]$_.IsDir
                size     = [string]$_.SizeText
                type     = [string]$_.Type
                modified = [string]$_.Modified
            }
        })
    }
} catch {
    Write-PodeJsonResponse -Value @{ error = $_.Exception.Message } -StatusCode 400
}
'@

$filesActBlock = New-ScmWebBlock @'
$op   = [string]$WebEvent.Data.op
$dir  = [string]$WebEvent.Data.dir
$path = [string]$WebEvent.Data.path
$name = [string]$WebEvent.Data.name
try {
    $message = ''
    switch ($op) {
        'mkdir'  { $message = [string](New-ScmWebFolder -Parent $dir -Name $name) }
        'rename' { $message = [string](Rename-ScmWebItem -Path $path -NewName $name) }
        'delete' {
            $isDir = Test-Path -LiteralPath $path -PathType Container
            $message = [string](Remove-ScmWebItem -Path $path -Recurse:$isDir)
        }
        'zip' {
            $message = [string](Compress-ScmWebItem -Path $path)
            $parent = Split-Path -Parent $path
            if ($parent) { $dir = $parent }
        }
        'unzip' {
            $message = [string](Expand-ScmWebArchive -Path $path)
            $parent = Split-Path -Parent $path
            if ($parent) { $dir = $parent }
        }
        default { throw ('未知操作：' + $op) }
    }
    Write-PodeJsonResponse -Value @{ ok = $true; message = $message; path = $dir }
} catch {
    Write-PodeJsonResponse -Value @{ ok = $false; message = $_.Exception.Message; path = $dir } -StatusCode 400
}
'@

$filesTextBlock = New-ScmWebBlock @'
$path = [string]$WebEvent.Query['path']
try {
    $file = Get-ScmWebFileText -Path $path
    Write-PodeJsonResponse -Value @{
        path = [string]$file.Path; text = [string]$file.Text
        truncated = [bool]$file.Truncated; encoding = [string]$file.Encoding; lines = [int]$file.Lines
    }
} catch {
    Write-PodeJsonResponse -Value @{ error = $_.Exception.Message } -StatusCode 400
}
'@

$filesSaveBlock = New-ScmWebBlock @'
$path = [string]$WebEvent.Data.path
$text = [string]$WebEvent.Data.text
try {
    $message = [string](Save-ScmWebFileText -Path $path -Text $text)
    Write-PodeJsonResponse -Value @{ ok = $true; message = $message }
} catch {
    Write-PodeJsonResponse -Value @{ ok = $false; message = $_.Exception.Message } -StatusCode 400
}
'@

$filesUploadBlock = New-ScmWebBlock @'
$dir = [string]$WebEvent.Data.dir
try {
    if (-not $WebEvent.Files -or $WebEvent.Files.Count -eq 0) { throw '没有收到文件' }
    $n = 0
    foreach ($k in @($WebEvent.Files.Keys)) {
        $file = $WebEvent.Files[$k]
        if (-not $file) { continue }
        $fileName = Split-Path -Leaf ([string]$file.FileName)
        if (-not $fileName) { $fileName = 'upload.bin' }
        $file.Save((Join-Path $dir $fileName))
        $n++
    }
    Write-PodeJsonResponse -Value @{ ok = $true; message = ('已上传 ' + $n + ' 个文件'); path = $dir }
} catch {
    Write-PodeJsonResponse -Value @{ ok = $false; message = $_.Exception.Message } -StatusCode 400
}
'@

$accountActBlock = New-ScmWebBlock @'
$action      = [string]$WebEvent.Data.action
$name        = [string]$WebEvent.Data.name
$password    = [string]$WebEvent.Data.password
$description = [string]$WebEvent.Data.description
$groups      = [string]$WebEvent.Data.groups
try {
    $message = [string](Invoke-ScmWebAccount -Action $action -Name $name -Password $password -Description $description -Groups $groups)
    Write-PodeJsonResponse -Value @{ ok = $true; message = $message }
} catch {
    Write-PodeJsonResponse -Value @{ ok = $false; message = $_.Exception.Message } -StatusCode 400
}
'@

$updateActBlock = New-ScmWebBlock @'
$indexes = [string]$WebEvent.Data.indexes
try {
    $message = [string](Install-ScmWebUpdates -Indexes $indexes)
    Clear-ScmWebCache -Key 'updates'
    Write-PodeJsonResponse -Value @{ ok = $true; message = $message }
} catch {
    Write-PodeJsonResponse -Value @{ ok = $false; message = $_.Exception.Message } -StatusCode 400
}
'@

$firewallCreateBlock = New-ScmWebBlock @'
$name     = [string]$WebEvent.Data.name
$port     = [string]$WebEvent.Data.port
$protocol = [string]$WebEvent.Data.protocol
$action   = [string]$WebEvent.Data.action
$profile  = [string]$WebEvent.Data.profile
try {
    $message = [string](New-ScmWebFirewallPort -Name $name -Port $port -Protocol $protocol -Action $action -Profile $profile)
    Clear-ScmWebCache -Key 'firewall'
    Write-PodeJsonResponse -Value @{ ok = $true; message = $message }
} catch {
    Write-PodeJsonResponse -Value @{ ok = $false; message = $_.Exception.Message } -StatusCode 400
}
'@

$networkConfigBlock = New-ScmWebBlock @'
$adapter = [string]$WebEvent.Data.adapter
$dhcp    = ([string]$WebEvent.Data.dhcp -eq '1')
$ip      = [string]$WebEvent.Data.ip
$prefix  = 24
[void][int]::TryParse([string]$WebEvent.Data.prefix, [ref]$prefix)
$gateway = [string]$WebEvent.Data.gateway
$dns     = [string]$WebEvent.Data.dns
try {
    $message = [string](Set-ScmWebNetwork -Adapter $adapter -Dhcp $dhcp -Ip $ip -PrefixLength $prefix -Gateway $gateway -Dns $dns)
    Clear-ScmWebCache -Key 'network'
    Write-PodeJsonResponse -Value @{ ok = $true; message = $message }
} catch {
    Write-PodeJsonResponse -Value @{ ok = $false; message = $_.Exception.Message } -StatusCode 400
}
'@

$appCommandBlock = New-ScmWebBlock @'
$name = [string]$WebEvent.Query['name']
try {
    $r = Get-ScmWebAppUninstallCommand -Name $name
    Write-PodeJsonResponse -Value @{ name = [string]$r.Name; command = [string]$r.Command }
} catch {
    Write-PodeJsonResponse -Value @{ error = $_.Exception.Message } -StatusCode 400
}
'@

# ---------------------------------------------------------------- 页面：概览（WAC 风格）
$overviewBlock = New-ScmWebBlock @'
$ov = Get-ScmWebOverview
Set-PodeWebBreadcrumb -Items @(
    (New-PodeWebBreadcrumbItem -Name 'connections' -DisplayName '所有连接' -Url '/'),
    (New-PodeWebBreadcrumbItem -Name 'host' -DisplayName $ov.Computer -Url '/pages/Overview'),
    (New-PodeWebBreadcrumbItem -Name 'overview' -DisplayName '概览' -Url '/pages/Overview')
)

$statusClass = 'wac-status'
$statusText = '已连接 · ' + $ov.OsCaption
if ($ov.Pending) { $statusClass = 'wac-status warn'; $statusText = '已连接 · 有挂起的重启' }

$essRows = @(Get-ScmWebEssentials -Overview $ov)
$essHtml = '<div class="wac-essentials">'
foreach ($r in $essRows) {
    $essHtml += '<div class="wac-essential-row"><span class="k">' + (ConvertTo-ScmWebHtml $r.Item) + '</span><span class="v">' + (ConvertTo-ScmWebHtml $r.Value) + '</span></div>'
}
$essHtml += '</div>'

$tiles = @(
    @{ N = '性能'; S = 'CPU / 内存 / 磁盘'; I = 'chart-line'; U = '/pages/Performance' },
    @{ N = '服务'; S = '后台服务与启动类型'; I = 'server'; U = '/pages/Services' },
    @{ N = '进程'; S = '运行中的进程与资源'; I = 'memory'; U = '/pages/Processes' },
    @{ N = '事件'; S = '系统 / 应用事件日志'; I = 'text-box'; U = '/pages/Logs' },
    @{ N = '文件'; S = '浏览 / 编辑 / 压缩'; I = 'folder'; U = '/pages/Files' },
    @{ N = '用户和组'; S = '本地账户管理'; I = 'account-multiple'; U = '/pages/Accounts' },
    @{ N = '网络'; S = '网卡 / IP / 路由'; I = 'lan'; U = '/pages/Network' },
    @{ N = '防火墙'; S = '配置文件与规则'; I = 'shield'; U = '/pages/Firewall' },
    @{ N = '存储'; S = '磁盘 / 卷 / 卷影'; I = 'harddisk'; U = '/pages/Storage' },
    @{ N = '更新'; S = 'Windows Update'; I = 'update'; U = '/pages/Updates' },
    @{ N = '计划任务'; S = '运行 / 启停 / 状态'; I = 'calendar-clock'; U = '/pages/Tasks' },
    @{ N = '证书'; S = 'LocalMachine 证书存储'; I = 'certificate'; U = '/pages/Certificates' },
    @{ N = '注册表'; S = '浏览与修改键值'; I = 'database'; U = '/pages/Registry' },
    @{ N = '角色与功能'; S = '安装 / 移除 Server 角色'; I = 'puzzle'; U = '/pages/Roles' },
    @{ N = '已装应用'; S = '程序清单与卸载命令'; I = 'package-variant'; U = '/pages/Apps' },
    @{ N = 'PowerShell'; S = '在服务器上执行命令'; I = 'console'; U = '/pages/Terminal' }
)
$tilesHtml = '<div class="wac-tools">'
foreach ($t in $tiles) {
    $tilesHtml += '<a class="wac-tile" href="' + $t.U + '"><span class="mdi mdi-' + $t.I + '"></span>' +
                 '<span class="wac-tile-name">' + $t.N + '</span><span class="wac-tile-sub">' + $t.S + '</span></a>'
}
$tilesHtml += '</div>'

New-PodeWebGrid -Cells @(
    (New-PodeWebCell -Width 8 -Content @(
        (New-PodeWebCard -Name 'Tools' -DisplayName '工具' -Content @(New-PodeWebRaw -Value $tilesHtml))
    )),
    (New-PodeWebCell -Width 4 -Content @(
        (New-PodeWebCard -Name 'Essentials' -DisplayName '基本' -Content @(
            (New-PodeWebText -Value $statusText -CssClass $statusClass),
            (New-PodeWebRaw -Value $essHtml)
        ))
    ))
)

$compat = Get-ScmWebCompat
if (-not $compat.Modern -or @($compat.Warnings).Count -gt 0) {
    $ctext = '兼容模式：' + $compat.OsCaption + '（build ' + $compat.OsBuild + '）· PowerShell ' + $compat.PowerShell + ' · .NET ' + $compat.DotNet
    if (@($compat.Warnings).Count -gt 0) { $ctext += '　·　' + (@($compat.Warnings) -join '；') }
    New-PodeWebCard -Name 'compat' -DisplayName '运行环境' -Content @(New-PodeWebText -Value $ctext)
}

New-PodeWebCard -Name 'Storage' -DisplayName '存储' -Content @(
    (New-PodeWebTable -Name 'disks' -ScriptBlock {
        try { (Get-ScmWebOverview).Disks | Select-Object Drive, Label, TotalGB, FreeGB, UsedPercent }
        catch { @([pscustomobject]@{ Error = $_.Exception.Message }) }
    })
)

New-PodeWebCard -Name 'Processes' -DisplayName '资源占用前 10 的进程' -Content @(
    (New-PodeWebTable -Name 'topprocs' -ScriptBlock {
        try { (Get-ScmWebOverview).TopProcs | Select-Object Name, Id, CpuSec, MemMB }
        catch { @([pscustomobject]@{ Error = $_.Exception.Message }) }
    })
)
'@

# ---------------------------------------------------------------- 页面：服务
$servicesBlock = New-ScmWebBlock @'
Set-PodeWebBreadcrumb -Items @(
    (New-PodeWebBreadcrumbItem -Name 'connections' -DisplayName '所有连接' -Url '/'),
    (New-PodeWebBreadcrumbItem -Name 'host' -DisplayName $env:COMPUTERNAME -Url '/pages/Overview'),
    (New-PodeWebBreadcrumbItem -Name 'services' -DisplayName '服务' -Url '/pages/Services')
)
New-PodeWebCard -Name 'svcAction' -DisplayName '对服务执行操作' -Content @(
    (New-PodeWebForm -Name 'svcAction' -Message '服务名可用下方表格的第一列' -Content @(
        (New-PodeWebTextbox -Name 'ServiceName' -DisplayName '服务名' -Placeholder '例如 WinRM'),
        (New-PodeWebSelect -Name 'ServiceAction' -DisplayName '操作' -Options @('start', 'stop', 'restart', 'auto', 'manual', 'disabled'))
    ) -ScriptBlock {
        $n = ([string]$WebEvent.Data.ServiceName).Trim()
        $a = [string]$WebEvent.Data.ServiceAction
        if (-not $n) { return @(New-PodeWebText -Value '先填服务名。') }
        try { return @(New-PodeWebText -Value (Set-ScmWebService -Name $n -Action $a)) }
        catch { return @(New-PodeWebText -Value ('失败：' + $_.Exception.Message)) }
    })
)
New-PodeWebCard -Name 'svcTable' -DisplayName '服务' -Content @(
    (New-PodeWebTable -Name 'svcTable' -Filter -ScriptBlock {
        try { Get-ScmWebServices | Select-Object Name, DisplayName, State, StartMode }
        catch { @([pscustomobject]@{ Error = $_.Exception.Message }) }
    })
)
'@

# ---------------------------------------------------------------- 页面：进程
$processBlock = New-ScmWebBlock @'
Set-PodeWebBreadcrumb -Items @(
    (New-PodeWebBreadcrumbItem -Name 'connections' -DisplayName '所有连接' -Url '/'),
    (New-PodeWebBreadcrumbItem -Name 'host' -DisplayName $env:COMPUTERNAME -Url '/pages/Overview'),
    (New-PodeWebBreadcrumbItem -Name 'processes' -DisplayName '进程' -Url '/pages/Processes')
)
New-PodeWebCard -Name 'procKill' -DisplayName '结束进程' -Content @(
    (New-PodeWebForm -Name 'procKill' -Message '按 PID 结束；系统关键进程会被拒绝' -Content @(
        (New-PodeWebTextbox -Name 'ProcessId' -DisplayName 'PID' -Type Number)
    ) -ScriptBlock {
        $procId = 0
        if (-not [int]::TryParse([string]$WebEvent.Data.ProcessId, [ref]$procId)) { return @(New-PodeWebText -Value 'PID 必须是数字。') }
        try { return @(New-PodeWebText -Value (Stop-ScmWebProcess -Id $procId)) }
        catch { return @(New-PodeWebText -Value ('失败：' + $_.Exception.Message)) }
    })
)
New-PodeWebCard -Name 'procTable' -DisplayName '进程（按内存排序前 60）' -Content @(
    (New-PodeWebTable -Name 'procTable' -Filter -ScriptBlock {
        try { Get-ScmWebProcesses -Top 60 }
        catch { @([pscustomobject]@{ Error = $_.Exception.Message }) }
    })
)
'@

# ---------------------------------------------------------------- 页面：事件
$logsBlock = New-ScmWebBlock @'
Set-PodeWebBreadcrumb -Items @(
    (New-PodeWebBreadcrumbItem -Name 'connections' -DisplayName '所有连接' -Url '/'),
    (New-PodeWebBreadcrumbItem -Name 'host' -DisplayName $env:COMPUTERNAME -Url '/pages/Overview'),
    (New-PodeWebBreadcrumbItem -Name 'logs' -DisplayName '事件' -Url '/pages/Logs')
)
$srcs = @(Get-ScmWebLogSources)
New-PodeWebCard -Name 'logQuery' -DisplayName '查询事件' -Content @(
    (New-PodeWebForm -Name 'logQuery' -Message '默认最近 24 小时' -Content @(
        (New-PodeWebSelect -Name 'LogSource' -DisplayName '日志' -Options $srcs),
        (New-PodeWebSelect -Name 'LogLevel' -DisplayName '级别' -Options @('All', 'Error', 'Warning', 'Information')),
        (New-PodeWebTextbox -Name 'LogKeyword' -DisplayName '关键字（可空）'),
        (New-PodeWebTextbox -Name 'LogMax' -DisplayName '条数' -Value '100' -Type Number)
    ) -ScriptBlock {
        $src = [string]$WebEvent.Data.LogSource
        $level = [string]$WebEvent.Data.LogLevel
        $kw = [string]$WebEvent.Data.LogKeyword
        $max = 100
        [void][int]::TryParse([string]$WebEvent.Data.LogMax, [ref]$max)
        if ($max -lt 1) { $max = 50 }
        if ($max -gt 500) { $max = 500 }
        try {
            $rows = @(Get-ScmWebLogs -Source $src -Level $level -Keyword $kw -Max $max)
            if ($rows.Count -eq 0) { return @(New-PodeWebText -Value '没有符合条件的记录。') }
            $sb = New-Object System.Text.StringBuilder
            [void]$sb.Append('<table class="table table-sm table-hover"><thead><tr><th>时间</th><th>级别</th><th>来源</th><th>ID</th><th>内容</th></tr></thead><tbody>')
            foreach ($r in $rows) {
                [void]$sb.Append('<tr><td>' + (ConvertTo-ScmWebHtml $r.Time) + '</td><td>' + (ConvertTo-ScmWebHtml $r.Level) + '</td><td>' + (ConvertTo-ScmWebHtml $r.Source) + '</td><td>' + (ConvertTo-ScmWebHtml $r.Id) + '</td><td>' + (ConvertTo-ScmWebHtml $r.Message) + '</td></tr>')
            }
            [void]$sb.Append('</tbody></table>')
            return @(New-PodeWebRaw -Value $sb.ToString())
        } catch {
            return @(New-PodeWebText -Value ('读取失败：' + $_.Exception.Message))
        }
    })
)
New-PodeWebCard -Name 'logTable' -DisplayName '最近的系统日志' -Content @(
    (New-PodeWebTable -Name 'logTable' -Filter -ScriptBlock {
        try { Get-ScmWebLogs -Source 'System' -Max 40 }
        catch { @([pscustomobject]@{ Error = $_.Exception.Message }) }
    })
)
'@

# ---------------------------------------------------------------- 页面：文件（WAC 文件浏览器）
$filesBlock = New-ScmWebBlock @'
Set-PodeWebBreadcrumb -Items @(
    (New-PodeWebBreadcrumbItem -Name 'connections' -DisplayName '所有连接' -Url '/'),
    (New-PodeWebBreadcrumbItem -Name 'host' -DisplayName $env:COMPUTERNAME -Url '/pages/Overview'),
    (New-PodeWebBreadcrumbItem -Name 'files' -DisplayName '文件' -Url '/pages/Files')
)

$cur = [string]$WebEvent.Query['path']
if (-not $cur) { $cur = 'C:\' }
$msg = [string]$WebEvent.Query['msg']
$editPath = [string]$WebEvent.Query['edit']
$q = [string]$WebEvent.Query['q']
$badFlag = [string]$WebEvent.Query['bad']
$messageHtml = ''
if ($msg) {
    $msgClass = 'wac-msg ok'
    if ($badFlag) { $msgClass = 'wac-msg err' }
    $messageHtml = '<div class="' + $msgClass + '">' + (ConvertTo-ScmWebHtml $msg) + '</div>'
}

try { $dir = Get-ScmWebDirectory -Path $cur } catch {
    New-PodeWebCard -Name 'files' -DisplayName '文件' -Content @(
        (New-PodeWebText -Value ('无法打开目录：' + $_.Exception.Message))
    )
    return
}

$rootPart = [System.IO.Path]::GetPathRoot($dir.Path)
$parent = [string]$dir.Parent
if (-not $parent) { $parent = $rootPart }

# 面包屑（每段都能点）
$crumb = '<div class="wac-crumbs"><a href="/pages/Files?path=' + [uri]::EscapeDataString($rootPart) + '">' + (ConvertTo-ScmWebHtml $rootPart) + '</a>'
if ($dir.Path.TrimEnd('\').Length -gt $rootPart.TrimEnd('\').Length) {
    $rest = $dir.Path.Substring($rootPart.Length).TrimEnd('\')
    $acc = $rootPart
    foreach ($seg in ($rest -split '\\')) {
        if (-not $seg) { continue }
        $acc = Join-Path $acc $seg
        $crumb += '<span class="sep">›</span><a href="/pages/Files?path=' + [uri]::EscapeDataString($acc) + '">' + (ConvertTo-ScmWebHtml $seg) + '</a>'
    }
}
$crumb += '</div>'

# 磁盘切换
$drivesHtml = '<div class="wac-drives">'
foreach ($dv in @(Get-ScmWebDrives)) {
    $cls = 'wac-drive'
    if ($dv.Name -ieq $rootPart.TrimEnd('\')) { $cls += ' active' }
    $drivesHtml += '<a class="' + $cls + '" href="/pages/Files?path=' + [uri]::EscapeDataString($dv.Name + '\') + '">' +
                   (ConvertTo-ScmWebHtml $dv.Name) + ' ' + (ConvertTo-ScmWebHtml $dv.Label) + '（可用 ' + [string]$dv.FreeGB + ' GB）</a>'
}
$drivesHtml += '</div>'

# 文本编辑器
$editorHtml = ''
if ($editPath) {
    try {
        $file = Get-ScmWebFileText -Path $editPath
        $note = ''
        if ($file.Truncated) { $note = '<span class="wac-selname">文件较大，只显示前 256 KB</span>' }
        $editorHtml = '<div class="card"><div class="card-body wac-editor"><form method="post" action="/api/filesave">' +
            '<input type="hidden" name="dir" value="' + (ConvertTo-ScmWebHtml $dir.Path) + '">' +
            '<input type="hidden" name="path" value="' + (ConvertTo-ScmWebHtml $file.Path) + '">' +
            '<div class="wac-filebar"><strong>' + (ConvertTo-ScmWebHtml $file.Path) + '</strong>' +
            '<span class="wac-selname">' + (ConvertTo-ScmWebHtml $file.Encoding) + ' · ' + [string]$file.Lines + ' 行</span>' + $note +
            '<button class="btn btn-primary" type="submit">保存</button>' +
            '<a class="btn btn-secondary" href="/pages/Files?path=' + [uri]::EscapeDataString($dir.Path) + '">关闭</a></div>' +
            '<textarea name="text" spellcheck="false">' + (ConvertTo-ScmWebHtml $file.Text) + '</textarea></form></div></div>'
    } catch {
        $editorHtml = '<div class="wac-msg err">无法编辑：' + (ConvertTo-ScmWebHtml $_.Exception.Message) + '</div>'
    }
}

# 命令条
$bar = '<div class="wac-filebar">' +
    '<a class="btn btn-secondary" href="/pages/Files?path=' + [uri]::EscapeDataString($parent) + '">↑ 上一级</a>' +
    '<form method="post" action="/api/fileop"><input type="hidden" name="op" value="mkdir"><input type="hidden" name="dir" value="' + (ConvertTo-ScmWebHtml $dir.Path) + '">' +
        '<input class="form-control" name="name" placeholder="新文件夹名" required><button class="btn btn-secondary" type="submit">新建文件夹</button></form>' +
    '<form method="post" action="/api/fileop"><input type="hidden" name="op" value="rename"><input type="hidden" name="dir" value="' + (ConvertTo-ScmWebHtml $dir.Path) + '">' +
        '<input type="hidden" name="path" class="wac-target"><input class="form-control" name="name" placeholder="新名称" required><button class="btn btn-secondary" type="submit">重命名</button></form>' +
    '<form method="post" action="/api/fileop" onsubmit="return confirm(''确定删除选中项？文件夹会连同内容一起删除。'');"><input type="hidden" name="op" value="delete"><input type="hidden" name="dir" value="' + (ConvertTo-ScmWebHtml $dir.Path) + '">' +
        '<input type="hidden" name="path" class="wac-target"><button class="btn btn-secondary" type="submit">删除</button></form>' +
    '<form method="post" action="/api/upload" enctype="multipart/form-data"><input type="hidden" name="dir" value="' + (ConvertTo-ScmWebHtml $dir.Path) + '">' +
        '<input class="form-control" type="file" name="file" required><button class="btn btn-primary" type="submit">上传</button></form>' +
    '<button class="btn btn-secondary" type="button" onclick="wacDownload()">下载</button>' +
    '<button class="btn btn-secondary" type="button" onclick="wacEdit()">编辑</button>' +
    '<button class="btn btn-secondary" type="button" onclick="wacZip()">压缩</button>' +
    '<button class="btn btn-secondary" type="button" onclick="wacUnzip()">解压</button>' +
    '<form method="get" action="/pages/Files"><input type="hidden" name="path" value="' + (ConvertTo-ScmWebHtml $dir.Path) + '">' +
        '<input class="form-control" name="q" placeholder="在子目录中搜索名称" value="' + (ConvertTo-ScmWebHtml $q) + '"><button class="btn btn-secondary" type="submit">搜索</button></form>' +
    '<form method="post" action="/api/fileop" onsubmit="return confirm(''确定删除选中的项目？文件夹会连同内容一起删除。'');"><input type="hidden" name="op" value="delete-many"><input type="hidden" name="dir" value="' + (ConvertTo-ScmWebHtml $dir.Path) + '">' +
        '<input type="hidden" name="paths" class="wac-paths"><button class="btn btn-secondary" type="submit">删除选中</button></form>' +
    '<span class="wac-selname wac-selcount">已选 0 项</span>' +
    '<span class="wac-selname">未选择</span></div>'

# 列表
$rowsHtml = ''
if ($q) {
    # 递归搜索：结果表里带「位置」列
    $found = @()
    try {
        $pat = '*' + [System.Management.Automation.WildcardPattern]::Escape($q) + '*'
        $found = @(Find-ScmWebFiles -Path $dir.Path -Pattern $pat -Max 500)
    }
    catch { $messageHtml += '<div class="wac-msg err">' + (ConvertTo-ScmWebHtml $_.Exception.Message) + '</div>' }
    foreach ($f in $found) {
        $isDir = [bool]$f.IsDir
        $icon = 'file-outline'
        if ($isDir) {
            $icon = 'folder'
            $link = '<a href="/pages/Files?path=' + [uri]::EscapeDataString($f.FullName) + '">' + (ConvertTo-ScmWebHtml $f.Name) + '</a>'
        } else {
            $link = '<a href="/pages/Files?path=' + [uri]::EscapeDataString($f.Directory) + '&edit=' + [uri]::EscapeDataString($f.FullName) + '">' + (ConvertTo-ScmWebHtml $f.Name) + '</a>'
        }
        $rowsHtml += '<tr data-wac-path="' + (ConvertTo-ScmWebHtml $f.FullName) + '" data-wac-dir="' + (ConvertTo-ScmWebHtml $f.Directory) + '" data-wac-name="' + (ConvertTo-ScmWebHtml $f.Name) + '" data-wac-isdir="' + $isDir.ToString().ToLowerInvariant() + '">' +
            '<td class="wac-check"><input type="checkbox" class="wac-rowcheck" value="' + (ConvertTo-ScmWebHtml $f.FullName) + '"></td>' +
            '<td class="wac-ic"><span class="mdi mdi-' + $icon + '"></span></td><td>' + $link + '</td><td>' + (ConvertTo-ScmWebHtml $f.Directory) + '</td><td>' + (ConvertTo-ScmWebHtml $f.SizeText) + '</td><td>' + (ConvertTo-ScmWebHtml $f.Modified) + '</td></tr>'
    }
    if (-not $rowsHtml) { $rowsHtml = '<tr><td colspan="6" style="color:#605e5c">没有找到匹配的文件。</td></tr>' }
    $table = '<div class="wac-crumbs">搜索 “' + (ConvertTo-ScmWebHtml $q) + '”：' + [string]$found.Count + ' 个结果（最多 500）</div>' +
        '<table class="table table-hover wac-files"><thead><tr><th></th><th></th><th>名称</th><th>位置</th><th>大小</th><th>修改时间</th></tr></thead><tbody>' + $rowsHtml + '</tbody></table>'
}
else {
    foreach ($it in @($dir.Items)) {
        $p = [string]$it.FullName
        $isDir = [bool]$it.IsDir
        $name = ConvertTo-ScmWebHtml $it.Name
        $icon = 'file-outline'
        if ($isDir) { $icon = 'folder' }
        $link = ''
        if ($isDir) {
            $link = '<a href="/pages/Files?path=' + [uri]::EscapeDataString($p) + '">' + $name + '</a>'
        } else {
            $link = '<a href="/pages/Files?path=' + [uri]::EscapeDataString($dir.Path) + '&edit=' + [uri]::EscapeDataString($p) + '">' + $name + '</a>'
        }
        $rowsHtml += '<tr data-wac-path="' + (ConvertTo-ScmWebHtml $p) + '" data-wac-dir="' + (ConvertTo-ScmWebHtml $dir.Path) + '" data-wac-name="' + (ConvertTo-ScmWebHtml $it.Name) + '" data-wac-isdir="' + $isDir.ToString().ToLowerInvariant() + '">' +
            '<td class="wac-check"><input type="checkbox" class="wac-rowcheck" value="' + (ConvertTo-ScmWebHtml $p) + '"></td>' +
            '<td class="wac-ic"><span class="mdi mdi-' + $icon + '"></span></td><td>' + $link + '</td><td>' + (ConvertTo-ScmWebHtml $it.Type) + '</td><td>' + (ConvertTo-ScmWebHtml $it.SizeText) + '</td><td>' + (ConvertTo-ScmWebHtml $it.Modified) + '</td></tr>'
    }
    if (-not $rowsHtml) { $rowsHtml = '<tr><td colspan="6" style="color:#605e5c">这个目录是空的。</td></tr>' }
    $table = '<table class="table table-hover wac-files"><thead><tr><th></th><th></th><th>名称</th><th>类型</th><th>大小</th><th>修改时间</th></tr></thead><tbody>' + $rowsHtml + '</tbody></table>'
}

New-PodeWebCard -Name 'files' -DisplayName ('文件 · ' + $dir.Path) -Content @(
    (New-PodeWebRaw -Value ($messageHtml + $crumb + $drivesHtml + $editorHtml + $bar + $table))
)
'@

# ---------------------------------------------------------------- 页面：用户和组
$accountsBlock = New-ScmWebBlock @'
Set-PodeWebBreadcrumb -Items @(
    (New-PodeWebBreadcrumbItem -Name 'connections' -DisplayName '所有连接' -Url '/'),
    (New-PodeWebBreadcrumbItem -Name 'host' -DisplayName $env:COMPUTERNAME -Url '/pages/Overview'),
    (New-PodeWebBreadcrumbItem -Name 'accounts' -DisplayName '用户和组' -Url '/pages/Accounts')
)
New-PodeWebCard -Name 'acctAction' -DisplayName '本地账户操作' -Content @(
    (New-PodeWebForm -Name 'acctAction' -Message '新建 / 改密 / 启停 / 删除' -Content @(
        (New-PodeWebSelect -Name 'AcctAction' -DisplayName '操作' -Options @('create', 'password', 'enable', 'disable', 'delete')),
        (New-PodeWebTextbox -Name 'AcctName' -DisplayName '用户名'),
        (New-PodeWebTextbox -Name 'AcctPassword' -DisplayName '密码（新建或改密时填）' -Type Password),
        (New-PodeWebTextbox -Name 'AcctDescription' -DisplayName '描述（可空）'),
        (New-PodeWebTextbox -Name 'AcctGroups' -DisplayName '加入组（逗号分隔，可空）')
    ) -ScriptBlock {
        try {
            return @(New-PodeWebText -Value (Invoke-ScmWebAccount -Action ([string]$WebEvent.Data.AcctAction) `
                -Name ([string]$WebEvent.Data.AcctName) -Password ([string]$WebEvent.Data.AcctPassword) `
                -Description ([string]$WebEvent.Data.AcctDescription) -Groups ([string]$WebEvent.Data.AcctGroups)))
        } catch {
            return @(New-PodeWebText -Value ('失败：' + $_.Exception.Message))
        }
    })
)
New-PodeWebCard -Name 'acctTable' -DisplayName '本地用户' -Content @(
    (New-PodeWebTable -Name 'acctTable' -Filter -ScriptBlock {
        try { Get-ScmWebAccounts | Select-Object Name, Enabled, LastLogon, Groups, Description }
        catch { @([pscustomobject]@{ Error = $_.Exception.Message }) }
    })
)
'@

# ---------------------------------------------------------------- 页面：PowerShell
$terminalBlock = New-ScmWebBlock @'
Set-PodeWebBreadcrumb -Items @(
    (New-PodeWebBreadcrumbItem -Name 'connections' -DisplayName '所有连接' -Url '/'),
    (New-PodeWebBreadcrumbItem -Name 'host' -DisplayName $env:COMPUTERNAME -Url '/pages/Overview'),
    (New-PodeWebBreadcrumbItem -Name 'terminal' -DisplayName 'PowerShell' -Url '/pages/Terminal')
)
New-PodeWebCard -Name 'termRun' -DisplayName 'PowerShell' -Content @(
    (New-PodeWebForm -Name 'termRun' -Message '以面板服务账户身份运行，最长 60 秒' -Content @(
        (New-PodeWebTextbox -Name 'Command' -DisplayName '命令' -Multiline -Size 8 -Value 'Get-Service | Where-Object Status -eq Running | Select-Object -First 5')
    ) -ScriptBlock {
        try {
            $r = Invoke-ScmWebCommand -Command ([string]$WebEvent.Data.Command) -TimeoutSeconds 60
            $out = '[退出码 ' + [string]$r.ExitCode + ']' + "`r`n" + [string]$r.Output
            return @(New-PodeWebCodeBlock -Value $out -Language 'powershell' -Scrollable)
        } catch {
            return @(New-PodeWebText -Value ('执行失败：' + $_.Exception.Message))
        }
    })
)
'@

# ---------------------------------------------------------------- 启动
# 其余 WAC 核心模块页面（性能/网络/防火墙/存储/更新/计划任务/证书/注册表/角色/应用）
. (Join-Path $PSScriptRoot 'ScmWeb.ExtraPages.ps1')

Write-Log ('SCM 网页面板启动中：' + $bind + ':' + $Port + '（登录方式：' + $authMode + '）') 'STEP'
$compatInfo = Get-ScmWebCompat
Write-Log ('环境：' + $compatInfo.OsCaption + ' build ' + $compatInfo.OsBuild + ' · PowerShell ' + $compatInfo.PowerShell + ' · .NET ' + $compatInfo.DotNet) 'INFO'
foreach ($w in @($compatInfo.Warnings)) { Write-Log ('兼容性警告：' + $w) 'WARN' }
# 预热实时采样：让 WMI 性能类在第一个页面请求前就绪，并写入 CPU/磁盘/网络基线
try { [void](Get-ScmWebLiveMetrics) } catch { }
# 持久 PowerShell 控制台宿主：面板重启时换新宿主，避免沿用旧脚本进程
try {
    [void](Start-ScmConsoleHost -Restart)
    Write-Log '持久 PowerShell 控制台宿主已启动' 'INFO'
} catch {
    Write-Log ('控制台宿主启动失败：' + $_.Exception.Message) 'WARN'
}

Start-PodeServer -ConfigFile (Join-Path $PSScriptRoot 'server.psd1') -ScriptBlock {
    Add-PodeEndpoint -Address $bind -Port $Port -Protocol Http
    Enable-PodeSessionMiddleware -Secret $secret -Duration 28800 -HttpOnly -Strict

    # 未登录：页面跳登录页，接口 401；none 模式只用于本机回环
    $authMw = [scriptblock]::Create(@"
if ('$authMode' -eq 'none') { return `$true }
`$path = [string]`$WebEvent.Path
if (`$path -eq '/login' -or `$path -eq '/logout' -or `$path -eq '/favicon.ico' -or `$path -like '/pode.web/*' -or `$path -like '/assets/*') {
    return `$true
}
`$user = `$null
try { `$user = `$WebEvent.Session.Data.User } catch { }
if (`$user) { return `$true }
if (`$path -like '/components/*' -or `$path -like '/api/*') {
    Set-PodeResponseStatus -Code 401
    return `$false
}
Move-PodeResponseUrl -Url '/login'
return `$false
"@)
    Add-PodeMiddleware -Name 'ScmWebAuth' -ScriptBlock $authMw

    Add-PodeRoute -Method Get  -Path '/login'  -ScriptBlock $loginBlock
    Add-PodeRoute -Method Post -Path '/login'  -ScriptBlock $loginPostBlock
    Add-PodeRoute -Method Get  -Path '/logout' -ScriptBlock $logoutBlock

    # 文件浏览器接口
    Add-PodeRoute -Method Post -Path '/api/fileop'   -ScriptBlock $fileOpBlock
    Add-PodeRoute -Method Post -Path '/api/upload'   -ScriptBlock $uploadBlock
    Add-PodeRoute -Method Get  -Path '/api/download' -ScriptBlock $downloadBlock
    Add-PodeRoute -Method Post -Path '/api/filesave' -ScriptBlock $fileSaveBlock
    Add-PodeRoute -Method Post -Path '/api/act'      -ScriptBlock $actBlock

    # 新版界面（Astryx/React）数据接口
    Add-PodeRoute -Method Get  -Path '/api/services' -ScriptBlock $svcListBlock
    Add-PodeRoute -Method Post -Path '/api/svcact'   -ScriptBlock $svcActBlock
    Add-PodeRoute -Method Get  -Path '/api/tool/:tool' -ScriptBlock $toolDataBlock
    Add-PodeRoute -Method Post -Path '/api/toolact'   -ScriptBlock $toolActBlock
    Add-PodeRoute -Method Post -Path '/api/exec'      -ScriptBlock $execBlock

    # 持久 PowerShell 控制台
    Add-PodeRoute -Method Get  -Path '/api/console/poll'  -ScriptBlock $consolePollBlock
    Add-PodeRoute -Method Post -Path '/api/console/run'   -ScriptBlock $consoleRunBlock
    Add-PodeRoute -Method Post -Path '/api/console/stop'  -ScriptBlock $consoleStopBlock
    Add-PodeRoute -Method Post -Path '/api/console/reset' -ScriptBlock $consoleResetBlock

    # 新版文件页与写操作
    Add-PodeRoute -Method Get  -Path '/api/files'         -ScriptBlock $filesListBlock
    Add-PodeRoute -Method Post -Path '/api/files/act'     -ScriptBlock $filesActBlock
    Add-PodeRoute -Method Get  -Path '/api/files/text'    -ScriptBlock $filesTextBlock
    Add-PodeRoute -Method Post -Path '/api/files/save'    -ScriptBlock $filesSaveBlock
    Add-PodeRoute -Method Post -Path '/api/files/upload'  -ScriptBlock $filesUploadBlock
    Add-PodeRoute -Method Post -Path '/api/accountact'    -ScriptBlock $accountActBlock
    Add-PodeRoute -Method Post -Path '/api/updateact'     -ScriptBlock $updateActBlock
    Add-PodeRoute -Method Post -Path '/api/fwcreate'      -ScriptBlock $firewallCreateBlock
    Add-PodeRoute -Method Post -Path '/api/netconfig'     -ScriptBlock $networkConfigBlock
    Add-PodeRoute -Method Get  -Path '/api/appcmd'        -ScriptBlock $appCommandBlock

    # 自定义样式（WAC 风格）
    Add-PodeStaticRoute -Path '/assets' -Source (Join-Path $root 'web\assets') -TransferEncoding gzip

    # 新版 Astryx 界面（Vite 构建产物）
    $uiDist = Join-Path $root 'web\ui\dist'
    if (Test-Path -LiteralPath $uiDist) {
        Add-PodeStaticRoute -Path '/ui' -Source $uiDist -Defaults 'index.html' -TransferEncoding gzip
    }

    Use-PodeWebTemplates -Title 'SCM 服务器管理器' -Theme Light -Security None
    Import-PodeWebStylesheet -Url '/assets/wac.css'
    Import-PodeWebJavaScript -Url '/assets/wac.js'
    Export-PodeModule -Name 'ScmWeb.Backend'

    Add-ScmWebPage -Name 'Overview' -DisplayName '概览' -Icon 'monitor' -ScriptBlock $overviewBlock
    Add-ScmWebPage -Name 'Performance' -DisplayName '性能' -Icon 'chart-line' -ScriptBlock $performanceBlock
    Add-ScmWebPage -Name 'Services' -DisplayName '服务' -Icon 'server' -ScriptBlock $servicesBlock
    Add-ScmWebPage -Name 'Processes' -DisplayName '进程' -Icon 'memory' -ScriptBlock $processBlock
    Add-ScmWebPage -Name 'Logs' -DisplayName '事件' -Icon 'text-box' -ScriptBlock $logsBlock
    Add-ScmWebPage -Name 'Files' -DisplayName '文件' -Icon 'folder' -ScriptBlock $filesBlock
    Add-ScmWebPage -Name 'Accounts' -DisplayName '用户和组' -Icon 'account-multiple' -ScriptBlock $accountsBlock
    Add-ScmWebPage -Name 'Network' -DisplayName '网络' -Icon 'lan' -ScriptBlock $networkBlock
    Add-ScmWebPage -Name 'Firewall' -DisplayName '防火墙' -Icon 'shield' -ScriptBlock $firewallBlock
    Add-ScmWebPage -Name 'Storage' -DisplayName '存储' -Icon 'harddisk' -ScriptBlock $storageBlock
    Add-ScmWebPage -Name 'Updates' -DisplayName '更新' -Icon 'update' -ScriptBlock $updatesBlock
    Add-ScmWebPage -Name 'Tasks' -DisplayName '计划任务' -Icon 'calendar-clock' -ScriptBlock $tasksBlock
    Add-ScmWebPage -Name 'Certificates' -DisplayName '证书' -Icon 'certificate' -ScriptBlock $certsBlock
    Add-ScmWebPage -Name 'Registry' -DisplayName '注册表' -Icon 'database' -ScriptBlock $registryBlock
    Add-ScmWebPage -Name 'Roles' -DisplayName '角色与功能' -Icon 'puzzle' -ScriptBlock $rolesBlock
    Add-ScmWebPage -Name 'Apps' -DisplayName '已装应用' -Icon 'package-variant' -ScriptBlock $appsBlock
    Add-ScmWebPage -Name 'Terminal' -DisplayName 'PowerShell' -Icon 'console' -ScriptBlock $terminalBlock

    # Pode.Web 默认首页是最后注册的页面，这里固定跳转到概览
    try { Remove-PodeRoute -Method Get -Path '/' } catch { }
    Add-PodeRoute -Method Get -Path '/' -ScriptBlock { Move-PodeResponseUrl -Url '/pages/Overview' }
}
