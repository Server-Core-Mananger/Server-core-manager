@{
    RootModule        = 'ScmWeb.Backend.psm1'
    ModuleVersion     = '1.0.0'
    GUID              = 'a7f3f0d4-2a63-4c1c-9a8e-6f2b7c5d1e90'
    Author            = 'SCM'
    Description       = 'SCM 网页面板后端：把 lib\GuiReady.*.ps1 的函数导出给 Pode 的 web runspace。'
    PowerShellVersion = '5.1'
    FunctionsToExport = '*'
    CmdletsToExport   = @()
    VariablesToExport = @()
    AliasesToExport   = @()
}
