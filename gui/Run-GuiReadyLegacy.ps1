# GuiReady 老版本工具箱 runner（2012 R2 / 2008 R2）
#
# 只负责只读视图：quick / prereq / asset / tune。
# 写操作（改计算机名、时区、RDP、WinRM、防火墙、装运行库、调优）都走动作层
# gui\Run-GuiReadyAction.ps1，带任务记录与审计。
#
# 封套与其它 runner 一致：-Mode <m> -OutFile <json>

param(
    [Parameter(Mandatory = $true)][string]$Mode,
    [Parameter(Mandatory = $true)][string]$OutFile,
    [string]$ArgsFile = ''
)

$ErrorActionPreference = 'Continue'
try { [Console]::OutputEncoding = [System.Text.Encoding]::UTF8 } catch { }

$toolRoot = Split-Path -Parent $PSScriptRoot
$libDir   = Join-Path $toolRoot 'lib'

$Global:GuiReadyLogFile = Join-Path $toolRoot ('logs\legacy-{0}.log' -f (Get-Date -Format 'yyyyMMdd'))

foreach ($f in @('GuiReady.Common.ps1', 'GuiReady.Legacy.ps1')) {
    $p = Join-Path $libDir $f
    if (Test-Path -LiteralPath $p) { . $p }
}

if ($ArgsFile -and (Test-Path -LiteralPath $ArgsFile)) {
    try { Remove-Item -LiteralPath $ArgsFile -Force -ErrorAction SilentlyContinue } catch { }
}

function Write-LegacyResult {
    param($Data, $Items, [string]$ErrorText = '')
    $o = [ordered]@{
        Mode  = $Mode
        Stamp = (Get-Date).ToString('o')
        Error = $ErrorText
        Data  = $Data
        Items = @($Items)
    }
    try {
        $utf8 = New-Object System.Text.UTF8Encoding($false)
        $json = $o | ConvertTo-Json -Depth 10 -Compress
        $tmp  = $OutFile + '.tmp'
        [System.IO.File]::WriteAllText($tmp, $json, $utf8)
        Move-Item -LiteralPath $tmp -Destination $OutFile -Force
    } catch { }
}

try {
    switch ($Mode) {
        'quick' {
            $r = Get-GuiReadyLegacyQuick
            Write-LegacyResult -Data $r.Data -Items $r.Items
        }
        'prereq' {
            $r = Get-GuiReadyLegacyPrereq
            Write-LegacyResult -Data $r.Data -Items $r.Items
        }
        'asset' {
            $r = Get-GuiReadyLegacyAsset
            Write-LegacyResult -Data $r.Data -Items $r.Items
        }
        'tune' {
            $r = Get-GuiReadyLegacyTune
            Write-LegacyResult -Data $r.Data -Items $r.Items
        }
        default {
            Write-LegacyResult -Data $null -Items @() -ErrorText ('unknown mode: ' + $Mode)
            exit 2
        }
    }
    exit 0
} catch {
    Write-LegacyResult -Data $null -Items @() -ErrorText $_.Exception.Message
    exit 1
}
