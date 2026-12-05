# SCM 网页面板 · WAC 核心模块页面（由 Start-ScmWeb.ps1 点源加载）
# 每个 $xxxBlock 都是 Pode.Web 页面脚本；数据全部走 lib\GuiReady.Web.ps1 的包装函数。

# ---------------------------------------------------------------- 性能
$performanceBlock = New-ScmWebBlock @'
Set-PodeWebBreadcrumb -Items @(
    (New-PodeWebBreadcrumbItem -Name 'connections' -DisplayName '所有连接' -Url '/'),
    (New-PodeWebBreadcrumbItem -Name 'host' -DisplayName $env:COMPUTERNAME -Url '/pages/Overview'),
    (New-PodeWebBreadcrumbItem -Name 'perf' -DisplayName '性能' -Url '/pages/Performance')
)
try { $p = Get-ScmWebPerformance } catch {
    New-PodeWebCard -Name 'perf' -DisplayName '性能' -Content @(New-PodeWebText -Value ('读取失败：' + $_.Exception.Message))
    return
}
$sum = '<div class="wac-essentials">' +
    '<div class="wac-essential-row"><span class="k">CPU 使用率</span><span class="v">' + [string]$p.CpuPercent + ' %</span></div>' +
    '<div class="wac-essential-row"><span class="k">内存</span><span class="v">' + [string]$p.MemPercent + ' %（' + [string]$p.MemUsedGB + ' / ' + [string]$p.MemTotalGB + ' GB）</span></div>' +
    '<div class="wac-essential-row"><span class="k">采样时间</span><span class="v">' + (ConvertTo-ScmWebHtml $p.Stamp) + '</span></div>' +
    '<div class="wac-essential-row"><span class="k">刷新</span><span class="v"><a href="/pages/Performance">重新采样</a></span></div>' +
    '</div>'
New-PodeWebCard -Name 'perfSum' -DisplayName '资源概览' -Content @(New-PodeWebRaw -Value $sum)
New-PodeWebCard -Name 'perfDisks' -DisplayName '磁盘' -Content @(
    (New-PodeWebRaw -Value (New-ScmWebTableHtml -Rows $p.Disks -Headers @('盘符', '卷标', '总量 GB', '可用 GB', '使用率 %') -Fields @('Name', 'Label', 'TotalGB', 'FreeGB', 'UsedPercent')))
)
New-PodeWebCard -Name 'perfProc' -DisplayName '资源占用前 10 的进程' -Content @(
    (New-PodeWebRaw -Value (New-ScmWebTableHtml -Rows $p.Processes -Headers @('进程', 'PID', '内存 MB', 'CPU 秒') -Fields @('Name', 'Id', 'MemMB', 'CpuSec')))
)
New-PodeWebCard -Name 'perfEvents' -DisplayName '最近事件' -Content @(
    (New-PodeWebRaw -Value (New-ScmWebTableHtml -Rows $p.Events -Headers @('时间', '级别', '来源', '内容') -Fields @('Time', 'Level', 'Provider', 'Message')))
)
'@

# ---------------------------------------------------------------- 网络
$networkBlock = New-ScmWebBlock @'
Set-PodeWebBreadcrumb -Items @(
    (New-PodeWebBreadcrumbItem -Name 'connections' -DisplayName '所有连接' -Url '/'),
    (New-PodeWebBreadcrumbItem -Name 'host' -DisplayName $env:COMPUTERNAME -Url '/pages/Overview'),
    (New-PodeWebBreadcrumbItem -Name 'network' -DisplayName '网络' -Url '/pages/Network')
)
try { $n = Get-ScmWebNetwork } catch {
    New-PodeWebCard -Name 'net' -DisplayName '网络' -Content @(New-PodeWebText -Value ('读取失败：' + $_.Exception.Message))
    return
}
New-PodeWebCard -Name 'netAdapters' -DisplayName '网卡' -Content @(
    (New-PodeWebRaw -Value (New-ScmWebTableHtml -Rows $n.Adapters -Headers @('网卡', '状态', 'IP', '网关', 'DNS', 'DHCP', '速率') -Fields @('Name', 'Status', 'Ip', 'Gateway', 'Dns', 'Dhcp', 'LinkSpeed')))
)
$opts = @()
foreach ($a in @($n.Adapters)) { $opts += [string]$a.Name }
if ($opts.Count -gt 0) {
    New-PodeWebCard -Name 'netSet' -DisplayName '配置 IP' -Content @(
        (New-PodeWebForm -Name 'netSet' -Message '改 IP 前会备份当前配置；远程操作请确认还有其它入口。' -Content @(
            (New-PodeWebSelect -Name 'Adapter' -DisplayName '网卡' -Options $opts),
            (New-PodeWebSelect -Name 'Mode' -DisplayName '方式' -Options @('DHCP', '静态')),
            (New-PodeWebTextbox -Name 'Ip' -DisplayName 'IP 地址' -Placeholder '静态时必填'),
            (New-PodeWebTextbox -Name 'Prefix' -DisplayName '前缀长度' -Value '24'),
            (New-PodeWebTextbox -Name 'Gateway' -DisplayName '默认网关'),
            (New-PodeWebTextbox -Name 'Dns' -DisplayName 'DNS（逗号分隔）')
        ) -ScriptBlock {
            try {
                $dhcp = ([string]$WebEvent.Data.Mode -eq 'DHCP')
                $prefix = 24
                [void][int]::TryParse([string]$WebEvent.Data.Prefix, [ref]$prefix)
                $r = Set-ScmWebNetwork -Adapter ([string]$WebEvent.Data.Adapter) -Dhcp $dhcp -Ip ([string]$WebEvent.Data.Ip) `
                    -PrefixLength $prefix -Gateway ([string]$WebEvent.Data.Gateway) -Dns ([string]$WebEvent.Data.Dns)
                return @(New-PodeWebText -Value ([string]$r))
            } catch {
                return @(New-PodeWebText -Value ('失败：' + $_.Exception.Message))
            }
        })
    )
}
$routes = @($n.Routes)
if ($routes.Count -gt 0) {
    $fields = @($routes[0].PSObject.Properties.Name)
    New-PodeWebCard -Name 'netRoutes' -DisplayName '路由表' -Content @(
        (New-PodeWebRaw -Value (New-ScmWebTableHtml -Rows $routes -Headers $fields -Fields $fields))
    )
}
'@

# ---------------------------------------------------------------- 防火墙
$firewallBlock = New-ScmWebBlock @'
Set-PodeWebBreadcrumb -Items @(
    (New-PodeWebBreadcrumbItem -Name 'connections' -DisplayName '所有连接' -Url '/'),
    (New-PodeWebBreadcrumbItem -Name 'host' -DisplayName $env:COMPUTERNAME -Url '/pages/Overview'),
    (New-PodeWebBreadcrumbItem -Name 'firewall' -DisplayName '防火墙' -Url '/pages/Firewall')
)
$fw = Get-ScmWebFirewall
if ($fw.Error) {
    New-PodeWebCard -Name 'fwErr' -DisplayName '防火墙' -Content @(New-PodeWebText -Value ('读取受限：' + $fw.Error + '（以管理员身份运行面板或提升权限后再试）'))
}
New-PodeWebCard -Name 'fwProfiles' -DisplayName '配置文件' -Content @(
    (New-PodeWebRaw -Value (New-ScmWebTableHtml -Rows $fw.Profiles -Headers @('配置', '启用', '入站', '出站') -Fields @('Name', 'Enabled', 'Inbound', 'Outbound')))
)
New-PodeWebCard -Name 'fwToggle' -DisplayName '启用 / 禁用规则' -Content @(
    (New-PodeWebForm -Name 'fwToggle' -Content @(
        (New-PodeWebTextbox -Name 'RuleName' -DisplayName '规则名（Name 或显示名）'),
        (New-PodeWebSelect -Name 'Enabled' -DisplayName '状态' -Options @('启用', '禁用'))
    ) -ScriptBlock {
        try {
            $on = ([string]$WebEvent.Data.Enabled -eq '启用')
            return @(New-PodeWebText -Value ([string](Set-ScmWebFirewallRule -Name ([string]$WebEvent.Data.RuleName) -Enabled $on)))
        } catch { return @(New-PodeWebText -Value ('失败：' + $_.Exception.Message)) }
    })
)
New-PodeWebCard -Name 'fwNew' -DisplayName '新建端口规则' -Content @(
    (New-PodeWebForm -Name 'fwNew' -Content @(
        (New-PodeWebTextbox -Name 'NewName' -DisplayName '规则名称'),
        (New-PodeWebTextbox -Name 'Port' -DisplayName '端口（可逗号分隔）'),
        (New-PodeWebSelect -Name 'Protocol' -DisplayName '协议' -Options @('TCP', 'UDP')),
        (New-PodeWebSelect -Name 'FwAction' -DisplayName '动作' -Options @('allow', 'block')),
        (New-PodeWebSelect -Name 'FwProfile' -DisplayName '配置文件' -Options @('any', 'Domain', 'Private', 'Public'))
    ) -ScriptBlock {
        try {
            return @(New-PodeWebText -Value ([string](New-ScmWebFirewallPort -Name ([string]$WebEvent.Data.NewName) -Port ([string]$WebEvent.Data.Port) `
                -Protocol ([string]$WebEvent.Data.Protocol) -Action ([string]$WebEvent.Data.FwAction) -Profile ([string]$WebEvent.Data.FwProfile))))
        } catch { return @(New-PodeWebText -Value ('失败：' + $_.Exception.Message)) }
    })
)
$rules = @($fw.Rules)
if ($rules.Count -gt 0) {
    $fields = @($rules[0].PSObject.Properties.Name)
    New-PodeWebCard -Name 'fwRules' -DisplayName '规则（最多 300 条）' -Content @(
        (New-PodeWebRaw -Value (New-ScmWebTableHtml -Rows $rules -Headers $fields -Fields $fields))
    )
}
'@

# ---------------------------------------------------------------- 存储
$storageBlock = New-ScmWebBlock @'
Set-PodeWebBreadcrumb -Items @(
    (New-PodeWebBreadcrumbItem -Name 'connections' -DisplayName '所有连接' -Url '/'),
    (New-PodeWebBreadcrumbItem -Name 'host' -DisplayName $env:COMPUTERNAME -Url '/pages/Overview'),
    (New-PodeWebBreadcrumbItem -Name 'storage' -DisplayName '存储' -Url '/pages/Storage')
)
try { $st = Get-ScmWebStorage } catch {
    New-PodeWebCard -Name 'storage' -DisplayName '存储' -Content @(New-PodeWebText -Value ('读取失败：' + $_.Exception.Message))
    return
}
New-PodeWebCard -Name 'stDisks' -DisplayName '磁盘' -Content @(
    (New-PodeWebRaw -Value (New-ScmWebTableHtml -Rows $st.Disks -Headers @('编号', '名称', '容量 GB', '分区表', '状态', '健康', '总线', '系统盘') -Fields @('Number', 'FriendlyName', 'SizeGB', 'PartitionStyle', 'OperationalStatus', 'HealthStatus', 'BusType', 'IsBoot')))
)
New-PodeWebCard -Name 'stVolumes' -DisplayName '卷' -Content @(
    (New-PodeWebRaw -Value (New-ScmWebTableHtml -Rows $st.Volumes -Headers @('盘符', '卷标', '文件系统', '类型', '容量 GB', '可用 GB', '可用 %', '健康') -Fields @('DriveLetter', 'Label', 'FileSystem', 'DriveType', 'SizeGB', 'FreeGB', 'FreePercent', 'Health')))
)
$snap = @($st.Snapshots)
if ($snap.Count -gt 0) {
    $fields = @($snap[0].PSObject.Properties.Name)
    New-PodeWebCard -Name 'stSnap' -DisplayName '卷影副本' -Content @(
        (New-PodeWebRaw -Value (New-ScmWebTableHtml -Rows $snap -Headers $fields -Fields $fields))
    )
}
'@

# ---------------------------------------------------------------- 更新
$updatesBlock = New-ScmWebBlock @'
Set-PodeWebBreadcrumb -Items @(
    (New-PodeWebBreadcrumbItem -Name 'connections' -DisplayName '所有连接' -Url '/'),
    (New-PodeWebBreadcrumbItem -Name 'host' -DisplayName $env:COMPUTERNAME -Url '/pages/Overview'),
    (New-PodeWebBreadcrumbItem -Name 'updates' -DisplayName '更新' -Url '/pages/Updates')
)
try { $u = Get-ScmWebUpdates -Force:([bool]$WebEvent.Query['force']) } catch {
    New-PodeWebCard -Name 'updates' -DisplayName '更新' -Content @(New-PodeWebText -Value ('读取失败：' + $_.Exception.Message))
    return
}
if ($u.Error) {
    New-PodeWebCard -Name 'updErr' -DisplayName '更新' -Content @(New-PodeWebText -Value ('检查失败：' + $u.Error))
}
New-PodeWebCard -Name 'updSum' -DisplayName '状态' -Content @(
    (New-PodeWebRaw -Value ('<div class="wac-essentials">' +
        '<div class="wac-essential-row"><span class="k">待安装</span><span class="v">' + [string]@($u.Items).Count + ' 个</span></div>' +
        '<div class="wac-essential-row"><span class="k">自动更新</span><span class="v">' + (ConvertTo-ScmWebHtml $u.Auto) + '</span></div>' +
        '<div class="wac-essential-row"><span class="k">最近变更</span><span class="v">' + (ConvertTo-ScmWebHtml $u.LastChange) + '</span></div>' +
        '<div class="wac-essential-row"><span class="k">重新检查</span><span class="v"><a href="/pages/Updates?force=1">在线检查（可能几十秒）</a></span></div></div>'))
)
$items = @($u.Items)
if ($items.Count -gt 0) {
    New-PodeWebCard -Name 'updList' -DisplayName '待安装更新' -Content @(
        (New-PodeWebRaw -Value (New-ScmWebTableHtml -Rows $items -Headers @('编号', '标题', 'KB', '大小 MB', '已下载', '需重启', '严重性') -Fields @('Index', 'Title', 'Kb', 'SizeMB', 'Downloaded', 'Reboot', 'Severity')))
        (New-PodeWebForm -Name 'updInstall' -Message '按编号安装，需管理员权限；安装期间不要关闭面板。' -Content @(
            (New-PodeWebTextbox -Name 'Indexes' -DisplayName '编号（逗号分隔）')
        ) -ScriptBlock {
            try { return @(New-PodeWebText -Value (Install-ScmWebUpdates -Indexes ([string]$WebEvent.Data.Indexes))) }
            catch { return @(New-PodeWebText -Value ('失败：' + $_.Exception.Message)) }
        })
    )
}
'@

# ---------------------------------------------------------------- 计划任务
$tasksBlock = New-ScmWebBlock @'
Set-PodeWebBreadcrumb -Items @(
    (New-PodeWebBreadcrumbItem -Name 'connections' -DisplayName '所有连接' -Url '/'),
    (New-PodeWebBreadcrumbItem -Name 'host' -DisplayName $env:COMPUTERNAME -Url '/pages/Overview'),
    (New-PodeWebBreadcrumbItem -Name 'tasks' -DisplayName '计划任务' -Url '/pages/Tasks')
)
$rows = @()
try { $rows = @(Get-ScmWebSysTasks) } catch { }
New-PodeWebCard -Name 'taskAction' -DisplayName '任务操作' -Content @(
    (New-PodeWebForm -Name 'taskAction' -Content @(
        (New-PodeWebTextbox -Name 'TaskName' -DisplayName '任务名'),
        (New-PodeWebTextbox -Name 'TaskPath' -DisplayName '路径' -Value '\'),
        (New-PodeWebSelect -Name 'TaskAction' -DisplayName '操作' -Options @('run', 'stop', 'enable', 'disable'))
    ) -ScriptBlock {
        try {
            return @(New-PodeWebText -Value ([string](Set-ScmWebSysTask -Name ([string]$WebEvent.Data.TaskName) -TaskPath ([string]$WebEvent.Data.TaskPath) -Action ([string]$WebEvent.Data.TaskAction))))
        } catch { return @(New-PodeWebText -Value ('失败：' + $_.Exception.Message)) }
    })
)
New-PodeWebCard -Name 'taskList' -DisplayName '计划任务' -Content @(
    (New-PodeWebRaw -Value (New-ScmWebTableHtml -Rows $rows -Headers @('任务名', '路径', '状态', '上次运行', '下次运行', '上次结果') -Fields @('Name', 'Path', 'State', 'LastRun', 'NextRun', 'LastResult') -EmptyText '没有读到计划任务（需要管理员权限）。'))
)
'@

# ---------------------------------------------------------------- 证书
$certsBlock = New-ScmWebBlock @'
Set-PodeWebBreadcrumb -Items @(
    (New-PodeWebBreadcrumbItem -Name 'connections' -DisplayName '所有连接' -Url '/'),
    (New-PodeWebBreadcrumbItem -Name 'host' -DisplayName $env:COMPUTERNAME -Url '/pages/Overview'),
    (New-PodeWebBreadcrumbItem -Name 'certs' -DisplayName '证书' -Url '/pages/Certificates')
)
$store = [string]$WebEvent.Query['store']
$c = Get-ScmWebCertificates -Store $store
$tabs = '<div class="wac-drives">'
foreach ($s in @('My', 'Root', 'CA', 'TrustedPeople')) {
    $cls = 'wac-drive'
    if ($s -eq $c.Store) { $cls += ' active' }
    $tabs += '<a class="' + $cls + '" href="/pages/Certificates?store=' + $s + '">' + $s + '</a>'
}
$tabs += '</div>'
New-PodeWebCard -Name 'certTabs' -DisplayName '证书存储' -Content @(New-PodeWebRaw -Value $tabs)
New-PodeWebCard -Name 'certList' -DisplayName ('证书 · LocalMachine\' + $c.Store) -Content @(
    (New-PodeWebRaw -Value (New-ScmWebTableHtml -Rows $c.Items -Headers @('主题', '颁发者', '到期', '剩余天', '私钥', '指纹') -Fields @('Subject', 'Issuer', 'NotAfter', 'DaysLeft', 'HasPrivateKey', 'Thumbprint') -EmptyText '这个存储里没有证书（或需要管理员权限）。'))
)
$exp = @($c.Expiring)
if ($exp.Count -gt 0) {
    New-PodeWebCard -Name 'certExp' -DisplayName '30 天内到期' -Content @(
        (New-PodeWebRaw -Value (New-ScmWebTableHtml -Rows $exp -Headers @('主题', '到期', '剩余天') -Fields @('Subject', 'NotAfter', 'DaysLeft')))
    )
}
'@

# ---------------------------------------------------------------- 注册表
$registryBlock = New-ScmWebBlock @'
Set-PodeWebBreadcrumb -Items @(
    (New-PodeWebBreadcrumbItem -Name 'connections' -DisplayName '所有连接' -Url '/'),
    (New-PodeWebBreadcrumbItem -Name 'host' -DisplayName $env:COMPUTERNAME -Url '/pages/Overview'),
    (New-PodeWebBreadcrumbItem -Name 'registry' -DisplayName '注册表' -Url '/pages/Registry')
)
$rpath = [string]$WebEvent.Query['rpath']
if (-not $rpath) { $rpath = 'HKLM:\SOFTWARE' }
$bar = '<div class="wac-filebar"><form method="get" action="/pages/Registry">' +
    '<input class="form-control" name="rpath" value="' + (ConvertTo-ScmWebHtml $rpath) + '" style="width:420px">' +
    '<button class="btn btn-secondary" type="submit">转到</button></form>' +
    '<span class="wac-selname">只支持 HKLM / HKCU</span></div>'
try { $rk = Get-ScmWebRegistry -Path $rpath } catch {
    New-PodeWebCard -Name 'reg' -DisplayName '注册表' -Content @(
        (New-PodeWebRaw -Value ($bar + '<div class="wac-msg err">' + (ConvertTo-ScmWebHtml $_.Exception.Message) + '</div>'))
    )
    return
}
$parentLink = ''
if ($rk.Parent) { $parentLink = '<a class="btn btn-secondary" href="/pages/Registry?rpath=' + [uri]::EscapeDataString($rk.Parent) + '">↑ 上一级</a>' }
$keyLinks = '<div class="wac-drives">' + $parentLink
foreach ($k in @($rk.SubKeys)) {
    $full = $rk.Path.TrimEnd('\') + '\' + [string]$k.Name
    $keyLinks += '<a class="wac-drive" href="/pages/Registry?rpath=' + [uri]::EscapeDataString($full) + '">' + (ConvertTo-ScmWebHtml $k.Name) + '</a>'
}
$keyLinks += '</div>'
New-PodeWebCard -Name 'regPath' -DisplayName ('注册表 · ' + $rk.Path) -Content @(
    (New-PodeWebRaw -Value ($bar + $keyLinks))
)
New-PodeWebCard -Name 'regValues' -DisplayName '键值' -Content @(
    (New-PodeWebRaw -Value (New-ScmWebTableHtml -Rows $rk.Values -Headers @('名称', '类型', '值') -Fields @('Name', 'Type', 'Value') -EmptyText '这个键没有值。'))
)
New-PodeWebCard -Name 'regSet' -DisplayName '写入键值' -Content @(
    (New-PodeWebForm -Name 'regSet' -Message 'HKLM 需要管理员权限；写之前请确认路径和类型。' -Content @(
        (New-PodeWebTextbox -Name 'RegPath' -DisplayName '路径' -Value $rk.Path),
        (New-PodeWebTextbox -Name 'RegName' -DisplayName '键名'),
        (New-PodeWebTextbox -Name 'RegValue' -DisplayName '值'),
        (New-PodeWebSelect -Name 'RegType' -DisplayName '类型' -Options @('String', 'DWord', 'QWord', 'ExpandString'))
    ) -ScriptBlock {
        try {
            return @(New-PodeWebText -Value (Set-ScmWebRegistryValue -Path ([string]$WebEvent.Data.RegPath) -Name ([string]$WebEvent.Data.RegName) `
                -Value ([string]$WebEvent.Data.RegValue) -Type ([string]$WebEvent.Data.RegType)))
        } catch { return @(New-PodeWebText -Value ('失败：' + $_.Exception.Message)) }
    })
)
'@

# ---------------------------------------------------------------- 角色与功能
$rolesBlock = New-ScmWebBlock @'
Set-PodeWebBreadcrumb -Items @(
    (New-PodeWebBreadcrumbItem -Name 'connections' -DisplayName '所有连接' -Url '/'),
    (New-PodeWebBreadcrumbItem -Name 'host' -DisplayName $env:COMPUTERNAME -Url '/pages/Overview'),
    (New-PodeWebBreadcrumbItem -Name 'roles' -DisplayName '角色与功能' -Url '/pages/Roles')
)
$r = Get-ScmWebRoles
$supportText = ''
try { $supportText = ($r.Support | ConvertTo-Json -Compress) } catch { }
if ($r.Error) {
    New-PodeWebCard -Name 'rolesErr' -DisplayName '角色与功能' -Content @(New-PodeWebText -Value ('读取失败：' + $r.Error))
}
if (@($r.Items).Count -eq 0) {
    New-PodeWebCard -Name 'rolesEmpty' -DisplayName '角色与功能' -Content @(
        (New-PodeWebText -Value ('读不到角色清单。ServerManager 不可用或当前不是管理员。支持信息：' + $supportText))
    )
}
New-PodeWebCard -Name 'rolesAction' -DisplayName '安装 / 移除' -Content @(
    (New-PodeWebForm -Name 'rolesAction' -Message '需要管理员权限；2008 R2 走 DISM，可能要求重启。' -Content @(
        (New-PodeWebTextbox -Name 'RoleName' -DisplayName '角色 / 功能名称'),
        (New-PodeWebSelect -Name 'RoleAction' -DisplayName '操作' -Options @('install', 'remove'))
    ) -ScriptBlock {
        try {
            return @(New-PodeWebText -Value ([string](Set-ScmWebRole -Name ([string]$WebEvent.Data.RoleName) -Action ([string]$WebEvent.Data.RoleAction))))
        } catch { return @(New-PodeWebText -Value ('失败：' + $_.Exception.Message)) }
    })
)
$items = @($r.Items)
if ($items.Count -gt 0) {
    New-PodeWebCard -Name 'rolesList' -DisplayName ('全部角色与功能（已安装 ' + [string]$r.Installed + ' / ' + [string]$items.Count + '）') -Content @(
        (New-PodeWebRaw -Value (New-ScmWebTableHtml -Rows $items -Headers @('名称', '显示名', '已安装', '需重启', '类别') -Fields @('Name', 'DisplayName', 'Installed', 'RestartNeeded', 'Type')))
    )
}
'@

# ---------------------------------------------------------------- 已装应用
$appsBlock = New-ScmWebBlock @'
Set-PodeWebBreadcrumb -Items @(
    (New-PodeWebBreadcrumbItem -Name 'connections' -DisplayName '所有连接' -Url '/'),
    (New-PodeWebBreadcrumbItem -Name 'host' -DisplayName $env:COMPUTERNAME -Url '/pages/Overview'),
    (New-PodeWebBreadcrumbItem -Name 'apps' -DisplayName '已装应用' -Url '/pages/Apps')
)
$apps = @()
try { $apps = @(Get-ScmWebApps) } catch { }
New-PodeWebCard -Name 'appsUninstall' -DisplayName '卸载' -Content @(
    (New-PodeWebForm -Name 'appsUninstall' -Message '取回卸载命令；静默参数因安装包而异，面板不会替你执行未知命令。' -Content @(
        (New-PodeWebTextbox -Name 'AppName' -DisplayName '程序名（需完全一致）')
    ) -ScriptBlock {
        try {
            $u = Get-ScmWebAppUninstallCommand -Name ([string]$WebEvent.Data.AppName)
            return @(New-PodeWebCodeBlock -Value ($u.Command) -Language 'powershell' -Scrollable)
        } catch { return @(New-PodeWebText -Value ('失败：' + $_.Exception.Message)) }
    })
)
New-PodeWebCard -Name 'appsList' -DisplayName ('已安装程序（' + [string]$apps.Count + '）') -Content @(
    (New-PodeWebRaw -Value (New-ScmWebTableHtml -Rows $apps -Headers @('名称', '版本', '发布者', '安装日期', '位置') -Fields @('Name', 'Version', 'Publisher', 'InstallDate', 'InstallLocation') -EmptyText '没有读到已安装程序（需要管理员权限）。'))
)
'@

# ================================================================
# 交互对齐（WAC）：列表先选行，再点命令条；表格上方带即时筛选。
# 下面覆盖前面同名变量，注册时使用这一版。
# ================================================================

$servicesBlock = New-ScmWebBlock @'
Set-PodeWebBreadcrumb -Items @(
    (New-PodeWebBreadcrumbItem -Name 'connections' -DisplayName '所有连接' -Url '/'),
    (New-PodeWebBreadcrumbItem -Name 'host' -DisplayName $env:COMPUTERNAME -Url '/pages/Overview'),
    (New-PodeWebBreadcrumbItem -Name 'services' -DisplayName '服务' -Url '/pages/Services')
)
$msg = [string]$WebEvent.Query['msg']
$alert = ''
if ($msg) { $alert = '<div class="wac-msg err">' + (ConvertTo-ScmWebHtml $msg) + '</div>' }
$svcs = @()
try { $svcs = @(Get-ScmWebServices) } catch { $alert += '<div class="wac-msg err">读取失败：' + (ConvertTo-ScmWebHtml $_.Exception.Message) + '</div>' }
$rowsHtml = ''
foreach ($s in $svcs) {
    $n = ConvertTo-ScmWebHtml ([string]$s.Name)
    $d = ConvertTo-ScmWebHtml ([string]$s.DisplayName)
    $rowsHtml += '<tr data-wac-arg="' + $n + '" data-wac-name="' + $d + '"><td>' + $n + '</td><td>' + $d + '</td><td>' + (ConvertTo-ScmWebHtml ([string]$s.State)) + '</td><td>' + (ConvertTo-ScmWebHtml ([string]$s.StartMode)) + '</td></tr>'
}
if (-not $rowsHtml) { $rowsHtml = '<tr><td colspan="4">没有服务。</td></tr>' }
$bar = '<div class="wac-filebar">' +
    '<a class="btn btn-primary" href="/ui/" target="_blank" rel="noopener">新版界面预览</a>' +
    '<button class="btn btn-primary wac-needsel" disabled onclick="wacAct(''svc-start'')">启动</button>' +
    '<button class="btn btn-secondary wac-needsel" disabled onclick="wacAct(''svc-stop'', '''', ''确定停止选中服务？'')">停止</button>' +
    '<button class="btn btn-secondary wac-needsel" disabled onclick="wacAct(''svc-restart'', '''', ''确定重启选中服务？'')">重启</button>' +
    '<select class="form-control" id="svcStartup" style="width:130px"><option value="auto">自动</option><option value="manual">手动</option><option value="disabled">禁用</option></select>' +
    '<button class="btn btn-secondary wac-needsel" disabled onclick="wacAct(''svc-startup'', document.getElementById(''svcStartup'').value)">应用启动类型</button>' +
    '<a class="btn btn-secondary" href="/pages/Services">刷新</a>' +
    '<span class="wac-actname">未选择</span></div>'
$table = '<div class="wac-tablewrap"><input class="form-control wac-filter" placeholder="筛选（服务名 / 显示名）">' +
    '<table class="table table-hover wac-files"><thead><tr><th>服务名</th><th>显示名</th><th>状态</th><th>启动类型</th></tr></thead><tbody>' +
    $rowsHtml + '</tbody></table></div>'
New-PodeWebCard -Name 'svc' -DisplayName ('服务（' + [string]$svcs.Count + '）') -Content @(
    (New-PodeWebRaw -Value ($alert + $bar + $table))
)
'@

$processBlock = New-ScmWebBlock @'
Set-PodeWebBreadcrumb -Items @(
    (New-PodeWebBreadcrumbItem -Name 'connections' -DisplayName '所有连接' -Url '/'),
    (New-PodeWebBreadcrumbItem -Name 'host' -DisplayName $env:COMPUTERNAME -Url '/pages/Overview'),
    (New-PodeWebBreadcrumbItem -Name 'processes' -DisplayName '进程' -Url '/pages/Processes')
)
$msg = [string]$WebEvent.Query['msg']
$alert = ''
if ($msg) { $alert = '<div class="wac-msg err">' + (ConvertTo-ScmWebHtml $msg) + '</div>' }
$procs = @()
try { $procs = @(Get-ScmWebProcesses -Top 100) } catch { $alert += '<div class="wac-msg err">读取失败：' + (ConvertTo-ScmWebHtml $_.Exception.Message) + '</div>' }
$rowsHtml = ''
foreach ($p in $procs) {
    $n = ConvertTo-ScmWebHtml ([string]$p.Name)
    $rowsHtml += '<tr data-wac-arg="' + (ConvertTo-ScmWebHtml ([string]$p.Id)) + '" data-wac-name="' + $n + '（PID ' + (ConvertTo-ScmWebHtml ([string]$p.Id)) + '）"><td>' + $n + '</td><td>' + (ConvertTo-ScmWebHtml ([string]$p.Id)) + '</td><td>' + (ConvertTo-ScmWebHtml ([string]$p.MemMB)) + '</td><td>' + (ConvertTo-ScmWebHtml ([string]$p.CpuSec)) + '</td></tr>'
}
if (-not $rowsHtml) { $rowsHtml = '<tr><td colspan="4">没有进程。</td></tr>' }
$bar = '<div class="wac-filebar">' +
    '<button class="btn btn-secondary wac-needsel" disabled onclick="wacAct(''proc-kill'', '''', ''确定结束选中进程？系统关键进程会被拒绝。'')">结束进程</button>' +
    '<a class="btn btn-secondary" href="/pages/Processes">刷新</a>' +
    '<span class="wac-actname">未选择</span></div>'
$table = '<div class="wac-tablewrap"><input class="form-control wac-filter" placeholder="筛选（进程名 / PID）">' +
    '<table class="table table-hover wac-files"><thead><tr><th>进程</th><th>PID</th><th>内存 MB</th><th>CPU 秒</th></tr></thead><tbody>' +
    $rowsHtml + '</tbody></table></div>'
New-PodeWebCard -Name 'proc' -DisplayName ('进程（按内存前 100）') -Content @(
    (New-PodeWebRaw -Value ($alert + $bar + $table))
)
'@

$tasksBlock = New-ScmWebBlock @'
Set-PodeWebBreadcrumb -Items @(
    (New-PodeWebBreadcrumbItem -Name 'connections' -DisplayName '所有连接' -Url '/'),
    (New-PodeWebBreadcrumbItem -Name 'host' -DisplayName $env:COMPUTERNAME -Url '/pages/Overview'),
    (New-PodeWebBreadcrumbItem -Name 'tasks' -DisplayName '计划任务' -Url '/pages/Tasks')
)
$msg = [string]$WebEvent.Query['msg']
$alert = ''
if ($msg) { $alert = '<div class="wac-msg err">' + (ConvertTo-ScmWebHtml $msg) + '</div>' }
$rows = @()
try { $rows = @(Get-ScmWebSysTasks) } catch { $alert += '<div class="wac-msg err">读取失败：' + (ConvertTo-ScmWebHtml $_.Exception.Message) + '</div>' }
$rowsHtml = ''
foreach ($t in $rows) {
    $n = ConvertTo-ScmWebHtml ([string]$t.Name)
    $p = ConvertTo-ScmWebHtml ([string]$t.Path)
    $rowsHtml += '<tr data-wac-arg="' + $n + '" data-wac-arg2="' + $p + '" data-wac-name="' + $n + '"><td>' + $n + '</td><td>' + $p + '</td><td>' + (ConvertTo-ScmWebHtml ([string]$t.State)) + '</td><td>' + (ConvertTo-ScmWebHtml ([string]$t.LastRun)) + '</td><td>' + (ConvertTo-ScmWebHtml ([string]$t.NextRun)) + '</td><td>' + (ConvertTo-ScmWebHtml ([string]$t.LastResult)) + '</td></tr>'
}
if (-not $rowsHtml) { $rowsHtml = '<tr><td colspan="6">没有读到计划任务（需要管理员权限）。</td></tr>' }
$bar = '<div class="wac-filebar">' +
    '<button class="btn btn-primary wac-needsel" disabled onclick="wacAct(''task-run'')">运行</button>' +
    '<button class="btn btn-secondary wac-needsel" disabled onclick="wacAct(''task-stop'', '''', ''确定停止选中任务？'')">停止</button>' +
    '<button class="btn btn-secondary wac-needsel" disabled onclick="wacAct(''task-enable'')">启用</button>' +
    '<button class="btn btn-secondary wac-needsel" disabled onclick="wacAct(''task-disable'')">禁用</button>' +
    '<a class="btn btn-secondary" href="/pages/Tasks">刷新</a>' +
    '<span class="wac-actname">未选择</span></div>'
$table = '<div class="wac-tablewrap"><input class="form-control wac-filter" placeholder="筛选（任务名 / 路径）">' +
    '<table class="table table-hover wac-files"><thead><tr><th>任务名</th><th>路径</th><th>状态</th><th>上次运行</th><th>下次运行</th><th>上次结果</th></tr></thead><tbody>' +
    $rowsHtml + '</tbody></table></div>'
New-PodeWebCard -Name 'tasks' -DisplayName ('计划任务（' + [string]$rows.Count + '）') -Content @(
    (New-PodeWebRaw -Value ($alert + $bar + $table))
)
'@

$firewallBlock = New-ScmWebBlock @'
Set-PodeWebBreadcrumb -Items @(
    (New-PodeWebBreadcrumbItem -Name 'connections' -DisplayName '所有连接' -Url '/'),
    (New-PodeWebBreadcrumbItem -Name 'host' -DisplayName $env:COMPUTERNAME -Url '/pages/Overview'),
    (New-PodeWebBreadcrumbItem -Name 'firewall' -DisplayName '防火墙' -Url '/pages/Firewall')
)
$msg = [string]$WebEvent.Query['msg']
$alert = ''
if ($msg) { $alert = '<div class="wac-msg err">' + (ConvertTo-ScmWebHtml $msg) + '</div>' }
$fw = Get-ScmWebFirewall
if ($fw.Error) { $alert += '<div class="wac-msg err">读取受限：' + (ConvertTo-ScmWebHtml $fw.Error) + '</div>' }
New-PodeWebCard -Name 'fwProfiles' -DisplayName '配置文件' -Content @(
    (New-PodeWebRaw -Value (New-ScmWebTableHtml -Rows $fw.Profiles -Headers @('配置', '启用', '入站', '出站') -Fields @('Name', 'Enabled', 'Inbound', 'Outbound')))
)
New-PodeWebCard -Name 'fwNew' -DisplayName '新建端口规则' -Content @(
    (New-PodeWebForm -Name 'fwNew' -Content @(
        (New-PodeWebTextbox -Name 'NewName' -DisplayName '规则名称'),
        (New-PodeWebTextbox -Name 'Port' -DisplayName '端口（可逗号分隔）'),
        (New-PodeWebSelect -Name 'Protocol' -DisplayName '协议' -Options @('TCP', 'UDP')),
        (New-PodeWebSelect -Name 'FwAction' -DisplayName '动作' -Options @('allow', 'block')),
        (New-PodeWebSelect -Name 'FwProfile' -DisplayName '配置文件' -Options @('any', 'Domain', 'Private', 'Public'))
    ) -ScriptBlock {
        try {
            return @(New-PodeWebText -Value ([string](New-ScmWebFirewallPort -Name ([string]$WebEvent.Data.NewName) -Port ([string]$WebEvent.Data.Port) `
                -Protocol ([string]$WebEvent.Data.Protocol) -Action ([string]$WebEvent.Data.FwAction) -Profile ([string]$WebEvent.Data.FwProfile))))
        } catch { return @(New-PodeWebText -Value ('失败：' + $_.Exception.Message)) }
    })
)
$rules = @($fw.Rules)
if ($rules.Count -gt 0) {
    $fields = @($rules[0].PSObject.Properties.Name)
    $rowsHtml = ''
    foreach ($r in $rules) {
        $raw = ConvertTo-ScmWebHtml ([string]$r.Name)
        $rowsHtml += '<tr data-wac-arg="' + $raw + '" data-wac-name="' + $raw + '">'
        foreach ($f in $fields) {
            $v = ''
            try { $v = [string]$r.$f } catch { }
            $rowsHtml += '<td>' + (ConvertTo-ScmWebHtml $v) + '</td>'
        }
        $rowsHtml += '</tr>'
    }
    $head = ''
    foreach ($f in $fields) { $head += '<th>' + (ConvertTo-ScmWebHtml $f) + '</th>' }
    $bar = '<div class="wac-filebar">' +
        '<button class="btn btn-primary wac-needsel" disabled onclick="wacAct(''fw-enable'')">启用规则</button>' +
        '<button class="btn btn-secondary wac-needsel" disabled onclick="wacAct(''fw-disable'')">禁用规则</button>' +
        '<a class="btn btn-secondary" href="/pages/Firewall">刷新</a>' +
        '<span class="wac-actname">未选择</span></div>'
    $table = '<div class="wac-tablewrap"><input class="form-control wac-filter" placeholder="筛选（规则名 / 显示名）">' +
        '<table class="table table-hover wac-files"><thead><tr>' + $head + '</tr></thead><tbody>' + $rowsHtml + '</tbody></table></div>'
    New-PodeWebCard -Name 'fwRules' -DisplayName ('规则（最多 300 条）') -Content @(
        (New-PodeWebRaw -Value ($alert + $bar + $table))
    )
}
else {
    New-PodeWebCard -Name 'fwRules' -DisplayName '规则' -Content @(
        (New-PodeWebText -Value '没有读到规则（需要管理员权限）。')
    )
}
'@

$appsBlock = New-ScmWebBlock @'
Set-PodeWebBreadcrumb -Items @(
    (New-PodeWebBreadcrumbItem -Name 'connections' -DisplayName '所有连接' -Url '/'),
    (New-PodeWebBreadcrumbItem -Name 'host' -DisplayName $env:COMPUTERNAME -Url '/pages/Overview'),
    (New-PodeWebBreadcrumbItem -Name 'apps' -DisplayName '已装应用' -Url '/pages/Apps')
)
$un = [string]$WebEvent.Query['uninst']
if ($un) {
    try {
        $cmd = Get-ScmWebAppUninstallCommand -Name $un
        New-PodeWebCard -Name 'appCmd' -DisplayName ('卸载命令 · ' + $cmd.Name) -Content @(
            (New-PodeWebCodeBlock -Value $cmd.Command -Language 'powershell' -Scrollable)
            (New-PodeWebText -Value '面板不代执行未知卸载程序；确认参数后可在 PowerShell 里运行。')
            (New-PodeWebRaw -Value '<a class="btn btn-secondary" href="/pages/Apps">返回列表</a>')
        )
    } catch {
        New-PodeWebCard -Name 'appCmd' -DisplayName '卸载命令' -Content @(
            (New-PodeWebText -Value ('失败：' + $_.Exception.Message))
        )
    }
}
$apps = @()
try { $apps = @(Get-ScmWebApps) } catch { }
$rowsHtml = ''
foreach ($a in $apps) {
    $n = ConvertTo-ScmWebHtml ([string]$a.Name)
    $rowsHtml += '<tr data-wac-arg="' + $n + '" data-wac-name="' + $n + '"><td>' + $n + '</td><td>' + (ConvertTo-ScmWebHtml ([string]$a.Version)) + '</td><td>' + (ConvertTo-ScmWebHtml ([string]$a.Publisher)) + '</td><td>' + (ConvertTo-ScmWebHtml ([string]$a.InstallDate)) + '</td><td>' + (ConvertTo-ScmWebHtml ([string]$a.InstallLocation)) + '</td></tr>'
}
if (-not $rowsHtml) { $rowsHtml = '<tr><td colspan="5">没有读到已安装程序（需要管理员权限）。</td></tr>' }
$bar = '<div class="wac-filebar">' +
    '<button class="btn btn-secondary wac-needsel" disabled onclick="wacUninst()">取卸载命令</button>' +
    '<a class="btn btn-secondary" href="/pages/Apps">刷新</a>' +
    '<span class="wac-actname">未选择</span></div>'
$table = '<div class="wac-tablewrap"><input class="form-control wac-filter" placeholder="筛选（名称 / 发布者）">' +
    '<table class="table table-hover wac-files"><thead><tr><th>名称</th><th>版本</th><th>发布者</th><th>安装日期</th><th>位置</th></tr></thead><tbody>' +
    $rowsHtml + '</tbody></table></div>'
New-PodeWebCard -Name 'apps' -DisplayName ('已安装程序（' + [string]$apps.Count + '）') -Content @(
    (New-PodeWebRaw -Value ($bar + $table))
)
'@
