//! 动作清单（由 gui\GuiReady.Actions.ps1 的完整 207 项元数据生成；勿手改顺序）
//! 重新生成方式：见项目迁移记录（从 Get-GuiReadyActions 的元数据导出）。

use serde_json::{json, Value};

pub fn catalog_items() -> Vec<Value> {
    vec![
        json!({
            "Id": "pipeline-auto",
            "Group": "一键流程",
            "Name": "一键就绪（按需装 FOD + 自动重启 + 续跑）",
            "Desc": "探测 → 按需装 App Compatibility FOD → 自动重启 → 重启后自动续跑 → 复核 → 补 .NET → 查档案 → 诊断 → 汇总。全程无需干预（GUI 自检默认跳过，需要时在参数里勾选）。",
            "DryRun": false,
            "Params": [
                json!({
                    "Name": "Apps",
                    "Label": "关注程序路径（可空，多个用分号分隔）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "GuiTest",
                    "Label": "包含 GUI 能力自检（会建窗口、明显更慢）",
                    "Type": "Check",
                    "Options": [],
                    "Default": false,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "pipeline-noReboot",
            "Group": "一键流程",
            "Name": "一键就绪（需要重启时暂停，不自动重启）",
            "Desc": "与上面相同，但遇到需要重启的步骤会停下来，等你自己重启后到本页点“续跑”（GUI 自检默认跳过）。",
            "DryRun": false,
            "Params": [
                json!({
                    "Name": "Apps",
                    "Label": "关注程序路径（可空，多个用分号分隔）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "GuiTest",
                    "Label": "包含 GUI 能力自检（会建窗口、明显更慢）",
                    "Type": "Check",
                    "Options": [],
                    "Default": false,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "pipeline-resume",
            "Group": "一键流程",
            "Name": "续跑未完成的流程",
            "Desc": "读取状态文件，从上次中断的步骤继续。重启后也可以用它手动接着跑。",
            "DryRun": false,
            "Params": [],
        }),
        json!({
            "Id": "pipeline-status",
            "Group": "一键流程",
            "Name": "查看流程状态",
            "Desc": "显示每个步骤的状态、重启次数、是否已注册开机续跑任务。",
            "DryRun": false,
            "Params": [],
        }),
        json!({
            "Id": "detect",
            "Group": "探测与诊断",
            "Name": "环境探测（只读）",
            "Desc": "读取系统版本/SKU、FOD 状态、GUI 相关模块、RDP、关键服务、.NET、UAC、登录会话、自动登录，并给出结论与可用路线。",
            "DryRun": false,
            "Params": [],
        }),
        json!({
            "Id": "pecheck",
            "Group": "探测与诊断",
            "Name": "exe 兼容性预检",
            "Desc": "静态解析 PE：架构、子系统、.NET、类型标签（Electron/WPF/WinForms/UWP），并检查导入模块在本机能否解析。可填文件或目录。",
            "DryRun": false,
            "Params": [
                json!({
                    "Name": "Path",
                    "Label": "exe 路径或目录",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "Any",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "guitest",
            "Group": "探测与诊断",
            "Name": "GUI 能力自检（真的建窗 + 抓图取证）",
            "Desc": "在本机交互会话里实际创建 WinForms/WPF 窗口，可选启动记事本/MMC/性能监视器，并抓图做像素统计，给出“GUI 可用/不可用”的结论。",
            "DryRun": false,
            "Params": [
                json!({
                    "Name": "IncludeApps",
                    "Label": "同时启动真实程序（记事本 / MMC / 性能监视器）",
                    "Type": "Check",
                    "Options": [],
                    "Default": true,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "diag",
            "Group": "探测与诊断",
            "Name": "启动并诊断（程序起不来时用）",
            "Desc": "启动目标程序并观察：首窗口耗时、是否闪退；同时采集事件日志、WER 崩溃报告、缺失依赖、退出码，推断最可能的原因并给建议。",
            "DryRun": false,
            "Params": [
                json!({
                    "Name": "Path",
                    "Label": "程序 exe 路径",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "File",
                    "Req": true
                }),
                json!({
                    "Name": "Arguments",
                    "Label": "启动参数（可空）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Launch",
                    "Label": "启动方式",
                    "Type": "Combo",
                    "Options": ["只采集诊断（不启动）", "启动并诊断（CreateProcess，不走 UAC）", "启动并诊断（ShellExecute，会走 UAC）"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "catalog-query",
            "Group": "程序档案",
            "Name": "查询某个程序的兼容档案",
            "Desc": "按 exe 匹配内置档案，给出类型、结论、推荐启动参数与实测证据。",
            "DryRun": false,
            "Params": [
                json!({
                    "Name": "Path",
                    "Label": "程序 exe 路径",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "File",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "catalog-list",
            "Group": "程序档案",
            "Name": "列出全部档案条目",
            "Desc": "列出内置 + 你自己的档案条目，含匹配规则与结论。",
            "DryRun": false,
            "Params": [],
        }),
        json!({
            "Id": "catalog-add",
            "Group": "程序档案",
            "Name": "添加你自己的档案条目",
            "Desc": "把你自己实测的结论记下来，以后自动命中（写入 lib\\catalog.user.json，优先级高于内置档案）。",
            "DryRun": false,
            "Params": [
                json!({
                    "Name": "Id",
                    "Label": "条目 id（英文短名，如 myapp）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 260,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Name",
                    "Label": "显示名称",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 420,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Pattern",
                    "Label": "匹配进程名正则（如 ^MyApp$）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 300,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Verdict",
                    "Label": "结论",
                    "Type": "Combo",
                    "Options": ["可用", "可用（建议参数）", "不支持", "未知"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "LaunchArgs",
                    "Label": "推荐启动参数（可空）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 420,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Notes",
                    "Label": "备注（可空）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Evidence",
                    "Label": "实测证据（可空）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "fod",
            "Group": "补给",
            "Name": "安装 App Compatibility FOD（官方路线）",
            "Desc": "官方支持的方式，补齐 MMC/事件查看器/磁盘管理/explorer 等图形组件。装完必须重启才生效。在线安装较慢（20-40 分钟）且可能超时，重试有效。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Mode",
                    "Label": "安装方式",
                    "Type": "Combo",
                    "Options": ["在线（Windows Update）", "离线（ISO 或目录）"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Source",
                    "Label": "离线源路径（选离线时填）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "Any",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "dotnet",
            "Group": "补给",
            "Name": "按程序需求补齐 .NET 运行时",
            "Desc": "从 exe 内嵌的 runtimeconfig 识别它需要哪个 .NET 框架，再用官方 zip 免安装部署到 C:\\Program Files\\dotnet（避开 MSI 在远程令牌下的失败）。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Path",
                    "Label": "程序 exe 路径",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "File",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "dll-patch",
            "Group": "补给",
            "Name": "补齐桌面体验 DLL（twinui / themeui / themeservice）",
            "Desc": "装了 App Compatibility FOD 后仍可能缺这几个桌面组件。从发布包内置的同版本 DLL 复制到 System32（版本必须与系统一致），已有文件会先备份；主题/XAML 组件需重启或注销后生效。",
            "DryRun": true,
            "Params": [],
        }),
        json!({
            "Id": "console-status",
            "Group": "终端美化",
            "Name": "终端美化：状态检查",
            "Desc": "检查 Nerd Font（MesloLGS NF）是否安装、是否进了控制台字体白名单、中文回退是否配置、oh-my-posh / fastfetch / 启动器 / profile 初始化是否就位、控制台是否开了 ANSI(VT) 与配色。",
            "DryRun": false,
            "Params": [
                json!({
                    "Name": "DeepProbe",
                    "Label": "同时实测：用 scm-term 新开控制台并回读真实字体",
                    "Type": "Check",
                    "Options": [],
                    "Default": true,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "console-install",
            "Group": "终端美化",
            "Name": "一键美化终端（Nerd Font + Oh My Posh + Fastfetch）",
            "Desc": "装 MesloLGS NF（全机：字体文件 + 控制台白名单 + 中文回退到雅黑）、oh-my-posh（写 PowerShell profile）、fastfetch（首屏信息）、One Dark 配色并打开 ANSI/VT，最后生成 scm-term 启动器并实测。发布包不内置第三方程序与字体：缺什么会从 GitHub / Nerd Fonts 官方源下载（离线环境可勾「不联网下载」并自行放入 setup\\console）。注意：中文代码页 936 下 conhost 不接受拉丁 Nerd Font，所以美化终端要用 scm-term 打开（它会先切 UTF-8）。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "AssetDir",
                    "Label": "素材目录（留空用 setup\\console\\）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 480,
                    "Browse": "Folder",
                    "Req": false
                }),
                json!({
                    "Name": "Theme",
                    "Label": "oh-my-posh 主题",
                    "Type": "Combo",
                    "Options": ["默认（One Dark 自带）", "1_shell", "atomic", "catppuccin_frappe", "dracula", "emodipt-extend", "zash"],
                    "Default": null,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "NoDownload",
                    "Label": "不联网下载素材（离线环境，自行放入 setup\\console）",
                    "Type": "Check",
                    "Options": [],
                    "Default": false,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "SkipPosh",
                    "Label": "不安装 oh-my-posh（不写 profile）",
                    "Type": "Check",
                    "Options": [],
                    "Default": false,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "SkipFastfetch",
                    "Label": "不安装 fastfetch",
                    "Type": "Check",
                    "Options": [],
                    "Default": false,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "SkipAppearance",
                    "Label": "不改控制台配色/字体等外观设置",
                    "Type": "Check",
                    "Options": [],
                    "Default": false,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "SkipProbe",
                    "Label": "跳过装完的实测",
                    "Type": "Check",
                    "Options": [],
                    "Default": false,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "console-open",
            "Group": "终端美化",
            "Name": "终端美化：打开美化终端",
            "Desc": "打开一个 UTF-8 + Nerd Font + oh-my-posh 的控制台（等价于在命令行输入 scm-term）。",
            "DryRun": false,
            "Params": [],
        }),
        json!({
            "Id": "console-restore",
            "Group": "终端美化",
            "Name": "终端美化：一键还原",
            "Desc": "把控制台外观恢复为安装前的备份值、移除 profile 里的初始化块、删掉字体与控制台白名单/中文回退项、清理 bin 与 PATH 里的 scm-term。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "KeepFonts",
                    "Label": "保留字体（不卸载）",
                    "Type": "Check",
                    "Options": [],
                    "Default": false,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "KeepFiles",
                    "Label": "保留 bin 里的程序与脚本",
                    "Type": "Check",
                    "Options": [],
                    "Default": false,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "console-ps7",
            "Group": "终端美化",
            "Name": "安装 PowerShell 7（zip 免安装，国内源优先）",
            "Desc": "从清华 TUNA 镜像取 PowerShell 7 的 win-x64 zip（拿不到时自动回退 GitHub 官方），解压到 C:\\Program Files\\PowerShell\\7 并加入系统 PATH，同时给 PowerShell 5.1 / 7 都写 oh-my-posh 初始化。也可以指定本地 zip 或自建源地址。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Url",
                    "Label": "指定下载链接（留空=清华镜像取最新；内网源也行）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "ZipPath",
                    "Label": "指定本地 zip（留空=联网下载）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 420,
                    "Browse": "File",
                    "Req": false
                }),
                json!({
                    "Name": "SkipProfile",
                    "Label": "不写 oh-my-posh 初始化",
                    "Type": "Check",
                    "Options": [],
                    "Default": false,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "SkipPath",
                    "Label": "不改系统 PATH",
                    "Type": "Check",
                    "Options": [],
                    "Default": false,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "pkg-source-status",
            "Group": "应用商店",
            "Name": "包管理器状态（只读）",
            "Desc": "检测本机有哪些包管理器（Chocolatey / Scoop / npm / pip）、版本、路径，以及我们支持到哪一步。目前搜索只接了 Chocolatey。",
            "DryRun": false,
            "Params": [],
        }),
        json!({
            "Id": "pkg-install-choco",
            "Group": "应用商店",
            "Name": "安装 Chocolatey（包管理器本体）",
            "Desc": "下载官方安装脚本并执行（先落盘再运行，不用 iex，出问题有文件可查），装到 C:\\ProgramData\\chocolatey。需要管理员权限与联网；内网环境可以在参数里把地址换成内网副本。安全限制：默认只接受 https（这条链会以管理员身份执行下载到的内容），下载后还会检查内容像不像 PowerShell 脚本。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Url",
                    "Label": "安装脚本地址（留空=官方 community.chocolatey.org）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "AllowInsecure",
                    "Label": "允许非 https 地址（内网确实只有 http 时才勾）",
                    "Type": "Check",
                    "Options": [],
                    "Default": false,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "pkg-install",
            "Group": "应用商店",
            "Name": "安装软件包",
            "Desc": "从包管理器安装软件包并把输出实时打进日志。Chocolatey 走 choco install -y --no-progress；Scoop 走 scoop install。拿不准就先按「仅预览」看要执行哪条命令。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Source",
                    "Label": "包管理器",
                    "Type": "Combo",
                    "Options": ["Chocolatey", "Scoop", "npm"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Package",
                    "Label": "包名（如 7zip / git）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 320,
                    "Browse": "",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "store-install",
            "Group": "应用商店",
            "Name": "安装精选应用（含前置检查）",
            "Desc": "按商店精选库条目安装：先检查兼容性、FOD 与 Windows 功能依赖（例如 Docker Engine 需要 Containers），再调用对应的包管理器安装，最后验证命令是否可用。不在精选库里的包名会回退成裸 choco 安装。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "AppId",
                    "Label": "应用 ID（catalog.json 的 id，如 docker-engine）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 360,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "store-queue",
            "Group": "应用商店",
            "Name": "批量安装所选应用（队列）",
            "Desc": "把多个应用按顺序装完：单个失败不会中断后面的条目，结束后把失败清单写进 state\\store-queue.json。界面的「重试失败」只重跑这些失败项。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "AppIds",
                    "Label": "应用 ID（逗号分隔，如 7zip,git）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "manifest-export",
            "Group": "应用商店",
            "Name": "导出已装软件清单",
            "Desc": "用 choco export 把本机已装软件导出成 packages.config（含版本），默认写到 reports 目录。换机器时用「导入已装软件清单」一次还原。",
            "DryRun": false,
            "Params": [
                json!({
                    "Name": "Path",
                    "Label": "导出路径（留空 = reports\\packages-时间.config）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "manifest-import",
            "Group": "应用商店",
            "Name": "导入已装软件清单",
            "Desc": "从 packages.config 还原软件（choco install <清单> -y）。依赖由 choco 自己处理；建议先按「仅预览」看要执行哪条命令。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Path",
                    "Label": "packages.config 路径",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "File",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "pkg-info",
            "Group": "应用商店",
            "Name": "查看软件包详情（只读）",
            "Desc": "等价于 choco info <包>：把标题/版本/发布时间/下载量/摘要/标签/官网/许可证/描述解析出来（解析规则按 Chocolatey 2.7.4 的实测输出写，见 lib\\GuiReady.Package.ps1）。",
            "DryRun": false,
            "Params": [
                json!({
                    "Name": "Package",
                    "Label": "包名（如 7zip）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 320,
                    "Browse": "",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "pkg-uninstall",
            "Group": "应用商店",
            "Name": "卸载软件包",
            "Desc": "从包管理器卸载软件包。Chocolatey 走 choco uninstall -y --no-progress；Scoop 走 scoop uninstall。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Source",
                    "Label": "包管理器",
                    "Type": "Combo",
                    "Options": ["Chocolatey", "Scoop", "npm"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Package",
                    "Label": "包名",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 320,
                    "Browse": "",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "runtime-status",
            "Group": "运行库",
            "Name": "运行库状态（只读）",
            "Desc": "列出内置清单里的运行时（Node / Python / Go / Java / PHP / Bun）：已装版本、当前链接、是否在机器 PATH、以及本机探测到的版本。",
            "DryRun": false,
            "Params": [],
        }),
        json!({
            "Id": "runtime-install",
            "Group": "运行库",
            "Name": "安装运行时版本",
            "Desc": "下载官方 zip（优先国内镜像）解压到 <工具目录>\\runtimes\\<语言>\\<版本>；没有 current 时自动指向新版本，并把 PATH 条目补进机器 PATH。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Lang",
                    "Label": "运行时",
                    "Type": "Combo",
                    "Options": ["Node.js", "Python", "Go", "Java (Temurin)", "PHP", "Bun"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Version",
                    "Label": "版本（留空 = 清单里最新的）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 240,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "runtime-switch",
            "Group": "运行库",
            "Name": "切换当前版本",
            "Desc": "把 <语言>\\current 这个 junction 指向指定版本，并同步机器 PATH。已经开的进程不受影响，新开的命令行才生效。",
            "DryRun": false,
            "Params": [
                json!({
                    "Name": "Lang",
                    "Label": "运行时",
                    "Type": "Combo",
                    "Options": ["Node.js", "Python", "Go", "Java (Temurin)", "PHP", "Bun"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Version",
                    "Label": "版本（已装的）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 240,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "runtime-remove",
            "Group": "运行库",
            "Name": "卸载运行时版本",
            "Desc": "删除指定版本目录；如果删的是当前版本会先摘掉 current，并把 current 改指向剩下的最新版本。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Lang",
                    "Label": "运行时",
                    "Type": "Combo",
                    "Options": ["Node.js", "Python", "Go", "Java (Temurin)", "PHP", "Bun"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Version",
                    "Label": "版本（留空 = 当前版本）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 240,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "runtime-path",
            "Group": "运行库",
            "Name": "修复运行库 PATH",
            "Desc": "把机器 PATH 里所有指向 runtimes 目录的条目重算一遍：删掉失效的，按 current 链接补上应有的条目。",
            "DryRun": false,
            "Params": [],
        }),
        json!({
            "Id": "db-status",
            "Group": "数据库",
            "Name": "数据库状态（只读）",
            "Desc": "列出内置的 PostgreSQL 版本、是否已解压、已初始化的实例（端口 / 服务状态 / 数据目录大小 / 备份数量）。",
            "DryRun": false,
            "Params": [],
        }),
        json!({
            "Id": "db-install",
            "Group": "数据库",
            "Name": "安装数据库（解压官方 zip）",
            "Desc": "下载官方 Windows zip 并解压：PostgreSQL 走 EDB binaries（databases\\postgresql\\<版本>），MySQL 8 走 dev.mysql.com（databases\\mysql\\<版本>）。不跑安装器、不写注册表。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Target",
                    "Label": "数据库与版本",
                    "Type": "Combo",
                    "Options": ["PostgreSQL 16.4-1", "PostgreSQL 17.0-1", "MySQL 8.4.3", "MySQL 8.0.40"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "db-init",
            "Group": "数据库",
            "Name": "初始化数据库实例",
            "Desc": "PostgreSQL：initdb + SCRAM 密码 + NetworkService 授权。MySQL：--initialize-insecure，再临时起 mysqld 设置 root 密码（这一步不需要管理员）。密码都用 DPAPI 加密后存进实例记录。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Target",
                    "Label": "数据库与版本",
                    "Type": "Combo",
                    "Options": ["PostgreSQL 16.4-1", "PostgreSQL 17.0-1", "MySQL 8.4.3", "MySQL 8.0.40"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Port",
                    "Label": "端口（留空 = 自动挑空闲端口）",
                    "Type": "Text",
                    "Options": [],
                    "Default": "",
                    "Width": 120,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Password",
                    "Label": "管理员密码（至少 6 位）",
                    "Type": "Password",
                    "Options": [],
                    "Default": null,
                    "Width": 240,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "db-service",
            "Group": "数据库",
            "Name": "数据库服务（注册 / 启停 / 注销）",
            "Desc": "PostgreSQL 用 pg_ctl register（账号 NetworkService），MySQL 用 mysqld --install（LocalSystem）；可启动 / 停止 / 重启 / 注销。注册与注销需要管理员。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Id",
                    "Label": "实例编号（在「数据库状态」里看，形如 pg-16.4-1-5432 / my-8.4.3-3306）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 320,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Action",
                    "Label": "操作",
                    "Type": "Combo",
                    "Options": ["注册并启动", "只注册", "启动", "停止", "重启", "注销（保留数据）", "注销并删除数据"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "db-backup",
            "Group": "数据库",
            "Name": "备份数据库实例",
            "Desc": "PostgreSQL 用 pg_dump -Fc（backup\\postgresql\\*.dump），MySQL 用 mysqldump --single-transaction（backup\\mysql\\*.sql）。密码从实例记录里 DPAPI 解出，不出现在命令行。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Id",
                    "Label": "实例编号",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 320,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Database",
                    "Label": "库名（留空 = 默认库：postgres / mysql）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 240,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "db-createdb",
            "Group": "数据库",
            "Name": "新建数据库（建库）",
            "Desc": "在指定实例上建一个空库：PostgreSQL 走 createdb（UTF8 继承模板），MySQL 走 CREATE DATABASE ... utf8mb4。库名只允许字母 / 数字 / 下划线 / 短横线。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Id",
                    "Label": "实例编号",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 320,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Database",
                    "Label": "新库名",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 240,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "db-restore",
            "Group": "数据库",
            "Name": "还原数据库（从备份文件）",
            "Desc": "PostgreSQL 用 pg_restore --clean --if-exists 还原 .dump；MySQL 用 mysql < .sql 导入。注意：会覆盖目标库里同名对象，生产库请先备份。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Id",
                    "Label": "实例编号",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 320,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "File",
                    "Label": "备份文件（.dump / .sql）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "File",
                    "Req": false
                }),
                json!({
                    "Name": "Database",
                    "Label": "目标库名（PostgreSQL 留空 = postgres；MySQL 留空 = 按备份里的库名）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 320,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "role-status",
            "Group": "角色与功能",
            "Name": "角色/功能状态（只读）",
            "Desc": "探测本机能不能管角色与功能（ServerManager / DISM / 管理员 / 系统类型），并在可用时列出已安装的角色与未安装的角色。客户端 Windows 上会说明「不适用」并指向按需功能。",
            "DryRun": false,
            "Params": [],
        }),
        json!({
            "Id": "role-install",
            "Group": "角色与功能",
            "Name": "安装角色/功能",
            "Desc": "等价于 Install-WindowsFeature -Name <名称>。会先按 DependsOn 递归展开依赖、把未安装的依赖先装好（依赖自动补齐）；默认不包含管理工具 —— Server Core 上装了 MMC 管理单元也用不了，管理工具建议装在管理端的 RSAT 上。安装可能需要重启，是否需要会写进日志。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Name",
                    "Label": "角色/功能名称（如 Web-Server / DNS / Hyper-V）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 360,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "WithManagementTools",
                    "Label": "同时包含管理工具（-IncludeManagementTools）",
                    "Type": "Check",
                    "Options": [],
                    "Default": false,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "role-batch-install",
            "Group": "角色与功能",
            "Name": "批量安装角色/功能（队列）",
            "Desc": "多个角色/功能按「依赖在前」的顺序依次安装：依赖自动补齐，单个失败不中断后面的条目。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Names",
                    "Label": "角色/功能名称（逗号分隔，如 DNS,DHCP）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "WithManagementTools",
                    "Label": "同时包含管理工具（-IncludeManagementTools）",
                    "Type": "Check",
                    "Options": [],
                    "Default": false,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "role-remove",
            "Group": "角色与功能",
            "Name": "移除角色/功能",
            "Desc": "等价于 Uninstall-WindowsFeature -Name <名称>（不带 -Restart，是否重启由你决定）。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Name",
                    "Label": "角色/功能名称",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 360,
                    "Browse": "",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "role-batch-remove",
            "Group": "角色与功能",
            "Name": "批量移除角色/功能",
            "Desc": "多个角色/功能依次移除，单个失败不中断（被其它角色依赖时会失败，属于预期）。不带 -Restart。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Names",
                    "Label": "角色/功能名称（逗号分隔）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "monitor-snapshot",
            "Group": "监控与诊断",
            "Name": "系统快照（只读）",
            "Desc": "一次采集 CPU / 内存 / 磁盘 / 关键服务 / 占内存最多的进程 / 最近的系统错误与警告事件。全只读，不改系统。",
            "DryRun": false,
            "Params": [],
        }),
        json!({
            "Id": "monitor-service",
            "Group": "监控与诊断",
            "Name": "服务控制（启动 / 停止 / 重启）",
            "Desc": "控制单个 Windows 服务，做完会复核一次真实状态（Start-Service 返回不代表服务真起来了）。填的是服务名而不是显示名，例如 WinRM / LanmanServer / TermService。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Name",
                    "Label": "服务名（如 WinRM）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 280,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Action",
                    "Label": "操作",
                    "Type": "Combo",
                    "Options": ["启动", "停止", "重启"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "security-audit",
            "Group": "安全与合规",
            "Name": "安全基线审计（只读）",
            "Desc": "只做「能在本机直接验证」的 10 项：防火墙、Defender 实时保护、UAC、SMBv1、来宾账户、管理员组成员、网络共享、RDP 与 NLA、本地密码与锁定策略、最近 24 小时的登录失败。每项都带原始证据。",
            "DryRun": false,
            "Params": [],
        }),
        json!({
            "Id": "selfcheck",
            "Group": "安全与合规",
            "Name": "本工具完整性自检（只读）",
            "Desc": "检查本工具自身：安装目录是否只有管理员能写、文件是否与发布清单（manifest.sha256）一致、脚本签名是否有效。回答的是\"我手上这份工具被人改过没有\"。",
            "DryRun": false,
            "Params": [],
        }),
        json!({
            "Id": "security-fix",
            "Group": "安全与合规",
            "Name": "安全基线一键修复（只修安全可逆的项）",
            "Desc": "只处理白名单里的项：打开防火墙、打开 Defender 实时保护、关闭 SMBv1、禁用来宾账户、开启 RDP 的 NLA、收紧本地密码与锁定策略。改 UAC、删管理员这类可能把人锁在门外的项只给建议，不代改。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Fix",
                    "Label": "要修复的项",
                    "Type": "Combo",
                    "Options": ["打开 Windows 防火墙（三个配置文件）", "打开 Defender 实时保护", "关闭 SMBv1 协议", "禁用来宾账户（Guest）", "开启远程桌面的 NLA", "收紧本地密码与锁定策略"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "dsh-status",
            "Group": "AI 辅助",
            "Name": "DeepSeek Harness 依赖检查（只读）",
            "Desc": "检查 Node.js / pnpm / dsh CLI / dsh-TUI / DEEPSEEK_API_KEY，并**真的问一次 npm** 这两个包存不存在（包名以 npm 的回答为准，不照抄文档）。",
            "DryRun": false,
            "Params": [],
        }),
        json!({
            "Id": "dsh-install",
            "Group": "AI 辅助",
            "Name": "安装 dsh-TUI 依赖",
            "Desc": "npm install -g pnpm，再 npm install -g @deepseek-ai/dsh @deepseek-harness-tui/dsh-tui，输出原样进日志；装完复核命令是否可用（刚装完当前进程 PATH 可能没刷新，会走回退路径）。不会碰你的 API Key。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "SkipPnpm",
                    "Label": "跳过 pnpm（已经装过）",
                    "Type": "Check",
                    "Options": [],
                    "Default": false,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "dsh-launch",
            "Group": "AI 辅助",
            "Name": "启动 dsh-TUI",
            "Desc": "在独立的控制台窗口里启动 dsh-TUI（交互式 TUI 需要真控制台）。没设 DEEPSEEK_API_KEY 时会先提醒。",
            "DryRun": false,
            "Params": [
                json!({
                    "Name": "Resume",
                    "Label": "恢复上次会话（--resume）",
                    "Type": "Check",
                    "Options": [],
                    "Default": false,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "session-status",
            "Group": "会话与登录",
            "Name": "查看 RDP / 会话 / UAC / .NET 状态",
            "Desc": "一次看全会话列表、UAC 是否会拦提权、已装 .NET 框架、RDP 监听情况。",
            "DryRun": false,
            "Params": [],
        }),
        json!({
            "Id": "rdp-fix",
            "Group": "会话与登录",
            "Name": "远程会话一键修复",
            "Desc": "启用 RDP、关闭 WDDM 强制驱动（解决远程会话黑屏）。执行会断开当前 RDP 连接。",
            "DryRun": true,
            "Params": [],
        }),
        json!({
            "Id": "reboot",
            "Group": "会话与登录",
            "Name": "重启服务器（延时，可取消）",
            "Desc": "shutdown /r /t <延时> /f。所有会话会断开；延时期间可在命令行执行 shutdown /a 取消。角色安装后需要重启时，角色页会自动出现这个入口。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "DelaySec",
                    "Label": "延时（秒，默认 20，最小 5）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 120,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "reboot-cancel",
            "Group": "会话与登录",
            "Name": "取消已计划的重启",
            "Desc": "等价于 shutdown /a：取消由本工具或其它程序排定的延时重启。",
            "DryRun": false,
            "Params": [],
        }),
        json!({
            "Id": "autologon-status",
            "Group": "会话与登录",
            "Name": "开机自动登录：查看状态",
            "Desc": "看是否启用了自动登录、密码存在哪里（LSA 机密 / 注册表明文）、AutoLogonCount 是否会把它弄失效。",
            "DryRun": false,
            "Params": [],
        }),
        json!({
            "Id": "autologon-enable",
            "Group": "会话与登录",
            "Name": "开机自动登录：启用",
            "Desc": "重启后自动登录指定账户，从而自动建立用户会话（无头场景下 GUI 程序才有地方显示，阶段 B 的 WTSQueryUserToken 也才有令牌）。默认用 LSA 机密存密码，不写注册表明文。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "User",
                    "Label": "要自动登录的账户名",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 260,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Domain",
                    "Label": "域 / 计算机名（空=本机名）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 260,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Password",
                    "Label": "密码",
                    "Type": "Password",
                    "Options": [],
                    "Default": null,
                    "Width": 260,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Count",
                    "Label": "自动登录次数（0=每次都自动登录）",
                    "Type": "Text",
                    "Options": [],
                    "Default": "0",
                    "Width": 220,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Method",
                    "Label": "密码存储方式",
                    "Type": "Combo",
                    "Options": ["LSA 机密（推荐，不写注册表明文）", "注册表明文（KB324737 方式，可被远程读取）"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "autologon-disable",
            "Group": "会话与登录",
            "Name": "开机自动登录：关闭",
            "Desc": "设置 AutoAdminLogon=0，删除注册表里的 DefaultPassword 与 AutoLogonCount，并删除 LSA 机密。",
            "DryRun": true,
            "Params": [],
        }),
        json!({
            "Id": "login-shell",
            "Group": "会话与登录",
            "Name": "设置登录 Shell（cmd / 自动进 sconfig / 恢复原值）",
            "Desc": "改 Winlogon 的 Shell 值。cmd.exe = 登录后是命令行；自动进 sconfig = 登录后直接进 Server Core 配置菜单（Server Core 原生行为，靠 servercoreshelllaunch.bat 拉起）。写入前会自动备份（backup\\shell-*，reg export），可用「恢复原值」回退。注意：Server Core 上把 Shell 设成 explorer.exe 会导致从 sconfig 选“退出到命令行”之后黑屏/什么都没有。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Mode",
                    "Label": "登录 Shell",
                    "Type": "Combo",
                    "Options": ["自动进 sconfig（Server Core 原生）", "cmd.exe（登录后命令行）", "恢复原值（从备份导入）", "启动器（旧版小面板）", "explorer.exe（仅带桌面体验的系统）"],
                    "Default": null,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "persistent-run",
            "Group": "使用与工具",
            "Name": "持久化启动程序（计划任务）",
            "Desc": "用 SYSTEM 计划任务启动程序，这样进程不会随远程会话断开而被杀掉。守护进程/服务类程序用这个。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Path",
                    "Label": "程序 exe 路径",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "File",
                    "Req": true
                }),
                json!({
                    "Name": "Name",
                    "Label": "任务名称（空=用文件名）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 300,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Args",
                    "Label": "启动参数（空=用档案推荐参数）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "WorkDir",
                    "Label": "工作目录（可空）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 420,
                    "Browse": "Folder",
                    "Req": false
                }),
                json!({
                    "Name": "AtStartup",
                    "Label": "同时设为开机自启",
                    "Type": "Check",
                    "Options": [],
                    "Default": false,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "wac-status",
            "Group": "Windows Admin Center",
            "Name": "状态检查与访问地址",
            "Desc": "检查 WAC 是否安装、版本、服务、端口、证书、防火墙与连通性，并给出浏览器访问地址。注意入口是 /shell/，登录页返回 403 是正常现象。",
            "DryRun": false,
            "Params": [],
        }),
        json!({
            "Id": "wac-install",
            "Group": "Windows Admin Center",
            "Name": "一键安装并自动配置",
            "Desc": "自动识别安装包类型（经典 MSI 用 msiexec+SME_ 参数；v2 用 Inno 的 /VERYSILENT），装完自动配防火墙、设服务自启并验证 /shell/ 可达。本地没有安装包时会从官方地址自动下载。安装会重启 WinRM，所以通过 SYSTEM 计划任务执行。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "InstallerPath",
                    "Label": "安装包路径（留空则自动找，找不到就自动下载）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 480,
                    "Browse": "Any",
                    "Req": false
                }),
                json!({
                    "Name": "Port",
                    "Label": "端口（v2 快速设置固定 443）",
                    "Type": "Text",
                    "Options": [],
                    "Default": "443",
                    "Width": 120,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Force",
                    "Label": "已安装时也强制覆盖安装",
                    "Type": "Check",
                    "Options": [],
                    "Default": false,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "NoDownload",
                    "Label": "不自动下载（离线 / 内网环境用）",
                    "Type": "Check",
                    "Options": [],
                    "Default": false,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "SkipFirewall",
                    "Label": "跳过防火墙配置",
                    "Type": "Check",
                    "Options": [],
                    "Default": false,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "NoAutoStart",
                    "Label": "不设为自动启动",
                    "Type": "Check",
                    "Options": [],
                    "Default": false,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "SkipVerify",
                    "Label": "跳过安装后验证",
                    "Type": "Check",
                    "Options": [],
                    "Default": false,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "wac-service",
            "Group": "Windows Admin Center",
            "Name": "服务控制（启动 / 停止 / 重启 / 设为自启）",
            "Desc": "控制 WindowsAdminCenter 服务。服务停止后 Web 界面即不可访问。",
            "DryRun": false,
            "Params": [
                json!({
                    "Name": "Action",
                    "Label": "操作",
                    "Type": "Combo",
                    "Options": ["重启服务", "启动服务", "停止服务", "设为自动启动"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "wac-open",
            "Group": "Windows Admin Center",
            "Name": "打开 WAC 界面",
            "Desc": "在本机浏览器打开 WAC。Server Core 没有浏览器时会列出可用访问地址。",
            "DryRun": false,
            "Params": [
                json!({
                    "Name": "Url",
                    "Label": "访问地址（留空用本机默认）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 420,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "file-mkdir",
            "Group": "文件与日志",
            "Name": "新建文件夹",
            "Desc": "在指定目录下新建一个文件夹。名称不能包含路径分隔符，避免借\"名称\"跳到别的目录。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Path",
                    "Label": "所在目录（绝对路径）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Name",
                    "Label": "新文件夹名称",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 260,
                    "Browse": "",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "file-rename",
            "Group": "文件与日志",
            "Name": "重命名",
            "Desc": "重命名文件或文件夹。只改名称，不改变所在目录。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Path",
                    "Label": "要重命名的路径",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "NewName",
                    "Label": "新名称",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 260,
                    "Browse": "",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "file-delete",
            "Group": "文件与日志",
            "Name": "删除",
            "Desc": "删除文件或文件夹。非空文件夹必须勾选递归；盘符根和系统关键目录本身会被拒绝。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Path",
                    "Label": "要删除的路径",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Recurse",
                    "Label": "递归删除非空文件夹",
                    "Type": "Check",
                    "Options": [],
                    "Default": false,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "file-save",
            "Group": "文件与日志",
            "Name": "保存文本文件",
            "Desc": "把文本写入指定文件（原子替换）。目标不存在时要求上级目录已存在；原文件有 UTF-8 BOM 会保留。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Path",
                    "Label": "文件路径",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Text",
                    "Label": "文件内容",
                    "Type": "Multi",
                    "Options": [],
                    "Default": null,
                    "Width": 0,
                    "Browse": "",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "file-copy",
            "Group": "文件与日志",
            "Name": "复制到",
            "Desc": "复制文件或文件夹。目标是已存在目录时复制到该目录下；禁止把目录复制到自身或子目录。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Path",
                    "Label": "源路径",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Destination",
                    "Label": "目标路径或目标目录",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Overwrite",
                    "Label": "目标已存在时覆盖",
                    "Type": "Check",
                    "Options": [],
                    "Default": false,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "file-move",
            "Group": "文件与日志",
            "Name": "移动到",
            "Desc": "移动文件或文件夹（跨盘由系统复制后删除）。目标是已存在目录时移动进该目录。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Path",
                    "Label": "源路径",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Destination",
                    "Label": "目标路径或目标目录",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Overwrite",
                    "Label": "目标已存在时覆盖",
                    "Type": "Check",
                    "Options": [],
                    "Default": false,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "file-compress",
            "Group": "文件与日志",
            "Name": "压缩为 ZIP",
            "Desc": "把文件或文件夹压缩成 ZIP。目标留空时在同级生成同名 .zip；压缩包不能放进被压缩目录内。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Path",
                    "Label": "要压缩的路径",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Destination",
                    "Label": "压缩包路径（留空自动命名）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "file-expand",
            "Group": "文件与日志",
            "Name": "解压 ZIP",
            "Desc": "解压 ZIP 到指定目录。逐项校验路径，压缩包里的 ..\\ 条目会被拒绝（防目录穿越）。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Path",
                    "Label": "ZIP 文件路径",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Destination",
                    "Label": "解压到（目录）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Overwrite",
                    "Label": "覆盖同名文件",
                    "Type": "Check",
                    "Options": [],
                    "Default": false,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "log-export",
            "Group": "文件与日志",
            "Name": "导出日志",
            "Desc": "按源 / 级别 / 时间范围 / 关键词读取日志并导出为 CSV 或文本。事件日志与工具文件日志都支持。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Source",
                    "Label": "日志源（event:System 或 file:完整路径）",
                    "Type": "Text",
                    "Options": [],
                    "Default": "event:System",
                    "Width": 420,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Level",
                    "Label": "级别",
                    "Type": "Combo",
                    "Options": ["全部", "错误", "警告", "信息"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Since",
                    "Label": "时间范围",
                    "Type": "Combo",
                    "Options": ["1 小时", "6 小时", "24 小时", "7 天", "30 天", "全部"],
                    "Default": 3,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Keyword",
                    "Label": "关键词（可空）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 300,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Path",
                    "Label": "导出文件路径（绝对路径）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Format",
                    "Label": "格式",
                    "Type": "Combo",
                    "Options": ["CSV", "文本"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "backup-export",
            "Group": "配置备份",
            "Name": "导出配置备份（ZIP）",
            "Desc": "把用户档案、受管程序清单、流程状态与角色缓存打包成 ZIP（含 manifest.json，不含口令与日志）。留空时存到 backup\\config-<时间戳>.zip。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Destination",
                    "Label": "备份包路径（留空自动命名）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "backup-import",
            "Group": "配置备份",
            "Name": "从配置备份恢复",
            "Desc": "从本工具生成的 ZIP 恢复配置。只接受 manifest.json 清单内的固定路径；恢复前会把现有文件另存到 backup\\config-restore-<时间戳>。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Path",
                    "Label": "备份包路径（.zip）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "File",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "remote-run",
            "Group": "远程运维",
            "Name": "远程批量执行命令",
            "Desc": "把一段 PowerShell 命令分别送到多台主机执行，逐机留结果；主机留空表示全部启用的主机。凭据使用主机清单里保存的 DPAPI 凭据。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Hosts",
                    "Label": "主机（Id/名称/地址，逗号分隔；留空=全部启用）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Command",
                    "Label": "要执行的 PowerShell 命令",
                    "Type": "Multi",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "TimeoutSec",
                    "Label": "每台超时秒数（10-1800）",
                    "Type": "Text",
                    "Options": [],
                    "Default": "120",
                    "Width": 120,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "ContinueOnError",
                    "Label": "某台失败后继续执行其它主机",
                    "Type": "Check",
                    "Options": [],
                    "Default": true,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "guard-add",
            "Group": "守护与计划",
            "Name": "添加进程守护（崩溃自动拉起）",
            "Desc": "登记一个程序，并注册每 N 分钟检查一次的计划任务：进程不在就用原参数拉起；连续启动失败按 15→30→60→120→240→300 秒退避，不会疯狂重试。用户会话模式下任务只在该用户登录时跑（GUI 程序才看得见）；后台服务请选 SYSTEM。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Name",
                    "Label": "名称（例如 Minecraft 服务端）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 320,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Exe",
                    "Label": "程序路径（exe）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "File",
                    "Req": true
                }),
                json!({
                    "Name": "Args",
                    "Label": "启动参数（可空）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 480,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "WorkDir",
                    "Label": "工作目录（留空 = exe 所在目录）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 480,
                    "Browse": "Folder",
                    "Req": false
                }),
                json!({
                    "Name": "IntervalMin",
                    "Label": "检查间隔（分钟，最小 1）",
                    "Type": "Text",
                    "Options": [],
                    "Default": "1",
                    "Width": 120,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "DelaySec",
                    "Label": "启动失败退避基数（秒）",
                    "Type": "Text",
                    "Options": [],
                    "Default": "15",
                    "Width": 120,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "RunAs",
                    "Label": "运行身份",
                    "Type": "Combo",
                    "Options": ["当前登录用户（交互会话）", "系统账户 SYSTEM（无窗口）"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "guard-check",
            "Group": "守护与计划",
            "Name": "立即检查守护进程",
            "Desc": "马上按守护规则检查一次（进程在 = 放行；不在 = 拉起或进入退避）。留空编号表示全部检查。计划任务每 N 分钟跑的就是这一步。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Id",
                    "Label": "守护编号（留空 = 全部）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 260,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "guard-toggle",
            "Group": "守护与计划",
            "Name": "启用 / 暂停守护",
            "Desc": "暂停只是停掉对应的计划任务（ScmOps-Guard-*），守护记录与参数都保留，随时可以再启用。",
            "DryRun": false,
            "Params": [
                json!({
                    "Name": "Id",
                    "Label": "守护编号",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 260,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Enabled",
                    "Label": "操作",
                    "Type": "Combo",
                    "Options": ["启用", "暂停"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "guard-remove",
            "Group": "守护与计划",
            "Name": "删除进程守护",
            "Desc": "删除守护记录并注销对应计划任务（不会动被守护的程序本身）。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Id",
                    "Label": "守护编号",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 260,
                    "Browse": "",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "plan-add",
            "Group": "守护与计划",
            "Name": "添加计划任务（动作链）",
            "Desc": "按间隔、每天或每周定时，依次执行一串已有动作（用分号分隔，例如 reboot;backup-export）。每一步都走正常的动作执行器，任务记录与审计照常落盘。动作链里的动作请用不需要额外参数的那些。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Name",
                    "Label": "名称",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 320,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Chain",
                    "Label": "动作链（动作 Id，; 分隔）",
                    "Type": "Text",
                    "Options": [],
                    "Default": "backup-export",
                    "Width": 520,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Schedule",
                    "Label": "频率",
                    "Type": "Combo",
                    "Options": ["按间隔重复", "每天定时", "每周定时"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "IntervalMin",
                    "Label": "间隔（分钟）",
                    "Type": "Text",
                    "Options": [],
                    "Default": "60",
                    "Width": 120,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Time",
                    "Label": "执行时间（HH:mm）",
                    "Type": "Text",
                    "Options": [],
                    "Default": "03:00",
                    "Width": 120,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Weekday",
                    "Label": "每周几（仅「每周定时」用）",
                    "Type": "Combo",
                    "Options": ["周一", "周二", "周三", "周四", "周五", "周六", "周日"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "RunAs",
                    "Label": "运行身份",
                    "Type": "Combo",
                    "Options": ["当前登录用户（交互会话）", "系统账户 SYSTEM（无窗口）"],
                    "Default": 2,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "plan-run",
            "Group": "守护与计划",
            "Name": "立即执行计划",
            "Desc": "不管排期，马上按动作链跑一遍（用于验证配置对不对）。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Id",
                    "Label": "计划编号",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 260,
                    "Browse": "",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "plan-toggle",
            "Group": "守护与计划",
            "Name": "启用 / 暂停计划",
            "Desc": "暂停只停计划任务，记录保留。",
            "DryRun": false,
            "Params": [
                json!({
                    "Name": "Id",
                    "Label": "计划编号",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 260,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Enabled",
                    "Label": "操作",
                    "Type": "Combo",
                    "Options": ["启用", "暂停"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "plan-remove",
            "Group": "守护与计划",
            "Name": "删除计划任务",
            "Desc": "删除计划记录并注销对应的计划任务（ScmOps-Plan-*）。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Id",
                    "Label": "计划编号",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 260,
                    "Browse": "",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "backup-add",
            "Group": "备份与巡检",
            "Name": "添加目录备份（保留 N 份）",
            "Desc": "把源目录打包成 <名称>-<时间戳>.zip（或整目录复制）放到目标目录，每天定时执行，并只保留最新 N 份。目标目录不能放在源目录里面。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Name",
                    "Label": "名称",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 320,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Source",
                    "Label": "源目录",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 480,
                    "Browse": "Folder",
                    "Req": true
                }),
                json!({
                    "Name": "Target",
                    "Label": "备份存放目录",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 480,
                    "Browse": "Folder",
                    "Req": true
                }),
                json!({
                    "Name": "BackupMode",
                    "Label": "方式",
                    "Type": "Combo",
                    "Options": ["zip（压缩包）", "copy（整目录复制）"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Keep",
                    "Label": "保留份数",
                    "Type": "Text",
                    "Options": [],
                    "Default": "3",
                    "Width": 120,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Time",
                    "Label": "每天执行时间（HH:mm）",
                    "Type": "Text",
                    "Options": [],
                    "Default": "02:00",
                    "Width": 120,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "RunAs",
                    "Label": "运行身份",
                    "Type": "Combo",
                    "Options": ["当前登录用户（交互会话）", "系统账户 SYSTEM（无窗口）"],
                    "Default": 2,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "backup-run",
            "Group": "备份与巡检",
            "Name": "立即执行目录备份",
            "Desc": "马上按备份任务跑一次，并按保留策略清理旧包。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Id",
                    "Label": "备份编号",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 260,
                    "Browse": "",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "backup-remove",
            "Group": "备份与巡检",
            "Name": "删除目录备份任务",
            "Desc": "删除备份记录并注销计划任务；已经生成的备份文件不会被删除。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Id",
                    "Label": "备份编号",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 260,
                    "Browse": "",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "patrol-add",
            "Group": "备份与巡检",
            "Name": "添加端口巡检目标",
            "Desc": "登记一组要盯的端口（可填主机名/IP + 端口列表）。本机端口会顺便显示监听进程。巡检不排期，需要时点「巡检一次」。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Name",
                    "Label": "名称",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 320,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Host",
                    "Label": "主机（留空 = 127.0.0.1）",
                    "Type": "Text",
                    "Options": [],
                    "Default": "127.0.0.1",
                    "Width": 260,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Ports",
                    "Label": "端口（逗号分隔，例如 80,443,3389）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 320,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "TimeoutMs",
                    "Label": "单端口超时（毫秒）",
                    "Type": "Text",
                    "Options": [],
                    "Default": "1500",
                    "Width": 120,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "patrol-run",
            "Group": "备份与巡检",
            "Name": "巡检端口",
            "Desc": "逐个端口做一次 TCP 连接（带超时），本机端口额外查监听进程；结果写回巡检记录。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Id",
                    "Label": "巡检编号",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 260,
                    "Browse": "",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "patrol-remove",
            "Group": "备份与巡检",
            "Name": "删除巡检目标",
            "Desc": "只删除登记项，不影响任何服务。",
            "DryRun": false,
            "Params": [
                json!({
                    "Name": "Id",
                    "Label": "巡检编号",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 260,
                    "Browse": "",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "download-add",
            "Group": "下载队列",
            "Name": "添加下载（BITS 后台传输）",
            "Desc": "用 Windows 自带的 BITS 后台传输下载 http/https 文件：断点续传、可暂停、关掉界面也继续。默认存到 payload\\downloads。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Url",
                    "Label": "下载地址（http / https）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Folder",
                    "Label": "保存目录（留空 = payload\\downloads）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 480,
                    "Browse": "Folder",
                    "Req": false
                }),
                json!({
                    "Name": "FileName",
                    "Label": "另存文件名（留空 = 用 URL 里的文件名）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 320,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "download-pause",
            "Group": "下载队列",
            "Name": "暂停下载",
            "Desc": "暂停一条 BITS 传输；已下载的部分保留，继续时接着下。",
            "DryRun": false,
            "Params": [
                json!({
                    "Name": "Id",
                    "Label": "下载编号",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 260,
                    "Browse": "",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "download-resume",
            "Group": "下载队列",
            "Name": "继续下载",
            "Desc": "继续被暂停的 BITS 传输。",
            "DryRun": false,
            "Params": [
                json!({
                    "Name": "Id",
                    "Label": "下载编号",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 260,
                    "Browse": "",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "download-complete",
            "Group": "下载队列",
            "Name": "收尾下载（完成）",
            "Desc": "对「已完成（待收尾）」的 BITS 任务做 Complete，文件正式落地并移出队列。",
            "DryRun": false,
            "Params": [
                json!({
                    "Name": "Id",
                    "Label": "下载编号",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 260,
                    "Browse": "",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "download-cancel",
            "Group": "下载队列",
            "Name": "取消下载",
            "Desc": "取消 BITS 传输并从队列里移除（未完成的临时文件会被清掉）。",
            "DryRun": false,
            "Params": [
                json!({
                    "Name": "Id",
                    "Label": "下载编号",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 260,
                    "Browse": "",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "download-remove",
            "Group": "下载队列",
            "Name": "从队列移除（保留文件）",
            "Desc": "只把记录从队列里拿掉；已经下载到磁盘的文件保留。",
            "DryRun": false,
            "Params": [
                json!({
                    "Name": "Id",
                    "Label": "下载编号",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 260,
                    "Browse": "",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "update-check",
            "Group": "Windows 更新",
            "Name": "检查可用更新",
            "Desc": "用系统自带的 Windows Update COM 接口在线检查（不依赖 PSWindowsUpdate）。可能要几十秒；组策略指向 WSUS 时走同一个入口。",
            "DryRun": false,
            "Params": [],
        }),
        json!({
            "Id": "update-install",
            "Group": "Windows 更新",
            "Name": "安装更新",
            "Desc": "下载并安装选中的更新（编号来自「检查可用更新」），也可以全装。安装可能触发重启；工具不会自动重启，只会在日志里提示。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Indexes",
                    "Label": "更新编号（逗号分隔，例如 0,2）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 320,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "All",
                    "Label": "安装全部可用更新",
                    "Type": "Check",
                    "Options": [],
                    "Default": false,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "update-history",
            "Group": "Windows 更新",
            "Name": "已安装更新（历史）",
            "Desc": "读取已安装的补丁（Get-HotFix），按安装日期倒序，最多 30 条。",
            "DryRun": false,
            "Params": [],
        }),
        json!({
            "Id": "update-auto",
            "Group": "Windows 更新",
            "Name": "设置自动更新",
            "Desc": "写 Windows Update 的 AU 策略：自动下载并安装 / 仅通知 / 自动下载手动安装 / 关闭。改完会回读一次。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Mode",
                    "Label": "自动更新策略",
                    "Type": "Combo",
                    "Options": ["自动下载并安装（推荐服务器）", "自动下载，手动安装", "仅通知，由管理员安装", "关闭自动更新"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "net-status",
            "Group": "网络配置",
            "Name": "网络状态（网卡 / IP / 网关 / DNS）",
            "Desc": "列出所有网卡的 IP、网关、DNS、DHCP 状态与默认路由。只读。",
            "DryRun": false,
            "Params": [],
        }),
        json!({
            "Id": "net-set-ip",
            "Group": "网络配置",
            "Name": "设置 IP / DNS（可能断开远程连接）",
            "Desc": "把指定网卡切换为 DHCP 或静态地址。改之前会先把当前配置存到 backup\\；远程操作时改错地址会立刻断线，请确认你还有其它入口。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Adapter",
                    "Label": "网卡名（如 Ethernet）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 260,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Dhcp",
                    "Label": "使用 DHCP（勾上则忽略下面的地址）",
                    "Type": "Check",
                    "Options": [],
                    "Default": false,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Ip",
                    "Label": "IP 地址",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 200,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "PrefixLength",
                    "Label": "子网前缀长度（24 = 255.255.255.0）",
                    "Type": "Text",
                    "Options": [],
                    "Default": "24",
                    "Width": 120,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Gateway",
                    "Label": "默认网关（可空）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 200,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Dns",
                    "Label": "DNS 服务器（逗号分隔，可空）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 320,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "net-adapter",
            "Group": "网络配置",
            "Name": "网卡启用 / 禁用 / 重启",
            "Desc": "对指定网卡做启用、禁用或重启。禁用正在使用的网卡会让远程会话断开。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Adapter",
                    "Label": "网卡名",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 260,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Action",
                    "Label": "操作",
                    "Type": "Combo",
                    "Options": ["启用", "禁用", "重启"],
                    "Default": 3,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "net-dns-test",
            "Group": "网络配置",
            "Name": "DNS 解析测试",
            "Desc": "解析一个域名，可指定 DNS 服务器；输出记录类型、值与耗时。",
            "DryRun": false,
            "Params": [
                json!({
                    "Name": "Name",
                    "Label": "域名（如 www.microsoft.com）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 320,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Server",
                    "Label": "DNS 服务器（留空 = 系统默认）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 220,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "net-routes",
            "Group": "网络配置",
            "Name": "路由表",
            "Desc": "列出本机路由（最多 60 条）：目标网段、下一跳、接口与 metric。只读。",
            "DryRun": false,
            "Params": [],
        }),
        json!({
            "Id": "account-status",
            "Group": "本地账户",
            "Name": "本地用户（只读）",
            "Desc": "列出本地用户、启用状态、最近登录、所属组。",
            "DryRun": false,
            "Params": [],
        }),
        json!({
            "Id": "account-groups",
            "Group": "本地账户",
            "Name": "本地组（只读）",
            "Desc": "列出本地组与成员。",
            "DryRun": false,
            "Params": [],
        }),
        json!({
            "Id": "account-add",
            "Group": "本地账户",
            "Name": "新建本地用户",
            "Desc": "创建本地用户并可选加入组（多个组用逗号分隔）。密码只在本进程内使用，不写日志。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Name",
                    "Label": "用户名",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 220,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Password",
                    "Label": "密码（至少 6 位）",
                    "Type": "Password",
                    "Options": [],
                    "Default": null,
                    "Width": 260,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Description",
                    "Label": "描述（可空）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 320,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Groups",
                    "Label": "加入组（如 Administrators, Remote Desktop Users）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 420,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "account-update",
            "Group": "本地账户",
            "Name": "修改本地用户（启停 / 改密 / 组）",
            "Desc": "启用或禁用用户、重设密码、改描述、调整所属组。留空的项目保持不动。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Name",
                    "Label": "用户名",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 220,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Enabled",
                    "Label": "启用状态",
                    "Type": "Combo",
                    "Options": ["保持不变", "启用", "禁用"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Password",
                    "Label": "新密码（留空不改）",
                    "Type": "Password",
                    "Options": [],
                    "Default": null,
                    "Width": 260,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Description",
                    "Label": "新描述（留空不改）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 320,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Groups",
                    "Label": "新的组列表（留空不改；逗号分隔）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 420,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "account-remove",
            "Group": "本地账户",
            "Name": "删除本地用户",
            "Desc": "删除本地用户。会挡住两种危险情况：当前正在使用的账户、最后一个可用的管理员。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Name",
                    "Label": "用户名",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 220,
                    "Browse": "",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "session-list",
            "Group": "本地账户",
            "Name": "登录会话（只读）",
            "Desc": "读取当前登录会话（quser）。没有交互会话时退回 Win32_ComputerSystem。",
            "DryRun": false,
            "Params": [],
        }),
        json!({
            "Id": "service-status",
            "Group": "服务管理",
            "Name": "服务列表（只读）",
            "Desc": "列出全部服务及状态、启动类型、运行账户；可按名称/显示名过滤。",
            "DryRun": false,
            "Params": [
                json!({
                    "Name": "Filter",
                    "Label": "过滤关键词（可空）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 240,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "service-action",
            "Group": "服务管理",
            "Name": "服务启停 / 重启",
            "Desc": "对一组服务执行启动 / 停止 / 重启 / 暂停 / 继续（逗号分隔）。系统关键服务（RpcSs 等）会被跳过。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Names",
                    "Label": "服务名（逗号分隔）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 420,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Action",
                    "Label": "操作",
                    "Type": "Combo",
                    "Options": ["启动", "停止", "重启", "暂停", "继续"],
                    "Default": 3,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "service-startup",
            "Group": "服务管理",
            "Name": "设置服务启动类型",
            "Desc": "把一组服务设为自动 / 自动（延迟）/ 手动 / 禁用，改完回读。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Names",
                    "Label": "服务名（逗号分隔）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 420,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Mode",
                    "Label": "启动类型",
                    "Type": "Combo",
                    "Options": ["自动", "自动（延迟启动）", "手动", "禁用"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "service-recovery",
            "Group": "服务管理",
            "Name": "设置服务失败恢复",
            "Desc": "服务崩溃后自动重启（sc.exe failure）。默认第一次失败 1 分钟后重启，1 天重置计数。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Names",
                    "Label": "服务名（逗号分隔）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 420,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "RestartMinutes",
                    "Label": "失败后等待分钟数",
                    "Type": "Text",
                    "Options": [],
                    "Default": "1",
                    "Width": 120,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "ResetDays",
                    "Label": "计数重置天数",
                    "Type": "Text",
                    "Options": [],
                    "Default": "1",
                    "Width": 120,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "service-detail",
            "Group": "服务管理",
            "Name": "服务详情（依赖 / 失败策略）",
            "Desc": "查看单个服务的路径、账户、依赖与被依赖、失败恢复配置。只读。",
            "DryRun": false,
            "Params": [
                json!({
                    "Name": "Name",
                    "Label": "服务名",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 240,
                    "Browse": "",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "firewall-status",
            "Group": "防火墙",
            "Name": "防火墙规则（只读）",
            "Desc": "列出防火墙规则（默认入站，最多 300 条）与三个配置文件的开关状态。需要管理员。",
            "DryRun": false,
            "Params": [
                json!({
                    "Name": "Direction",
                    "Label": "方向",
                    "Type": "Combo",
                    "Options": ["入站", "出站", "全部"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Filter",
                    "Label": "关键词过滤（可空）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 240,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "firewall-open-port",
            "Group": "防火墙",
            "Name": "开放端口（新建入站规则）",
            "Desc": "新建一条入站放行规则（TCP/UDP，可指定来源地址）。只放行端口，不会关闭防火墙。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Name",
                    "Label": "规则名",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 280,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Port",
                    "Label": "端口（逗号分隔）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 220,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Protocol",
                    "Label": "协议",
                    "Type": "Combo",
                    "Options": ["TCP", "UDP"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "RuleAction",
                    "Label": "动作",
                    "Type": "Combo",
                    "Options": ["允许", "阻止"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Profile",
                    "Label": "配置文件",
                    "Type": "Combo",
                    "Options": ["Any", "Domain", "Private", "Public"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "RemoteAddress",
                    "Label": "来源地址（默认 Any）",
                    "Type": "Text",
                    "Options": [],
                    "Default": "Any",
                    "Width": 240,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "firewall-toggle",
            "Group": "防火墙",
            "Name": "启用 / 禁用防火墙规则",
            "Desc": "按规则名启用或禁用一条规则（不删除）。",
            "DryRun": false,
            "Params": [
                json!({
                    "Name": "Name",
                    "Label": "规则名（显示名或内部名）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 360,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Enabled",
                    "Label": "操作",
                    "Type": "Combo",
                    "Options": ["启用", "禁用"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "firewall-remove",
            "Group": "防火墙",
            "Name": "删除防火墙规则",
            "Desc": "按内部名删除一条防火墙规则。系统自带规则删了可能影响功能，请确认后再删。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Name",
                    "Label": "规则内部名",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 360,
                    "Browse": "",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "storage-status",
            "Group": "存储与备份",
            "Name": "磁盘与卷（只读）",
            "Desc": "列出磁盘、分区样式、健康状态与各卷容量 / 可用空间，以及卷影副本数量。",
            "DryRun": false,
            "Params": [],
        }),
        json!({
            "Id": "storage-extend",
            "Group": "存储与备份",
            "Name": "扩展卷（吃掉未分配空间）",
            "Desc": "把指定盘符的分区扩展到磁盘可用最大值（Resize-Partition）。不会丢数据，但建议先备份。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "DriveLetter",
                    "Label": "盘符（如 D）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 120,
                    "Browse": "",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "storage-format",
            "Group": "存储与备份",
            "Name": "格式化卷（会清空数据）",
            "Desc": "格式化指定盘符为 NTFS / ReFS，可选卷标。这是破坏性操作，请确认盘符没有弄错。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "DriveLetter",
                    "Label": "盘符（如 D）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 120,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "FileSystem",
                    "Label": "文件系统",
                    "Type": "Combo",
                    "Options": ["NTFS", "ReFS", "exFAT"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Label",
                    "Label": "卷标（可空）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 240,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "storage-init",
            "Group": "存储与备份",
            "Name": "初始化磁盘（GPT）",
            "Desc": "把 RAW 磁盘初始化为 GPT（新加的空盘常见）。已经有分区表的磁盘会被拒绝。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "DiskNumber",
                    "Label": "磁盘编号",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 120,
                    "Browse": "",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "storage-cleanup",
            "Group": "存储与备份",
            "Name": "清理临时文件",
            "Desc": "清理 %TEMP%、Windows\\Temp 与 SoftwareDistribution\\Download 里超过 N 天没动过的文件，返回释放空间。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "OlderThanDays",
                    "Label": "只清理 N 天前的文件",
                    "Type": "Text",
                    "Options": [],
                    "Default": "1",
                    "Width": 120,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "vss-list",
            "Group": "存储与备份",
            "Name": "卷影副本（只读）",
            "Desc": "列出本机卷影副本（VSS）：来源卷、创建时间、设备路径。",
            "DryRun": false,
            "Params": [],
        }),
        json!({
            "Id": "vss-create",
            "Group": "存储与备份",
            "Name": "创建卷影副本",
            "Desc": "为指定卷（默认 C:\\）创建一份 ClientAccessible 卷影副本，可用来取回误删文件。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Volume",
                    "Label": "卷（如 C:\\）",
                    "Type": "Text",
                    "Options": [],
                    "Default": "C:\\",
                    "Width": 120,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "vss-remove",
            "Group": "存储与备份",
            "Name": "删除卷影副本",
            "Desc": "按 ID 删除一份卷影副本（ID 在「卷影副本」列表里看）。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "ShadowId",
                    "Label": "卷影副本 ID",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 420,
                    "Browse": "",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "wb-status",
            "Group": "存储与备份",
            "Name": "Windows 备份状态（只读）",
            "Desc": "读取 Windows Server Backup 的上次 / 下次备份、版本数与目标盘；没装功能时会如实说明。",
            "DryRun": false,
            "Params": [],
        }),
        json!({
            "Id": "wb-start",
            "Group": "存储与备份",
            "Name": "立即执行 Windows 备份",
            "Desc": "按现有备份策略立即跑一次（Start-WBBackup）。需要先装功能并配置过策略。",
            "DryRun": true,
            "Params": [],
        }),
        json!({
            "Id": "wb-history",
            "Group": "存储与备份",
            "Name": "Windows 备份历史（只读）",
            "Desc": "读取最近的备份版本（时间、目标、结果）。",
            "DryRun": false,
            "Params": [],
        }),
        json!({
            "Id": "wb-install",
            "Group": "存储与备份",
            "Name": "安装备份功能",
            "Desc": "安装 Windows-Server-Backup 功能（不会自动配置策略）。",
            "DryRun": true,
            "Params": [],
        }),
        json!({
            "Id": "systask-status",
            "Group": "系统任务",
            "Name": "系统计划任务（只读）",
            "Desc": "列出 Windows 计划任务（默认隐藏本工具自建的 ScmOps-*），含状态、最近运行与结果码。",
            "DryRun": false,
            "Params": [
                json!({
                    "Name": "Filter",
                    "Label": "关键词过滤（可空）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 240,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "IncludeOwn",
                    "Label": "包含本工具自建任务",
                    "Type": "Check",
                    "Options": [],
                    "Default": false,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "systask-detail",
            "Group": "系统任务",
            "Name": "计划任务详情",
            "Desc": "查看任务触发器、动作、运行账户、最近结果。",
            "DryRun": false,
            "Params": [
                json!({
                    "Name": "Name",
                    "Label": "任务名",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 320,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "TaskPath",
                    "Label": "路径（默认 \\）",
                    "Type": "Text",
                    "Options": [],
                    "Default": "\\",
                    "Width": 200,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "systask-action",
            "Group": "系统任务",
            "Name": "系统计划任务操作",
            "Desc": "启用 / 禁用 / 立即运行 / 停止 / 删除系统计划任务。ScmOps-* 不允许在这里删（会留下孤儿记录）。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Name",
                    "Label": "任务名",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 320,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "TaskPath",
                    "Label": "路径（默认 \\）",
                    "Type": "Text",
                    "Options": [],
                    "Default": "\\",
                    "Width": 200,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "TaskAction",
                    "Label": "操作",
                    "Type": "Combo",
                    "Options": ["启用", "禁用", "立即运行", "停止", "删除"],
                    "Default": 3,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "roletools-status",
            "Group": "角色工具",
            "Name": "检测 Hyper-V / IIS / 打印 / 共享",
            "Desc": "检查本机装了哪些角色工具（只读），界面据此显示或隐藏对应视图。",
            "DryRun": false,
            "Params": [],
        }),
        json!({
            "Id": "hyperv-status",
            "Group": "角色工具",
            "Name": "Hyper-V 虚拟机（只读）",
            "Desc": "列出虚拟机状态、CPU、内存与运行时长，以及快照。",
            "DryRun": false,
            "Params": [],
        }),
        json!({
            "Id": "hyperv-action",
            "Group": "角色工具",
            "Name": "Hyper-V 虚拟机操作",
            "Desc": "启动 / 关机 / 强制关闭 / 保存 / 重启 / 暂停 / 恢复。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Name",
                    "Label": "虚拟机名",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 280,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "VmAction",
                    "Label": "操作",
                    "Type": "Combo",
                    "Options": ["启动", "关机", "强制关闭", "保存", "重启", "暂停", "恢复"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "hyperv-snapshot",
            "Group": "角色工具",
            "Name": "Hyper-V 快照",
            "Desc": "创建 / 应用（还原）/ 删除虚拟机快照。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "SnapshotAction",
                    "Label": "操作",
                    "Type": "Combo",
                    "Options": ["创建", "应用（还原）", "删除"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "VmName",
                    "Label": "虚拟机名",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 260,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "SnapshotName",
                    "Label": "快照名",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 260,
                    "Browse": "",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "iis-status",
            "Group": "角色工具",
            "Name": "IIS 站点与应用池（只读）",
            "Desc": "列出 IIS 站点（状态、物理路径、绑定）与应用池。",
            "DryRun": false,
            "Params": [],
        }),
        json!({
            "Id": "iis-action",
            "Group": "角色工具",
            "Name": "IIS 站点 / 应用池操作",
            "Desc": "启动 / 停止 / 重启站点，回收 / 启动 / 停止应用池。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "IisAction",
                    "Label": "操作",
                    "Type": "Combo",
                    "Options": ["启动站点", "停止站点", "重启站点", "回收应用池", "启动应用池", "停止应用池"],
                    "Default": 3,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Name",
                    "Label": "站点或应用池名",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 280,
                    "Browse": "",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "print-status",
            "Group": "角色工具",
            "Name": "打印机与队列（只读）",
            "Desc": "列出打印机、驱动、端口、共享状态与待处理作业数。",
            "DryRun": false,
            "Params": [],
        }),
        json!({
            "Id": "print-action",
            "Group": "角色工具",
            "Name": "打印机操作",
            "Desc": "暂停 / 恢复打印机，或清空打印队列。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Name",
                    "Label": "打印机名",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 280,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "PrintAction",
                    "Label": "操作",
                    "Type": "Combo",
                    "Options": ["暂停", "恢复", "清空队列"],
                    "Default": 3,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "share-status",
            "Group": "角色工具",
            "Name": "SMB 共享 / 会话 / 打开文件（只读）",
            "Desc": "列出共享（含路径与在线用户）、当前会话和打开的文件句柄。",
            "DryRun": false,
            "Params": [],
        }),
        json!({
            "Id": "share-add",
            "Group": "角色工具",
            "Name": "新建 SMB 共享",
            "Desc": "把目录共享出去，默认给 Administrators 完全控制。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Name",
                    "Label": "共享名",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 220,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Path",
                    "Label": "目录",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 420,
                    "Browse": "Folder",
                    "Req": true
                }),
                json!({
                    "Name": "Description",
                    "Label": "描述（可空）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 320,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "FullAccess",
                    "Label": "完全控制（账户或组）",
                    "Type": "Text",
                    "Options": [],
                    "Default": "Administrators",
                    "Width": 260,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "share-remove",
            "Group": "角色工具",
            "Name": "删除 SMB 共享",
            "Desc": "删除共享（不动目录内容）。系统特殊共享（C$ / IPC$ 等）会被拒绝。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Name",
                    "Label": "共享名",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 240,
                    "Browse": "",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "share-close",
            "Group": "角色工具",
            "Name": "断开 SMB 打开的文件",
            "Desc": "按 FileId 强制关闭一个被占用的文件句柄（解决「文件正在使用」）。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "FileId",
                    "Label": "FileId（在共享列表里看）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 320,
                    "Browse": "",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "notify-status",
            "Group": "通知",
            "Name": "通知配置与最近记录（只读）",
            "Desc": "查看 SMTP / Webhook 配置（密码不回显）与最近 20 条通知记录。",
            "DryRun": false,
            "Params": [],
        }),
        json!({
            "Id": "notify-config",
            "Group": "通知",
            "Name": "保存通知配置",
            "Desc": "配置 SMTP 与 / 或 Webhook。密码用 DPAPI（LocalMachine）加密保存；留空的项保持原值。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Enabled",
                    "Label": "启用通知",
                    "Type": "Combo",
                    "Options": ["保持不变", "启用", "禁用"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "SmtpServer",
                    "Label": "SMTP 服务器",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 260,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "SmtpPort",
                    "Label": "SMTP 端口",
                    "Type": "Text",
                    "Options": [],
                    "Default": "587",
                    "Width": 100,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "SmtpSsl",
                    "Label": "使用 SSL",
                    "Type": "Combo",
                    "Options": ["保持不变", "是", "否"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "SmtpUser",
                    "Label": "SMTP 用户名",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 260,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "SmtpPassword",
                    "Label": "SMTP 密码（留空不改）",
                    "Type": "Password",
                    "Options": [],
                    "Default": null,
                    "Width": 260,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "SmtpFrom",
                    "Label": "发件人",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 260,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "SmtpTo",
                    "Label": "收件人（逗号分隔）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 360,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "WebhookType",
                    "Label": "Webhook 类型",
                    "Type": "Combo",
                    "Options": ["保持不变", "generic（通用 JSON）", "dingtalk（钉钉）", "feishu（飞书）", "wecom（企业微信）"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "WebhookUrl",
                    "Label": "Webhook 地址",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 480,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "QuietFrom",
                    "Label": "静默开始（HH:mm，可空）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 120,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "QuietTo",
                    "Label": "静默结束（HH:mm，可空）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 120,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "notify-test",
            "Group": "通知",
            "Name": "发送测试通知",
            "Desc": "按当前配置发一条测试消息（忽略静默时段）。",
            "DryRun": false,
            "Params": [],
        }),
        json!({
            "Id": "notify-send",
            "Group": "通知",
            "Name": "发送自定义通知",
            "Desc": "把一条消息发到已配置的渠道（钉钉 / 飞书 / 企业微信 / 通用 Webhook / 邮件）。",
            "DryRun": false,
            "Params": [
                json!({
                    "Name": "Title",
                    "Label": "标题",
                    "Type": "Text",
                    "Options": [],
                    "Default": "SCM 通知",
                    "Width": 320,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Text",
                    "Label": "正文",
                    "Type": "Multi",
                    "Options": [],
                    "Default": null,
                    "Width": 480,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Level",
                    "Label": "级别",
                    "Type": "Combo",
                    "Options": ["Info", "Warn", "Error"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "plugin-download-github",
            "Group": "SCM附属",
            "Name": "下载附属工具发行包（GitHub 线路）",
            "Desc": "从 GitHub Releases 下载对应工具的发行包 zip（scterm.exe / scm-top 脚本 / textm.exe），校验 zip 魔数后解压到 payload\\plugins\\<工具>；已安装时整体替换，失败保留旧版本。不下载源码。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Id",
                    "Label": "工具",
                    "Type": "Combo",
                    "Options": ["scterm（终端）", "scm-top（TUI 监控）", "Textm（文本 / 代码编辑）"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "plugin-download-gitee",
            "Group": "SCM附属",
            "Name": "下载附属工具发行包（Gitee 线路）",
            "Desc": "从 Gitee Releases 下载对应工具的发行包 zip（scterm.exe / scm-top 脚本 / textm.exe），校验后解压到 payload\\plugins\\<工具>。Gitee 仓库不放源码，两条线路下载的都是发行包。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Id",
                    "Label": "工具",
                    "Type": "Combo",
                    "Options": ["scterm（终端）", "scm-top（TUI 监控）", "Textm（文本 / 代码编辑）"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "metrics-sample",
            "Group": "性能历史",
            "Name": "采集一次性能样本",
            "Desc": "采集 CPU / 内存 / 系统盘 / 网络 / 进程数，追加到 state\\metrics\\samples-yyyyMM.csv。",
            "DryRun": false,
            "Params": [],
        }),
        json!({
            "Id": "metrics-report",
            "Group": "性能历史",
            "Name": "生成性能报表（HTML）",
            "Desc": "按最近 N 天的样本生成内联 SVG 的 HTML 报表，保存到 reports\\metrics-*.html。",
            "DryRun": false,
            "Params": [
                json!({
                    "Name": "Days",
                    "Label": "统计天数",
                    "Type": "Text",
                    "Options": [],
                    "Default": "7",
                    "Width": 120,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "metrics-task-install",
            "Group": "性能历史",
            "Name": "安装性能采样计划任务",
            "Desc": "注册 ScmPlus-Metrics，按指定间隔在后台采样（SYSTEM 身份）。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "IntervalMin",
                    "Label": "采样间隔（分钟）",
                    "Type": "Text",
                    "Options": [],
                    "Default": "5",
                    "Width": 120,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "metrics-task-remove",
            "Group": "性能历史",
            "Name": "移除性能采样计划任务",
            "Desc": "删除 ScmPlus-Metrics。",
            "DryRun": true,
            "Params": [],
        }),
        json!({
            "Id": "alert-rule-add",
            "Group": "告警规则",
            "Name": "添加告警规则",
            "Desc": "按指标阈值或事件 ID 添加规则；触发后发通知，或执行指定动作。",
            "DryRun": false,
            "Params": [
                json!({
                    "Name": "Name",
                    "Label": "规则名称",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 260,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Metric",
                    "Label": "指标",
                    "Type": "Combo",
                    "Options": ["CPU %", "内存 %", "系统盘可用 GB", "系统盘使用率 %", "事件日志"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Operator",
                    "Label": "条件",
                    "Type": "Combo",
                    "Options": ["大于 gt", "小于 lt"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Threshold",
                    "Label": "阈值",
                    "Type": "Text",
                    "Options": [],
                    "Default": "90",
                    "Width": 120,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "DurationMin",
                    "Label": "持续分钟",
                    "Type": "Text",
                    "Options": [],
                    "Default": "5",
                    "Width": 120,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "EventId",
                    "Label": "事件 ID（逗号分隔，事件规则用）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 320,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "CooldownMin",
                    "Label": "冷却分钟",
                    "Type": "Text",
                    "Options": [],
                    "Default": "30",
                    "Width": 120,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "ActionId",
                    "Label": "触发动作 ID（留空 = 仅通知）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 320,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "alert-rule-remove",
            "Group": "告警规则",
            "Name": "删除告警规则",
            "Desc": "按规则 Id 删除。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Id",
                    "Label": "规则 Id",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 260,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "alert-rule-toggle",
            "Group": "告警规则",
            "Name": "启用 / 停用告警规则",
            "Desc": "切换规则的启用状态。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Id",
                    "Label": "规则 Id",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 260,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Enabled",
                    "Label": "启用",
                    "Type": "Check",
                    "Options": [],
                    "Default": true,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "alert-check",
            "Group": "告警规则",
            "Name": "立即检查告警",
            "Desc": "按当前规则检查指标与事件；触发时发通知或执行动作。",
            "DryRun": true,
            "Params": [],
        }),
        json!({
            "Id": "alert-task-install",
            "Group": "告警规则",
            "Name": "安装告警检查计划任务",
            "Desc": "注册 ScmPlus-Alerts，按间隔检查指标与事件。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "IntervalMin",
                    "Label": "检查间隔（分钟）",
                    "Type": "Text",
                    "Options": [],
                    "Default": "2",
                    "Width": 120,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "event-subscribe",
            "Group": "告警规则",
            "Name": "订阅关键事件",
            "Desc": "安装 ScmPlus-Alerts，定期检查意外关机、服务崩溃、登录失败等事件并通知。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "IntervalMin",
                    "Label": "检查间隔（分钟）",
                    "Type": "Text",
                    "Options": [],
                    "Default": "2",
                    "Width": 120,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "event-unsubscribe",
            "Group": "告警规则",
            "Name": "取消事件订阅",
            "Desc": "删除 ScmPlus-Alerts（同时停止指标告警检查）。",
            "DryRun": true,
            "Params": [],
        }),
        json!({
            "Id": "cert-import",
            "Group": "证书管理",
            "Name": "导入证书",
            "Desc": "导入 .pfx/.p12（需密码）或 .cer 到本机证书存储。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Path",
                    "Label": "证书文件",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "File",
                    "Req": false
                }),
                json!({
                    "Name": "Password",
                    "Label": "密码（pfx 用）",
                    "Type": "Password",
                    "Options": [],
                    "Default": null,
                    "Width": 260,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Location",
                    "Label": "存储",
                    "Type": "Combo",
                    "Options": ["My（个人）", "Root（受信任根）", "CA（中间 CA）", "TrustedPeople（受信任人）"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "cert-export",
            "Group": "证书管理",
            "Name": "导出证书",
            "Desc": "按指纹导出为 .cer（公钥）或 .pfx（含私钥，需要密码）。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Thumbprint",
                    "Label": "指纹",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 360,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Path",
                    "Label": "保存到",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "File",
                    "Req": false
                }),
                json!({
                    "Name": "Format",
                    "Label": "格式",
                    "Type": "Combo",
                    "Options": ["cer（公钥）", "pfx（含私钥）"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Password",
                    "Label": "pfx 密码",
                    "Type": "Password",
                    "Options": [],
                    "Default": null,
                    "Width": 260,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Location",
                    "Label": "存储",
                    "Type": "Combo",
                    "Options": ["My（个人）", "Root（受信任根）", "CA（中间 CA）", "TrustedPeople（受信任人）"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "cert-remove",
            "Group": "证书管理",
            "Name": "删除证书",
            "Desc": "从本机证书存储删除指定指纹的证书（不可撤销）。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Thumbprint",
                    "Label": "指纹",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 360,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Location",
                    "Label": "存储",
                    "Type": "Combo",
                    "Options": ["My（个人）", "Root（受信任根）", "CA（中间 CA）", "TrustedPeople（受信任人）"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "driver-export",
            "Group": "驱动与硬件",
            "Name": "导出驱动",
            "Desc": "用 pnputil 把驱动导出到目录，便于重装或迁移。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Path",
                    "Label": "导出目录",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "Folder",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "driver-import",
            "Group": "驱动与硬件",
            "Name": "导入驱动",
            "Desc": "用 pnputil /add-driver 从目录安装驱动。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Path",
                    "Label": "驱动目录",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "Folder",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "startup-toggle",
            "Group": "启动项",
            "Name": "启用 / 禁用启动项",
            "Desc": "支持注册表 Run/RunOnce、启动文件夹、服务、计划任务；禁用时会备份原值，可恢复。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Id",
                    "Label": "启动项 Id（从列表复制）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Enabled",
                    "Label": "启用",
                    "Type": "Check",
                    "Options": [],
                    "Default": false,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "sysbackup-create",
            "Group": "备份增强",
            "Name": "创建系统状态备份",
            "Desc": "打包注册表关键分支、证书、计划任务、防火墙策略与资产清单；驱动体积大，默认不包含。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "OutDir",
                    "Label": "输出目录（留空 = backup\\sysbackup）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 420,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "WithDrivers",
                    "Label": "包含驱动（体积大）",
                    "Type": "Check",
                    "Options": [],
                    "Default": false,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "FullRegistry",
                    "Label": "导出完整注册表（含 SOFTWARE）",
                    "Type": "Check",
                    "Options": [],
                    "Default": false,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "sysbackup-share",
            "Group": "备份增强",
            "Name": "复制备份到共享",
            "Desc": "复制指定备份到 SMB/NAS 目录，校验 SHA256，并按保留份数清理旧备份。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "File",
                    "Label": "备份文件",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "File",
                    "Req": false
                }),
                json!({
                    "Name": "Share",
                    "Label": "共享目录（如 \\\\nas\\backup）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 420,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Keep",
                    "Label": "保留份数",
                    "Type": "Text",
                    "Options": [],
                    "Default": "5",
                    "Width": 100,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "sysbackup-task",
            "Group": "备份增强",
            "Name": "安装每日备份计划任务",
            "Desc": "每天定时创建系统状态备份；填了共享目录时自动复制并保留 N 份。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Share",
                    "Label": "共享目录（可空）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 420,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Keep",
                    "Label": "保留份数",
                    "Type": "Text",
                    "Options": [],
                    "Default": "5",
                    "Width": 100,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Time",
                    "Label": "每天时间（HH:mm）",
                    "Type": "Text",
                    "Options": [],
                    "Default": "03:00",
                    "Width": 100,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "WithDrivers",
                    "Label": "包含驱动",
                    "Type": "Check",
                    "Options": [],
                    "Default": false,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "FullRegistry",
                    "Label": "完整注册表",
                    "Type": "Check",
                    "Options": [],
                    "Default": false,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "batch-exec",
            "Group": "批量管理",
            "Name": "批量执行命令",
            "Desc": "在选中的远程主机上并发执行 PowerShell 命令，逐台回传输出与错误。",
            "DryRun": false,
            "Params": [
                json!({
                    "Name": "HostSpec",
                    "Label": "主机（留空 = 全部启用）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 320,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Command",
                    "Label": "命令",
                    "Type": "Multi",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "TimeoutSec",
                    "Label": "超时（秒）",
                    "Type": "Text",
                    "Options": [],
                    "Default": "120",
                    "Width": 100,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "batch-collect",
            "Group": "批量管理",
            "Name": "批量采集状态",
            "Desc": "采集每台主机的 OS、CPU、内存、系统盘与运行时长。",
            "DryRun": false,
            "Params": [
                json!({
                    "Name": "HostSpec",
                    "Label": "主机（留空 = 全部启用）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 320,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "TimeoutSec",
                    "Label": "超时（秒）",
                    "Type": "Text",
                    "Options": [],
                    "Default": "90",
                    "Width": 100,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "batch-install",
            "Group": "批量管理",
            "Name": "批量安装软件包",
            "Desc": "用 Chocolatey 或 winget 在远程主机上安装指定包。",
            "DryRun": false,
            "Params": [
                json!({
                    "Name": "HostSpec",
                    "Label": "主机（留空 = 全部启用）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 320,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Package",
                    "Label": "包名",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 260,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Manager",
                    "Label": "包管理器",
                    "Type": "Combo",
                    "Options": ["Chocolatey", "winget"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "batch-upload",
            "Group": "批量管理",
            "Name": "批量上传文件",
            "Desc": "把本机文件复制到远程主机的指定目录（经 SMB 管理共享）。",
            "DryRun": false,
            "Params": [
                json!({
                    "Name": "HostSpec",
                    "Label": "主机（留空 = 全部启用）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 320,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "LocalPath",
                    "Label": "本地文件",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "File",
                    "Req": true
                }),
                json!({
                    "Name": "RemotePath",
                    "Label": "远程目录",
                    "Type": "Text",
                    "Options": [],
                    "Default": "C:\\Windows\\Temp",
                    "Width": 320,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "batch-download",
            "Group": "批量管理",
            "Name": "批量下载文件",
            "Desc": "从远程主机复制指定文件到本机目录（留空目录 = reports\\batch）。",
            "DryRun": false,
            "Params": [
                json!({
                    "Name": "HostSpec",
                    "Label": "主机（留空 = 全部启用）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 320,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "RemotePath",
                    "Label": "远程文件路径",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "OutDir",
                    "Label": "本地目录（可空）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 420,
                    "Browse": "Folder",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "batch-script",
            "Group": "批量管理",
            "Name": "批量分发脚本",
            "Desc": "把本地 PowerShell 脚本上传到远程临时目录并执行，回传输出。",
            "DryRun": false,
            "Params": [
                json!({
                    "Name": "HostSpec",
                    "Label": "主机（留空 = 全部启用）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 320,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "LocalScript",
                    "Label": "本地脚本",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "File",
                    "Req": true
                }),
                json!({
                    "Name": "TimeoutSec",
                    "Label": "超时（秒）",
                    "Type": "Text",
                    "Options": [],
                    "Default": "300",
                    "Width": 100,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "netdiag-scan",
            "Group": "网络诊断",
            "Name": "端口扫描",
            "Desc": "从本机对目标主机做 TCP 连接探测，端口支持逗号与范围（最多 500 个）。",
            "DryRun": false,
            "Params": [
                json!({
                    "Name": "Target",
                    "Label": "目标主机 / IP",
                    "Type": "Text",
                    "Options": [],
                    "Default": "127.0.0.1",
                    "Width": 320,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Ports",
                    "Label": "端口（如 80,443,1000-1010）",
                    "Type": "Text",
                    "Options": [],
                    "Default": "80,443,3389",
                    "Width": 320,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "TimeoutMs",
                    "Label": "超时（毫秒）",
                    "Type": "Text",
                    "Options": [],
                    "Default": "800",
                    "Width": 100,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "netdiag-dns",
            "Group": "网络诊断",
            "Name": "DNS 解析",
            "Desc": "解析域名（可指定 DNS 服务器），列出 A / AAAA / CNAME 等记录。",
            "DryRun": false,
            "Params": [
                json!({
                    "Name": "Name",
                    "Label": "域名 / 主机名",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 320,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Server",
                    "Label": "DNS 服务器（可空）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 240,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "netdiag-connectivity",
            "Group": "网络诊断",
            "Name": "连通性测试",
            "Desc": "对 host:port 做 TCP 探测，或对纯主机名做 ICMP，汇总通 / 不通与延迟。",
            "DryRun": false,
            "Params": [
                json!({
                    "Name": "Targets",
                    "Label": "目标列表（逗号分隔）",
                    "Type": "Text",
                    "Options": [],
                    "Default": "127.0.0.1:445",
                    "Width": 520,
                    "Browse": "",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "netdiag-capture",
            "Group": "网络诊断",
            "Name": "抓包（pktmon）",
            "Desc": "用系统自带 pktmon 抓包并转换成 pcapng，保存到 reports\\netdiag；需要 Windows Server 2019+。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Seconds",
                    "Label": "抓包时长（秒，3-300）",
                    "Type": "Text",
                    "Options": [],
                    "Default": "30",
                    "Width": 120,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "netdiag-capture-stop",
            "Group": "网络诊断",
            "Name": "停止抓包",
            "Desc": "停止正在进行的 pktmon 抓包。",
            "DryRun": true,
            "Params": [],
        }),
        json!({
            "Id": "proc-snapshot",
            "Group": "进程分析",
            "Name": "记录进程快照",
            "Desc": "把当前 Top 10 进程（PID / CPU / 内存 / 命令行）追加到 state\\metrics\\top-yyyyMM.csv。",
            "DryRun": false,
            "Params": [],
        }),
        json!({
            "Id": "proc-kill",
            "Group": "进程分析",
            "Name": "结束进程",
            "Desc": "按 PID 结束进程；System / Idle / lsass / svchost 等关键进程会被拒绝。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Id",
                    "Label": "PID",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 120,
                    "Browse": "",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "software-uninstall",
            "Group": "软件管理",
            "Name": "静默卸载软件",
            "Desc": "按注册表条目静默卸载（优先 QuietUninstallString，其次 MSI 产品码）；没有静默命令会拒绝执行。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Key",
                    "Label": "注册表条目（来自软件清单）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "software-export",
            "Group": "软件管理",
            "Name": "导出软件清单",
            "Desc": "把已安装软件清单导出为 CSV（UTF-8，Excel 可直接打开）。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Path",
                    "Label": "保存到",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "File",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "smb-grant",
            "Group": "共享与权限",
            "Name": "授予 SMB 共享权限",
            "Desc": "给账户授予指定共享的 Full / Change / Read 权限。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Name",
                    "Label": "共享名",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 240,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Account",
                    "Label": "账户（DOMAIN\\user 或 Everyone）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 320,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Access",
                    "Label": "权限",
                    "Type": "Combo",
                    "Options": ["Full", "Change", "Read"],
                    "Default": 3,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "smb-revoke",
            "Group": "共享与权限",
            "Name": "收回 SMB 共享权限",
            "Desc": "移除指定账户在共享上的授权。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Name",
                    "Label": "共享名",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 240,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Account",
                    "Label": "账户",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 320,
                    "Browse": "",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "ntfs-set",
            "Group": "共享与权限",
            "Name": "设置 NTFS 权限",
            "Desc": "给路径添加一条 ACL 规则（账户 / 权限 / Allow 或 Deny / 继承）。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Path",
                    "Label": "路径",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 420,
                    "Browse": "Folder",
                    "Req": true
                }),
                json!({
                    "Name": "Account",
                    "Label": "账户",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 320,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Rights",
                    "Label": "权限",
                    "Type": "Combo",
                    "Options": ["FullControl", "Modify", "ReadAndExecute", "Read", "Write"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Type",
                    "Label": "类型",
                    "Type": "Combo",
                    "Options": ["Allow", "Deny"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Inherit",
                    "Label": "继承",
                    "Type": "Combo",
                    "Options": ["ContainerInherit,ObjectInherit", "ContainerInherit", "ObjectInherit", "None"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "maintenance-start",
            "Group": "维护窗口",
            "Name": "开始维护窗口",
            "Desc": "窗口内告警检查静默（不触发通知 / 动作），到时间自动恢复。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Minutes",
                    "Label": "时长（分钟）",
                    "Type": "Text",
                    "Options": [],
                    "Default": "60",
                    "Width": 120,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Reason",
                    "Label": "原因",
                    "Type": "Text",
                    "Options": [],
                    "Default": "维护窗口",
                    "Width": 320,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "maintenance-stop",
            "Group": "维护窗口",
            "Name": "结束维护窗口",
            "Desc": "立即结束维护窗口，恢复告警检查。",
            "DryRun": true,
            "Params": [],
        }),
        json!({
            "Id": "report-bundle",
            "Group": "报告中心",
            "Name": "打包最近报表",
            "Desc": "把 reports\\ 下最近的 HTML / CSV / JSON 报表打成 ZIP，并给出 SHA256。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "OutFile",
                    "Label": "输出文件（可空 = reports\\bundle-*.zip）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "File",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "report-send",
            "Group": "报告中心",
            "Name": "打包并发送报告",
            "Desc": "先生成报告包，再通过「通知」页配置的 SMTP 作为附件发出去。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Title",
                    "Label": "标题",
                    "Type": "Text",
                    "Options": [],
                    "Default": "SCM 报告",
                    "Width": 320,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Text",
                    "Label": "说明",
                    "Type": "Multi",
                    "Options": [],
                    "Default": null,
                    "Width": 520,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "report-task-install",
            "Group": "报告中心",
            "Name": "安装每日报告任务",
            "Desc": "注册 ScmPlus-Reports，每天定时打包（可选发送邮件）。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Time",
                    "Label": "每天时间（HH:mm）",
                    "Type": "Text",
                    "Options": [],
                    "Default": "08:00",
                    "Width": 120,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Send",
                    "Label": "打包后发送邮件",
                    "Type": "Check",
                    "Options": [],
                    "Default": false,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "report-task-remove",
            "Group": "报告中心",
            "Name": "取消每日报告任务",
            "Desc": "删除 ScmPlus-Reports 计划任务。",
            "DryRun": true,
            "Params": [],
        }),
        json!({
            "Id": "script-run",
            "Group": "脚本库",
            "Name": "运行维护脚本",
            "Desc": "运行 scripts\\ 下的内置脚本（清理临时文件 / 诊断包 / 网络重置 / 磁盘检查 / 资产清单）。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Id",
                    "Label": "脚本 Id",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 260,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "legacy-hostname",
            "Group": "老版本工具箱",
            "Name": "修改计算机名",
            "Desc": "通过 WMI 改名（不依赖 Rename-Computer），重启后生效。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Name",
                    "Label": "新计算机名（1–15 位字母/数字/连字符）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 260,
                    "Browse": "",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "legacy-timezone",
            "Group": "老版本工具箱",
            "Name": "设置时区",
            "Desc": "调用 tzutil 设置时区，写注册表之前会回读确认。常用：China Standard Time。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Zone",
                    "Label": "时区 Id（例如 China Standard Time）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 320,
                    "Browse": "",
                    "Req": true
                }),
            ],
        }),
        json!({
            "Id": "legacy-rdp",
            "Group": "老版本工具箱",
            "Name": "远程桌面（开关 / NLA / 端口）",
            "Desc": "写 Terminal Server 注册表：允许或禁止连接、是否强制 NLA、RDP 端口。启用时会用 netsh 放行对应端口。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Enable",
                    "Label": "允许远程连接",
                    "Type": "Combo",
                    "Options": ["允许", "禁止"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Nla",
                    "Label": "强制网络级身份验证（NLA）",
                    "Type": "Combo",
                    "Options": ["强制", "不强制"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Port",
                    "Label": "RDP 端口（留空 = 不改）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 160,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "legacy-winrm",
            "Group": "老版本工具箱",
            "Name": "WinRM（远程 PowerShell）",
            "Desc": "启用：服务设为自启、启动服务，再跑 winrm quickconfig 建监听器与防火墙规则。禁用：停止服务并设为禁用。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Enable",
                    "Label": "操作",
                    "Type": "Combo",
                    "Options": ["启用", "停止并禁用"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "legacy-fw-port",
            "Group": "老版本工具箱",
            "Name": "防火墙放行端口",
            "Desc": "用 netsh advfirewall 加入站规则（规则名固定，重复执行不会叠加），端口可写逗号列表。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Name",
                    "Label": "规则名（留空自动生成）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 260,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Port",
                    "Label": "端口（例如 80,443）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 200,
                    "Browse": "",
                    "Req": true
                }),
                json!({
                    "Name": "Protocol",
                    "Label": "协议",
                    "Type": "Combo",
                    "Options": ["TCP", "UDP"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "legacy-prereq",
            "Group": "老版本工具箱",
            "Name": "安装运行库 / 补丁",
            "Desc": "联网下载后静默安装：.NET Framework 4.8、WMF 5.1（2008 R2）、VC++ 2015-2019 运行库。安装后可能需要重启。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Component",
                    "Label": "组件",
                    "Type": "Combo",
                    "Options": [".NET Framework 4.8", "WMF 5.1（PowerShell 5.1）", "VC++ 2015-2019 运行库"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
            ],
        }),
        json!({
            "Id": "legacy-tune",
            "Group": "老版本工具箱",
            "Name": "系统调优开关",
            "Desc": "UAC / DEP / 休眠 / 页面文件 / 电源计划 / 时间同步 / IPv6。值：on、off、auto、high、balanced、saver。",
            "DryRun": true,
            "Params": [
                json!({
                    "Name": "Item",
                    "Label": "调优项",
                    "Type": "Combo",
                    "Options": ["UAC", "DEP", "休眠", "页面文件", "电源计划", "时间同步", "IPv6"],
                    "Default": 1,
                    "Width": 0,
                    "Browse": "",
                    "Req": false
                }),
                json!({
                    "Name": "Value",
                    "Label": "目标值（on / off / auto / high / balanced / saver）",
                    "Type": "Text",
                    "Options": [],
                    "Default": null,
                    "Width": 260,
                    "Browse": "",
                    "Req": true
                }),
            ],
        }),
    ]
}
