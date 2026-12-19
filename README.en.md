# Server Core Manager

**Run GUI applications on Windows Server Core — for real.**

Windows Server Core ships without a desktop, without `explorer.exe`, without `dwm.exe`. Most GUI programs (QQ / Electron apps / WPF tools / .NET desktop apps / MMC snap-ins) either crash or render a blank window. This tool turns the whole chain — *complete the graphics stack → add your programs → launch and troubleshoot* — into one-click operations, and it ships with **its own GUI**, so you are not stuck in a terminal all day.

```
Two installation methods:  (1) one-line command   (2) zip package
```

> Chinese documentation: [README.md](README.md)

---

## Table of contents

- [The problem](#the-problem)
- [How it works](#how-it-works)
- [Architecture (C# native UI + Rust core)](#architecture-c-native-ui--rust-core)
- [Repository layout](#repository-layout)
- [Features](#features)
- [Install (1) one-line command](#install-1-one-line-command)
- [Install (2) zip package](#install-2-zip-package)
- [Quick start](#quick-start)
- [Measured results](#measured-results)
- [Requirements](#requirements)
- [Known limitations](#known-limitations)
- [FAQ](#faq)
- [License](#license)

---

## The problem

Advice found around the web for running GUI apps on Server Core is frequently wrong. Every conclusion in this project comes from real testing on Hyper-V with **Windows Server 2022 Core**, and the pitfalls are baked into the code:

| Common claim | What testing actually showed |
|---|---|
| "Just install `Server-Gui-Shell` to get the desktop back" | **That feature does not exist on Server Core.** `Install-WindowsFeature` fails outright. |
| "You can't run GUI apps on Server Core" | **You can.** After installing the official **App Compatibility FOD** and rebooting, WinForms / WPF / Electron all render correctly. |
| "Just run DISM over remote PowerShell" | Over WinRM network tokens, **DISM write operations are denied**. The tool automatically falls back to a SYSTEM scheduled task. |
| "Windows Admin Center works right after install" | The v2 installer **restarts WinRM**, killing the remote session — and **leaves the service stopped**. It needs an explicit finishing step. |
| "Electron apps are just that slow on Server Core" | With `--disable-gpu --disable-software-rasterizer`, measured **3× faster start and 85% less CPU**. |

---

## How it works

**The only official path: App Compatibility Feature on Demand (FOD)**

```
Add-WindowsCapability -Online -Name ServerCore.AppCompatibility~~~~0.0.1.0
→ reboot
→ dwm.exe / dcomp.dll / dwrite.dll are now present
→ GUI applications can render
```

After the FOD is applied, 15 key components appear, including:

`dwm.exe`, `dcomp.dll`, `uDWM.dll`, `dwmcore.dll`, `dwmredir.dll`, `d3d10warp.dll`, `UIAnimation.dll`, `wuceffects.dll`, `mmc.exe`, `explorer.exe`, `eventvwr.exe`, `perfmon.exe`, `resmon.exe` …

Components are tracked in three groups, 51 in total: core baseline 21, FOD-provided 7, and **desktop-experience exclusive 23**. Even after the FOD, **4 of those 23 remain missing** (`twinui.dll`, `themeservice.dll`, `themeui.dll`, `DispBroker.dll`) — which is exactly why the scenarios in [Known limitations](#known-limitations) still do not work.

### Architecture (C# native UI + Rust core)

- **Rust workspace (`core\`)**: Rust 1.77.2 with static CRT (`+crt-static`), designed against Win7-baseline APIs so the binaries run on Server 2008 R2+ without the VC++ redistributable. 2008 R2 / 2012 / 2012 R2 / 2016 are still untested on real hardware — verify on real machines before production use.
  - `core\crates\scm-core` builds **`scm.exe`** (unified entry: GUI launcher, interactive menu, CLI, actions, manifest) and **`scm_core.dll`** (all runner endpoints plus the 207-action catalog/executor with task records, append-only audit and logs).
  - `core\crates\scm-install` builds **`scm-install.exe`** (Rust installer; same environment variables/options as the old `install.ps1`, plus `--command-menu`).
  - `core\crates\scm-sys` wraps Win32 / process / COM / dynamic-loading helpers.
- **C# native UI (`ui\`)**: `ui\bin\ScmUi.exe` is compiled from `ui\*.cs` with the .NET Framework `csc.exe`. `NativeCore.cs` calls `scm_core.dll` through P/Invoke; `Bridge.cs` / `Actions.cs` no longer start PowerShell. The old PowerShell UI and its fallback UI were removed.
- **No PowerShell backend**: all `gui\*.ps1` (PowerShell UI + 29 runners), `lib\*.ps1`, `Start-GuiReadyApp.ps1`, `Start-GuiReady.ps1`, `ScmCli.ps1`, `Resume-GuiReadyPipeline.ps1`, `Install-GuiReadyCommand.ps1` and `launcher\Start-Launcher.ps1` were removed; only `lib\catalog.json` remains under `lib\`. PowerShell 5.1 is still used by the 2008 R2 prerequisite script, the script library (`scripts\*.ps1`), terminal beautification helpers (`setup\console\scm-term.cmd`, `Set-ScmConsoleFont.ps1`) and maintenance scripts (`install.ps1` bootstrap, `pack.ps1`, `Sign-GuiReady.ps1`).

### Repository layout

```
core\              Rust workspace: crates\scm-core (scm.exe + scm_core.dll), scm-install, scm-sys
ui\                C# native UI sources; bin\ holds ScmUi.exe + scm_core.dll (build output)
scm.exe            unified entry (built to the repo root by core\build.ps1)
scm-install.exe    Rust installer (also the target that install.ps1 bootstraps)
一键运行.bat       -> scm.exe (opens the GUI)
打开命令行菜单.bat -> scm.exe menu
安装一行命令.bat   -> scm-install.exe --command-menu
install.ps1        minimal bootstrap: downloads and verifies scm-install.exe, then runs it
pack.ps1           build Rust + UI and package (manifest.sha256 + .sha256 sidecars)
Sign-GuiReady.ps1  signing / manifest verify (manifest work delegated to scm.exe manifest)
lib\               catalog.json only
launcher\          programs.json + 启动图形界面.bat (RDP / logon-shell entry -> ..\scm.exe gui)
setup\             console beautification assets + fallback desktop DLLs
scripts\           script library (PowerShell user scripts)
store\             curated app catalog
docs\              documentation
```

---

## Features

### GUI (37 pages, C# native UI + Rust core, dark theme only)

The self-drawn C# window (`ui\bin\ScmUi.exe`) is backed by `scm_core.dll`; all data, actions, task records, audit and logs come from Rust. Page visibility follows the version tier chosen at install/first run: **2019+** hides the 8 pages duplicated by Windows Admin Center plus the Legacy Toolbox (28 pages visible); **2012 R2–2016** hides the 4 FOD-dependent pages and shows the Legacy Toolbox; **2008 R2** additionally makes the storage page read-only.

| Page(s) | Contents |
|---|---|
| **Overview** | 4 metric cards (CPU / memory / system disk / key services), key services with restart, recent system errors/warnings, top memory processes, 3 trend bars; refreshes every 5 seconds |
| **App Store** | 24 curated apps in 9 categories, filters, search, batch install queue, import/export `packages.config`; offers to install Chocolatey automatically when no package manager is present |
| **Environment** | 7 status cards (OS build / graphics components / render pipeline / .NET runtimes / logon sessions / UAC / Web management) plus one-click completion, re-scan, GUI self-test, verdict routing, auto-logon, Windows Admin Center |
| **Role & Features / Security Baseline** | GUI wrapper for `Install-WindowsFeature` / `Uninstall-WindowsFeature`; 10 locally verifiable security baseline checks with evidence and safe auto-fixes |
| **Program Management / Compatibility Catalog** | Add program, launch, edit launch arguments, persistent background launch, diagnostics, remove; measured compatibility profiles from `lib\catalog.json` and static PE classification |
| **SCM Add-ons / Runtimes / Databases** | Download scterm / scm-top / Textm release packages (GitHub or Gitee); Node / Python / Go / Java / PHP / Bun version manager; PostgreSQL / MySQL install, service, backup, create/restore |
| **System Tools / Terminal Beautification** | Local tool shortcuts (Notepad, Command Prompt, beautified terminal, MMC, Resource Monitor, System Info, PowerShell ISE); Nerd Font + Oh My Posh + Fastfetch + 6 themes + restore + optional PowerShell 7 |
| **Legacy Toolbox** | Features for 2012 R2 / 2008 R2 (default on below 2019, toggleable): machine name, time zone, RDP, WinRM, firewall port, IP/DNS, auto-update, .NET 4.8 / WMF 5.1 / VC++ install, system info, tuning |
| **System management** | Windows Update, Network, Diagnostic Tools (ports / processes / snapshots), Local Accounts, Services, Software & Permissions (uninstall / SMB / NTFS), Firewall, Storage & Backup, Scheduled Tasks, Role Tools (Hyper-V / IIS / print / SMB), Notifications, System Maintenance (certificates / drivers / startup / backups) |
| **Operations** | Log Center, Monitoring & Alerts, Batch Management, Script Library, Report Center, Task Center, Automation (guards / scheduled plans / directory backups / port patrol / BITS download queue), Audit Log, Remote Hosts (WinRM / DPAPI credentials) |
| **All Actions / Settings / About** | All actions by group with parameter forms and preview; version tier, visibility switches, GitHub/Gitee self-update; author/version/links and integrity self-check |

### 207 actions, 46 groups

The Rust catalog (`core\crates\scm-core\src\actions_catalog.rs`) contains **207 actions in 46 groups**; the version policy shows **151–189 actions / 37–41 groups** (2008 R2: 186 / 41). They cover one-click flows, detection & diagnostics (including real GUI capability self-test with screenshot evidence), program profiles, FOD / .NET / desktop DLL provisioning, App Store, runtimes, databases, roles & features, security & compliance, AI helper, sessions & logon, Windows Admin Center, configuration backup, remote ops, guards / scheduled plans / backups / port patrol / downloads, terminal beautification, Windows Update, network / accounts / services / firewall / storage / scheduled tasks, files & logs, role tools, notifications, SCM add-ons, metrics & alerts, certificates / drivers / startup / backups, batch management, network diagnostics, process analysis, software & permissions, maintenance windows, report center, script library and the Legacy Toolbox. Every action runs through the Rust executor with task records, append-only audit and logs.

### Windows Admin Center, one-click

- If no installer is present locally, it **downloads from the official URL** (`aka.ms/WACDownload`, ~140 MB). Use `-NoDownload` for offline / air-gapped environments.
- Detects both installer generations and dispatches the right silent arguments: classic MSI uses `msiexec` + `SME_*`; v2 (Inno Setup) uses `/VERYSILENT`.
- After installing it **opens the firewall, sets automatic startup, starts the service, and probes `/shell/`** before printing the browser URL.
- Everything runs through a SYSTEM scheduled task, because the v2 installer restarts WinRM and would otherwise kill the calling session.

### Program compatibility profiles (`lib/catalog.json`)

Every entry carries **measured evidence**, not guesswork:

```json
{
  "id": "qq-nt",
  "name": "Tencent QQ NT (Electron)",
  "verdict": "works (recommended args)",
  "launchArgs": "--disable-gpu --disable-software-rasterizer",
  "verifiedOn": "20348.2700",
  "evidence": "A/B test: default 18.2s to first window / 30.5s CPU; with args 6.0s / 4.6s"
}
```

When you add a program, the tool reads its PE header to classify it as .NET / Electron / WPF / native, then **fills in the measured recommended arguments automatically**.

---

## Install (1) one-line command

In an **administrator** PowerShell (Gitee is recommended from mainland China):

```powershell
irm https://raw.githubusercontent.com/Server-Core-Mananger/Server-core-manager/main/install.ps1 | iex
# or: irm https://gitee.com/orangearc655743/server-core-manager/raw/main/install.ps1 | iex
```

`install.ps1` is now a **minimal bootstrap script**: it downloads the Rust installer `scm-install.exe` (GitHub Releases first, then Gitee Releases), verifies its executable header and `.sha256` sidecar (or `SCM_EXPECT_SHA256`), then runs it. `scm-install.exe` does the real work: downloads `ServerCoreManager.zip` (default `v3.0`; GitHub → Gitee, verifies `PK` magic + SHA256), extracts it to `C:\Program Files\ServerCoreManager`, clears the "from the Internet" file block, asks for the server version tier, installs the `scm` command (a `%SystemRoot%\System32\scm.cmd` shim calling the tool's `scm.exe`) and configures the terminal entry hints.

Afterwards, **type `scm` in any directory** to open the GUI (it self-elevates once, exactly like `sconfig`).

To change defaults, use environment variables (`iex` cannot forward parameters):

```powershell
$env:SCM_DEST = 'D:\SCM'      # change install directory
$env:SCM_NO_COMMAND = '1'     # skip the scm command
$env:SCM_VERSION = 'v3.0'     # release tag used by both GitHub and Gitee
$env:SCM_TIER = 'auto'        # auto / modern / legacy / old; skips the prompt
$env:SCM_NO_PROMPT = '1'      # non-interactive
irm https://raw.githubusercontent.com/Server-Core-Mananger/Server-core-manager/main/install.ps1 | iex
```

Or save [install.ps1](install.ps1) as a file and load it as UTF-8 (do not run `.\install.ps1` directly: Windows PowerShell 5.1 reads BOM-less files as ANSI, and the Chinese text can break parsing). The script forwards everything to `scm-install.exe`, which can also be run directly:

```powershell
# environment variables + bootstrap script
$env:SCM_DEST = 'D:\SCM'; $env:SCM_NO_COMMAND = '1'
& ([scriptblock]::Create((Get-Content .\install.ps1 -Raw -Encoding UTF8)))

# or call the Rust installer directly (also supports --local-zip for offline installs)
.\scm-install.exe --dest 'D:\SCM' --tier old --no-prompt
.\scm-install.exe --local-zip .\ServerCoreManager.zip --dest 'D:\SCM'
```

> **Re-running performs an upgrade**: program files are overwritten, but your program list (`launcher\programs.json`), logs and resume state are preserved.

---

## Install (2) zip package

1. Download `ServerCoreManager.zip` from [Releases](https://github.com/Server-Core-Mananger/Server-core-manager/releases)
2. Extract anywhere, e.g. `D:\ServerCoreManager`
3. Right-click **Run as administrator** on `一键运行.bat` ("Run" — the file name is Chinese)

### What's inside

```
ServerCoreManager.zip
├─ 一键运行.bat              ← double-click entry (calls scm.exe; opens the GUI, self-elevates)
├─ 打开命令行菜单.bat        ← calls scm.exe menu (Rust interactive menu)
├─ 安装一行命令.bat          ← calls scm-install.exe --command-menu (install / uninstall scm)
├─ scm.exe                   ← unified entry (Rust: GUI launcher, menu, CLI, actions, manifest)
├─ scm-install.exe           ← Rust installer (also runnable directly)
├─ ui\bin\ScmUi.exe          ← C# native UI
├─ ui\bin\scm_core.dll       ← Rust core library (called by the UI via P/Invoke)
├─ install.ps1 / pack.ps1 / Sign-GuiReady.ps1 / Setup-LegacyPrereq.* / LICENSE / README* / RELEASE_NOTES.md
├─ lib\catalog.json          ← compatibility catalog only (old PowerShell modules removed)
├─ launcher\                 ← programs.json + 启动图形界面.bat (RDP panel / logon-shell entry)
├─ setup\console\            ← terminal beautification themes/text assets (fonts & exes downloaded on demand)
├─ setup\dll\                ← fallback desktop-experience DLL assets
├─ store\                    ← curated app catalog (24 entries)
├─ scripts\                  ← script library user scripts (still PowerShell)
└─ docs\                     ← documentation assets
```

> The release package **no longer contains** `gui\` (PowerShell UI + 29 runners) or `lib\*.ps1` (PowerShell capability modules); the UI and backend are entirely `ui\bin\ScmUi.exe` + `ui\bin\scm_core.dll` + `scm.exe`.
>
> If PowerShell refuses to run the scripts after a manual extraction, the package carries the "from the Internet" mark. Run once in the tool directory:
> `Get-ChildItem -Recurse *.ps1 | Unblock-File`

---

## Quick start

1. **Open the tool** — `scm`, or double-click `一键运行.bat`
2. **Look at the Environment page** — the 7 cards tell you what's missing
3. **Click "one-click completion"** — installs the official App Compatibility FOD (a few hundred MB from Windows Update)
4. **Reboot** — required for the graphics components to load. The tool supports **resuming across reboots**; open it again and it continues where it left off
5. **Add your program on the Software page** — measured recommended arguments are filled in automatically
6. **Launch** — if it fails, click "launch diagnostics": it inspects the event log, WER records, and missing DLLs/runtimes, then suggests what to do

---

## Measured results

All on **Windows Server 2022 Core (build 20348.2700)** under Hyper-V.

### Tencent QQ NT 9.9.35 (Electron)

| Launch arguments | Time to first window | Memory | CPU time |
|---|---|---|---|
| default | 18.2 s | 385.9 MB | 30.5 s |
| `--disable-gpu` | 15.1 s | — | — |
| **`--disable-gpu --disable-software-rasterizer`** | **6.0 s** | **325.7 MB** | **4.6 s** |

9 processes running normally afterwards. The reason: Server Core has no GPU driver and no full DWM composition, so Chromium's GPU process fails and retries repeatedly, which delays startup and burns CPU.

### MSLX-Daemon (.NET 10 / ASP.NET Core)

Missing the .NET 10.0.0 runtime → deployed 10.0.12 in portable (zip) mode → Kestrel started and listened on `1027`; the web console rendered correctly in a browser and login succeeded.

### Auto-logon, end to end

LSA secret written (password never stored in plaintext in the registry) → real reboot → auto-logon into the `console` session → full GUI self-test passed (full-screen capture 98.2% non-black).

### GUI capability self-test

GUI capability self-test is the Rust action `guitest`: it really creates WinForms/WPF windows in the interactive session (optionally launches Notepad / MMC / Performance Monitor), captures a screenshot and computes pixel statistics to decide whether GUI rendering works. Run it from the Environment page or **All Actions → Detection & Diagnostics → GUI capability self-test**. The old PowerShell UI's `-SelfTest` / `-LayoutDump` switches (and `--powershell-gui` / `SCM_FORCE_PS_GUI`) were removed with that UI; `scm.exe gui` recognizes them, prints a notice and skips, and **no longer falls back to PowerShell**. C# UI layout auditing is done by a development-time test harness that loads `ui\bin\ScmUi.exe` as an assembly and walks every page at 1240×820 and 1024×700.

---

## Requirements

| Item | Requirement |
|---|---|
| OS | Target: **Windows Server 2008 R2 SP1 and later** **Core** (2008 R2 / 2012 / 2012 R2 / 2016 / 2019 / 2022 / 2025). Only **2022 Core (build 20348.2700)** has been fully tested; **versions below 2019 are untested on real hardware**. The Rust core/installer are designed with **Rust 1.77.2 + static CRT + Win7-baseline APIs** to run on 2008 R2+, but please verify on real machines before production |
| Runtime | Rust core (`scm.exe` / `scm-install.exe` / `ui\bin\scm_core.dll`) uses static CRT — no VC++ redistributable required. The C# UI (`ui\bin\ScmUi.exe`) needs .NET Framework 4.x (bundled on modern Windows; on 2008 R2 install .NET 4.6.2 + WMF 5.1 via `Setup-LegacyPrereq.cmd`) |
| PowerShell | 5.1 or later, only for the 2008 R2 prerequisite script, the script library (`scripts\*.ps1`), terminal beautification helpers (`scm-term.cmd` / `Set-ScmConsoleFont.ps1`) and maintenance scripts (`install.ps1` / `pack.ps1` / `Sign-GuiReady.ps1`). **The main backend and UI no longer depend on PowerShell** |
| Privileges | Administrator (provisioning, WAC, LSA writes all require it) |
| Disk | ~5 GB free on C: recommended (FOD package + components) |
| Network | Windows Update reachable for the FOD; offline environments can use a FOD ISO with `-Source` |

---

## Known limitations

Stated honestly — what this cannot do:

1. **UWP / XAML apps do not work.** After the FOD, `twinui.dll` is still missing.
2. **The UI uses the classic theme.** `themeservice.dll` / `themeui.dll` are missing, so windows do not get the modern theme and look closer to Windows 7 / Classic. The missing `DispBroker.dll` limits some display-related capabilities as well.
3. **Of the 23 desktop-experience components, 4 remain missing** even after completion: `twinui.dll`, `themeservice.dll`, `themeui.dll`, `DispBroker.dll`.
4. **Not a remote-desktop replacement.** This tool adds graphics capability *on the Server Core machine itself*; programs render locally. "Run a GUI on a headless box and view it over the network" is a different direction — see the "Phase B (IDD remote rendering) guide" inside the tool.
5. **No GPU acceleration for Electron apps.** They fall back to software rendering, hence the recommended disable-GPU arguments. That is a property of the Server Core environment, not a defect of this tool.
6. **The FOD download from Windows Update is large and network-sensitive** and can fail. The tool includes Chinese remediation hints for common error codes (`0x800f0954` / `0x800f0831` / `0x80240021`, etc.).

---

## FAQ

**Q: Is a reboot really required?**
Yes. The graphics components (`dwm.exe`, `dcomp.dll`, …) only load after a reboot. The tool resumes across reboots — reopen it and it continues.

**Q: After the FOD the UI still looks dated / theming is off.**
Expected. See limitation #2.

**Q: `scm` says the tool entry cannot be found.**
The tool directory was moved or renamed. Re-run `安装一行命令.bat` (or `scm-install.exe --command-menu`) from that directory — the generated `.cmd` has the tool path baked in and points at `scm.exe`.

**Q: PowerShell says the file is not digitally signed.**
This only affects bundled PowerShell assets (`scripts\*.ps1`, beautification helpers, the 2008 R2 prerequisite script, `pack.ps1` / `Sign-GuiReady.ps1`); `scm.exe` / `ScmUi.exe` / `scm_core.dll` are unaffected. The package carries the "from the Internet" mark — run `Get-ChildItem <tool dir> -Recurse *.ps1 | Unblock-File`. The one-line install method handles this automatically.

**Q: Where did the old PowerShell UI / `ScmCli.ps1` / `GuiReady.*.ps1` go?**
The backend and UI migrated to Rust + C#. The old PowerShell UI, its fallback, `gui\*.ps1`, `lib\*.ps1`, `Start-GuiReady*.ps1`, `ScmCli.ps1`, `Install-GuiReadyCommand.ps1`, `Resume-GuiReadyPipeline.ps1` and `launcher\Start-Launcher.ps1` were removed; the same capabilities are now provided by `scm.exe`, `ui\bin\ScmUi.exe` and `ui\bin\scm_core.dll`. Only PowerShell assets such as the script library, terminal beautification helpers, 2008 R2 prerequisites and packaging/signing scripts remain.

**Q: Windows Admin Center is installed but unreachable.**
Run "Windows Admin Center → status check" first. Two key points: **the entry point is `/shell/`, not the root path** (the root returns 403, which is the normal status code of the sign-in page, not a failure); and the self-signed certificate requires clicking "continue" in the browser.

**Q: Why use this instead of following a tutorial manually?**
Because it chains "decide which route applies → install the right thing → verify it worked → diagnose when it doesn't" into one flow, and rules out the misinformation circulating in the community (such as `Server-Gui-Shell`) up front. You can absolutely run the commands yourself — the tool just saves you the work.

---

## Uninstall

```powershell
# 1) remove the one-word command: run 安装一行命令.bat (scm-install.exe --command-menu) and choose [2]
.\scm-install.exe --command-menu
#    It only deletes the wrapper it created (default %SystemRoot%\System32\scm.cmd)

# 2) delete the install directory (the tool writes no registry keys other than the auto-logon entry below)
Remove-Item 'C:\Program Files\ServerCoreManager' -Recurse -Force
```

If you enabled **auto-logon**, disable it inside the tool first ("Sessions & logon → auto-logon → disable"), otherwise the auto-logon configuration remains in the registry and LSA. If you enabled **terminal beautification**, use "Terminal Beautification → restore" before deleting the directory so the `HKCU` console appearance and `scm-term` command are cleaned up.

An already-installed **App Compatibility FOD is not removed** (it is a system component). To remove it:

```powershell
Remove-WindowsCapability -Online -Name ServerCore.AppCompatibility~~~~0.0.1.0
```

---

## License

[GPL-3.0](LICENSE) — free to use, modify and distribute; derivative works must be distributed under GPL-3.0 with corresponding source, keeping the copyright and license notice.

Every "measured result" in this project comes from a real test record. Contributions of verified hardware/software profiles (`lib/catalog.json`) are welcome.
