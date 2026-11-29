# SCM 网页面板后端模块
#
# 面板的页面 / 表单 / 表格脚本在 Pode 的 web runspace 里执行，看不到启动脚本里的函数。
# 把 lib\GuiReady.*.ps1 在模块作用域里 dot-source 一遍，再由 Start-ScmWeb.ps1 调用
# Export-PodeModule，Pode 就会自动把它导入每个 runspace。

$root   = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)   # web\ScmWeb.Backend -> 工具根目录
$libDir = Join-Path $root 'lib'

$libNames = @(
    'GuiReady.Common.ps1', 'GuiReady.Monitor.ps1', 'GuiReady.Services.ps1', 'GuiReady.Proc.ps1',
    'GuiReady.Logs.ps1', 'GuiReady.Files.ps1', 'GuiReady.Accounts.ps1', 'GuiReady.Legacy.ps1',
    'GuiReady.Network.ps1', 'GuiReady.Firewall.ps1', 'GuiReady.Storage.ps1', 'GuiReady.Update.ps1',
    'GuiReady.SysTasks.ps1', 'GuiReady.Maintenance.ps1', 'GuiReady.Role.ps1', 'GuiReady.Software.ps1',
    'GuiReady.Web.ps1'
)
foreach ($n in $libNames) {
    $p = Join-Path $libDir $n
    if (Test-Path -LiteralPath $p) { . $p }
}
