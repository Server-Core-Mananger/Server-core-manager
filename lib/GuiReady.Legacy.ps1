# GuiReady 老版本工具箱（2012 R2 / 2008 R2）
#
# 这里的读写一律走 WMI / netsh / reg / sc / tzutil / bcdedit / powercfg，
# 不用 NetAdapter、NetSecurity、Storage、ScheduledTasks、LocalAccounts 这些 2019 才齐的模块，
# 也不碰 App Compatibility FOD —— 老系统上这些都没有。
#
# 读函数返回统一的行：{ Key, Item, Value, State, Hint }
# State 只用于界面着色：OK / Warn / Danger / Info / Neutral。
# 写函数全部支持 -DryRun，预览时只写日志、不动系统。

# ---------------------------------------------------------------- 公共小工具

function New-GuiReadyLegacyRow {
    param([string]$Item, [string]$Value, [string]$State = 'Info', [string]$Hint = '', [string]$Key = '')
    return [pscustomobject]@{
        Key   = $Key
        Item  = $Item
        Value = $Value
        State = $State
        Hint  = $Hint
    }
}

function Get-GuiReadyLegacyTz {
    $tz = ''
    try { $tz = [string]((& tzutil.exe /g 2>$null) | Out-String).Trim() } catch { }
    return $tz
}

function Get-GuiReadyLegacyFirewallState {
    param([string]$Profile)
    $base = 'HKLM:\SYSTEM\CurrentControlSet\Services\SharedAccess\Parameters\FirewallPolicy'
    $v = Get-RegValue ($base + '\' + $Profile + 'Profile') 'EnableFirewall'
    if ($null -eq $v) { return '未知' }
    if ([int]$v -eq 1) { return '启用' }
    return '关闭'
}

function Get-GuiReadyLegacyAutoUpdate {
    $pol = 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate\AU'
    $noAuto = Get-RegValue $pol 'NoAutoUpdate'
    $au = Get-RegValue 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\WindowsUpdate\Auto Update' 'AUOptions'
    if ($null -ne $noAuto -and [int]$noAuto -eq 1) { return '已关闭（策略）' }
    if ($null -eq $au) { return '未配置（系统默认）' }
    switch ([int]$au) {
        1 { return '已关闭（从不检查）' }
        2 { return '仅通知，由管理员安装' }
        3 { return '自动下载，手动安装' }
        4 { return '自动下载并安装' }
        default { return ('AUOptions=' + [int]$au) }
    }
}

# ---------------------------------------------------------------- 视图 1：快速配置

function Get-GuiReadyLegacyQuick {
    $rows = New-Object System.Collections.ArrayList
    $os = $null
    $cs = $null
    try { $os = Get-WmiObject Win32_OperatingSystem -ErrorAction Stop } catch { }
    try { $cs = Get-WmiObject Win32_ComputerSystem -ErrorAction Stop } catch { }

    $name = $env:COMPUTERNAME
    $domain = ''
    $partOfDomain = $false
    if ($cs) {
        if ($cs.Name) { $name = [string]$cs.Name }
        $domain = [string]$cs.Domain
        $partOfDomain = [bool]$cs.PartOfDomain
    }
    [void]$rows.Add((New-GuiReadyLegacyRow '计算机名' $name 'Info' '改完需要重启'))

    if ($partOfDomain) {
        [void]$rows.Add((New-GuiReadyLegacyRow '成员关系' ('域：' + $domain) 'OK' ''))
    } else {
        [void]$rows.Add((New-GuiReadyLegacyRow '成员关系' ('工作组：' + $domain) 'Info' ''))
    }

    $tz = Get-GuiReadyLegacyTz
    if (-not $tz) { $tz = '读取失败' }
    [void]$rows.Add((New-GuiReadyLegacyRow '时区' $tz 'Info' ''))

    # ---- 远程桌面（注册表，所有版本都一样）
    $tsPath = 'HKLM:\SYSTEM\CurrentControlSet\Control\Terminal Server'
    $rdpPath = $tsPath + '\WinStations\RDP-Tcp'
    $deny = Get-RegValue $tsPath 'fDenyTSConnections'
    $rdpOn = ($null -ne $deny -and [int]$deny -eq 0)
    [void]$rows.Add((New-GuiReadyLegacyRow '远程桌面' $(if ($rdpOn) { '已允许连接' } else { '已禁止连接' }) $(if ($rdpOn) { 'OK' } else { 'Warn' }) ''))

    $nla = Get-RegValue $rdpPath 'UserAuthentication'
    $nlaText = '未读取'
    if ($null -ne $nla) {
        if ([int]$nla -eq 1) { $nlaText = '已强制（NLA）' } else { $nlaText = '未强制（允许旧客户端）' }
    }
    [void]$rows.Add((New-GuiReadyLegacyRow 'RDP 网络级身份验证' $nlaText 'Info' '老客户端连不上时一般是这里'))

    $port = Get-RegValue $rdpPath 'PortNumber'
    if ($null -eq $port) { $port = 3389 }
    [void]$rows.Add((New-GuiReadyLegacyRow 'RDP 端口' ([string][int]$port) 'Info' '改端口后要同步放行防火墙'))

    # ---- WinRM / 远程 PowerShell
    $winrmText = '未安装'
    $winrmState = 'Warn'
    try {
        $svc = Get-Service -Name WinRM -ErrorAction Stop
        $startType = ''
        try { $startType = [string]$svc.StartType } catch { }
        $winrmText = [string]$svc.Status
        if ($startType) { $winrmText = $winrmText + ' / ' + $startType }
        if ([string]$svc.Status -eq 'Running') { $winrmState = 'OK' }
    } catch { }
    [void]$rows.Add((New-GuiReadyLegacyRow 'WinRM 服务' $winrmText $winrmState '远程 PowerShell 依赖它'))

    # ---- 防火墙（读注册表，不受系统语言影响）
    $fw = '域 ' + (Get-GuiReadyLegacyFirewallState 'Domain') +
          ' / 专用 ' + (Get-GuiReadyLegacyFirewallState 'Standard') +
          ' / 公用 ' + (Get-GuiReadyLegacyFirewallState 'Public')
    $fwOn = ((Get-GuiReadyLegacyFirewallState 'Domain') -eq '启用') -or
            ((Get-GuiReadyLegacyFirewallState 'Standard') -eq '启用') -or
            ((Get-GuiReadyLegacyFirewallState 'Public') -eq '启用')
    [void]$rows.Add((New-GuiReadyLegacyRow '防火墙' $fw $(if ($fwOn) { 'Warn' } else { 'Info' }) '开着的档位需要放行端口'))

    # ---- 网络（取已启用网卡的第一组地址，只为一眼确认）
    $ipText = '未读取'
    $ipAddr = ''
    $gwText = ''
    $adapterName = ''
    $dnsText = ''
    try {
        $cfg = @(Get-WmiObject Win32_NetworkAdapterConfiguration -ErrorAction Stop | Where-Object { $_.IPEnabled } | Select-Object -First 1)
        if ($cfg.Count -gt 0) {
            $c = $cfg[0]
            if ($c.Description) { $adapterName = [string]$c.Description }
            if ($c.IPAddress) { $ipAddr = [string](@($c.IPAddress)[0]) }
            if ($c.DefaultIPGateway) { $gwText = [string](@($c.DefaultIPGateway)[0]) }
            if ($c.DNSServerSearchOrder) { $dnsText = (@($c.DNSServerSearchOrder) -join ',') }
            $ipText = $ipAddr
            if ($adapterName) { $ipText = $ipText + '（' + $adapterName + '）' }
        } else {
            $ipText = '没有已启用的网卡'
        }
    } catch { }
    [void]$rows.Add((New-GuiReadyLegacyRow 'IP 地址' $ipText 'Info' $(if ($gwText) { '网关 ' + $gwText } else { '' })))

    # ---- 自动更新与重启状态
    [void]$rows.Add((New-GuiReadyLegacyRow '自动更新' (Get-GuiReadyLegacyAutoUpdate) 'Info' ''))

    $pending = $false
    try { $pending = Test-PendingReboot } catch { }
    [void]$rows.Add((New-GuiReadyLegacyRow '待重启' $(if ($pending) { '有挂起的重启' } else { '无' }) $(if ($pending) { 'Warn' } else { 'OK' }) '装完补丁 / 改完计算机名后需要重启'))

    $data = [pscustomobject]@{
        Computer = $name
        Adapter  = $adapterName
        Ip       = $ipText
        IpAddress = $ipAddr
        Gateway  = $gwText
        Dns      = $dnsText
        Pending  = $pending
        Rdp      = $rdpOn
        WinRm    = $winrmState
        Count    = $rows.Count
    }
    return [pscustomobject]@{ Data = $data; Items = @($rows) }
}

# ---------------------------------------------------------------- 视图 2：运行库与补丁

function Get-GuiReadyLegacyDotNetText {
    param([int]$Release)
    if ($Release -le 0) { return '' }
    # 同一个版本在不同系统上的 Release 号不一样（Win7/2008 R2 的 4.8 是 528049）
    $map = @(
        @{ Rel = 533325; Ver = '.NET Framework 4.8.1' },
        @{ Rel = 533320; Ver = '.NET Framework 4.8.1' },
        @{ Rel = 528449; Ver = '.NET Framework 4.8' },
        @{ Rel = 528372; Ver = '.NET Framework 4.8' },
        @{ Rel = 528209; Ver = '.NET Framework 4.8' },
        @{ Rel = 528049; Ver = '.NET Framework 4.8' },
        @{ Rel = 528040; Ver = '.NET Framework 4.8' },
        @{ Rel = 461814; Ver = '.NET Framework 4.7.2' },
        @{ Rel = 461808; Ver = '.NET Framework 4.7.2' },
        @{ Rel = 460805; Ver = '.NET Framework 4.7' },
        @{ Rel = 460798; Ver = '.NET Framework 4.7' },
        @{ Rel = 394806; Ver = '.NET Framework 4.6.2' },
        @{ Rel = 394802; Ver = '.NET Framework 4.6.2' },
        @{ Rel = 394271; Ver = '.NET Framework 4.6.1' },
        @{ Rel = 394254; Ver = '.NET Framework 4.6.1' },
        @{ Rel = 393297; Ver = '.NET Framework 4.6' },
        @{ Rel = 393295; Ver = '.NET Framework 4.6' },
        @{ Rel = 379893; Ver = '.NET Framework 4.5.2' },
        @{ Rel = 378758; Ver = '.NET Framework 4.5.1' },
        @{ Rel = 378675; Ver = '.NET Framework 4.5.1' },
        @{ Rel = 378389; Ver = '.NET Framework 4.5' }
    )
    foreach ($m in $map) { if ($Release -ge $m.Rel) { return $m.Ver } }
    return ('低于 4.5（Release ' + $Release + '）')
}

function Get-GuiReadyLegacyVcRuntime {
    # 只读注册表：VC++ 运行时全部在这里登记，不需要任何模块。
    # x86 版本在 64 位系统上落在 WOW6432Node，32 位系统上则在普通 SOFTWARE 下，
    # 两个位置都试一遍，避免只在某一种系统上「看不见已装的运行库」。
    $rows = @()
    $defs = @(
        @{ Ver = '2015-2022'; Arc = 'x64'; Keys = @('SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\x64') },
        @{ Ver = '2015-2022'; Arc = 'x86'; Keys = @('SOFTWARE\WOW6432Node\Microsoft\VisualStudio\14.0\VC\Runtimes\x86', 'SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\x86') },
        @{ Ver = '2013'; Arc = 'x64'; Keys = @('SOFTWARE\Microsoft\VisualStudio\12.0\VC\Runtimes\x64') },
        @{ Ver = '2013'; Arc = 'x86'; Keys = @('SOFTWARE\WOW6432Node\Microsoft\VisualStudio\12.0\VC\Runtimes\x86', 'SOFTWARE\Microsoft\VisualStudio\12.0\VC\Runtimes\x86') },
        @{ Ver = '2012'; Arc = 'x64'; Keys = @('SOFTWARE\Microsoft\VisualStudio\11.0\VC\Runtimes\x64') },
        @{ Ver = '2012'; Arc = 'x86'; Keys = @('SOFTWARE\WOW6432Node\Microsoft\VisualStudio\11.0\VC\Runtimes\x86', 'SOFTWARE\Microsoft\VisualStudio\11.0\VC\Runtimes\x86') },
        @{ Ver = '2010'; Arc = 'x64'; Keys = @('SOFTWARE\Microsoft\VisualStudio\10.0\VC\Runtimes\x64') },
        @{ Ver = '2010'; Arc = 'x86'; Keys = @('SOFTWARE\WOW6432Node\Microsoft\VisualStudio\10.0\VC\Runtimes\x86', 'SOFTWARE\Microsoft\VisualStudio\10.0\VC\Runtimes\x86') },
        @{ Ver = '2008'; Arc = 'x64'; Keys = @('SOFTWARE\Microsoft\VisualStudio\9.0\VC\Runtimes\x64') },
        @{ Ver = '2008'; Arc = 'x86'; Keys = @('SOFTWARE\WOW6432Node\Microsoft\VisualStudio\9.0\VC\Runtimes\x86', 'SOFTWARE\Microsoft\VisualStudio\9.0\VC\Runtimes\x86') }
    )
    foreach ($d in $defs) {
        foreach ($k in $d.Keys) {
            $path = 'HKLM:\' + $k
            $installed = Get-RegValue $path 'Installed'
            if ($null -eq $installed -or [int]$installed -ne 1) { continue }
            $ver = Get-RegValue $path 'Version'
            $rows += [pscustomobject]@{
                Component = 'VC++ ' + $d.Ver
                Arch      = $d.Arc
                Version   = [string]$ver
            }
            break
        }
    }
    return $rows
}

function Get-GuiReadyLegacyPrereq {
    $rows = New-Object System.Collections.ArrayList
    $os = $null
    try { $os = Get-WmiObject Win32_OperatingSystem -ErrorAction Stop } catch { }

    # ---- 系统本身
    if ($os) {
        $sp = ''
        try { $sp = [string]$os.ServicePackMajorVersion } catch { }
        $csd = ''
        try { $csd = [string]$os.CSDVersion } catch { }
        $spText = '无'
        if ($csd) { $spText = $csd } elseif ($sp -and $sp -ne '0') { $spText = 'SP' + $sp }
        [void]$rows.Add((New-GuiReadyLegacyRow '操作系统' ([string]$os.Caption + ' · build ' + [string]$os.BuildNumber) 'Info' ('Service Pack：' + $spText)))
    }

    # ---- .NET Framework 4.x
    $rel = 0
    try {
        $relRaw = Get-RegValue 'HKLM:\SOFTWARE\Microsoft\NET Framework Setup\NDP\v4\Full' 'Release'
        if ($null -ne $relRaw) { $rel = [int]$relRaw }
    } catch { }
    $dnText = Get-GuiReadyLegacyDotNetText $rel
    if (-not $dnText) { $dnText = '未安装 4.x' }
    $dnState = 'Danger'
    if ($rel -ge 528040) { $dnState = 'OK' }
    elseif ($rel -ge 379893) { $dnState = 'Warn' }
    [void]$rows.Add((New-GuiReadyLegacyRow '.NET Framework' $dnText $dnState '4.8 以上才稳妥；老系统建议装 4.8'))

    # ---- .NET 3.5（老程序还经常要）
    $n35 = Get-RegValue 'HKLM:\SOFTWARE\Microsoft\NET Framework Setup\NDP\v3.5' 'Install'
    $n35On = ($null -ne $n35 -and [int]$n35 -eq 1)
    [void]$rows.Add((New-GuiReadyLegacyRow '.NET Framework 3.5' $(if ($n35On) { '已安装' } else { '未安装' }) $(if ($n35On) { 'OK' } else { 'Info' }) '只有老程序需要，按需装'))

    # ---- PowerShell / WMF
    $psVer = ''
    try { $psVer = $PSVersionTable.PSVersion.ToString() } catch { }
    $psState = 'Warn'
    try { if ($PSVersionTable.PSVersion.Major -ge 5) { $psState = 'OK' } } catch { }
    [void]$rows.Add((New-GuiReadyLegacyRow 'PowerShell' $psVer $psState 'WMF 5.1 = PowerShell 5.1'))

    $wmf = Get-RegValue 'HKLM:\SOFTWARE\Microsoft\PowerShell\3\PowerShellEngine' 'PowerShellVersion'
    if ($wmf) {
        [void]$rows.Add((New-GuiReadyLegacyRow 'WMF 引擎版本' ([string]$wmf) 'Info' ''))
    }

    # ---- VC++ 运行时
    $vc = @(Get-GuiReadyLegacyVcRuntime)
    if ($vc.Count -eq 0) {
        [void]$rows.Add((New-GuiReadyLegacyRow 'VC++ 运行时' '未检测到任何版本' 'Warn' '很多安装包和老软件依赖它'))
    } else {
        foreach ($g in @($vc | Group-Object Component)) {
            $vers = @($g.Group | ForEach-Object { $_.Arch + ' ' + $_.Version })
            [void]$rows.Add((New-GuiReadyLegacyRow $g.Name ($vers -join ' / ') 'OK' ''))
        }
        $hasNew = @($vc | Where-Object { $_.Component -like 'VC++ 2015-2022*' }).Count -gt 0
        if (-not $hasNew) {
            [void]$rows.Add((New-GuiReadyLegacyRow 'VC++ 2015-2022' '未安装' 'Warn' '建议补装 x64/x86 运行库'))
        }
    }

    # ---- 待重启
    $pending = $false
    try { $pending = Test-PendingReboot } catch { }
    [void]$rows.Add((New-GuiReadyLegacyRow '待重启' $(if ($pending) { '有挂起的重启' } else { '无' }) $(if ($pending) { 'Warn' } else { 'OK' }) '装运行库 / 补丁后需要重启'))

    $data = [pscustomobject]@{
        DotNetRelease = $rel
        DotNetText    = $dnText
        PowerShell    = $psVer
        Pending       = $pending
        Count         = $rows.Count
    }
    return [pscustomobject]@{ Data = $data; Items = @($rows) }
}

# ---------------------------------------------------------------- 视图 3：系统信息与资产

function Format-GuiReadyLegacySize {
    param($Bytes)
    $n = 0.0
    try { $n = [double]$Bytes } catch { return '' }
    if ($n -le 0) { return '' }
    if ($n -ge 1GB) { return ([math]::Round($n / 1GB, 1)).ToString() + ' GB' }
    if ($n -ge 1MB) { return ([math]::Round($n / 1MB, 0)).ToString() + ' MB' }
    return ([math]::Round($n / 1KB, 0)).ToString() + ' KB'
}

function Get-GuiReadyLegacyWmiDateTime {
    # Get-WmiObject 在不同系统上可能给 DateTime，也可能给 CIM 字符串（20260926201504.000000+480）
    param($Value)
    if ($null -eq $Value) { return $null }
    if ($Value -is [datetime]) { return $Value }
    $s = [string]$Value
    if (-not $s) { return $null }
    try { return [System.Management.ManagementDateTimeConverter]::ToDateTime($s) } catch { return $null }
}

function Get-GuiReadyLegacyAsset {
    $rows = New-Object System.Collections.ArrayList
    $os = $null; $cs = $null
    try { $os = Get-WmiObject Win32_OperatingSystem -ErrorAction Stop } catch { }
    try { $cs = Get-WmiObject Win32_ComputerSystem -ErrorAction Stop } catch { }

    if ($os) {
        [void]$rows.Add([pscustomobject]@{ Group = '操作系统'; Item = '名称'; Value = [string]$os.Caption })
        [void]$rows.Add([pscustomobject]@{ Group = '操作系统'; Item = '版本'; Value = [string]$os.Version })
        [void]$rows.Add([pscustomobject]@{ Group = '操作系统'; Item = 'Build'; Value = [string]$os.BuildNumber })
        try { [void]$rows.Add([pscustomobject]@{ Group = '操作系统'; Item = '架构'; Value = [string]$os.OSArchitecture }) } catch { }
        $inst = Get-GuiReadyLegacyWmiDateTime $os.InstallDate
        if ($inst) { [void]$rows.Add([pscustomobject]@{ Group = '操作系统'; Item = '安装时间'; Value = $inst.ToString('yyyy-MM-dd HH:mm') }) }
        $boot = Get-GuiReadyLegacyWmiDateTime $os.LastBootUpTime
        if ($boot) {
            [void]$rows.Add([pscustomobject]@{ Group = '操作系统'; Item = '上次启动'; Value = $boot.ToString('yyyy-MM-dd HH:mm') })
            [void]$rows.Add([pscustomobject]@{ Group = '操作系统'; Item = '运行时长'; Value = ((Get-Date) - $boot).ToString('d\天hh\:mm') })
        }
        [void]$rows.Add([pscustomobject]@{ Group = '操作系统'; Item = 'OS 序列号'; Value = [string]$os.SerialNumber })
        [void]$rows.Add([pscustomobject]@{ Group = '操作系统'; Item = '时区'; Value = (Get-GuiReadyLegacyTz) })
    }

    if ($cs) {
        [void]$rows.Add([pscustomobject]@{ Group = '主机'; Item = '计算机名'; Value = [string]$cs.Name })
        [void]$rows.Add([pscustomobject]@{ Group = '主机'; Item = '制造商'; Value = [string]$cs.Manufacturer })
        [void]$rows.Add([pscustomobject]@{ Group = '主机'; Item = '型号'; Value = [string]$cs.Model })
        [void]$rows.Add([pscustomobject]@{ Group = '主机'; Item = '域 / 工作组'; Value = [string]$cs.Domain })
        [void]$rows.Add([pscustomobject]@{ Group = '主机'; Item = '物理内存'; Value = ((Format-GuiReadyLegacySize $cs.TotalPhysicalMemory) + '（' + [string]$cs.NumberOfLogicalProcessors + ' 逻辑处理器）') })
    }

    try {
        $bios = Get-WmiObject Win32_BIOS -ErrorAction Stop
        [void]$rows.Add([pscustomobject]@{ Group = '主机'; Item = 'BIOS 序列号'; Value = [string]$bios.SerialNumber })
        [void]$rows.Add([pscustomobject]@{ Group = '主机'; Item = 'BIOS 版本'; Value = ([string]$bios.Manufacturer + ' ' + [string]$bios.SMBIOSBIOSVersion) })
    } catch { }

    try {
        foreach ($cpu in @(Get-WmiObject Win32_Processor -ErrorAction Stop)) {
            [void]$rows.Add([pscustomobject]@{
                Group = '处理器'
                Item  = [string]$cpu.Name
                Value = ([string]$cpu.NumberOfCores + ' 核 / ' + [string]$cpu.NumberOfLogicalProcessors + ' 线程 / ' + [string]$cpu.MaxClockSpeed + ' MHz')
            })
        }
    } catch { }

    try {
        $mem = @(Get-WmiObject Win32_PhysicalMemory -ErrorAction Stop)
        $total = 0
        foreach ($m in $mem) { try { $total += [double]$m.Capacity } catch { } }
        if ($mem.Count -gt 0) {
            [void]$rows.Add([pscustomobject]@{
                Group = '内存'
                Item  = ([string]$mem.Count + ' 条 · ' + (Format-GuiReadyLegacySize $total))
                Value = ([string]$mem[0].Speed + ' MHz / ' + [string]$mem[0].Manufacturer)
            })
        }
    } catch { }

    try {
        foreach ($d in @(Get-WmiObject Win32_DiskDrive -ErrorAction Stop)) {
            [void]$rows.Add([pscustomobject]@{
                Group = '物理磁盘'
                Item  = [string]$d.Model
                Value = ((Format-GuiReadyLegacySize $d.Size) + ' · ' + [string]$d.InterfaceType)
            })
        }
    } catch { }

    try {
        foreach ($v in @(Get-WmiObject Win32_LogicalDisk -Filter 'DriveType=3' -ErrorAction Stop)) {
            $val = (Format-GuiReadyLegacySize $v.Size) + '，可用 ' + (Format-GuiReadyLegacySize $v.FreeSpace) + '（' + [string]$v.FileSystem + '）'
            [void]$rows.Add([pscustomobject]@{ Group = '逻辑卷'; Item = [string]$v.DeviceID; Value = $val })
        }
    } catch { }

    try {
        foreach ($c in @(Get-WmiObject Win32_NetworkAdapterConfiguration -Filter 'IPEnabled=True' -ErrorAction Stop)) {
            $ip = ''
            if ($c.IPAddress) { $ip = (@($c.IPAddress) -join ', ') }
            $dns = ''
            if ($c.DNSServerSearchOrder) { $dns = (@($c.DNSServerSearchOrder) -join ', ') }
            $val = 'IP ' + $ip + $(if ($dns) { ' · DNS ' + $dns } else { '' }) + ' · MAC ' + [string]$c.MACAddress
            [void]$rows.Add([pscustomobject]@{ Group = '网卡'; Item = [string]$c.Description; Value = $val })
        }
    } catch { }

    $hotfixCount = 0
    $latest = ''
    try {
        $hf = @(Get-HotFix -ErrorAction Stop | Sort-Object InstalledOn -Descending)
        $hotfixCount = $hf.Count
        if ($hf.Count -gt 0 -and $hf[0].HotFixID) { $latest = [string]$hf[0].HotFixID }
    } catch { }
    [void]$rows.Add([pscustomobject]@{ Group = '补丁'; Item = '已安装补丁'; Value = ([string]$hotfixCount + ' 个' + $(if ($latest) { '，最近 ' + $latest } else { '' })) })

    $act = '未读取'
    try {
        $lic = @(Get-WmiObject SoftwareLicensingProduct -ErrorAction Stop | Where-Object { $_.PartialProductKey } | Select-Object -First 1)
        if ($lic.Count -gt 0) {
            switch ([int]$lic[0].LicenseStatus) {
                0 { $act = '未授权' }
                1 { $act = '已激活' }
                2 { $act = '宽限期' }
                3 { $act = '额外宽限期' }
                4 { $act = '非正版' }
                5 { $act = '未激活' }
                6 { $act = '不可用' }
                default { $act = ('状态 ' + [int]$lic[0].LicenseStatus) }
            }
            if ($lic[0].PartialProductKey) { $act = $act + '（' + [string]$lic[0].PartialProductKey + '）' }
        }
    } catch { $act = '读取失败（部分老系统不支持）' }
    [void]$rows.Add([pscustomobject]@{ Group = '授权'; Item = '激活状态'; Value = $act })

    $data = [pscustomobject]@{ Count = $rows.Count }
    return [pscustomobject]@{ Data = $data; Items = @($rows) }
}

# ---------------------------------------------------------------- 视图 4：系统调优

function Get-GuiReadyLegacyDepMode {
    try {
        foreach ($line in @(& bcdedit.exe /enum '{current}' 2>$null)) {
            if ([string]$line -match '^\s*nx\s+(\S+)') { return $Matches[1] }
        }
    } catch { }
    return ''
}

function Get-GuiReadyLegacyPowerScheme {
    $guid = ''
    try {
        $out = ((& powercfg.exe /getactivescheme 2>$null) | Out-String)
        if ($out -match '([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12})') {
            $guid = $Matches[1].ToLower()
        }
    } catch { }
    $name = ''
    switch ($guid) {
        '381b4222-f694-41f0-9685-ff5bb260df2e' { $name = '平衡' }
        '8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c' { $name = '高性能' }
        'a1841308-3541-4fab-bc81-f71556f20b4a' { $name = '节能' }
    }
    if ($guid -and -not $name) { $name = '自定义' }
    return [pscustomobject]@{ Guid = $guid; Name = $name }
}

function Get-GuiReadyLegacyTune {
    $rows = New-Object System.Collections.ArrayList

    # UAC
    $lua = Get-RegValue 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System' 'EnableLUA'
    $uacOn = ($null -eq $lua) -or ([int]$lua -eq 1)
    [void]$rows.Add((New-GuiReadyLegacyRow '用户账户控制（UAC）' $(if ($uacOn) { '已启用' } else { '已禁用' }) $(if ($uacOn) { 'OK' } else { 'Warn' }) '关闭后不再弹提权提示，需重启' 'uac'))

    # DEP
    $dep = Get-GuiReadyLegacyDepMode
    $depText = '未读取（需要管理员权限）'
    if ($dep) {
        switch ($dep.ToLower()) {
            'optin' { $depText = 'OptIn（仅保护系统程序，默认）' }
            'optout' { $depText = 'OptOut（保护所有程序）' }
            'alwayson' { $depText = 'AlwaysOn（强制开启）' }
            'alwaysoff' { $depText = 'AlwaysOff（已关闭）' }
            default { $depText = $dep }
        }
    }
    [void]$rows.Add((New-GuiReadyLegacyRow '数据执行保护（DEP）' $depText 'Info' '改完需重启' 'dep'))

    # 休眠
    $hib = Get-RegValue 'HKLM:\SYSTEM\CurrentControlSet\Control\Power' 'HibernateEnabled'
    $hibOn = ($null -ne $hib -and [int]$hib -eq 1)
    [void]$rows.Add((New-GuiReadyLegacyRow '休眠 / 快速启动' $(if ($hibOn) { '已启用' } else { '已关闭' }) 'Info' '关闭后 C 盘会多出 hiberfil.sys 的空间' 'hibernate'))

    # 页面文件
    $auto = $null
    try { $auto = (Get-WmiObject Win32_ComputerSystem -ErrorAction Stop).AutomaticManagedPagefile } catch { }
    $pfText = '未读取'
    if ($null -ne $auto -and [bool]$auto) {
        $pfText = '由系统自动管理'
    } else {
        $pfs = @()
        try { $pfs = @(Get-WmiObject Win32_PageFileSetting -ErrorAction Stop) } catch { }
        if ($pfs.Count -eq 0) {
            $pfText = '已禁用（没有页面文件）'
        } else {
            $parts = @()
            foreach ($pf in $pfs) {
                $parts += ([string]$pf.Name + ' 初始 ' + [string]$pf.InitialSize + ' / 最大 ' + [string]$pf.MaximumSize + ' MB')
            }
            $pfText = ($parts -join '；')
        }
    }
    [void]$rows.Add((New-GuiReadyLegacyRow '页面文件' $pfText 'Info' '老机器内存小就别关' 'pagefile'))

    # 电源计划
    $ps = Get-GuiReadyLegacyPowerScheme
    $psText = '未读取'
    if ($ps.Name) { $psText = $ps.Name }
    elseif ($ps.Guid) { $psText = $ps.Guid }
    [void]$rows.Add((New-GuiReadyLegacyRow '电源计划' $psText 'Info' '服务器一般用「高性能」' 'power'))

    # 时间同步
    $w32Status = ''
    $w32Start = ''
    try {
        $w32 = Get-Service -Name W32Time -ErrorAction Stop
        $w32Status = [string]$w32.Status
        try { $w32Start = [string]$w32.StartType } catch { }
    } catch { $w32Status = '未安装' }
    $w32Type = [string](Get-RegValue 'HKLM:\SYSTEM\CurrentControlSet\Services\W32Time\Parameters' 'Type')
    $tsHint = '服务 ' + $w32Status + $(if ($w32Start) { ' / ' + $w32Start } else { '' }) + $(if ($w32Type) { '，类型 ' + $w32Type } else { '' })
    [void]$rows.Add((New-GuiReadyLegacyRow '时间同步（W32Time）' $(if ($w32Status -eq 'Running') { '运行中' } else { $w32Status }) $(if ($w32Status -eq 'Running') { 'OK' } else { 'Warn' }) $tsHint 'timesync'))

    # IPv6
    $dc = Get-RegValue 'HKLM:\SYSTEM\CurrentControlSet\Services\Tcpip6\Parameters' 'DisabledComponents'
    $ipv6Text = '已启用（默认）'
    if ($null -ne $dc) {
        $n = 0
        try { $n = [uint32]$dc } catch { $n = 0 }
        if ($n -eq 0) { $ipv6Text = '已启用' }
        elseif (($n -band 0xFF) -eq 0xFF) { $ipv6Text = '已禁用（全部禁用）' }
        else { $ipv6Text = '部分禁用（DisabledComponents=' + $n + '）' }
    }
    [void]$rows.Add((New-GuiReadyLegacyRow 'IPv6' $ipv6Text 'Info' '禁用后需重启网卡或重启系统' 'ipv6'))

    $data = [pscustomobject]@{ Count = $rows.Count; PowerScheme = $ps.Name }
    return [pscustomobject]@{ Data = $data; Items = @($rows) }
}

# ---------------------------------------------------------------- 写操作

function Set-GuiReadyLegacyHostname {
    param([Parameter(Mandatory = $true)][string]$Name, [switch]$DryRun)
    if (-not (Assert-Administrator)) { throw '需要管理员权限' }
    $Name = $Name.Trim()
    if ($Name -notmatch '^[A-Za-z0-9][A-Za-z0-9-]{0,14}$') {
        throw '计算机名只能是 1–15 个字母 / 数字 / 连字符，且不能以连字符开头'
    }
    if ($DryRun) {
        Write-Log ('[预览] 计算机名：{0} → {1}' -f $env:COMPUTERNAME, $Name) 'DRY'
        return
    }
    $cs = Get-WmiObject Win32_ComputerSystem -ErrorAction Stop
    if ([string]$cs.Name -eq $Name) { Write-Log ('计算机名已经是 ' + $Name + '，无需修改') 'INFO'; return }
    $old = [string]$cs.Name
    $r = $cs.Rename($Name)
    if ([int]$r.ReturnValue -ne 0) { throw ('改计算机名失败，WMI 返回 ' + [int]$r.ReturnValue) }
    Write-Log ('计算机名：{0} → {1}，重启后生效' -f $old, $Name) 'OK'
}

function Set-GuiReadyLegacyTimeZone {
    param([Parameter(Mandatory = $true)][string]$Zone, [switch]$DryRun)
    if (-not (Assert-Administrator)) { throw '需要管理员权限' }
    $Zone = $Zone.Trim()
    if (-not $Zone) { throw '时区 Id 不能为空，例如 China Standard Time' }
    if ($DryRun) { Write-Log ('[预览] 时区将设为：' + $Zone) 'DRY'; return }
    $before = Get-GuiReadyLegacyTz
    $out = ((& tzutil.exe /s $Zone 2>&1) | Out-String).Trim()
    $after = Get-GuiReadyLegacyTz
    if ($after -ne $Zone) {
        throw ('设置时区失败' + $(if ($out) { '：' + $out } else { '，请确认时区 Id 正确（tzutil /l 可列出）' }))
    }
    Write-Log ('时区：{0} → {1}' -f $before, $after) 'OK'
}

function Set-GuiReadyLegacyRdp {
    param([bool]$Enabled = $true, [bool]$Nla = $true, [int]$Port = 0, [switch]$DryRun)
    if (-not (Assert-Administrator)) { throw '需要管理员权限' }
    $ts = 'HKLM:\SYSTEM\CurrentControlSet\Control\Terminal Server'
    $rdp = $ts + '\WinStations\RDP-Tcp'
    $deny = Get-RegValue $ts 'fDenyTSConnections'
    $nlaNow = Get-RegValue $rdp 'UserAuthentication'
    $portNow = Get-RegValue $rdp 'PortNumber'
    if ($null -eq $portNow) { $portNow = 3389 }
    Write-Log ('当前：允许连接={0}  NLA={1}  端口={2}' -f `
        $(if ($null -ne $deny -and [int]$deny -eq 0) { '是' } else { '否' }), $nlaNow, [int]$portNow) 'INFO'

    if ($DryRun) {
        Write-Log ('[预览] 将设置：允许连接={0}  NLA={1}  端口={2}' -f `
            $(if ($Enabled) { '是' } else { '否' }), $(if ($Nla) { '是' } else { '否' }), $(if ($Port -gt 0) { $Port } else { '不变' })) 'DRY'
        return
    }

    Set-ItemProperty -LiteralPath $ts -Name fDenyTSConnections -Value $(if ($Enabled) { 0 } else { 1 }) -Type DWord -ErrorAction Stop
    Set-ItemProperty -LiteralPath $rdp -Name UserAuthentication -Value $(if ($Nla) { 1 } else { 0 }) -Type DWord -ErrorAction Stop
    $usePort = [int]$portNow
    if ($Port -gt 0 -and $Port -ne [int]$portNow) {
        Set-ItemProperty -LiteralPath $rdp -Name PortNumber -Value $Port -Type DWord -ErrorAction Stop
        $usePort = $Port
    }

    # 防火墙用「自建规则」而不是规则组名：组名会随系统语言变化，英文组名在中文系统上匹配不到
    if ($Enabled) {
        $ruleName = 'SCM-RemoteDesktop-' + $usePort
        $r = Invoke-Capture 'netsh.exe' @('advfirewall', 'firewall', 'delete', 'rule', ('name=' + $ruleName))
        $r = Invoke-Capture 'netsh.exe' @('advfirewall', 'firewall', 'add', 'rule',
                                          ('name=' + $ruleName), 'dir=in', 'action=allow',
                                          'protocol=TCP', ('localport=' + $usePort))
        if ($r.ExitCode -ne 0) {
            Write-Log ('放行 TCP {0} 失败：{1}' -f $usePort, $r.Output.Trim()) 'WARN'
        } else {
            Write-Log ('已放行防火墙 TCP {0}（规则 {1}）' -f $usePort, $ruleName) 'OK'
        }
    }

    Write-Log '远程桌面设置已写入（立即生效，不需要重启）' 'OK'
    if (-not $Enabled) { Write-Log '注意：关掉远程桌面后，远程会话无法再建立' 'WARN' }
}

function Enable-GuiReadyLegacyWinRm {
    param([bool]$Enable = $true, [switch]$DryRun)
    if (-not (Assert-Administrator)) { throw '需要管理员权限' }
    if ($DryRun) {
        Write-Log ('[预览] WinRM 将' + $(if ($Enable) { '启用（服务自启 + quickconfig）' } else { '停止并禁用' })) 'DRY'
        return
    }
    if ($Enable) {
        $r = Invoke-Capture 'sc.exe' @('config', 'WinRM', 'start=', 'auto')
        if ($r.ExitCode -ne 0) { throw ('设置 WinRM 自启失败：' + $r.Output.Trim()) }
        $r = Invoke-Capture 'sc.exe' @('start', 'WinRM')
        if ($r.ExitCode -ne 0 -and $r.Output -notmatch '1056') {
            Write-Log ('启动 WinRM 返回 ' + $r.ExitCode + '：' + $r.Output.Trim()) 'WARN'
        }
        # quickconfig 负责建监听器与防火墙规则，比手写 netsh 更不容易漏（已有配置时会报已配置，可忽略）
        $q = Invoke-Capture 'winrm.exe' @('quickconfig', '-q')
        if ($q.ExitCode -ne 0) {
            Write-Log ('winrm quickconfig 返回 {0}（通常表示已经配置过）：{1}' -f $q.ExitCode, $q.Output.Trim()) 'WARN'
        }
        $svc = $null
        try { $svc = Get-Service -Name WinRM -ErrorAction Stop } catch { }
        if ($svc) { Write-Log ('WinRM 现在：' + [string]$svc.Status) 'OK' } else { Write-Log 'WinRM 服务状态读取失败' 'WARN' }
    } else {
        Invoke-Capture 'sc.exe' @('stop', 'WinRM') | Out-Null
        $r = Invoke-Capture 'sc.exe' @('config', 'WinRM', 'start=', 'disabled')
        if ($r.ExitCode -ne 0) { throw ('禁用 WinRM 失败：' + $r.Output.Trim()) }
        Write-Log 'WinRM 已停止并设为禁用' 'OK'
    }
}

# New-GuiReadyLegacyFirewallPort 只在 GuiReady.Firewall.ps1 里定义（支持 Action/Profile/RemoteAddress）。
# 这里不再重复定义：以前两处同名，谁后加载谁生效，桌面运行器会拿到精简版而缺少参数。

function Install-GuiReadyLegacyPrereq {
    param([Parameter(Mandatory = $true)][ValidateSet('dotnet48', 'wmf51', 'vcpp')][string]$Component,
          [switch]$DryRun)
    if (-not (Assert-Administrator)) { throw '需要管理员权限' }

    $dir = Join-Path $env:TEMP 'scm-legacy'
    if (-not (Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Path $dir -Force | Out-Null }

    $plan = @{
        dotnet48 = @{ Name = '.NET Framework 4.8'; Url = 'https://go.microsoft.com/fwlink/?LinkId=2088631' }
        wmf51    = @{ Name = 'Windows Management Framework 5.1'; Url = 'https://go.microsoft.com/fwlink/?linkid=839516' }
        vcpp     = @{ Name = 'VC++ 2015-2019 运行库'; Url = 'https://aka.ms/vs/16/release/vc_redist.x64.exe' }
    }
    $p = $plan[$Component]
    if ($DryRun) {
        Write-Log ('[预览] 将下载并静默安装：{0}（{1}）' -f $p.Name, $p.Url) 'DRY'
        return
    }

    $build = 0
    try { $build = [int](Get-WmiObject Win32_OperatingSystem -ErrorAction Stop).BuildNumber } catch { }

    if ($Component -eq 'wmf51' -and $build -gt 7601) {
        Write-Log ('当前系统 build ' + $build + ' 不是 2008 R2：WMF 5.1 请用对应版本的系统补丁包手动安装') 'WARN'
        Write-Log '官方入口：https://learn.microsoft.com/powershell/scripting/windows-powershell/wmf/setup/install-configure' 'INFO'
        return
    }

    # 下载：用 WebClient，老系统上不需要 Invoke-WebRequest 的额外依赖
    try { [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12 } catch { }
    $ext = '.exe'
    if ($Component -eq 'wmf51') { $ext = '.bin' }
    $file = Join-Path $dir ($Component + $ext)
    if (Test-Path -LiteralPath $file) { Remove-Item -LiteralPath $file -Force -ErrorAction SilentlyContinue }

    Write-Log ('下载：' + $p.Url) 'STEP'
    $client = New-Object System.Net.WebClient
    $client.Headers.Add('User-Agent', 'SCM-Legacy/2.6')
    try {
        $client.DownloadFile($p.Url, $file)
    } catch {
        throw ('下载失败：' + $_.Exception.Message + '。可以在服务器上手动下载：' + $p.Url)
    }
    $client.Dispose()
    if (-not (Test-Path -LiteralPath $file)) { throw '下载没有产生文件，请检查网络或代理' }
    $size = (Get-Item -LiteralPath $file).Length
    if ($size -lt 102400) { throw ('下载到的文件只有 ' + $size + ' 字节，可能是错误页：' + $p.Url) }
    Write-Log ('已下载 ' + (Format-GuiReadyLegacySize $size) + '：' + $file) 'OK'

    $reboot = $false
    if ($Component -eq 'wmf51') {
        # WMF 5.1 for 2008 R2 是 zip（内含 msu），解压后再装
        $bytes = [System.IO.File]::ReadAllBytes($file)
        $isZip = ($bytes.Length -gt 2 -and $bytes[0] -eq 0x50 -and $bytes[1] -eq 0x4B)
        if ($isZip) {
            $zip = $file + '.zip'
            Copy-Item -LiteralPath $file -Destination $zip -Force
            $unzip = Join-Path $dir 'wmf51'
            if (Test-Path -LiteralPath $unzip) { Remove-Item -LiteralPath $unzip -Recurse -Force }
            New-Item -ItemType Directory -Path $unzip -Force | Out-Null
            $shell = New-Object -ComObject Shell.Application
            $shell.NameSpace($unzip).CopyHere($shell.NameSpace($zip).Items(), 16)
            for ($i = 0; $i -lt 30; $i++) {
                if (@(Get-ChildItem -LiteralPath $unzip -Recurse -Filter '*.msu' -ErrorAction SilentlyContinue).Count -gt 0) { break }
                Start-Sleep -Seconds 1
            }
            $msu = @(Get-ChildItem -LiteralPath $unzip -Recurse -Filter '*.msu' -ErrorAction SilentlyContinue) | Select-Object -First 1
            if (-not $msu) { throw 'WMF 压缩包里没有找到 .msu，请手动安装' }
            Write-Log ('安装 ' + $msu.Name + '（静默，可能几分钟）…') 'STEP'
            $r = Start-Process -FilePath 'wusa.exe' -ArgumentList @($msu.FullName, '/quiet', '/norestart') -Wait -PassThru
            $code = $r.ExitCode
        } else {
            Write-Log '安装 WMF 5.1（静默）…' 'STEP'
            $r = Start-Process -FilePath 'wusa.exe' -ArgumentList @($file, '/quiet', '/norestart') -Wait -PassThru
            $code = $r.ExitCode
        }
        if ($code -eq 3010 -or $code -eq 2359302) { $reboot = $true }
        elseif ($code -ne 0) { throw ('WMF 安装返回 ' + $code + '，请手动运行下载到的安装包') }
    }
    elseif ($Component -eq 'dotnet48') {
        Write-Log '安装 .NET Framework 4.8（静默，几分钟）…' 'STEP'
        $r = Start-Process -FilePath $file -ArgumentList @('/quiet', '/norestart') -Wait -PassThru
        if ($r.ExitCode -eq 3010) { $reboot = $true }
        elseif ($r.ExitCode -ne 0 -and $r.ExitCode -ne 1641) {
            throw ('安装返回 ' + $r.ExitCode + '，可以手动运行：' + $file)
        }
    }
    else {
        Write-Log '安装 VC++ 运行库（静默）…' 'STEP'
        $r = Start-Process -FilePath $file -ArgumentList @('/install', '/quiet', '/norestart') -Wait -PassThru
        # 1638 = 已安装了更高版本，属于正常
        if ($r.ExitCode -eq 3010) { $reboot = $true }
        elseif ($r.ExitCode -ne 0 -and $r.ExitCode -ne 1638) {
            throw ('安装返回 ' + $r.ExitCode + '，可以手动运行：' + $file)
        }
    }

    if ($reboot) {
        Write-Log ($p.Name + ' 已安装，需要重启才能完成') 'OK'
    } else {
        Write-Log ($p.Name + ' 安装完成') 'OK'
    }
}

function Set-GuiReadyLegacyTune {
    param([Parameter(Mandatory = $true)][string]$Key,
          [Parameter(Mandatory = $true)][string]$Value,
          [switch]$DryRun)
    if (-not (Assert-Administrator)) { throw '需要管理员权限' }
    $Value = $Value.Trim().ToLower()
    $preview = '[预览] '
    $prefix = $(if ($DryRun) { $preview } else { '' })

    switch ($Key) {
        'uac' {
            $on = ($Value -eq 'on')
            if ($DryRun) { Write-Log ($preview + 'UAC 将设为：' + $(if ($on) { '启用' } else { '禁用' })) 'DRY'; return }
            Set-ItemProperty -LiteralPath 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System' `
                -Name EnableLUA -Value $(if ($on) { 1 } else { 0 }) -Type DWord -ErrorAction Stop
            Write-Log ($prefix + 'UAC 已设为 ' + $(if ($on) { '启用' } else { '禁用' }) + '，重启后生效') 'OK'
        }
        'dep' {
            $mode = 'OptIn'
            if ($Value -eq 'off') { $mode = 'AlwaysOff' }
            elseif ($Value -eq 'on') { $mode = 'AlwaysOn' }
            if ($DryRun) { Write-Log ($preview + 'DEP 将设为：' + $mode) 'DRY'; return }
            $r = Invoke-Capture 'bcdedit.exe' @('/set', '{current}', 'nx', $mode)
            if ($r.ExitCode -ne 0) { throw ('设置 DEP 失败：' + $r.Output.Trim()) }
            Write-Log ('DEP 已设为 ' + $mode + '，重启后生效') 'OK'
        }
        'hibernate' {
            if ($DryRun) { Write-Log ($preview + '休眠将' + $(if ($Value -eq 'on') { '启用' } else { '关闭' })) 'DRY'; return }
            $arg = $(if ($Value -eq 'on') { 'on' } else { 'off' })
            $r = Invoke-Capture 'powercfg.exe' @('/hibernate', $arg)
            if ($r.ExitCode -ne 0) { throw ('设置休眠失败：' + $r.Output.Trim()) }
            Write-Log ('休眠已' + $(if ($Value -eq 'on') { '启用' } else { '关闭' })) 'OK'
        }
        'pagefile' {
            if ($DryRun) { Write-Log ($preview + '页面文件将' + $(if ($Value -eq 'auto') { '交回系统自动管理' } else { '禁用' })) 'DRY'; return }
            $cs = Get-WmiObject Win32_ComputerSystem -ErrorAction Stop
            if ($Value -eq 'auto') {
                $cs.AutomaticManagedPagefile = $true
                $cs.Put() | Out-Null
                Write-Log '页面文件已交回系统自动管理（重启后生效）' 'OK'
            } else {
                $cs.AutomaticManagedPagefile = $false
                $cs.Put() | Out-Null
                foreach ($pf in @(Get-WmiObject Win32_PageFileSetting -ErrorAction SilentlyContinue)) {
                    $pf.Delete() | Out-Null
                }
                Write-Log '页面文件已禁用（重启后生效；内存小的机器不建议关）' 'OK'
            }
        }
        'power' {
            $map = @{
                high     = '8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c'
                balanced = '381b4222-f694-41f0-9685-ff5bb260df2e'
                saver    = 'a1841308-3541-4fab-bc81-f71556f20b4a'
            }
            if (-not $map.ContainsKey($Value)) { throw '电源计划只能是 high / balanced / saver' }
            if ($DryRun) { Write-Log ($preview + '电源计划将设为：' + $Value) 'DRY'; return }
            $r = Invoke-Capture 'powercfg.exe' @('/setactive', $map[$Value])
            if ($r.ExitCode -ne 0) { throw ('切换电源计划失败：' + $r.Output.Trim()) }
            Write-Log ('电源计划已切换为 ' + $Value) 'OK'
        }
        'timesync' {
            $on = ($Value -eq 'on')
            if ($DryRun) { Write-Log ($preview + 'W32Time 将' + $(if ($on) { '启用并立即同步' } else { '停止并设为手动' })) 'DRY'; return }
            if ($on) {
                $r = Invoke-Capture 'sc.exe' @('config', 'W32Time', 'start=', 'auto')
                if ($r.ExitCode -ne 0) { throw ('设置 W32Time 自启失败：' + $r.Output.Trim()) }
                Invoke-Capture 'net.exe' @('start', 'w32time') | Out-Null
                $r = Invoke-Capture 'w32tm.exe' @('/resync')
                if ($r.ExitCode -ne 0) {
                    Write-Log ('立即同步没有成功（' + $r.Output.Trim() + '），服务已设为自启') 'WARN'
                } else {
                    Write-Log 'W32Time 已启用并完成一次同步' 'OK'
                }
            } else {
                Invoke-Capture 'net.exe' @('stop', 'w32time') | Out-Null
                $r = Invoke-Capture 'sc.exe' @('config', 'W32Time', 'start=', 'demand')
                if ($r.ExitCode -ne 0) { throw ('停止 W32Time 失败：' + $r.Output.Trim()) }
                Write-Log 'W32Time 已停止并设为手动' 'OK'
            }
        }
        'ipv6' {
            $on = ($Value -eq 'on')
            if ($DryRun) { Write-Log ($preview + 'IPv6 将' + $(if ($on) { '启用' } else { '全部禁用' })) 'DRY'; return }
            $path = 'HKLM:\SYSTEM\CurrentControlSet\Services\Tcpip6\Parameters'
            if (-not (Test-Path -LiteralPath $path)) { New-Item -Path $path -Force | Out-Null }
            Set-ItemProperty -LiteralPath $path -Name DisabledComponents -Value $(if ($on) { 0 } else { 255 }) -Type DWord -ErrorAction Stop
            Write-Log ('IPv6 已' + $(if ($on) { '启用' } else { '禁用' }) + '，重启后生效') 'OK'
        }
        default {
            throw ('不支持的调优项：' + $Key)
        }
    }
}
