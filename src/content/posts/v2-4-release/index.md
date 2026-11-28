---
title: v2.4 发布说明
published: 2026-11-22
description: "按系统版本决定显示哪些页面：2019+ 与 WAC 分工，2012 R2–2016 放回 8 页，2008 R2 存储只读。新增程序自更新，并明确 2019 以下未经真机验证。"
tags: ["发布", "更新日志"]
category: "更新日志"
draft: false
---

v2.3 把和 Windows Admin Center 重复的 8 个页面整组拿掉了。但 2019 以下的机器装不了 WAC 网关 —— 对这些机器来说，那些页面本来是唯一可用的入口。所以 v2.4 不再「一刀切」，改成**按系统版本决定显示什么**。

同时这一版加入**程序自更新**，并把兼容目标下探到 **Windows Server 2008 R2 SP1**。

> 必须说清楚：只有 **Windows Server 2022 Core** 做过完整实测。**2019 以下版本（2008 R2 / 2012 / 2012 R2 / 2016）未经真机验证** —— 兼容路径写了，但没有验收结论。

## 三档显示策略

首次启动会让你选系统档位，之后可在「设置 → 版本与显示」随时切换，页面与「全部功能」里的动作会一起变。

| 档位 | 页面变化 | 动作数 |
|---|---|---|
| **2019 及以上** | 隐藏与 WAC 重复的 8 页 | 151 条 / 37 组 |
| **2012 R2 – 2016** | 8 页放回来；隐藏依赖 FOD 与补全 DLL 的 4 页 | 182 条 / 40 组 |
| **2008 R2** | 存储页降为只读（隐藏初始化 / 扩展 / 格式化） | 179 条 / 40 组 |

两个显示开关也可以单独关掉，比如 2019+ 的机器想自己管系统更新，把「隐藏与 WAC 重复的功能」关掉即可。

## 程序自更新

- GitHub / Gitee 双线路检查，默认 24 小时缓存，启动时静默检查（可关）
- 下载整包后在进程退出后替换，**保留用户数据**：程序列表、日志、报告、断点状态
- 强制校验 `.sha256` 侧车，对不上就中止、不解压；替换失败自动回滚并留下标记
- 不强制更新，设置页与关于页都有入口

## 2008 R2 兼容路径

- 网络：WMI + `netsh`（IPv4 地址 / 网关 / DNS / 路由 / 网卡启停）
- 防火墙：`HNetCfg.FwPolicy2` COM + `netsh`
- 计划任务：`Schedule.Service` COM
- 本地账户：WMI + `net user` / `net localgroup`
- 存储：WMI 只读展示，写操作直接拒绝
- 端口：`netstat` 解析

安装包会先检查 .NET Framework 4.5.2+ 与 PowerShell 5.1，缺了会提示先运行 `Setup-LegacyPrereq.cmd` 并重启。**这个脚本同样没在真机验证过。**

## 其他

- 补全 DLL 增加 **32 位（WOW64）** 一套：2019 / 2022 / 2025 的 `twinui.dll` / `themeui.dll` / `DispBroker.dll`
- 版本判定统一走 build 号：≥ 17763 为 2019+，≤ 7601 为 2008 R2，其余为中间档
- 设置页重排为可滚动布局，更新与版本策略放在最上面

## 升级

直接重装即可，数据目录（`logs\` / `reports\` / `state\` / `payload\`）不会被清理：

**Gitee（国内推荐）**

```powershell
irm https://gitee.com/orangearc655743/server-core-manager/raw/main/install.ps1 | iex
```

**GitHub**

```powershell
irm https://raw.githubusercontent.com/Server-Core-Mananger/Server-core-manager/main/install.ps1 | iex
```

发布包旁带 `ServerCoreManager.zip.sha256`，`install.ps1` 会自动取侧车校验；哈希不一致会中止且不解压。

## 已知限制

- **2019 以下未经真机验证**：2008 R2 / 2012 / 2012 R2 / 2016 只有兼容路径，没有验收结论
- 2008 SP2 及更早不支持（装不了 WMF 5.1）；2008 R2 需要 SP1
- 2019 以下装不了 App Compatibility FOD / Windows Admin Center，相关页面会自动隐藏
- 部分桌面体验组件仍缺 4 个（`twinui.dll` / `themeui.dll` / `themeservice.dll` / `DispBroker.dll`），UWP / XAML 应用与部分 Electron 程序仍不可用
- Windows Terminal 不能跑在 Server Core 上（缺 AppX 部署与 XAML / Composition 组件），工具提供的是 conhost 美化方案
- 数据库服务注册、计划任务、系统备份等写操作需要管理员
