# GuiReady 网页面板后端（老系统 WAC 替代）
#
# 面板本身是一个 Pode 服务（MIT），跑在同一个 PowerShell 5.1 上，因此
# 2008 R2 / 2012 R2 只要装了 .NET 4.x + WMF 5.1 就能用，不需要 Node / Java / IIS。
#
# 本文件负责：配置读写、依赖（Pode / Pode.Web）安装与校验、计划任务注册、
# 启动 / 停止 / 状态，以及网页需要的数据与动作封装。
# 网页本身在 web\Start-ScmWeb.ps1。

$script:GuiReadyWebRoot = Split-Path -Parent $PSScriptRoot

function Get-GuiReadyWebConfigPath {
    return (Join-Path $script:GuiReadyWebRoot 'state\web-panel.json')
}

function ConvertTo-ScmWebHtml {
    param([AllowNull()][string]$Text)
    return [System.Net.WebUtility]::HtmlEncode([string]$Text)
}

function Get-GuiReadyWebModuleRoot {
    return (Join-Path $script:GuiReadyWebRoot 'state\web\modules')
}

function Get-GuiReadyWebTaskName { return 'ScmOps-ScmWeb' }

function Get-GuiReadyWebConfig {
    $cfg = [ordered]@{
        Enabled       = $false
        Port          = 8443
        Listen        = '0.0.0.0'
        Theme         = 'Dark'
        # windows = Windows 账户密码；password = 独立面板密码；none = 免登录（仅 127.0.0.1）
        AuthMode      = 'windows'
        PasswordSalt  = ''
        PasswordHash  = ''
        SessionSecret = ''
        LastStart     = ''
        LastError     = ''
        InstalledAt   = ''
    }
    $path = Get-GuiReadyWebConfigPath
    if (Test-Path -LiteralPath $path) {
        try {
            $j = Get-Content -LiteralPath $path -Raw -Encoding UTF8 | ConvertFrom-Json
            foreach ($k in @('Enabled', 'Port', 'Listen', 'Theme', 'AuthMode', 'PasswordSalt', 'PasswordHash',
                             'SessionSecret', 'LastStart', 'LastError', 'InstalledAt')) {
                if ($null -ne $j.$k -and [string]$j.$k -ne '') { $cfg[$k] = $j.$k }
            }
            $cfg['Enabled'] = [bool]$cfg['Enabled']
            $p = 0
            if ([int]::TryParse([string]$cfg['Port'], [ref]$p) -and $p -ge 1 -and $p -le 65535) { $cfg['Port'] = $p } else { $cfg['Port'] = 8443 }
            if (@('windows', 'password', 'none') -notcontains [string]$cfg['AuthMode']) { $cfg['AuthMode'] = 'windows' }
        } catch { }
    }
    return [pscustomobject]$cfg
}

function Save-GuiReadyWebConfig {
    param([hashtable]$Patch = @{})
    $cfg = Get-GuiReadyWebConfig
    $map = [ordered]@{}
    foreach ($k in @('Enabled', 'Port', 'Listen', 'Theme', 'AuthMode', 'PasswordSalt', 'PasswordHash',
                     'SessionSecret', 'LastStart', 'LastError', 'InstalledAt')) {
        $map[$k] = $cfg.$k
    }
    foreach ($k in $Patch.Keys) { $map[$k] = $Patch[$k] }
    if (-not $map['SessionSecret']) {
        $map['SessionSecret'] = ([guid]::NewGuid().ToString('N') + [guid]::NewGuid().ToString('N'))
    }
    $dir = Split-Path -Parent (Get-GuiReadyWebConfigPath)
    if (-not (Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Path $dir -Force | Out-Null }
    $utf8 = New-Object System.Text.UTF8Encoding($false)
    [System.IO.File]::WriteAllText((Get-GuiReadyWebConfigPath), ($map | ConvertTo-Json -Depth 5), $utf8)
    return [pscustomobject]$map
}

# ---------------------------------------------------------------- 依赖模块

function Test-GuiReadyWebModule {
    $root = Get-GuiReadyWebModuleRoot
    $pode = Join-Path $root 'Pode\2.14.2\Pode.psd1'
    $pweb = Join-Path $root 'Pode.Web\0.8.3\Pode.Web.psd1'
    $ok = (Test-Path -LiteralPath $pode) -and (Test-Path -LiteralPath $pweb)
    return [pscustomobject]@{
        Ok          = $ok
        Path        = $root
        PodeVersion = $(if (Test-Path -LiteralPath $pode) { '2.14.2' } else { '' })
        WebVersion  = $(if (Test-Path -LiteralPath $pweb) { '0.8.3' } else { '' })
    }
}

function Install-GuiReadyWebModule {
    param([switch]$Force)
    $root = Get-GuiReadyWebModuleRoot
    if (-not (Test-Path -LiteralPath $root)) { New-Item -ItemType Directory -Path $root -Force | Out-Null }

    $check = Test-GuiReadyWebModule
    if ($check.Ok -and -not $Force) {
        Write-Log ('网页面板依赖已就绪：Pode ' + $check.PodeVersion + ' / Pode.Web ' + $check.WebVersion) 'OK'
        return $check
    }

    if (-not (Get-Command Save-Module -ErrorAction SilentlyContinue)) {
        throw ('当前系统没有 PowerShellGet（Save-Module），无法自动下载。请手动把 Pode 2.14.2 与 Pode.Web 0.8.3 解压到：' + $root)
    }

    Write-Log '正在从 PowerShell 库下载 Pode / Pode.Web（约 65 MB，首次需要联网）…' 'STEP'
    try { [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12 } catch { }
    if ($Force) {
        foreach ($d in @('Pode', 'Pode.Web')) {
            $p = Join-Path $root $d
            if (Test-Path -LiteralPath $p) { Remove-Item -LiteralPath $p -Recurse -Force -ErrorAction SilentlyContinue }
        }
    }
    Save-Module -Name Pode -Path $root -RequiredVersion '2.14.2' -Force -ErrorAction Stop
    Save-Module -Name 'Pode.Web' -Path $root -RequiredVersion '0.8.3' -Force -ErrorAction Stop

    # PS 5.1 会把「无 BOM 的 UTF-8」当 ANSI 读：Pode 源码里有中文/特殊符号，
    # 不补 BOM 会直接解析失败（"无法分析为 PowerShell 数据文件"）。
    $utf8Bom = New-Object System.Text.UTF8Encoding($true)
    $fixed = 0
    foreach ($f in @(Get-ChildItem -LiteralPath $root -Recurse -File -ErrorAction SilentlyContinue)) {
        if (@('.ps1', '.psm1', '.psd1') -notcontains $f.Extension.ToLowerInvariant()) { continue }
        $b = [System.IO.File]::ReadAllBytes($f.FullName)
        if ($b.Length -ge 3 -and $b[0] -eq 0xEF -and $b[1] -eq 0xBB -and $b[2] -eq 0xBF) { continue }
        [System.IO.File]::WriteAllText($f.FullName, [System.Text.Encoding]::UTF8.GetString($b), $utf8Bom)
        $fixed++
    }
    Write-Log ('已为 {0} 个模块脚本补 UTF-8 BOM（PS 5.1 必需）' -f $fixed) 'INFO'

    $check = Test-GuiReadyWebModule
    if (-not $check.Ok) { throw ('依赖下载完成但文件不完整，请检查网络后重试：' + $root) }
    Save-GuiReadyWebConfig -Patch @{ InstalledAt = (Get-Date).ToString('yyyy-MM-dd HH:mm:ss') } | Out-Null
    Write-Log ('网页面板依赖安装完成：' + $root) 'OK'
    return $check
}

# ---------------------------------------------------------------- 计划任务与进程

function Get-GuiReadyWebRunnerPath {
    return (Join-Path $script:GuiReadyWebRoot 'state\web\run-web.cmd')
}

function New-GuiReadyWebRunnerCmd {
    $cmdPath = Get-GuiReadyWebRunnerPath
    $dir = Split-Path -Parent $cmdPath
    if (-not (Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Path $dir -Force | Out-Null }
    $ps = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'
    $log = Join-Path $script:GuiReadyWebRoot ('logs\web-panel-{0}.log' -f (Get-Date -Format 'yyyyMMdd'))
    $lines = @(
        '@echo off',
        ('cd /d "' + $script:GuiReadyWebRoot + '"'),
        ('"' + $ps + '" -NoProfile -ExecutionPolicy Bypass -File "' +
            (Join-Path $script:GuiReadyWebRoot 'web\Start-ScmWeb.ps1') + '" -Service >> "' + $log + '" 2>&1')
    )
    $utf8 = New-Object System.Text.UTF8Encoding($false)
    [System.IO.File]::WriteAllText($cmdPath, ($lines -join "`r`n"), $utf8)
    return $cmdPath
}

function Install-GuiReadyWebTask {
    if (-not (Assert-Administrator)) { throw '注册开机自启需要管理员权限' }
    $cmdPath = New-GuiReadyWebRunnerCmd
    $tn = Get-GuiReadyWebTaskName
    Invoke-Capture 'schtasks.exe' @('/Delete', '/TN', $tn, '/F') | Out-Null
    $r = Invoke-Capture 'schtasks.exe' @('/Create', '/TN', $tn, '/SC', 'ONSTART', '/RU', 'SYSTEM',
                                         '/RL', 'HIGHEST', '/TR', ('"' + $cmdPath + '"'), '/F')
    if ($r.ExitCode -ne 0) { throw ('注册计划任务失败：' + $r.Output.Trim()) }
    Write-Log ('已注册开机自启任务：' + $tn) 'OK'
}

function Remove-GuiReadyWebTask {
    if (-not (Assert-Administrator)) { throw '删除开机自启需要管理员权限' }
    $tn = Get-GuiReadyWebTaskName
    Invoke-Capture 'schtasks.exe' @('/End', '/TN', $tn) | Out-Null
    $r = Invoke-Capture 'schtasks.exe' @('/Delete', '/TN', $tn, '/F')
    if ($r.ExitCode -eq 0) { Write-Log ('已删除计划任务：' + $tn) 'OK' }
    else { Write-Log ('计划任务不存在或删除失败：' + $r.Output.Trim()) 'INFO' }
}

function Test-GuiReadyWebTask {
    $r = Invoke-Capture 'schtasks.exe' @('/Query', '/TN', (Get-GuiReadyWebTaskName))
    return ($r.ExitCode -eq 0)
}

function Get-GuiReadyWebProcess {
    $rows = @()
    $filter = { $_.CommandLine -and $_.CommandLine -like '*Start-ScmWeb.ps1*' -and [int]$_.ProcessId -ne $PID }
    try {
        $rows = @(Get-CimInstance Win32_Process -Filter "Name='powershell.exe'" -ErrorAction Stop | Where-Object $filter)
    } catch {
        try {
            $rows = @(Get-WmiObject Win32_Process -Filter "Name='powershell.exe'" -ErrorAction Stop | Where-Object $filter)
        } catch { }
    }
    return $rows
}

function Test-GuiReadyWebPort {
    param([int]$Port, [string]$HostName = '127.0.0.1')
    $client = New-Object System.Net.Sockets.TcpClient
    try {
        $iar = $client.BeginConnect($HostName, $Port, $null, $null)
        if (-not $iar.AsyncWaitHandle.WaitOne(600)) { return $false }
        $client.EndConnect($iar)
        return $true
    } catch {
        return $false
    } finally {
        try { $client.Close() } catch { }
    }
}

function Start-GuiReadyWebPanel {
    $cfg = Get-GuiReadyWebConfig
    if (-not (Test-GuiReadyWebModule).Ok) { throw '还没有安装网页面板依赖，先点「安装依赖」' }
    if (@(Get-GuiReadyWebProcess).Count -gt 0) {
        Write-Log ('网页面板已经在运行（端口 ' + $cfg.Port + '）') 'INFO'
        return
    }
    $cmdPath = New-GuiReadyWebRunnerCmd
    $dir = Split-Path -Parent $cmdPath
    $logDir = Join-Path $script:GuiReadyWebRoot 'logs'
    if (-not (Test-Path -LiteralPath $logDir)) { New-Item -ItemType Directory -Path $logDir -Force | Out-Null }

    Start-Process -FilePath $cmdPath -WindowStyle Hidden -WorkingDirectory $script:GuiReadyWebRoot | Out-Null

    $probe = [string]$cfg.Listen
    if (-not $probe -or $probe -eq '0.0.0.0' -or $probe -eq '*') { $probe = '127.0.0.1' }
    if ($probe -eq 'localhost') { $probe = '127.0.0.1' }

    $ok = $false
    for ($i = 0; $i -lt 20; $i++) {
        Start-Sleep -Milliseconds 700
        if (Test-GuiReadyWebPort -Port ([int]$cfg.Port) -HostName $probe) { $ok = $true; break }
    }
    if (-not $ok) {
        Save-GuiReadyWebConfig -Patch @{ LastError = ('启动后端口 ' + $cfg.Port + ' 未监听') } | Out-Null
        throw ('网页面板没有起来，端口 ' + $cfg.Port + ' 未监听。日志在 logs\web-panel-*.log')
    }
    Save-GuiReadyWebConfig -Patch @{ LastStart = (Get-Date).ToString('yyyy-MM-dd HH:mm:ss'); LastError = '' } | Out-Null
    Write-Log ('网页面板已启动：http://' + $env:COMPUTERNAME + ':' + $cfg.Port + '/') 'OK'
}

function Stop-GuiReadyWebPanel {
    $killed = 0
    foreach ($p in @(Get-GuiReadyWebProcess)) {
        try { Stop-Process -Id ([int]$p.ProcessId) -Force -ErrorAction Stop; $killed++ } catch { }
    }
    Invoke-Capture 'schtasks.exe' @('/End', '/TN', (Get-GuiReadyWebTaskName)) | Out-Null
    if ($killed -gt 0) { Write-Log ('已停止网页面板（{0} 个进程）' -f $killed) 'OK' }
    else { Write-Log '网页面板当前没有在运行' 'INFO' }
}

function Set-GuiReadyWebFirewall {
    param([int]$Port, [switch]$Remove)
    $cfg = Get-GuiReadyWebConfig
    $bind = [string]$cfg.Listen
    if (-not $Remove -and ($bind -eq '127.0.0.1' -or $bind -eq 'localhost')) { return }
    $name = 'SCM-WebPanel-' + $Port
    Invoke-Capture 'netsh.exe' @('advfirewall', 'firewall', 'delete', 'rule', ('name=' + $name)) | Out-Null
    if ($Remove) { return }
    $r = Invoke-Capture 'netsh.exe' @('advfirewall', 'firewall', 'add', 'rule', ('name=' + $name),
                                      'dir=in', 'action=allow', 'protocol=TCP', ('localport=' + $Port))
    if ($r.ExitCode -ne 0) { Write-Log ('放行面板端口 ' + $Port + ' 失败：' + $r.Output.Trim()) 'WARN' }
    else { Write-Log ('已放行防火墙 TCP ' + $Port + '（规则 ' + $name + '）') 'OK' }
}

function Enable-GuiReadyWebPanel {
    param([int]$Port = 0)
    if (-not (Assert-Administrator)) { throw '启用到开机自启需要管理员权限' }
    $cfg = Get-GuiReadyWebConfig
    if ($Port -le 0) { $Port = [int]$cfg.Port }
    Install-GuiReadyWebModule | Out-Null
    Save-GuiReadyWebConfig -Patch @{ Enabled = $true; Port = $Port } | Out-Null
    Set-GuiReadyWebFirewall -Port $Port
    Install-GuiReadyWebTask
    Start-GuiReadyWebPanel
    Write-Log '网页面板已启用（开机自启 + 当前立即启动）' 'OK'
}

function Disable-GuiReadyWebPanel {
    $cfg = Get-GuiReadyWebConfig
    Stop-GuiReadyWebPanel
    if (Test-IsAdministrator) { Remove-GuiReadyWebTask }
    Set-GuiReadyWebFirewall -Port ([int]$cfg.Port) -Remove
    Save-GuiReadyWebConfig -Patch @{ Enabled = $false } | Out-Null
    Write-Log '网页面板已停用' 'OK'
}

function Set-GuiReadyWebPort {
    param([Parameter(Mandatory = $true)][int]$Port)
    if ($Port -lt 1 -or $Port -gt 65535) { throw '端口必须在 1–65535 之间' }
    $cfg = Get-GuiReadyWebConfig
    $old = [int]$cfg.Port
    $wasRunning = (@(Get-GuiReadyWebProcess).Count -gt 0)
    Save-GuiReadyWebConfig -Patch @{ Port = $Port; LastError = '' } | Out-Null
    if ($wasRunning) { Stop-GuiReadyWebPanel }
    if ([bool]$cfg.Enabled) {
        Set-GuiReadyWebFirewall -Port $old -Remove
        Set-GuiReadyWebFirewall -Port $Port
        Install-GuiReadyWebTask
    }
    if ($wasRunning) { Start-GuiReadyWebPanel }
    Write-Log ('面板端口：' + $old + ' → ' + $Port) 'OK'
}

function Get-GuiReadyWebStatus {
    $cfg = Get-GuiReadyWebConfig
    $mod = Test-GuiReadyWebModule
    $procs = @(Get-GuiReadyWebProcess)
    $running = ($procs.Count -gt 0)
    $listen = [string]$cfg.Listen
    $hostText = $env:COMPUTERNAME
    if ($listen -eq '127.0.0.1' -or $listen -eq 'localhost') { $hostText = '127.0.0.1' }
    elseif ($listen -and $listen -ne '0.0.0.0' -and $listen -ne '*') { $hostText = $listen }
    return [pscustomobject]@{
        Enabled     = [bool]$cfg.Enabled
        Installed   = [bool]$mod.Ok
        Running     = $running
        Port        = [int]$cfg.Port
        Listen      = $listen
        AuthMode    = [string]$cfg.AuthMode
        HasPassword = [bool]$cfg.PasswordHash
        Url         = ('http://' + $hostText + ':' + [int]$cfg.Port + '/')
        Task        = (Test-GuiReadyWebTask)
        Processes   = $procs.Count
        LastStart   = [string]$cfg.LastStart
        LastError   = [string]$cfg.LastError
    }
}

# ---------------------------------------------------------------- 登录校验

function Test-GuiReadyWebCredential {
    param([string]$User, [string]$Password)
    $User = ([string]$User).Trim()
    if (-not $User -or -not $Password) { return $false }
    # 允许 DOMAIN\user 或 user；本地面板只认本机账户
    if ($User -like '*\*') { $User = ($User -split '\\')[-1] }
    try { Add-Type -AssemblyName System.DirectoryServices.AccountManagement -ErrorAction Stop } catch { return $false }
    $ctx = $null
    try {
        $ctx = New-Object System.DirectoryServices.AccountManagement.PrincipalContext('Machine')
        if (-not $ctx.ValidateCredentials($User, $Password)) { return $false }
        $up = [System.DirectoryServices.AccountManagement.UserPrincipal]::FindByIdentity(
            $ctx, [System.DirectoryServices.AccountManagement.IdentityType]::SamAccountName, $User)
        if (-not $up) { return $false }
        foreach ($g in $up.GetGroups()) {
            # 本地 Administrators 组的 SID 固定是 S-1-5-32-544，不依赖系统语言
            if ($g.Sid -and $g.Sid.Value -eq 'S-1-5-32-544') { return $true }
        }
        return $false
    } catch {
        return $false
    } finally {
        if ($ctx) { try { $ctx.Dispose() } catch { } }
    }
}

# ---------------------------------------------------------------- 面板密码
# 没有 Windows 登录密码的机器（空密码账户）用不了 Windows 凭据校验，
# 这里提供独立面板密码：只存 盐 + SHA256，不落明文。

function Get-GuiReadyWebPasswordHash {
    param([string]$Password, [string]$Salt)
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try {
        $bytes = [System.Text.Encoding]::UTF8.GetBytes(([string]$Salt) + ([string]$Password))
        return [Convert]::ToBase64String($sha.ComputeHash($bytes))
    } finally {
        $sha.Dispose()
    }
}

function Set-GuiReadyWebPassword {
    param([Parameter(Mandatory = $true)][string]$Password)
    $Password = ([string]$Password).Trim()
    if ($Password.Length -lt 6) { throw '面板密码至少 6 位' }
    $salt = [guid]::NewGuid().ToString('N')
    $hash = Get-GuiReadyWebPasswordHash -Password $Password -Salt $salt
    Save-GuiReadyWebConfig -Patch @{ AuthMode = 'password'; PasswordSalt = $salt; PasswordHash = $hash } | Out-Null
    Write-Log '已设置面板密码（登录方式切换为「面板密码」）' 'OK'
}

function Test-GuiReadyWebPanelPassword {
    param([string]$Password)
    $cfg = Get-GuiReadyWebConfig
    if (-not $cfg.PasswordHash) { return $false }
    $hash = Get-GuiReadyWebPasswordHash -Password ([string]$Password) -Salt ([string]$cfg.PasswordSalt)
    return ($hash -eq [string]$cfg.PasswordHash)
}

# ---------------------------------------------------------------- 网页数据

function Get-ScmWebOverview {
    $os = $null
    try { $os = Get-WmiObject Win32_OperatingSystem -ErrorAction Stop } catch { }
    $cpuPct = 0
    try {
        $cpu = @(Get-WmiObject Win32_Processor -ErrorAction Stop)
        $sum = 0; $n = 0
        foreach ($c in $cpu) { if ($null -ne $c.LoadPercentage) { $sum += [int]$c.LoadPercentage; $n++ } }
        if ($n -gt 0) { $cpuPct = [math]::Round($sum / $n, 1) }
    } catch { }

    $totalMB = 0; $usedMB = 0; $memPct = 0; $uptime = ''; $pending = $false; $lastBoot = ''
    if ($os) {
        try {
            $totalKB = [double]$os.TotalVisibleMemorySize
            $freeKB = [double]$os.FreePhysicalMemory
            $totalMB = [math]::Round($totalKB / 1024, 0)
            $usedMB = [math]::Round(($totalKB - $freeKB) / 1024, 0)
            if ($totalKB -gt 0) { $memPct = [math]::Round(($totalKB - $freeKB) / $totalKB * 100, 1) }
        } catch { }
        try {
            $boot = $os.LastBootUpTime
            if ($boot -isnot [datetime]) { $boot = [System.Management.ManagementDateTimeConverter]::ToDateTime([string]$boot) }
            $up = (Get-Date) - $boot
            $uptime = ('{0} 天 {1} 小时 {2} 分' -f $up.Days, $up.Hours, $up.Minutes)
            $lastBoot = $boot.ToString('yyyy-MM-dd HH:mm')
        } catch { }
    }
    try { $pending = Test-PendingReboot } catch { }

    $domain = ''
    $partOfDomain = $false
    try {
        $cs = Get-WmiObject Win32_ComputerSystem -ErrorAction Stop
        $domain = [string]$cs.Domain
        $partOfDomain = [bool]$cs.PartOfDomain
    } catch { }

    $ipAddress = ''
    try {
        $nc = @(Get-WmiObject Win32_NetworkAdapterConfiguration -Filter 'IPEnabled=True' -ErrorAction Stop | Select-Object -First 1)
        if ($nc.Count -gt 0 -and $nc[0].IPAddress) { $ipAddress = [string](@($nc[0].IPAddress)[0]) }
    } catch { }

    $disks = @()
    try {
        foreach ($d in @(Get-WmiObject Win32_LogicalDisk -Filter 'DriveType=3' -ErrorAction Stop | Sort-Object DeviceID)) {
            $size = [double]$d.Size
            $free = [double]$d.FreeSpace
            $pct = 0
            if ($size -gt 0) { $pct = [math]::Round(($size - $free) / $size * 100, 1) }
            $disks += [pscustomobject]@{
                Drive  = [string]$d.DeviceID
                TotalGB = [math]::Round($size / 1GB, 1)
                FreeGB  = [math]::Round($free / 1GB, 1)
                UsedPercent = $pct
                Label  = [string]$d.VolumeName
            }
        }
    } catch { }

    $procs = @()
    try {
        $procs = @(Get-Process -ErrorAction SilentlyContinue |
                   Sort-Object -Property WorkingSet64 -Descending | Select-Object -First 10 |
                   ForEach-Object {
                       $cpuSec = 0
                       try { $cpuSec = [math]::Round([double]$_.CPU, 1) } catch { }
                       [pscustomobject]@{
                           Name  = [string]$_.ProcessName
                           Id    = [int]$_.Id
                           CpuSec = $cpuSec
                           MemMB = [math]::Round([double]$_.WorkingSet64 / 1MB, 1)
                       }
                   })
    } catch { }

    $watch = @('WinRM', 'TermService', 'LanmanServer', 'W3SVC', 'wuauserv', 'Spooler')
    $services = @()
    foreach ($n in $watch) {
        $state = '未安装'
        try {
            $s = Get-Service -Name $n -ErrorAction Stop
            $state = [string]$s.Status
        } catch { }
        $services += [pscustomobject]@{ Name = $n; State = $state }
    }

    return [pscustomobject]@{
        Computer   = $env:COMPUTERNAME
        OsCaption  = $(if ($os) { [string]$os.Caption } else { '' })
        OsVersion  = $(if ($os) { [string]$os.Version } else { '' })
        OsBuild    = $(if ($os) { [string]$os.BuildNumber } else { '' })
        Domain     = $domain
        PartOfDomain = $partOfDomain
        IpAddress  = $ipAddress
        LastBoot   = $lastBoot
        CpuPercent = $cpuPct
        MemTotalMB = $totalMB
        MemUsedMB  = $usedMB
        MemPercent = $memPct
        Uptime     = $uptime
        Pending    = $pending
        Disks      = $disks
        TopProcs   = $procs
        Services   = $services
        Stamp      = (Get-Date).ToString('yyyy-MM-dd HH:mm:ss')
    }
}

function Get-ScmWebEssentials {
    # WAC 概览右侧的「基本」清单：只挑一眼要看的信息
    param([object]$Overview)
    $o = $Overview
    if (-not $o) { $o = Get-ScmWebOverview }
    $net = $o.IpAddress
    if ($o.Domain) {
        if ($o.PartOfDomain) { $net = $net + '（域 ' + $o.Domain + '）' }
        else { $net = $net + '（工作组 ' + $o.Domain + '）' }
    }
    $rows = @(
        [pscustomobject]@{ Item = '计算机名'; Value = $o.Computer },
        [pscustomobject]@{ Item = '操作系统'; Value = ($o.OsCaption + ' build ' + $o.OsBuild) },
        [pscustomobject]@{ Item = '网络'; Value = $net },
        [pscustomobject]@{ Item = '运行时间'; Value = $o.Uptime },
        [pscustomobject]@{ Item = '上次启动'; Value = $o.LastBoot },
        [pscustomobject]@{ Item = 'CPU / 内存'; Value = ([string]$o.CpuPercent + '% / ' + [string]$o.MemPercent + '%（' + [string]$o.MemUsedMB + ' / ' + [string]$o.MemTotalMB + ' MB）') },
        [pscustomobject]@{ Item = '待重启'; Value = $(if ($o.Pending) { '是' } else { '否' }) }
    )
    return $rows
}

function Get-ScmWebServices {
    param([string]$Filter = '')
    return @(Get-GuiReadyServiceList -Filter $Filter)
}

function Set-ScmWebService {
    param([Parameter(Mandatory = $true)][string]$Name,
          [ValidateSet('start', 'stop', 'restart', 'auto', 'manual', 'disabled')][string]$Action = 'start')
    if ($Action -eq 'auto' -or $Action -eq 'manual' -or $Action -eq 'disabled') {
        Set-GuiReadyServiceStartup -Names $Name -Mode $Action
        return ('服务 ' + $Name + ' 的启动类型已改为 ' + $Action)
    }
    $rows = @(Set-GuiReadyServiceAction -Names $Name -Action $Action)
    $failed = @($rows | Where-Object { -not $_.Ok })
    if ($failed.Count -gt 0) { throw ($failed[0].Message) }
    return ('服务 ' + $Name + ' 已执行 ' + $Action)
}

function Get-ScmWebProcesses {
    param([int]$Top = 60)
    $rows = @()
    foreach ($p in @(Get-Process -ErrorAction SilentlyContinue | Sort-Object -Property WorkingSet64 -Descending | Select-Object -First $Top)) {
        $cpuSec = 0
        try { $cpuSec = [math]::Round([double]$p.CPU, 1) } catch { }
        $start = ''
        try { $start = $p.StartTime.ToString('yyyy-MM-dd HH:mm') } catch { }
        $rows += [pscustomobject]@{
            Name   = [string]$p.ProcessName
            Id     = [int]$p.Id
            CpuSec = $cpuSec
            MemMB  = [math]::Round([double]$p.WorkingSet64 / 1MB, 1)
            Start  = $start
        }
    }
    return $rows
}

function Stop-ScmWebProcess {
    param([Parameter(Mandatory = $true)][int]$Id)
    Stop-GuiReadyProcess -Id $Id
    return ('已结束进程 ' + $Id)
}

function Get-ScmWebLogSources {
    $list = @()
    try {
        foreach ($s in @(Get-GuiReadyLogSourceList)) {
            if ([string]$s.Kind -eq 'event') { $list += [string]$s.Name }
        }
    } catch { }
    if ($list.Count -eq 0) { $list = @('System', 'Application', 'Setup') }
    return $list
}

function Get-ScmWebLogs {
    param([string]$Source = 'System', [string]$Level = 'All', [string]$Keyword = '', [int]$Max = 100, [string]$Since = '24h')
    $r = Get-GuiReadyLogEntries -Source ('event:' + $Source) -Max $Max -Level $Level -Since $Since -Keyword $Keyword
    $rows = @()
    foreach ($e in @($r.Entries)) {
        $msg = [string]$e.Message
        if ($msg.Length -gt 400) { $msg = $msg.Substring(0, 400) + '…' }
        $rows += [pscustomobject]@{
            Time    = [string]$e.Time
            Level   = [string]$e.Level
            Source  = [string]$e.Source
            Id      = [string]$e.Id
            Message = $msg
        }
    }
    return $rows
}

function Get-ScmWebFiles {
    param([string]$Path = 'C:\', [switch]$ShowHidden, [string]$Filter = '*')
    $r = Get-GuiReadyFileList -Path $Path -ShowHidden:$ShowHidden -Filter $Filter
    return @($r.Items)
}

function Get-ScmWebDirectory {
    # 文件浏览器用：把当前目录、上级目录、条目一起给出来
    param([string]$Path = 'C:\', [switch]$ShowHidden, [string]$Filter = '*')
    $r = Get-GuiReadyFileList -Path $Path -ShowHidden:$ShowHidden -Filter $Filter
    return [pscustomobject]@{
        Path      = $r.Path
        Parent    = $r.Parent
        Total     = $r.Total
        Truncated = $r.Truncated
        Items     = @($r.Items)
    }
}

function Get-ScmWebDrives {
    $rows = @()
    try {
        foreach ($d in @(Get-WmiObject Win32_LogicalDisk -Filter 'DriveType=2 or DriveType=3 or DriveType=4' -ErrorAction Stop | Sort-Object DeviceID)) {
            $size = [double]$d.Size
            $free = [double]$d.FreeSpace
            $rows += [pscustomobject]@{
                Name  = [string]$d.DeviceID
                Label = [string]$d.VolumeName
                TotalGB = $(if ($size -gt 0) { [math]::Round($size / 1GB, 1) } else { 0 })
                FreeGB  = $(if ($size -gt 0) { [math]::Round($free / 1GB, 1) } else { 0 })
            }
        }
    } catch { }
    return $rows
}

function New-ScmWebFolder {
    param([Parameter(Mandatory = $true)][string]$Parent, [Parameter(Mandatory = $true)][string]$Name)
    if ($Name -notmatch '^[^\\/:*?"<>|]{1,120}$') { throw '文件夹名不能包含 \ / : * ? " < > |' }
    $full = Join-Path $Parent $Name
    New-GuiReadyFolder -Path $full | Out-Null
    return ('已创建文件夹 ' + $full)
}

function Rename-ScmWebItem {
    param([Parameter(Mandatory = $true)][string]$Path, [Parameter(Mandatory = $true)][string]$NewName)
    if ($NewName -notmatch '^[^\\/:*?"<>|]{1,120}$') { throw '名称不能包含 \ / : * ? " < > |' }
    Rename-GuiReadyPath -Path $Path -NewName $NewName | Out-Null
    return ('已重命名为 ' + $NewName)
}

function Remove-ScmWebItem {
    param([Parameter(Mandatory = $true)][string]$Path, [switch]$Recurse)
    Remove-GuiReadyPath -Path $Path -Recurse:$Recurse -Force | Out-Null
    return ('已删除 ' + $Path)
}

function Find-ScmWebFiles {
    # 在当前目录下递归按名称搜索（最多 500 条，避免把整个盘读穿）
    param([Parameter(Mandatory = $true)][string]$Path, [string]$Pattern = '*', [int]$Max = 500)
    $full = Assert-GuiReadyPathGuard -Path $Path -Operation 'Read'
    if (-not (Test-Path -LiteralPath $full -PathType Container)) { throw ('目录不存在：' + $full) }
    if ([string]::IsNullOrWhiteSpace($Pattern)) { $Pattern = '*' }
    $rows = @()
    # 文件夹也参与搜索（WAC 的搜索框同样返回目录）
    foreach ($f in @(Get-ChildItem -LiteralPath $full -Recurse -Filter $Pattern -ErrorAction SilentlyContinue | Select-Object -First $Max)) {
        $isDir = [bool]$f.PSIsContainer
        $rows += [pscustomobject]@{
            Name      = [string]$f.Name
            Directory = [string]$f.DirectoryName
            FullName  = [string]$f.FullName
            IsDir     = $isDir
            SizeText  = $(if ($isDir) { '—' } else { Format-GuiReadyByteSize -Bytes $f.Length })
            Modified  = $f.LastWriteTime.ToString('yyyy-MM-dd HH:mm')
        }
    }
    return $rows
}

function Compress-ScmWebItem {
    param([Parameter(Mandatory = $true)][string]$Path)
    # 同名压缩包已存在时自动改用「名称 (1).zip」，避免网页上反复失败
    $src = $Path.TrimEnd('\')
    $parent = [System.IO.Path]::GetDirectoryName($src)
    $leaf = [System.IO.Path]::GetFileName($src)
    if ($parent -and $leaf) {
        $dst = Join-Path $parent ($leaf + '.zip')
        $i = 1
        while (Test-Path -LiteralPath $dst) {
            $dst = Join-Path $parent ($leaf + ' (' + [string]$i + ').zip')
            $i++
        }
        $r = Compress-GuiReadyPath -Path $Path -Destination $dst
    } else {
        $r = Compress-GuiReadyPath -Path $Path
    }
    $file = ''
    foreach ($k in @('File', 'Destination', 'Archive', 'Path')) {
        if ($r -and $r.PSObject.Properties[$k]) { $file = [string]$r.$k; break }
    }
    if (-not $file) { $file = [string]$r }
    return ('已压缩：' + $file)
}

function Expand-ScmWebArchive {
    param([Parameter(Mandatory = $true)][string]$Path, [string]$Destination = '')
    if (-not $Destination) {
        $dir = [System.IO.Path]::GetDirectoryName($Path)
        $leaf = [System.IO.Path]::GetFileNameWithoutExtension($Path)
        $Destination = Join-Path $dir $leaf
    }
    Expand-GuiReadyArchive -Path $Path -Destination $Destination -Overwrite | Out-Null
    return ('已解压到 ' + $Destination)
}

function Save-ScmWebZipDownload {
    # 文件夹不能直接下载：先压成临时 zip 再发给浏览器
    param([Parameter(Mandatory = $true)][string]$Path)
    $leaf = [System.IO.Path]::GetFileName($Path.TrimEnd('\'))
    if (-not $leaf) { $leaf = 'download' }
    $tmp = Join-Path $env:TEMP ('scm-dl-' + [guid]::NewGuid().ToString('N').Substring(0, 8) + '-' + $leaf + '.zip')
    Compress-GuiReadyPath -Path $Path -Destination $tmp | Out-Null
    return $tmp
}

function Get-ScmWebFileText {
    param([Parameter(Mandatory = $true)][string]$Path)
    $r = Read-GuiReadyTextFile -Path $Path -MaxKB 256
    return [pscustomobject]@{ Path = $r.Path; Text = $r.Text; Truncated = $r.Truncated; Encoding = $r.Encoding; Lines = $r.Lines }
}

function Save-ScmWebFileText {
    param([Parameter(Mandatory = $true)][string]$Path, [AllowEmptyString()][string]$Text = '')
    Save-GuiReadyTextFile -Path $Path -Text $Text
    return ('已保存 ' + $Path)
}

function Get-ScmWebAccounts {
    $r = Get-GuiReadyLocalAccounts
    return @($r.Users)
}

function Invoke-ScmWebAccount {
    param([ValidateSet('create', 'password', 'enable', 'disable', 'delete')][string]$Action,
          [Parameter(Mandatory = $true)][string]$Name,
          [string]$Password = '',
          [string]$Description = '',
          [string]$Groups = '')
    switch ($Action) {
        'create' {
            New-GuiReadyLocalUser -Name $Name -Password $Password -Description $Description -Groups $Groups
            return ('已创建用户 ' + $Name)
        }
        'password' {
            Set-GuiReadyLocalUser -Name $Name -Password $Password
            return ('已重设 ' + $Name + ' 的密码')
        }
        'enable' {
            Set-GuiReadyLocalUser -Name $Name -Enabled 'true'
            return ('已启用 ' + $Name)
        }
        'disable' {
            Set-GuiReadyLocalUser -Name $Name -Enabled 'false'
            return ('已禁用 ' + $Name)
        }
        'delete' {
            Remove-GuiReadyLocalUser -Name $Name
            return ('已删除 ' + $Name)
        }
    }
}

function Invoke-ScmWebCommand {
    param([Parameter(Mandatory = $true)][AllowEmptyString()][string]$Command, [int]$TimeoutSeconds = 60)
    if ([string]::IsNullOrWhiteSpace($Command)) { throw '命令不能为空' }
    $dir = Join-Path $env:TEMP ('scm-web-cmd-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
    if (-not (Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Path $dir -Force | Out-Null }
    $scriptPath = Join-Path $dir 'run.ps1'
    $utf8Bom = New-Object System.Text.UTF8Encoding($true)
    [System.IO.File]::WriteAllText($scriptPath, ('try { [Console]::OutputEncoding = [System.Text.Encoding]::UTF8 } catch { }' + "`r`n" + $Command), $utf8Bom)

    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'
    $psi.Arguments = '-NoProfile -NonInteractive -ExecutionPolicy Bypass -File "' + $scriptPath + '"'
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.CreateNoWindow = $true
    $psi.WorkingDirectory = $script:GuiReadyWebRoot

    $out = New-Object System.Text.StringBuilder
    $err = New-Object System.Text.StringBuilder
    $proc = New-Object System.Diagnostics.Process
    $proc.StartInfo = $psi
    $null = $proc.Start()
    $o = $proc.StandardOutput.ReadToEndAsync()
    $e = $proc.StandardError.ReadToEndAsync()
    if (-not $proc.WaitForExit($TimeoutSeconds * 1000)) {
        try { $proc.Kill() } catch { }
        throw ('命令超过 ' + $TimeoutSeconds + ' 秒没有结束，已终止')
    }
    $stdout = $o.Result
    $stderr = $e.Result
    $code = $proc.ExitCode
    try { $proc.Dispose() } catch { }
    try { Remove-Item -LiteralPath $dir -Recurse -Force -ErrorAction SilentlyContinue } catch { }

    $text = $stdout
    if ($stderr) { $text = $text + $(if ($text) { "`r`n" } else { '' }) + '[stderr]' + "`r`n" + $stderr }
    if ($text.Length -gt 60000) { $text = $text.Substring(0, 60000) + "`r`n…（输出过长，已截断）" }
    return [pscustomobject]@{ Output = $text; ExitCode = $code }
}

# ================================================================
# WAC 对齐：性能 / 网络 / 防火墙 / 存储 / 更新 / 计划任务 /
#           证书 / 注册表 / 角色功能 / 已装应用
# 全部复用桌面端已有的 GuiReady.* 实现，老系统由各库自己走兼容分支。
# ================================================================

# WAC 页面通用：把对象数组渲染成表格 HTML
function New-ScmWebTableHtml {
    param([object[]]$Rows, [string[]]$Headers, [string[]]$Fields, [string]$EmptyText = '没有数据。')
    if (-not $Rows -or @($Rows).Count -eq 0) { return ('<div class="wac-msg">' + (ConvertTo-ScmWebHtml $EmptyText) + '</div>') }
    $sb = '<div class="wac-tablewrap"><input class="form-control wac-filter" placeholder="筛选（输入关键字）"><table class="table table-hover wac-files"><thead><tr>'
    foreach ($h in $Headers) { $sb += '<th>' + (ConvertTo-ScmWebHtml $h) + '</th>' }
    $sb += '</tr></thead><tbody>'
    foreach ($r in @($Rows)) {
        $sb += '<tr>'
        foreach ($f in $Fields) {
            $v = ''
            try { $v = [string]$r.$f } catch { }
            $sb += '<td>' + (ConvertTo-ScmWebHtml $v) + '</td>'
        }
        $sb += '</tr>'
    }
    return ($sb + '</tbody></table></div>')
}

function Get-ScmWebLiveMetrics {
    # 实时指标：直接读 WMI RAW 计数器 + 上一次基线做差值，避免 Get-Counter 每次阻塞 1 秒，
    # 也避免 Win32_PerfFormattedData 首次冷启动十几秒的问题。响应目标 < 300ms。
    param([int]$TopProcess = 12)
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $cacheDir = Get-ScmWebCacheDir
    $baseFile = Join-Path $cacheDir 'live-baseline.json'
    $base = $null
    try {
        if (Test-Path -LiteralPath $baseFile) {
            $base = Get-Content -LiteralPath $baseFile -Raw -Encoding UTF8 | ConvertFrom-Json
        }
    } catch { $base = $null }

    $cpuRaw = @{}
    try {
        foreach ($p in @(Get-CimInstance Win32_PerfRawData_PerfOS_Processor -ErrorAction Stop)) {
            $cpuRaw[[string]$p.Name] = $p
        }
    } catch { }
    $memRaw = $null
    try { $memRaw = Get-CimInstance Win32_PerfRawData_PerfOS_Memory -ErrorAction Stop } catch { }
    $diskRaw = @{}
    try {
        foreach ($d in @(Get-CimInstance Win32_PerfRawData_PerfDisk_PhysicalDisk -ErrorAction Stop)) {
            $diskRaw[[string]$d.Name] = $d
        }
    } catch { }
    $netRaw = @{}
    try {
        foreach ($n in @(Get-CimInstance Win32_PerfRawData_Tcpip_NetworkInterface -ErrorAction Stop)) {
            $netRaw[[string]$n.Name] = $n
        }
    } catch { }
    $procRaw = @{}
    try {
        foreach ($p in @(Get-CimInstance Win32_PerfRawData_PerfProc_Process -ErrorAction Stop)) {
            $procRaw[([string]$p.Name + '|' + [string]$p.IDProcess)] = $p
        }
    } catch { }
    $os = $null
    try { $os = Get-CimInstance Win32_OperatingSystem -ErrorAction Stop } catch { }
    $logical = @()
    try { $logical = @(Get-CimInstance Win32_LogicalDisk -Filter 'DriveType=3' -ErrorAction Stop | Sort-Object DeviceID) } catch { }

    $prevCpu = @{}; $prevDisk = @{}; $prevNet = @{}; $prevProc = @{}
    if ($base) {
        foreach ($x in @($base.cpu)) { if ($x -and $x.n) { $prevCpu[[string]$x.n] = $x } }
        foreach ($x in @($base.disk)) { if ($x -and $x.n) { $prevDisk[[string]$x.n] = $x } }
        foreach ($x in @($base.net)) { if ($x -and $x.n) { $prevNet[[string]$x.n] = $x } }
        foreach ($x in @($base.proc)) { if ($x -and $x.k) { $prevProc[[string]$x.k] = $x } }
    }

    # ---- CPU ----
    $cpuTotal = $null; $kernel = 0.0; $user = 0.0; $interrupt = 0.0; $warming = $false
    $cores = @()
    $coreCount = 1
    foreach ($k in @($cpuRaw.Keys)) { if ($k -ne '_Total') { $coreCount++ } }
    $coreCount = [Math]::Max(1, $coreCount - 1)
    if ($cpuRaw.ContainsKey('_Total') -and $prevCpu.ContainsKey('_Total')) {
        $cur = $cpuRaw['_Total']; $pv = $prevCpu['_Total']
        $dt = [double]$cur.Timestamp_Sys100NS - [double]$pv.ts
        if ($dt -ge 1500000) {
            $cpuTotal = [math]::Round(([double]$cur.PercentProcessorTime - [double]$pv.pct) / $dt * 100, 1)
            $kernel = [math]::Round(([double]$cur.PercentPrivilegedTime - [double]$pv.priv) / $dt * 100, 1)
            $user = [math]::Round(([double]$cur.PercentUserTime - [double]$pv.user) / $dt * 100, 1)
            $interrupt = [math]::Round(([double]$cur.PercentInterruptTime - [double]$pv.intr) / $dt * 100, 1)
            foreach ($k in @($cpuRaw.Keys)) {
                if ($k -eq '_Total') { continue }
                if (-not $prevCpu.ContainsKey($k)) { continue }
                $c = $cpuRaw[$k]; $pc = $prevCpu[$k]
                $cdt = [double]$c.Timestamp_Sys100NS - [double]$pc.ts
                if ($cdt -lt 1500000) { continue }
                $cores += [pscustomobject]@{
                    Name = $k
                    Percent = [math]::Round(([double]$c.PercentProcessorTime - [double]$pc.pct) / $cdt * 100, 1)
                }
            }
        }
    }
    if ($null -eq $cpuTotal) {
        $warming = $true
        try {
            $lp = @(Get-CimInstance Win32_Processor -ErrorAction Stop | ForEach-Object { [double]$_.LoadPercentage })
            if ($lp.Count -gt 0) { $cpuTotal = [math]::Round((($lp | Measure-Object -Average).Average), 1) } else { $cpuTotal = 0.0 }
        } catch { $cpuTotal = 0.0 }
    }

    # ---- 内存 / 系统 ----
    $mem = [pscustomobject]@{
        TotalGB = 0; UsedGB = 0; FreeGB = 0; UsedPercent = 0
        CommittedGB = 0; CacheGB = 0; PoolPagedGB = 0; PoolNonPagedGB = 0
        Uptime = ''; LastBoot = ''; ProcessCount = 0; ThreadCount = 0; HandleCount = 0
    }
    if ($os) {
        $totalKB = [double]$os.TotalVisibleMemorySize
        $freeKB = [double]$os.FreePhysicalMemory
        $usedKB = $totalKB - $freeKB
        $mem.TotalGB = [math]::Round($totalKB / 1MB, 1)
        $mem.UsedGB = [math]::Round($usedKB / 1MB, 1)
        $mem.FreeGB = [math]::Round($freeKB / 1MB, 1)
        if ($totalKB -gt 0) { $mem.UsedPercent = [math]::Round($usedKB / $totalKB * 100, 1) }
        try {
            $boot = $os.LastBootUpTime
            if ($boot -is [string]) { $boot = [datetime]$boot }
            $up = (Get-Date) - $boot
            $mem.Uptime = ('{0} 天 {1} 小时 {2} 分' -f $up.Days, $up.Hours, $up.Minutes)
            $mem.LastBoot = $boot.ToString('yyyy-MM-dd HH:mm:ss')
        } catch { }
    }
    if ($memRaw) {
        try { $mem.CommittedGB = [math]::Round([double]$memRaw.CommittedBytes / 1GB, 1) } catch { }
        try { $mem.CacheGB = [math]::Round([double]$memRaw.CacheBytes / 1GB, 1) } catch { }
        try { $mem.PoolPagedGB = [math]::Round([double]$memRaw.PoolPagedBytes / 1GB, 2) } catch { }
        try { $mem.PoolNonPagedGB = [math]::Round([double]$memRaw.PoolNonpagedBytes / 1GB, 2) } catch { }
    }

    # ---- 磁盘 ----
    $disks = @()
    foreach ($d in $logical) {
        $size = [double]$d.Size; $free = [double]$d.FreeSpace
        if ($size -le 0) { continue }
        $readB = 0.0; $writeB = 0.0; $busy = 0.0; $iops = 0.0
        $dev = [string]$d.DeviceID
        $mk = $null
        foreach ($k in @($diskRaw.Keys)) { if ($k -like ('*' + $dev)) { $mk = $k; break } }
        if ($mk -and $prevDisk.ContainsKey($mk)) {
            $cur = $diskRaw[$mk]; $pv = $prevDisk[$mk]
            $dt = [double]$cur.Timestamp_Sys100NS - [double]$pv.ts
            if ($dt -ge 1500000) {
                $sec = $dt / 10000000.0
                $readB = ([double]$cur.DiskReadBytesPersec - [double]$pv.rb) / $sec
                $writeB = ([double]$cur.DiskWriteBytesPersec - [double]$pv.wb) / $sec
                $ops = (([double]$cur.DiskReadsPersec - [double]$pv.ro) + ([double]$cur.DiskWritesPersec - [double]$pv.wo)) / $sec
                $busy = ([double]$cur.PercentDiskTime - [double]$pv.busy) / $dt * 100
                $iops = $ops
            }
        }
        $disks += [pscustomobject]@{
            Name = $dev
            Label = [string]$d.VolumeName
            TotalGB = [math]::Round($size / 1GB, 1)
            FreeGB = [math]::Round($free / 1GB, 1)
            UsedPercent = [math]::Round(($size - $free) / $size * 100, 1)
            ReadMBps = [math]::Round($readB / 1MB, 2)
            WriteMBps = [math]::Round($writeB / 1MB, 2)
            BusyPercent = [math]::Round([Math]::Max(0, [Math]::Min(100, $busy)), 1)
            Iops = [math]::Round($iops, 0)
        }
    }

    # ---- 网络 ----
    $nics = @()
    foreach ($k in @($netRaw.Keys)) {
        $cur = $netRaw[$k]
        $rx = 0.0; $tx = 0.0; $prx = 0.0; $ptx = 0.0
        if ($prevNet.ContainsKey($k)) {
            $pv = $prevNet[$k]
            $dt = [double]$cur.Timestamp_Sys100NS - [double]$pv.ts
            if ($dt -ge 1500000) {
                $sec = $dt / 10000000.0
                $rx = ([double]$cur.BytesReceivedPersec - [double]$pv.rx) / $sec
                $tx = ([double]$cur.BytesSentPersec - [double]$pv.tx) / $sec
                $prx = ([double]$cur.PacketsReceivedPersec - [double]$pv.prx) / $sec
                $ptx = ([double]$cur.PacketsSentPersec - [double]$pv.ptx) / $sec
            }
        }
        $bw = 0.0
        try { $bw = [double]$cur.CurrentBandwidth } catch { }
        $util = 0.0
        if ($bw -gt 0) { $util = [math]::Round((($rx + $tx) * 8 / $bw) * 100, 1) }
        if ($rx -lt 0) { $rx = 0 }; if ($tx -lt 0) { $tx = 0 }
        $nics += [pscustomobject]@{
            Name = $k
            ReceiveKBps = [math]::Round($rx / 1KB, 1)
            SendKBps = [math]::Round($tx / 1KB, 1)
            ReceiveMBps = [math]::Round($rx / 1MB, 2)
            SendMBps = [math]::Round($tx / 1MB, 2)
            PacketsPerSec = [math]::Round($prx + $ptx, 0)
            BandwidthMbps = [math]::Round($bw / 1MB, 1)
            UtilizationPercent = [math]::Round([Math]::Max(0, [Math]::Min(100, $util)), 1)
        }
    }

    # ---- 进程 ----
    $procs = @()
    $totalThreads = 0; $totalHandles = 0
    foreach ($k in @($procRaw.Keys)) {
        $p = $procRaw[$k]
        $pname = ([string]$p.Name) -replace '#\d+$', ''
        if (-not $pname -or $pname -eq '_Total' -or $pname -eq 'Idle') { continue }
        $pidNum = 0
        try { $pidNum = [int]$p.IDProcess } catch { }
        if ($pidNum -le 0) { continue }
        $cpuPct = 0.0
        if ($prevProc.ContainsKey($k)) {
            $pv = $prevProc[$k]
            $dt = [double]$p.Timestamp_Sys100NS - [double]$pv.ts
            if ($dt -ge 1500000) {
                $cpuPct = [math]::Round((([double]$p.PercentProcessorTime - [double]$pv.cpu) / $dt * 100) / $coreCount, 1)
            }
        }
        $ws = 0.0
        try { $ws = [double]$p.WorkingSet } catch { }
        if ($ws -le 0) { try { $ws = [double]$p.WorkingSetPrivate } catch { } }
        $th = 0; $hd = 0
        try { $th = [int]$p.ThreadCount } catch { }
        try { $hd = [int]$p.HandleCount } catch { }
        $totalThreads += $th; $totalHandles += $hd
        $procs += [pscustomobject]@{
            Id = $pidNum; Name = $pname
            CpuPercent = [Math]::Max(0, $cpuPct)
            MemMB = [math]::Round($ws / 1MB, 1)
            Threads = $th; Handles = $hd
        }
    }
    $topProcs = @($procs | Sort-Object -Property @{ Expression = 'CpuPercent'; Descending = $true }, @{ Expression = 'MemMB'; Descending = $true } | Select-Object -First $TopProcess)
    $mem.ProcessCount = $procs.Count
    $mem.ThreadCount = $totalThreads
    $mem.HandleCount = $totalHandles

    # ---- 写回基线 ----
    $newBase = @{
        savedAt = (Get-Date).ToString('o')
        cpu = @(
            foreach ($k in @($cpuRaw.Keys)) {
                $x = $cpuRaw[$k]
                @{ n = $k; ts = [double]$x.Timestamp_Sys100NS; pct = [double]$x.PercentProcessorTime; idle = [double]$x.PercentIdleTime; priv = [double]$x.PercentPrivilegedTime; user = [double]$x.PercentUserTime; intr = [double]$x.PercentInterruptTime }
            }
        )
        disk = @(
            foreach ($k in @($diskRaw.Keys)) {
                $x = $diskRaw[$k]
                @{ n = $k; ts = [double]$x.Timestamp_Sys100NS; rb = [double]$x.DiskReadBytesPersec; wb = [double]$x.DiskWriteBytesPersec; ro = [double]$x.DiskReadsPersec; wo = [double]$x.DiskWritesPersec; busy = [double]$x.PercentDiskTime }
            }
        )
        net = @(
            foreach ($k in @($netRaw.Keys)) {
                $x = $netRaw[$k]
                @{ n = $k; ts = [double]$x.Timestamp_Sys100NS; rx = [double]$x.BytesReceivedPersec; tx = [double]$x.BytesSentPersec; prx = [double]$x.PacketsReceivedPersec; ptx = [double]$x.PacketsSentPersec }
            }
        )
        proc = @(
            foreach ($k in @($procRaw.Keys)) {
                $x = $procRaw[$k]
                if ([string]$x.Name -eq '_Total' -or [string]$x.Name -eq 'Idle') { continue }
                if ([int]$x.IDProcess -le 0) { continue }
                @{ k = $k; cpu = [double]$x.PercentProcessorTime; ts = [double]$x.Timestamp_Sys100NS }
            }
        )
    }
    try {
        $tmp = $baseFile + '.' + [guid]::NewGuid().ToString('N').Substring(0, 6) + '.tmp'
        [System.IO.File]::WriteAllText($tmp, ($newBase | ConvertTo-Json -Depth 4 -Compress), (New-Object System.Text.UTF8Encoding($false)))
        Move-Item -LiteralPath $tmp -Destination $baseFile -Force
    } catch { }

    $sw.Stop()
    return [pscustomobject]@{
        Stamp = (Get-Date).ToString('yyyy-MM-dd HH:mm:ss')
        SampleMs = [int]$sw.ElapsedMilliseconds
        Warming = $warming
        Cpu = [pscustomobject]@{ Total = $cpuTotal; Kernel = $kernel; User = $user; Interrupt = $interrupt; Cores = @($cores); CoreCount = $coreCount }
        Memory = $mem
        Disks = @($disks)
        Network = @($nics)
        Processes = @($topProcs)
    }
}

function Get-ScmWebPerformance {
    $s = Get-GuiReadyMonitorSnapshot
    $cpu = 0
    try { if ($null -ne $s.Cpu.Percent) { $cpu = [double]$s.Cpu.Percent } } catch { }
    return [pscustomobject]@{
        CpuPercent = [math]::Round($cpu, 1)
        MemPercent = [double]$s.Memory.UsedPercent
        MemUsedGB  = [double]$s.Memory.UsedGB
        MemTotalGB = [double]$s.Memory.TotalGB
        Disks      = @($s.Disks)
        Processes  = @($s.Processes)
        Events     = @($s.Events)
        Notes      = @($s.Notes)
        Stamp      = [string]$s.Stamp
    }
}

function Get-ScmWebCompat {
    # 老系统（2008 R2 / 2012 R2）能力探针：只报告，不改配置
    $osCaption = ''
    $osBuild = ''
    try {
        $os = Get-CimInstance Win32_OperatingSystem -ErrorAction Stop
        $osCaption = [string]$os.Caption
        $osBuild = [string]$os.BuildNumber
    } catch { }
    $ps = $PSVersionTable.PSVersion.ToString()
    $net = ''
    try { $net = [string](Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\NET Framework Setup\NDP\v4\Full' -ErrorAction Stop).Release } catch { }
    $netText = ''
    switch ($true) {
        { $net -and [int]$net -ge 533320 } { $netText = '4.8.1+'; break }
        { $net -and [int]$net -ge 528040 } { $netText = '4.8'; break }
        { $net -and [int]$net -ge 461808 } { $netText = '4.7.2'; break }
        { $net -and [int]$net -ge 393295 } { $netText = '4.6'; break }
        default { if ($net) { $netText = ('Release ' + $net) } }
    }
    $modern = $true
    try { if ([int]$osBuild -lt 17763) { $modern = $false } } catch { }
    $warnings = @()
    if ($PSVersionTable.PSVersion -lt [version]'5.1') { $warnings += 'PowerShell 低于 5.1：Pode 需要 5.1（2008 R2 请先装 WMF 5.1）' }
    if ($net -and [int]$net -lt 460798) { $warnings += '.NET Framework 低于 4.6：建议升级到 4.8' }
    return [pscustomobject]@{
        OsCaption = $osCaption
        OsBuild   = $osBuild
        PowerShell = $ps
        DotNet    = $netText
        Modern    = $modern
        Warnings  = @($warnings)
    }
}

# 轻量文件缓存：WAC 页面每次请求都会重跑脚本，重查询（应用清单/计划任务/更新）
# 用 state\web-cache 缓存几十秒，既跨 runspace 又能扛住反复刷新。
function Get-ScmWebCacheDir {
    $dir = Join-Path $script:GuiReadyRoot 'state\web-cache'
    if (-not (Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Path $dir -Force | Out-Null }
    return $dir
}

function Clear-ScmWebCache {
    param([string]$Key = '')
    $dir = Get-ScmWebCacheDir
    if ($Key) {
        $f = Join-Path $dir ($Key + '.json')
        if (Test-Path -LiteralPath $f) { Remove-Item -LiteralPath $f -Force -ErrorAction SilentlyContinue }
        return
    }
    Get-ChildItem -LiteralPath $dir -Filter '*.json' -File -ErrorAction SilentlyContinue | Remove-Item -Force -ErrorAction SilentlyContinue
}

function Get-ScmWebCached {
    param([string]$Key, [int]$Seconds = 60, [scriptblock]$Factory, [switch]$Force)
    $file = Join-Path (Get-ScmWebCacheDir) ($Key + '.json')
    if (-not $Force -and (Test-Path -LiteralPath $file)) {
        try {
            $age = ((Get-Date) - (Get-Item -LiteralPath $file).LastWriteTime).TotalSeconds
            if ($age -lt $Seconds) {
                $j = Get-Content -LiteralPath $file -Raw -Encoding UTF8 | ConvertFrom-Json
                if ($null -ne $j.Data) { return $j.Data }
            }
        } catch { }
    }
    $v = & $Factory
    try {
        @{ Stamp = (Get-Date).ToString('s'); Data = $v } | ConvertTo-Json -Depth 6 -Compress |
            Set-Content -LiteralPath $file -Encoding UTF8
    } catch { }
    return $v
}

function Get-ScmWebNetwork {
    # 实时读取：不再缓存。用 CIM 网卡配置直接拼装，避免 Get-NetIPConfiguration 每次 5 秒。
    $adapters = @()
    $routes = @()
    try {
        $cfgs = @(Get-CimInstance Win32_NetworkAdapterConfiguration -Filter 'IPEnabled=True' -ErrorAction Stop)
        $nics = @{}
        try { foreach ($n in @(Get-CimInstance Win32_NetworkAdapter -ErrorAction Stop)) { $nics[[int]$n.Index] = $n } } catch { }
        foreach ($c in $cfgs) {
            $nic = $null
            if ($nics.ContainsKey([int]$c.Index)) { $nic = $nics[[int]$c.Index] }
            $name = ''
            if ($nic -and $nic.NetConnectionID) { $name = [string]$nic.NetConnectionID }
            if (-not $name) { $name = [string]$c.Description }
            $speedText = ''
            if ($nic -and $nic.Speed) {
                $sp = [double]$nic.Speed
                if ($sp -ge 1GB) { $speedText = [string]([math]::Round($sp / 1GB, 1)) + ' Gbps' }
                elseif ($sp -ge 1MB) { $speedText = [string]([math]::Round($sp / 1MB, 0)) + ' Mbps' }
                else { $speedText = [string]([math]::Round($sp / 1KB, 0)) + ' Kbps' }
            }
            $status = 'Unknown'
            if ($nic) {
                switch ([int]$nic.NetConnectionStatus) {
                    2 { $status = 'Up' }
                    3 { $status = 'Disconnected' }
                    4 { $status = 'Hardware not present' }
                    5 { $status = 'Hardware disabled' }
                    6 { $status = 'Hardware malfunction' }
                    7 { $status = 'Media disconnected' }
                    8 { $status = 'Authenticating' }
                }
            }
            $ips = @(); try { $ips = @($c.IPAddress | Where-Object { $_ -match '^\d+\.' }) } catch { }
            $gw = ''; try { if ($c.DefaultIPGateway) { $gw = (@($c.DefaultIPGateway) -join ', ') } } catch { }
            $dns = ''; try { if ($c.DNSServerSearchOrder) { $dns = (@($c.DNSServerSearchOrder) -join ', ') } } catch { }
            $adapters += [pscustomobject]@{
                Name        = $name
                Description = [string]$c.Description
                ifIndex     = [int]$c.Index
                Status      = $status
                LinkSpeed   = $speedText
                Mac         = [string]$c.MACAddress
                Ip          = ($ips -join ', ')
                Gateway     = $gw
                Dns         = $dns
                Dhcp        = $(if ($c.DHCPEnabled) { 'DHCP' } else { '静态' })
            }
        }
    } catch { }
    # route print 比 Get-NetRoute 快一个数量级（约 40ms vs 850ms）
    try {
        foreach ($l in @(route print -4 2>$null)) {
            if ([string]$l -match '^\s*(\d+\.\d+\.\d+\.\d+)\s+(\d+\.\d+\.\d+\.\d+)\s+(\S+)\s+(\d+\.\d+\.\d+\.\d+)\s+(\d+)') {
                $routes += [pscustomobject]@{ Destination = $Matches[1]; Mask = $Matches[2]; NextHop = $Matches[3]; Interface = $Matches[4]; Metric = [int]$Matches[5] }
            }
        }
    } catch { }
    if ($routes.Count -eq 0) {
        try {
            $rs = @(Get-NetRoute -ErrorAction Stop | Sort-Object RouteMetric, DestinationPrefix | Select-Object -First 40)
            foreach ($r in $rs) {
                $routes += [pscustomobject]@{
                    Destination = [string]$r.DestinationPrefix
                    NextHop     = [string]$r.NextHop
                    Interface   = [string]$r.InterfaceAlias
                    Metric      = [int]$r.RouteMetric
                }
            }
        } catch { }
    }
    return [pscustomobject]@{ Adapters = @($adapters); Routes = @($routes) }
}

function Set-ScmWebNetwork {
    param([string]$Adapter, [bool]$Dhcp, [string]$Ip, [int]$PrefixLength = 24,
          [string]$Gateway, [string]$Dns)
    if (-not $Adapter) { throw '先填网卡名称' }
    if (-not $Dhcp -and -not $Ip) { throw '静态地址必须填 IP' }
    return Set-GuiReadyNetworkIp -Adapter $Adapter -Dhcp $Dhcp -Ip $Ip -PrefixLength $PrefixLength -Gateway $Gateway -Dns $Dns
}

function Get-ScmWebFirewall {
    # 实时读取：不再缓存
    $profiles = @()
    $rules = @()
    $err = ''
    try { $profiles = @(Get-GuiReadyFirewallProfile) } catch { $err = $_.Exception.Message }
    try { $rules = @(Get-GuiReadyFirewallRules | Select-Object -First 300) }
    catch { if (-not $err) { $err = $_.Exception.Message } }
    return [pscustomobject]@{ Profiles = $profiles; Rules = $rules; Error = $err }
}

function Set-ScmWebFirewallRule {
    param([string]$Name, [bool]$Enabled)
    if (-not $Name) { throw '先填规则名' }
    return Set-GuiReadyFirewallRuleEnabled -Name $Name -Enabled $Enabled
}

function New-ScmWebFirewallPort {
    param([string]$Name, [string]$Port, [string]$Protocol = 'TCP', [string]$Action = 'allow', [string]$Profile = 'any')
    if (-not $Name) { throw '先填规则名称' }
    if (-not $Port) { throw '先填端口' }
    return New-GuiReadyFirewallPort -Name $Name -Port $Port -Protocol $Protocol -Action $Action -Profile $Profile
}

function Get-ScmWebStorage {
    $s = Get-GuiReadyStorageStatus
    return [pscustomobject]@{
        Computer  = [string]$s.Computer
        Disks     = @($s.Disks)
        Volumes   = @($s.Volumes)
        Snapshots = @($s.Snapshots)
    }
}

function Get-ScmWebUpdates {
    param([switch]$Force)
    return Get-ScmWebCached -Key 'updates' -Seconds 300 -Force:$Force -Factory {
        $u = Get-GuiReadyPendingUpdate
        [pscustomobject]@{
            Items      = @($u.Items)
            Error      = [string]$u.Error
            Auto       = [string]$u.Auto.Text
            LastChange = [string]$u.LastChange
        }
    }
}

function Install-ScmWebUpdates {
    param([string]$Indexes = '')
    $list = @()
    foreach ($one in ([string]$Indexes -split '[,; ]+')) {
        if (-not $one) { continue }
        $n = 0
        if ([int]::TryParse($one, [ref]$n)) { $list += $n }
    }
    if ($list.Count -eq 0) { throw '先填要安装的编号（表格第一列，逗号分隔）' }
    $r = Install-GuiReadyUpdate -Indexes $list
    return [string]$r
}

function Get-ScmWebSysTasks {
    # 实时读取：不再缓存
    return @(Get-GuiReadySystemTasks)
}

function Set-ScmWebSysTask {
    param([string]$Name, [string]$TaskPath = '\', [string]$Action)
    if (-not $Name) { throw '先填任务名' }
    if (@('enable', 'disable', 'run', 'stop') -notcontains $Action) { throw '操作只支持 enable / disable / run / stop' }
    $r = Set-GuiReadySystemTaskAction -Name $Name -TaskPath $TaskPath -Action $Action
    return [string]$r
}

function Get-ScmWebCertificates {
    param([string]$Store = 'My')
    if (@('My', 'Root', 'CA', 'TrustedPeople') -notcontains $Store) { $Store = 'My' }
    return [pscustomobject]@{
        Store = $Store
        Items = @(Get-GuiReadyCertificateList -Location $Store)
        Expiring = @(Get-GuiReadyCertExpiring -Days 30)
    }
}

function Get-ScmWebRegistry {
    param([string]$Path = 'HKLM:\SOFTWARE')
    $p = ([string]$Path).Trim()
    if (-not $p) { $p = 'HKLM:\SOFTWARE' }
    if ($p -match '^HKLM\\') { $p = 'HKLM:\' + $p.Substring(5) }
    if ($p -match '^HKCU\\') { $p = 'HKCU:\' + $p.Substring(5) }
    if ($p -notmatch '^(HKLM|HKCU):(\\|$)') { throw '只支持 HKLM / HKCU 下的路径' }
    if (-not (Test-Path -LiteralPath $p)) { throw ('注册表路径不存在：' + $p) }
    $key = Get-Item -LiteralPath $p -ErrorAction Stop

    $subs = @()
    foreach ($k in @(Get-ChildItem -LiteralPath $p -ErrorAction SilentlyContinue | Select-Object -First 300)) {
        $subs += [pscustomobject]@{ Name = $k.PSChildName; Type = 'Key'; Value = '' }
    }
    $vals = @()
    foreach ($n in @($key.GetValueNames())) {
        $kind = ''
        try { $kind = [string]$key.GetValueKind($n) } catch { }
        $v = $key.GetValue($n)
        if ($v -is [array]) { $v = (@($v) | ForEach-Object { [string]$_ }) -join '; ' }
        $vals += [pscustomobject]@{
            Name  = $(if ($n) { $n } else { '(默认)' })
            Type  = $kind
            Value = [string]$v
        }
    }
    return [pscustomobject]@{
        Path    = $p
        Parent  = [string](Split-Path -Path $p -Parent)
        SubKeys = $subs
        Values  = $vals
    }
}

function Set-ScmWebRegistryValue {
    param([string]$Path, [string]$Name, [string]$Value, [string]$Type = 'String')
    if (-not $Path) { throw '先填注册表路径' }
    if ($Path -notmatch '^(HKLM|HKCU):(\\|$)') { throw '只支持 HKLM: / HKCU: 开头的路径' }
    if (-not (Test-Path -LiteralPath $Path)) { throw ('注册表路径不存在：' + $Path) }
    if ($Path -like 'HKLM:*') { Assert-Administrator | Out-Null }
    if ($Type -eq 'DWord') { Set-ItemProperty -LiteralPath $Path -Name $Name -Value ([int]$Value) -Type DWord -Force }
    elseif ($Type -eq 'QWord') { Set-ItemProperty -LiteralPath $Path -Name $Name -Value ([long]$Value) -Type QWord -Force }
    elseif ($Type -eq 'ExpandString') { Set-ItemProperty -LiteralPath $Path -Name $Name -Value $Value -Type ExpandString -Force }
    else { Set-ItemProperty -LiteralPath $Path -Name $Name -Value $Value -Type String -Force }
    return ('已写入 ' + $Path + ' \ ' + $Name)
}

function Get-ScmWebRoles {
    $support = Get-GuiReadyRoleSupport
    $rows = @()
    $err = ''
    try { $rows = @(Get-GuiReadyRoleList) } catch { $err = $_.Exception.Message }
    $installed = 0
    foreach ($r in $rows) { if ($r.Installed) { $installed++ } }
    return [pscustomobject]@{
        Items     = $rows
        Installed = $installed
        Support   = $support
        Error     = $err
    }
}

function Set-ScmWebRole {
    param([string]$Name, [string]$Action = 'install')
    if (-not $Name) { throw '先填角色 / 功能名称' }
    if ($Action -eq 'remove') { return [string](Remove-GuiReadyRole -Name $Name) }
    return [string](Install-GuiReadyRole -Name $Name)
}

function Get-ScmWebApps {
    $rows = @(Get-ScmWebCached -Key 'apps' -Seconds 90 -Factory { @(Get-GuiReadySoftwareList) })
    if ($rows.Count -gt 600) { return @($rows | Select-Object -First 600) }
    return $rows
}

function Get-ScmWebAppUninstallCommand {
    param([string]$Name)
    foreach ($a in @(Get-GuiReadySoftwareList)) {
        if ([string]$a.Name -eq $Name) {
            $cmd = [string]$a.QuietUninstallString
            if (-not $cmd) { $cmd = [string]$a.UninstallString }
            if (-not $cmd) { throw '这个程序没有登记卸载命令' }
            return [pscustomobject]@{ Name = $Name; Command = $cmd; Key = [string]$a.Key }
        }
    }
    throw ('没有找到程序：' + $Name)
}

# ================================================================
# 持久 PowerShell 控制台宿主（web\ScmConsoleHost.ps1）
# ================================================================
function Get-ScmConsoleStateFile {
    return (Join-Path $script:GuiReadyRoot 'state\console-host.json')
}

function Read-ScmConsoleState {
    $f = Get-ScmConsoleStateFile
    if (-not (Test-Path -LiteralPath $f)) { return $null }
    try { return (Get-Content -LiteralPath $f -Raw -Encoding UTF8 | ConvertFrom-Json) } catch { return $null }
}

function Start-ScmConsoleHost {
    param([switch]$Restart)
    $stateFile = Get-ScmConsoleStateFile
    if (-not $Restart) {
        $state = Read-ScmConsoleState
        if ($state -and $state.port) { return $state }
    } else {
        $old = Read-ScmConsoleState
        if ($old -and $old.pid) {
            try { Stop-Process -Id ([int]$old.pid) -Force -ErrorAction SilentlyContinue } catch { }
        }
        try { Remove-Item -LiteralPath $stateFile -Force -ErrorAction SilentlyContinue } catch { }
    }
    $hostScript = Join-Path $script:GuiReadyRoot 'web\ScmConsoleHost.ps1'
    if (-not (Test-Path -LiteralPath $hostScript)) { throw ('找不到控制台宿主脚本：' + $hostScript) }
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'
    $psi.Arguments = '-NoProfile -WindowStyle Hidden -ExecutionPolicy Bypass -File "' + $hostScript + '"'
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $psi.WorkingDirectory = $script:GuiReadyRoot
    $started = Get-Date
    try { [System.Diagnostics.Process]::Start($psi) | Out-Null } catch { }
    $deadline = (Get-Date).AddSeconds(12)
    while ((Get-Date) -lt $deadline) {
        Start-Sleep -Milliseconds 200
        $state = Read-ScmConsoleState
        if ($state -and $state.port) {
            try {
                if ((Get-Item -LiteralPath $stateFile).LastWriteTime -ge $started.AddSeconds(-1)) { return $state }
            } catch { return $state }
        }
    }
    throw '控制台宿主启动超时'
}

function Invoke-ScmConsoleHost {
    param([hashtable]$Request, [int]$TimeoutMs = 5000)
    for ($attempt = 0; $attempt -lt 2; $attempt++) {
        $state = $null
        try { $state = Read-ScmConsoleState } catch { }
        if (-not $state -or -not $state.port -or -not $state.token) {
            try { $state = Start-ScmConsoleHost } catch { $state = $null }
        }
        if (-not $state -or -not $state.port -or -not $state.token) {
            if ($attempt -eq 0) { continue }
            throw '控制台宿主未启动'
        }
        $client = New-Object System.Net.Sockets.TcpClient
        try {
            $iar = $client.BeginConnect('127.0.0.1', [int]$state.port, $null, $null)
            if (-not $iar.AsyncWaitHandle.WaitOne(1500)) { throw '连接控制台宿主超时' }
            $client.EndConnect($iar)
            $client.ReceiveTimeout = $TimeoutMs
            $client.SendTimeout = $TimeoutMs
            $stream = $client.GetStream()
            $req = @{}
            foreach ($k in $Request.Keys) { $req[$k] = $Request[$k] }
            $req['token'] = [string]$state.token
            $json = ($req | ConvertTo-Json -Depth 5 -Compress)
            $bytes = [System.Text.Encoding]::UTF8.GetBytes($json + "`n")
            $stream.Write($bytes, 0, $bytes.Length)
            $stream.Flush()
            $reader = New-Object System.IO.StreamReader($stream, [System.Text.Encoding]::UTF8)
            $line = $reader.ReadLine()
            if (-not $line) { throw '控制台宿主无响应' }
            return ($line | ConvertFrom-Json)
        } catch {
            if ($attempt -eq 0) {
                try { Remove-Item -LiteralPath (Get-ScmConsoleStateFile) -Force -ErrorAction SilentlyContinue } catch { }
                Start-Sleep -Milliseconds 200
                continue
            }
            throw
        } finally {
            try { $client.Close() } catch { }
        }
    }
    throw '控制台宿主请求失败'
}
