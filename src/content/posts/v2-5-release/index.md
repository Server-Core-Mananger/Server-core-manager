---
title: v2.5 发布说明
published: 2026-11-28
description: "项目迁到组织 Server-Core-Mananger：主项目换仓库、官网换域名、四个子项目独立成仓，安装与自更新地址全部切换。"
tags: ["发布", "更新日志"]
category: "更新日志"
draft: false
---

这一版没有加功能，只做了一件事：**搬家**。项目从个人账号迁到组织 **Server-Core-Mananger**，官网换域名，安装与自更新地址全部切到新仓库，四个子项目各自独立。

> 兼容性结论不变：只有 **Windows Server 2022 Core** 做过完整实测，**2019 以下版本未经真机验证**。

## 仓库结构

| 仓库 | 内容 |
|---|---|
| `Server-core-manager` | 主项目（原仓库整体迁移） |
| `server-core-mananger.github.io` | 官网源码，就是你现在看的这个站 |
| `scterm` | 终端多路复用 |
| `Textm` | 文本 / Word / Excel 编辑器 |
| `TuiMonitor` | 进程与资源监控 |
| `craftdock` | Minecraft 服务器管理器 |

旧仓库地址由 GitHub 自动跳转到新仓库，Release、tag、issue 都没有丢。官网地址从 `orangeartc0915.github.io/Server-core-manager` 变为 <https://server-core-mananger.github.io/>，旧地址已停用。

## 安装地址

```powershell
# Gitee（国内推荐）
irm https://gitee.com/orangearc655743/server-core-manager/raw/main/install.ps1 | iex

# GitHub
irm https://raw.githubusercontent.com/Server-Core-Mananger/Server-core-manager/main/install.ps1 | iex
```

默认安装 `v2.5`。发布包旁的 `ServerCoreManager.zip.sha256` 会被自动校验，哈希不符会中止且不解压。

## craftdock

独立建仓的同时，包名从 `mcsmanager-daemon` / `mcsmanager-common` 改为 `craftdock-daemon` / `craftdock-common`，作者与版权统一为 mmm、OrangeArc655743、OrangeArtc0915，协议仍为 Apache-2.0。构建已重新验证通过。

## 其他

- 界面标题、关于页显示版本改为 v2.5
- 全站与安装脚本里不再有旧账号链接
- Gitee 线路继续保留，作为国内备用源

## 已知限制

- **2019 以下版本未经真机验证**：2008 R2 / 2012 / 2012 R2 / 2016 只有兼容路径，没有验收结论
- 2008 SP2 及更早不支持（装不了 WMF 5.1）；2008 R2 需要 SP1
- 部分桌面体验组件仍缺 4 个（`twinui.dll` / `themeui.dll` / `themeservice.dll` / `DispBroker.dll`）
- Windows Terminal 不能跑在 Server Core 上，工具提供的是 conhost 美化方案
