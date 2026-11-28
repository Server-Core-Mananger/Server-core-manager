---
title: v2.3 发布说明
published: 2026-11-21
description: "和 Windows Admin Center 分工：移除 8 个重复页面，只保留 WAC 没有的能力。页面 35 → 27，动作 200 → 151。"
tags: ["发布", "更新日志"]
category: "更新日志"
draft: false
---

这一版做的是**减法**。Windows Admin Center 已经把系统层面的日常管理做得够用，重复再做一遍只会让界面更臃肿、维护成本更高。所以 v2.3 把和 WAC 重复的 8 个页面整组移除，只保留它没有的能力。

页面从 35 个减到 **27 个**，功能动作从 200 条减到 **151 条（37 组）**。

## 移除的页面

| 移除的页面 | 交给谁 |
|---|---|
| 系统更新 | Windows Admin Center（Windows Update） |
| 网络配置 | Windows Admin Center（网络 / 适配器） |
| 本地账户 | Windows Admin Center（本地用户和组） |
| 服务管理 | Windows Admin Center（服务） |
| 防火墙 | Windows Admin Center（防火墙） |
| 存储与备份 | Windows Admin Center（卷 / 磁盘） |
| 系统任务 | Windows Admin Center（计划任务） |
| 日志中心 | Windows Admin Center（事件查看器） |

对应的动作分组（Windows 更新 / 网络配置 / 本地账户 / 服务管理 / 防火墙 / 存储与备份 / 系统任务 / 文件与日志）也一并从动作清单里下线，`监控与诊断` 组只保留「系统快照」。

> 界面里这几个页面不是隐藏，是**彻底移除**：左侧导航、动作清单、命令行都不再有入口，包体也小了一圈。

## 保留的能力

留下来的都是 WAC 没有、或者做起来很别扭的部分：

- **环境补全**、**程序管理**、**兼容档案** —— Server Core 上跑图形程序这条主线
- **运行库**、**数据库**、**终端美化**、**SCM附属**
- **诊断工具**（端口 / DNS / 连通性 / pktmon / 进程分析）
- **软件与权限**（软件清单 / 静默卸载 / SMB / NTFS）
- **监控告警**、**批量管理**、**脚本库**、**报告中心**
- **自动化**（进程守护 / 计划任务 / 目录备份 / 端口巡检 / 下载队列）
- **操作审计**、**远程主机**、**任务中心**

## 命令行

`scm update` 随系统更新页一起下线，其余命令不变：

```
scm status / metrics / alerts / backup / run / tools / certs / drivers / startup / batch / scripts
```

所有命令仍然支持 `--json`；不带参数照样打开图形界面。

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

- 部分桌面体验组件仍缺 4 个（`twinui.dll` / `themeui.dll` / `themeservice.dll` / `DispBroker.dll`），UWP / XAML 应用与部分 Electron 程序仍不可用
- Windows Terminal 不能跑在 Server Core 上（缺 AppX 部署与 XAML / Composition 组件），工具提供的是 conhost 美化方案
- 数据库服务注册、计划任务、系统备份等写操作需要管理员
