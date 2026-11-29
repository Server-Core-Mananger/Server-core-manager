# SCM 网页面板 × Windows Admin Center 功能对标清单

- 版本：v2.6 工作区（未发布）
- 日期：2026-11-29
- 边界：**只管理本机**；不支持 WAC 的远程节点 / 网关 / 扩展模型
- 结论口径：`对齐` = 有对应界面与读写闭环；`只读` = 可查看不可改；`受限` = 需要管理员或仅部分能力；`未实现` = 本版没有

## 一、工具级对标

| # | Windows Admin Center 工具 | SCM 网页面板 | 状态 | 说明 |
|---|---|---|---|---|
| 1 | Overview（概览） | `/pages/Overview` | 对齐 | 磁贴工具网格、Essentials 键值、存储/进程卡片、面包屑 |
| 2 | Performance monitor | `/pages/Performance` | 对齐（只读） | CPU、内存、磁盘、Top10 进程、最近事件；无历史曲线图 |
| 3 | Services | `/pages/Services` | 对齐 | 列表 + 启动/停止/重启/自动|手动|禁用；状态着色 |
| 4 | Processes | `/pages/Processes` | 对齐 | 列表 + 结束进程（关键进程被系统拒绝） |
| 5 | Events | `/pages/Logs` | 对齐 | 日志源/级别/关键字/条数查询 + 表格过滤 |
| 6 | Files | `/pages/Files` | 对齐 | 盘符/面包屑、上传/下载/编辑、新建/重命名/删除、递归搜索（文件+目录）、zip 压缩/解压（同名自动改名并跳到压缩包所在目录）、文件夹打包下载、多选批量删除 |
| 7 | Local users and groups | `/pages/Accounts` | 对齐 | 列表 + 新建/改密/启用/禁用/删除；组管理仅在建用户时指定 |
| 8 | Network | `/pages/Network` | 对齐 | 网卡/IP/网关/DNS/DHCP、路由表、DHCP↔静态切换 |
| 9 | Firewall | `/pages/Firewall` | 受限 | 配置文件、规则表、启用/禁用规则、新建端口规则；**非管理员读规则会被拒绝** |
| 10 | Disks / Volumes | `/pages/Storage` | 只读 | 磁盘、卷、卷影副本只读；无初始化/扩展/格式化界面 |
| 11 | Updates | `/pages/Updates` | 对齐（安装受限） | 检查、列表、按编号安装；安装需管理员，无重启编排 |
| 12 | Scheduled tasks | `/pages/Tasks` | 对齐 | 列表 + run/stop/enable/disable |
| 13 | Certificates | `/pages/Certificates` | 只读 | LocalMachine 的 My/Root/CA/TrustedPeople 浏览、30 天到期提示；无导入/导出/删除 |
| 14 | Registry | `/pages/Registry` | 对齐 | HKLM/HKCU 浏览、键值读取、写入 String/DWord/QWord/ExpandString；无删除/权限编辑 |
| 15 | Roles and features | `/pages/Roles` | 受限 | 列表 + install/remove；需管理员，2008 R2 走 DISM |
| 16 | Installed apps | `/pages/Apps` | 受限 | 只读清单 + 取回卸载命令；**不代执行未知卸载程序** |
| 17 | PowerShell | `/pages/Terminal` | 对齐 | 命令执行、输出/退出码、60 秒上限、深色控制台 |

已对齐：13 项；受限：3 项；只读：1 项（与对齐项有重叠计数，见下表明细）。

## 二、WAC 有、本版没有的模块

| 模块 | 原因 / 现状 |
|---|---|
| Devices（设备管理器） | 未实现；驱动列表在后端 `Get-GuiReadyDriverList` 已有，未做页面 |
| Storage Spaces（存储池） | 未实现；`Get-GuiReadyStorageStatus` 只覆盖磁盘/卷 |
| Virtual machines / Virtual switches | 未实现；后端有 `Get-GuiReadyVmList`（Hyper-V 角色安装后才可用），未做页面 |
| Remote desktop | 未实现；后端有 RDP 快捷修复，未做 WAC 式远程会话工具 |
| Activity log / Notifications | 未实现；桌面端有任务审计，网页端未暴露 |
| Windows Defender / 安全中心 | 未做页面；后端安全策略在 `GuiReady.Security.ps1` |
| Azure / Arc 混合管理 | 不适用（本机离线场景） |
| 扩展模型（Extensions） | 未实现；Pode.Web 无等价插件体系 |
| 网关 / 远程多节点 | **明确不做**（本轮边界：只管本机） |
| HTTPS / SSO / MFA | 未实现；当前 HTTP + 单一登录方式（Windows/面板密码/本机免登录） |

## 三、交互与视觉对标

| 维度 | WAC | 本版 |
|---|---|---|
| 主框架 | 左侧工具导航 + 顶部命令栏 + 内容卡片 | 已对齐（白顶栏 48px、左栏 260px、浅灰底、白卡片、蓝色主色） |
| 导航层级 | 连接列表 → 服务器 → 工具 | 仅本机，直接进工具；无连接列表 |
| 页面标题 | 大标题 + 面包屑 | 已对齐 |
| 命令位置 | 顶部图标命令栏 + 更多菜单 | 已对齐为紧凑命令条（文本按钮），无图标/更多菜单 |
| 表格 | 服务端分页/排序、列宽可调 | 表格上方即时筛选（客户端）；无分页/排序/列宽拖拽 |
| 深色主题 | 跟随系统 | 固定浅色 |
| 选择/批量 | 先选行，命令栏随选中启用 | 服务/进程/计划任务/防火墙/应用均为「未选中时命令按钮禁用 → 点击行高亮并启用 → 命令条显示已选名称」；文件页支持多选/批量 |
| 加载/长任务 | 进度与通知中心 | 同步执行，无进度条/通知中心 |
| 错误呈现 | 内联错误 + 重试 | 内联红色提示，无重试按钮 |

## 四、协议与数据格式

| 项 | WAC | 本版 |
|---|---|---|
| 管理协议 | WinRM / PowerShell Remoting（远程节点）、网关 REST | 本机 WMI/CIM、注册表、sc/netsh、COM（Windows Update） |
| 数据接口 | WAC REST（`/api/...`）、PowerShell 模块 | 自有 `/api/fileop`、`/api/upload`、`/api/download`、`/api/filesave`，非 WAC 兼容 |
| 认证 | Windows / Azure AD / 网关令牌 | Windows 凭据校验、面板密码（盐+SHA256）、仅回环免登录 |
| 老系统 | 官方不支持 2008 R2 | 2008 R2 通过 WMI/netsh/reg/sc 兼容路径（部分工具降级为只读） |

**明确结论**：本版在界面范式与核心 16 个本机工具上接近 WAC，但**不构成**协议级、扩展级或远程管理级的「完全兼容」。

## 五、性能与老系统兼容

### 5.1 页面耗时（非管理员、AuthMode=none、缓存生效后）

| 页面 | 首次 | 二次 |
|---|---|---|
| Overview | 2.63s | 1.40s |
| Performance | 1.62s | 1.19s |
| Services | 0.44s | 0.37s |
| Processes | 0.30s | 0.25s |
| Logs | 0.30s | 0.13s |
| Files | 0.17s | 0.08s |
| Accounts | 0.11s | 0.09s |
| Network | 3.32s | 0.19s |
| Firewall | 1.08s | 0.11s |
| Storage | 1.56s | 1.93s |
| Updates | 8.24s | 0.19s（`?force=1` 仍约 9s） |
| Tasks | 2.66s | 0.16s |
| Certificates | 0.17s | 0.11s |
| Registry | 0.17s | 0.11s |
| Roles | 0.50s | 0.12s |
| Apps | 0.77s | 0.23s |
| Terminal | 0.14s | 0.11s |

做法：概览只跑一次 WMI 扫描；应用/计划任务/网络/防火墙/更新写入 `state\web-cache\*.json`，TTL 分别 90s / 30s / 30s / 30s / 300s；应用清单上限 600 条。更新页 `?force=1` 强制重查。

### 5.2 2008 R2 及以上

| 系统 | 状态 | 前置条件 / 说明 |
|---|---|---|
| Server 2008 R2 SP1 | 可用（需补前置） | 安装 WMF 5.1 + .NET Framework 4.x（建议 4.8）；Pode 2.14 要求 PowerShell 5.1；依赖安装已强制 TLS 1.2 |
| Server 2012 / 2012 R2 | 可用 | 自带 PS 4/5，建议升级到 WMF 5.1 |
| Server 2016 / 2019 / 2022 | 可用 | 自带 PowerShell 5.1 / .NET 4.x |

- 面板启动时会记录 `环境：<系统> build <版本> · PowerShell <版本> · .NET <版本>`；低于 PS 5.1 或 .NET 4.6 时额外输出 `[WARN]`，概览页也会出现「运行环境」提示卡片。
- 现代 cmdlet 只用到 `Get-CimInstance`（WMF 5.1 提供）；服务/网络/防火墙/更新/角色/应用均保留 `Get-WmiObject`、`sc.exe`、`netsh`、`reg.exe`、`dism` 兼容分支。
- 未在 2008 R2 实机回归；表格为代码路径与启动探针结论。

## 六、后续建议优先级

1. 管理员上下文运行（SYSTEM 计划任务）+ HTTPS + 面板密码强约束
2. 表格分页/排序、长任务进度与通知中心
3. Devices、Storage Spaces、Hyper-V、远程桌面页
4. 证书导入/导出、存储初始化/扩展、应用静默卸载
5. 若确需「WAC 兼容」，改为实现 WinRM 远程节点 + 类 WAC REST 层（独立工程）
