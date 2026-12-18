# SCM 网页面板 · PowerShell 持久控制台宿主
# 由 Pode 面板按需拉起，监听 127.0.0.1 随机端口，通过 JSON 行协议提供：
#   run / poll / stop / reset / ping
# 一个持久 Runspace 保存变量、当前目录与已加载模块；命令输出逐行流式返回。
param([int]$Port = 0)

$ErrorActionPreference = 'Continue'
try { [Console]::OutputEncoding = [System.Text.Encoding]::UTF8 } catch { }

$root = Split-Path -Parent $PSScriptRoot
$stateDir = Join-Path $root 'state'
if (-not (Test-Path -LiteralPath $stateDir)) { New-Item -ItemType Directory -Path $stateDir -Force | Out-Null }
$stateFile = Join-Path $stateDir 'console-host.json'
$token = [guid]::NewGuid().ToString('N')
$esc = [string][char]27

$listener = $null
try {
    $listener = New-Object System.Net.Sockets.TcpListener([System.Net.IPAddress]::Loopback, $Port)
    $listener.Start()
} catch {
    exit 1
}
$actualPort = [int]$listener.LocalEndpoint.Port

$S = @{
    seq        = 0
    entries    = New-Object System.Collections.ArrayList
    running    = $false
    command    = ''
    startedAt  = ''
    stopped    = $false
    ps         = $null
    output     = $null
    input      = $null
    async      = $null
    outIdx     = 0
    errIdx     = 0
    warnIdx    = 0
    infoIdx    = 0
    verboseIdx = 0
    cwd        = ''
    runspace   = $null
    maxEntries = 4000
}

function New-ConsoleRunspace {
    $rs = [runspacefactory]::CreateRunspace()
    $rs.Open()
    $ps = [powershell]::Create()
    $ps.Runspace = $rs
    $null = $ps.AddScript('$ProgressPreference = "SilentlyContinue"; (Get-Location).Path')
    $r = $ps.Invoke()
    $ps.Dispose()
    $cwd = ''
    if ($r -and $r.Count -gt 0) { $cwd = [string]$r[0] }
    return @{ rs = $rs; cwd = $cwd }
}

$init = New-ConsoleRunspace
$S.runspace = $init.rs
$S.cwd = [string]$init.cwd

function Add-Entry {
    param([string]$Text, [string]$Kind = 'out')
    if ($null -eq $Text) { return }
    $S.seq++
    [void]$S.entries.Add(@{ seq = $S.seq; text = $Text; kind = $Kind })
    while ($S.entries.Count -gt $S.maxEntries) { $S.entries.RemoveAt(0) }
}

function Write-StateFile {
    try {
        $obj = @{ port = $actualPort; token = $token; pid = $PID; started = (Get-Date).ToString('o') }
        $tmp = $stateFile + '.tmp'
        [System.IO.File]::WriteAllText($tmp, ($obj | ConvertTo-Json -Compress), (New-Object System.Text.UTF8Encoding($false)))
        Move-Item -LiteralPath $tmp -Destination $stateFile -Force
    } catch { }
}
Write-StateFile

function Send-Json {
    param($Client, $Obj)
    try {
        $text = ($Obj | ConvertTo-Json -Depth 6 -Compress)
        $bytes = [System.Text.Encoding]::UTF8.GetBytes($text + "`n")
        $stream = $Client.GetStream()
        $stream.Write($bytes, 0, $bytes.Length)
        $stream.Flush()
    } catch { }
}

function Drain-Output {
    if (-not $S.ps) { return }
    try {
        while ($S.outIdx -lt $S.output.Count) {
            $item = $S.output[$S.outIdx]
            $S.outIdx++
            if ($null -eq $item) { continue }
            $txt = ''
            try { $txt = [string]$item } catch { }
            if ($null -eq $txt) { continue }
            foreach ($line in ($txt -split "`r?`n")) { Add-Entry $line 'out' }
        }
    } catch { }
    try {
        $errs = $S.ps.Streams.Error
        while ($S.errIdx -lt $errs.Count) {
            $e = $errs[$S.errIdx]
            $S.errIdx++
            $msg = ''
            try { $msg = $e.ToString() } catch { $msg = [string]$e }
            foreach ($line in ($msg -split "`r?`n")) { Add-Entry ($esc + '[31m' + $line + $esc + '[0m') 'err' }
        }
    } catch { }
    try {
        $ws = $S.ps.Streams.Warning
        while ($S.warnIdx -lt $ws.Count) {
            $w = $ws[$S.warnIdx]
            $S.warnIdx++
            foreach ($line in (([string]$w) -split "`r?`n")) { Add-Entry ($esc + '[33m' + $line + $esc + '[0m') 'warn' }
        }
    } catch { }
    try {
        $infos = $S.ps.Streams.Information
        while ($S.infoIdx -lt $infos.Count) {
            $inf = $infos[$S.infoIdx]
            $S.infoIdx++
            $msg = ''
            try { $msg = [string]$inf.MessageData } catch { }
            foreach ($line in ($msg -split "`r?`n")) { Add-Entry $line 'out' }
        }
    } catch { }
    try {
        $vs = $S.ps.Streams.Verbose
        while ($S.verboseIdx -lt $vs.Count) {
            $item = $vs[$S.verboseIdx]
            $S.verboseIdx++
            foreach ($line in (([string]$item) -split "`r?`n")) { Add-Entry ($esc + '[90m' + $line + $esc + '[0m') 'out' }
        }
    } catch { }
}

function Update-Cwd {
    if (-not $S.runspace) { return }
    try {
        $ps = [powershell]::Create()
        $ps.Runspace = $S.runspace
        $null = $ps.AddScript('(Get-Location).Path')
        $r = $ps.Invoke()
        $ps.Dispose()
        if ($r -and $r.Count -gt 0) { $S.cwd = [string]$r[0] }
    } catch { }
}

function Check-Active {
    if (-not $S.running) { return }
    Drain-Output
    if ($S.async -and $S.async.IsCompleted) {
        try { $null = $S.ps.EndInvoke($S.async) } catch {
            if (-not $S.stopped) {
                $m = $_.Exception.Message
                if ($m) { Add-Entry ($esc + '[31m' + $m + $esc + '[0m') 'err' }
            }
        }
        Drain-Output
        try { $S.ps.Dispose() } catch { }
        $S.ps = $null
        $S.output = $null
        $S.input = $null
        $S.async = $null
        $S.running = $false
        Update-Cwd
    }
}

$wrapperScript = @'
param([string]$__scm_cmd)
$ProgressPreference = 'SilentlyContinue'
$ErrorActionPreference = 'Continue'
try {
    Invoke-Expression $__scm_cmd | Out-String -Stream -Width 240
} catch {
    Write-Error $_
}
'@

function Start-Command {
    param([string]$Cmd)
    if ($S.running) { return @{ ok = $false; message = '上一条命令仍在运行，请先停止或等待完成' } }
    if ([string]::IsNullOrWhiteSpace($Cmd)) { return @{ ok = $false; message = '命令不能为空' } }
    $S.command = $Cmd
    $S.startedAt = (Get-Date).ToString('s')
    $S.stopped = $false
    Add-Entry ('PS ' + $S.cwd + '> ' + $Cmd) 'cmd'
    $out = New-Object System.Management.Automation.PSDataCollection[System.Management.Automation.PSObject]
    $inp = New-Object System.Management.Automation.PSDataCollection[System.Management.Automation.PSObject]
    $inp.Complete()
    $ps = [powershell]::Create()
    $ps.Runspace = $S.runspace
    $null = $ps.AddScript($wrapperScript).AddArgument($Cmd)
    $S.ps = $ps
    $S.output = $out
    $S.input = $inp
    $S.outIdx = 0; $S.errIdx = 0; $S.warnIdx = 0; $S.infoIdx = 0; $S.verboseIdx = 0
    try {
        $S.async = $ps.BeginInvoke($inp, $out)
    } catch {
        $msg = $_.Exception.Message
        Add-Entry ($esc + '[31m' + $msg + $esc + '[0m') 'err'
        try { $ps.Dispose() } catch { }
        $S.ps = $null; $S.output = $null; $S.input = $null; $S.async = $null
        return @{ ok = $false; message = $msg }
    }
    $S.running = $true
    return @{ ok = $true; seq = $S.seq; running = $true }
}

while ($true) {
    try {
        while ($listener.Pending()) {
            $client = $listener.AcceptTcpClient()
            try {
                $client.ReceiveTimeout = 3000
                $client.SendTimeout = 3000
                $reader = New-Object System.IO.StreamReader($client.GetStream(), [System.Text.Encoding]::UTF8)
                $line = $reader.ReadLine()
                if ($line) {
                    $req = $null
                    try { $req = $line | ConvertFrom-Json } catch { }
                    if (-not $req) {
                        Send-Json $client @{ ok = $false; message = 'bad request' }
                    } elseif ([string]$req.token -ne $token) {
                        Send-Json $client @{ ok = $false; message = 'unauthorized' }
                    } else {
                        switch ([string]$req.action) {
                            'ping' {
                                Send-Json $client @{ ok = $true; port = $actualPort }
                            }
                            'run' {
                                $r = Start-Command ([string]$req.command)
                                Send-Json $client $r
                            }
                            'stop' {
                                if ($S.running -and $S.ps) {
                                    $S.stopped = $true
                                    try { $S.ps.Stop() } catch { }
                                    Add-Entry ($esc + '[33m^C 已请求停止当前命令' + $esc + '[0m') 'sys'
                                    Send-Json $client @{ ok = $true; message = 'stop requested' }
                                } else {
                                    Send-Json $client @{ ok = $true; message = 'not running' }
                                }
                            }
                            'reset' {
                                if ($S.running -and $S.ps) {
                                    try { $S.ps.Stop() } catch { }
                                    Start-Sleep -Milliseconds 250
                                }
                                if ($S.ps) { try { $S.ps.Dispose() } catch { } }
                                $S.ps = $null; $S.output = $null; $S.input = $null; $S.async = $null
                                $S.running = $false; $S.stopped = $false
                                if ($S.runspace) {
                                    try { $S.runspace.Close(); $S.runspace.Dispose() } catch { }
                                }
                                $init = New-ConsoleRunspace
                                $S.runspace = $init.rs
                                $S.cwd = [string]$init.cwd
                                Add-Entry '会话已重置（变量、目录与模块已清空）' 'sys'
                                Send-Json $client @{ ok = $true; seq = $S.seq; cwd = $S.cwd }
                            }
                            'poll' {
                                Check-Active
                                $since = 0
                                try { $since = [int64]$req.since } catch { }
                                $reset = $false
                                if ($since -gt $S.seq) { $since = 0; $reset = $true }
                                $lines = @()
                                foreach ($e in $S.entries) {
                                    if ([int64]$e.seq -gt $since) { $lines += $e }
                                }
                                $cmd = ''
                                if ($S.running) { $cmd = $S.command }
                                Send-Json $client @{
                                    ok      = $true
                                    seq     = $S.seq
                                    running = [bool]$S.running
                                    cwd     = $S.cwd
                                    lines   = $lines
                                    reset   = $reset
                                    command = $cmd
                                    prompt  = ('PS ' + $S.cwd + '> ')
                                }
                            }
                            default {
                                Send-Json $client @{ ok = $false; message = 'unknown action' }
                            }
                        }
                    }
                }
            } catch { } finally {
                try { $client.Close() } catch { }
            }
        }
        if ($S.running) { Check-Active }
        Start-Sleep -Milliseconds 40
    } catch {
        Start-Sleep -Milliseconds 200
    }
}
