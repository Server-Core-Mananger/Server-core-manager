---
title: v2.6 发布说明
published: 2026-11-29
description: "安装器现在会询问服务器版本：2019 及以上 / 2012 R2–2016 / 2008 R2，按 build 给默认值，升级沿用上次选择。"
tags: ["发布", "更新日志"]
category: "更新日志"
draft: false
---

这一版只改了安装器：**装的时候就选服务器版本**，不用等首次启动再点向导。

> 兼容性结论不变：只有 **Windows Server 2022 Core** 做过完整实测，**2019 以下版本未经真机验证**。

## 安装时选择版本

跑完安装命令后，脚本会列出三个档位：

| 选项 | 档位 | 行为 |
|---|---|---|
| 1 | `modern` | 2019 及以上：保留 FOD / Windows Admin Center 页面，隐藏 8 个重复系统页 |
| 2 | `legacy` | 2012 R2 / 2016：隐藏 FOD / WAC 相关页面，保留其余系统页 |
| 3 | `old` | 2008 R2：在上一档基础上把存储写操作设为只读 |

几个细节：

- 按当前系统 build 给建议默认值（`≥17763` 选 1，`≤7601` 选 3，其余选 2），直接回车即可
- 选择结果写进 `state\ui-settings.json`，并标记首次向导已完成，启动时不再重复询问
- **升级时沿用上次选择**，不打断；只有显式指定才会覆盖
- 非交互场景（管道、计划任务、`-NoPrompt`）自动使用 `auto`，不会卡在等待输入

## 新增参数

```powershell
# 参数形式：先把脚本存成文件，按 UTF-8 读进来执行
& ([scriptblock]::Create((Get-Content .\install.ps1 -Raw -Encoding UTF8))) -Dest 'D:\SCM' -Tier old -NoPrompt

# 环境变量形式：适合 irm | iex
$env:SCM_TIER = 'legacy'
```

`-Tier` / `SCM_TIER` 支持 `auto`、`modern`、`legacy`、`old`，无效值会回退到 `auto`。

## 安装

```powershell
# Gitee（国内推荐）
irm https://gitee.com/orangearc655743/server-core-manager/raw/main/install.ps1 | iex

# GitHub
irm https://raw.githubusercontent.com/Server-Core-Mananger/Server-core-manager/main/install.ps1 | iex
```

默认安装 `v2.6`，脚本会校验 `ServerCoreManager.zip.sha256`，哈希不符会中止且不解压。

## 已知限制

- 2019 以下版本未经真机验证，只有兼容路径
- 2008 SP2 及更早不支持；2008 R2 需要 SP1
- 2019 以下装不了 App Compatibility FOD / Windows Admin Center，相关页面自动隐藏
