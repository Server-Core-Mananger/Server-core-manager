# Server Core Manager v3.0

**让带图形界面的程序，在 Windows Server Core 上真正跑起来。**

当前版本（v3.0）完成了一次运行架构迁移：**后端全面 Rust 化、界面保留 C# 原生实现**；v2.6 的安装器改动（安装时选择服务器版本）继续保留，见下文「v2.6 安装器更新（历史）」。

> 只有 **Windows Server 2022 Core** 做过完整实测。**2019 以下版本（2008 R2 / 2012 / 2012 R2 / 2016）未经真机验证**：兼容路径已经实现，但不保证每个功能都可用。

---

## 当前版本更新：后端全面 Rust 化

### 后端全面 Rust 化

- 原 `gui\*.ps1`（PowerShell 界面 + 29 个 runner）与 `lib\*.ps1` 的全部能力迁入 Rust 工作区 `core\`（`scm-core`、`scm-install`、`scm-sys` 三个 crate）；`core\crates\scm-core\src\actions_catalog.rs` 收录 **207 个动作 / 46 组**（含任务记录、只追加审计与日志）。
- **`scm.exe` 成为统一入口**：无参数打开图形界面，`scm.exe menu`（别名 `console`）打开交互菜单，`scm.exe gui` 走图形启动器，其余参数走 CLI（`status` / `metrics` / `alerts` / `backup` / `update` / `run` / `tools` / `certs` / `drivers` / `startup` / `batch` / `scripts` 等，全部支持 `--json`），另有 `manifest create|verify`。
- **Rust 安装器 `scm-install.exe`**：安装 / 升级逻辑从 `install.ps1` 迁入 Rust，支持原有环境变量与选项，新增 `--command-menu`（一行命令安装 / 卸载交互菜单）、`--local-zip`、`--dry-run` 等；`install.ps1` 改为极简引导脚本，只负责下载并校验 `scm-install.exe` 后执行。
- `core\build.ps1` 构建 Rust 核心并复制 `scm.exe` / `scm-install.exe` 到根目录、`scm_core.dll` 到 `ui\bin`。

### 性能改善

- 界面数据与动作**不再每次启动 PowerShell 子进程**：`ui\Bridge.cs` / `ui\Actions.cs` 通过 `ui\NativeCore.cs` P/Invoke 调用 `ui\bin\scm_core.dll`，Rust 核心在后台线程直接返回数据 / 执行动作。
- 系统快照、监控采集等只读查询由 Rust 直接完成，**从秒级降到毫秒级**；动作日志仍增量写回界面，任务记录、审计与日志照常落盘。

### C# 原生界面保留，移除 PowerShell 界面与回退

- 保留 C# 原生界面 `ui\bin\ScmUi.exe`（源码 `ui\*.cs`，37 个页面、深色自绘主题）；各页面的数据读取与动作执行全部改由 Rust 核心提供。
- **移除 PowerShell 版界面与回退界面**：`gui\GuiReady.GuiApp.ps1`、`gui\Run-GuiReady*.ps1`、`lib\GuiReady.*.ps1`、根目录 `Start-GuiReadyApp.ps1` / `Start-GuiReady.ps1` / `ScmCli.ps1` / `Resume-GuiReadyPipeline.ps1` / `Install-GuiReadyCommand.ps1`、`launcher\Start-Launcher.ps1` 均已删除；启动器不再回退 PowerShell。
- 旧界面专属的 `-SelfTest` / `-LayoutDump` 开关与 `--powershell-gui` / `SCM_FORCE_PS_GUI` 已移除，`scm.exe gui` 收到这些参数会提示并安全跳过；截图 / GUI 能力自检仍作为 Rust 动作 `guitest` 保留，自检中的 PowerShell 界面回退一并移除。

### 发布包与入口

- 发布包含：`scm.exe`、`scm-install.exe`、`ui\bin\ScmUi.exe`、`ui\bin\scm_core.dll`，外加 `lib\catalog.json`、`launcher\`、`setup\`、`store\`、`scripts\`、`docs\` 等素材；**不再包含 PowerShell 后端**（`gui\` 与 `lib\*.ps1`）。
- 入口脚本更新：`一键运行.bat` → `scm.exe %*`、`打开命令行菜单.bat` → `scm.exe menu`、`安装一行命令.bat` → `scm-install.exe --command-menu`、`launcher\启动图形界面.bat` → `..\scm.exe gui`。
- `pack.ps1` 改为构建 Rust 核心与 C# 界面后打包，完整性清单由 `scm.exe manifest create/verify` 生成与校验，`Sign-GuiReady.ps1` 的清单操作也调用 `scm.exe manifest`；发布资产增加 `scm-install.exe` 及其 `.sha256` 侧车。

### 2008 R2+ 兼容

- Rust 工作区固定 **Rust 1.77.2**，启用 `+crt-static` 静态 CRT，按 Win7 基线 API 设计，目标兼容 Windows Server 2008 R2 SP1 及以上（无需 VC++ 运行库）；C# 界面使用 .NET Framework 4.x（2008 R2 由 `Setup-LegacyPrereq.cmd` 安装 .NET Framework 4.6.2 与 WMF 5.1）。
- 2008 R2 / 2012 / 2012 R2 / 2016 的兼容路径已实现但**仍未经真机验证**，建议在真机验证后再投产；完整实测仍为 Windows Server 2022 Core。

### 保留的 PowerShell 资产

主程序后端与界面不再依赖 PowerShell，但以下 PowerShell 资产继续保留：

- `Setup-LegacyPrereq.ps1` / `Setup-LegacyPrereq.cmd`：Windows Server 2008 R2 前置安装（.NET Framework / WMF 5.1）。
- `setup\console\Set-ScmConsoleFont.ps1`、`scm-term.cmd`、`scm-welcome.cmd`：终端美化助手（conhost 字体与入口提示）。
- `scripts\*.ps1`：脚本库用户脚本（清理临时文件 / 收集诊断包 / 重置网络 / 磁盘检查 / 导出资产清单）。
- `install.ps1`（引导）、`pack.ps1`（打包）、`Sign-GuiReady.ps1`（签名与清单校验入口）。

---

## v2.6 安装器更新（历史）

> 说明：以下为 v2.6 时期旧版 PowerShell 安装器行为的记录。当前 `install.ps1` 已改为引导 Rust 安装器 `scm-install.exe`，环境变量保持兼容，命令行选项改为 `--dest` / `--tier` / `--no-prompt` 等（见上文）。

### 安装时选择服务器版本

`install.ps1` 在文件落地后会询问一次：

| 选项 | 档位 | 行为 |
|---|---|---|
| 1 | `modern` | 2019 及以上：保留 FOD / Windows Admin Center 页面，隐藏 8 个重复系统页 |
| 2 | `legacy` | 2012 R2 / 2016：隐藏 FOD / WAC 相关页面，保留其余系统页 |
| 3 | `old` | 2008 R2：在上一档基础上把存储写操作设为只读 |

细节：

- 按当前系统 build 给出建议默认值（`≥17763` 选 1，`≤7601` 选 3，其余选 2），回车即用
- 选择结果写入 `state\ui-settings.json` 并标记 `FirstRunDone`，首次启动不再弹版本向导
- **升级时沿用上次选择**，不重复打断；只有显式指定才会覆盖
- 非交互场景（管道、计划任务、`-NoPrompt`）自动使用 `auto`，不会卡在等待输入

### 新增参数与环境变量

```powershell
# 参数（先把脚本存成文件，按 UTF-8 读进来执行）
& ([scriptblock]::Create((Get-Content .\install.ps1 -Raw -Encoding UTF8))) -Dest 'D:\SCM' -Tier old -NoPrompt

# 环境变量（irm | iex 场景）
$env:SCM_TIER = 'legacy'
```

`-Tier` / `SCM_TIER` 可选 `auto`、`modern`、`legacy`、`old`；无效值会提示并回退到 `auto`。`-NoPrompt` 跳过所有交互。

### 版本

- 界面标题、关于页显示 v2.6

---

## 安装

两条线路任选，装的是同一个发布包（默认 `v2.6`）：

**Gitee（国内推荐）**

```powershell
irm https://gitee.com/orangearc655743/server-core-manager/raw/main/install.ps1 | iex
```

**GitHub**

```powershell
irm https://raw.githubusercontent.com/Server-Core-Mananger/Server-core-manager/main/install.ps1 | iex
```

当前版本由 `install.ps1` 先下载并校验 `scm-install.exe`（`scm-install.exe.sha256` 或 `SCM_EXPECT_SHA256`），再由安装器下载 `ServerCoreManager.zip` 并校验其 SHA256，哈希不一致会中止且不解压。重复执行等于升级，不会动已有的程序列表、日志与断点状态。

---

## 已知限制

- **2019 以下版本未经真机验证**：2008 R2 / 2012 / 2012 R2 / 2016 只有兼容路径，没有验收结论
- 2008 SP2 及更早不支持（装不了 WMF 5.1）；2008 R2 需要 SP1
- 2019 以下装不了 App Compatibility FOD / Windows Admin Center，相关页面会自动隐藏
- 部分桌面体验组件仍缺 4 个（`twinui.dll` / `themeui.dll` / `themeservice.dll` / `DispBroker.dll`）
- Windows Terminal 不能跑在 Server Core 上，工具提供的是 conhost 美化方案

## 源码

<https://github.com/Server-Core-Mananger/Server-core-manager>
