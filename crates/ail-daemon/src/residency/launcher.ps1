param(
    [Parameter(Mandatory = $true)][string]$Instance
)

$ErrorActionPreference = 'Stop'
$Dir = $PSScriptRoot
$Bin = Join-Path $Dir 'bin\ail.exe'
$LogDir = Join-Path $Dir 'logs'
$Log = Join-Path $LogDir 'launcher.log'
$LockPath = Join-Path $Dir 'launcher.lock'
$PidPath = Join-Path $Dir 'launcher.pid'
$Utf8 = [Text.UTF8Encoding]::new($false)
[void][IO.Directory]::CreateDirectory($LogDir)

function Write-Log([string]$Text) {
    $line = '{0} launcher={1} {2}' -f [DateTime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ssZ'), $PID, $Text
    $bytes = $Utf8.GetBytes($line + "`n")
    $stream = [IO.File]::Open($Log, [IO.FileMode]::Append, [IO.FileAccess]::Write, [IO.FileShare]::ReadWrite)
    try { $stream.Write($bytes, 0, $bytes.Length) } finally { $stream.Dispose() }
}

function Quote-Arg([string]$Value) {
    '"' + ($Value -replace '(\\*)"', '$1$1\"' -replace '\\+$', '$&$&') + '"'
}

trap {
    Write-Log "launcher failed: $_"
    exit 1
}

try {
    $lock = [IO.File]::Open($LockPath, [IO.FileMode]::OpenOrCreate, [IO.FileAccess]::ReadWrite, [IO.FileShare]::None)
} catch {
    $reason = "refused: cannot hold $LockPath, another launcher may run: $($_.Exception.Message)"
    Write-Log $reason
    [Console]::Error.WriteLine("@ROLE@ launcher $reason")
    exit 1
}
[IO.File]::WriteAllText($PidPath, "$PID`n", $Utf8)
Write-Log "launcher started dir=$Dir instance=$Instance session=$((Get-Process -Id $PID).SessionId)"
@SWITCH_BEGIN@

$env:@LAUNCHER_ENV@ = '1'
$Prev = "$Bin.prev"
$Staged = "$Bin.staged"
$Failed = "$Bin.failed"
$SwitchDir = Join-Path $Dir 'switch'
$Plan = Join-Path $SwitchDir 'plan'
$Trial = Join-Path $SwitchDir 'trial'
$Ack = Join-Path $SwitchDir 'ack'
$Result = Join-Path $SwitchDir 'result'
$RolledBack = Join-Path $SwitchDir 'rolled_back_ids'

function Read-Value([string]$Path, [string]$Key) {
    foreach ($line in [IO.File]::ReadAllLines($Path)) {
        if ($line.StartsWith("$Key=")) {
            return $line.Substring($Key.Length + 1)
        }
    }
    return ''
}

function Move-File([string]$From, [string]$To) {
    for ($try = 1; ; $try++) {
        try {
            if ([IO.File]::Exists($To)) {
                [IO.File]::Replace($From, $To, [NullString]::Value)
            } else {
                [IO.File]::Move($From, $To)
            }
            return
        } catch {
            if ($try -ge 50) { throw "cannot move $From to ${To}: $($_.Exception.Message)" }
            Start-Sleep -Milliseconds 100
        }
    }
}

function Remove-File([string]$Path) {
    for ($try = 1; ; $try++) {
        try {
            [IO.File]::Delete($Path)
            return
        } catch {
            if ($try -ge 50) { throw "cannot remove ${Path}: $($_.Exception.Message)" }
            Start-Sleep -Milliseconds 100
        }
    }
}

function Write-Values([string]$Path, [string[]]$Lines) {
    $staging = "$Path.tmp"
    [IO.File]::WriteAllText($staging, (($Lines -join "`n") + "`n"), $Utf8)
    Move-File $staging $Path
}

function Get-Acked([string]$Id) {
    if ([IO.File]::Exists($Ack) -and (Read-Value $Ack 'switch_id') -eq $Id) {
        return Read-Value $Ack 'status'
    }
    return ''
}

function Write-RolledBack([string]$From, [string]$Reason) {
    $id = Read-Value $From 'switch_id'
    $to = Read-Value $From 'to_version'
    [IO.File]::AppendAllText($RolledBack, "$id`n", $Utf8)
    Write-Values $Result @("switch_id=$id", "to_version=$to", "reason=$Reason")
    foreach ($path in @($Plan, $Trial, $Ack, $Staged)) { Remove-File $path }
    Write-Log "switch $id to $to rolled back: $Reason"
}

function Restore-Prev {
    if (-not [IO.File]::Exists($Prev)) {
        Write-Log 'bin/ail.exe.prev is missing; bin/ail.exe stays as the previous build'
        return
    }
    if ([IO.File]::Exists($Bin)) { Move-File $Bin $Failed }
    Move-File $Prev $Bin
    Remove-File $Failed
    Write-Log 'restored bin/ail.exe from bin/ail.exe.prev; the new build is removed'
}

function Use-Staged {
    $id = Read-Value $Plan 'switch_id'
    if (-not [IO.File]::Exists($Staged)) {
        Write-RolledBack $Plan "staged_missing: $Staged does not exist"
        return
    }
    Move-File $Bin $Prev
    Move-File $Staged $Bin
    Remove-File $Ack
    Move-File $Plan $Trial
    Write-Log "switch ${id}: swapped bin/ail.exe from $(Read-Value $Trial 'from_version') to $(Read-Value $Trial 'to_version'); bin/ail.exe.prev keeps the previous build"
}

function Stop-Tree([Diagnostics.Process]$Child) {
    $info = [Diagnostics.ProcessStartInfo]::new((Join-Path $env:SystemRoot 'System32\taskkill.exe'), "/PID $($Child.Id) /T /F")
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $kill = [Diagnostics.Process]::Start($info)
    $said = ($kill.StandardOutput.ReadToEnd() + $kill.StandardError.ReadToEnd()).Trim()
    $kill.WaitForExit()
    if (-not $Child.WaitForExit(10000)) {
        throw "taskkill /T /F exited $($kill.ExitCode) and did not stop @ROLE@ pid $($Child.Id) within 10s: $said"
    }
    Write-Log "taskkill /T /F of @ROLE@ pid=$($Child.Id) exited $($kill.ExitCode): $said"
}

function Watch-Trial([Diagnostics.Process]$Child) {
    $id = Read-Value $Trial 'switch_id'
    $limit = Read-Value $Trial 'timeout_s'
    if ($limit -notmatch '^\d+$') { throw "$Trial has no whole-second timeout_s: '$limit'" }
    $clock = [Diagnostics.Stopwatch]::StartNew()
    while ($true) {
        $exited = $Child.HasExited
        $status = Get-Acked $id
        if ($status -eq 'committed') {
            Remove-File $Trial
            Remove-File $Ack
            Write-Log "switch $id committed by @ROLE@ pid=$($Child.Id)"
            return ''
        }
        if ($status -eq 'rejected') {
            $reason = "handshake_rejected: $(Read-Value $Ack 'reason')"
            break
        }
        if ($exited) {
            $reason = "startup_crash: exit code $($Child.ExitCode)"
            break
        }
        if ($clock.Elapsed.TotalSeconds -ge [int]$limit) {
            $reason = "handshake_timeout: no handshake within ${limit}s"
            break
        }
        [void]$Child.WaitForExit(200)
    }
    Write-Log "switch $id failed: $reason; stopping @ROLE@ pid=$($Child.Id) and its process tree"
    if (-not $Child.HasExited) { Stop-Tree $Child }
    return $reason
}

if (-not [IO.File]::Exists($Bin) -and [IO.File]::Exists($Prev)) {
    Move-File $Prev $Bin
    Write-Log 'bin/ail.exe was missing; restored it from bin/ail.exe.prev'
}
if ([IO.File]::Exists($Trial)) {
    $id = Read-Value $Trial 'switch_id'
    if ((Get-Acked $id) -eq 'committed') {
        Write-Log "switch $id was committed before the launcher restarted"
        Remove-File $Trial
        Remove-File $Ack
    } else {
        Restore-Prev
        Write-RolledBack $Trial 'launcher_restarted_during_trial'
    }
}
if ([IO.File]::Exists($Plan)) {
    Write-RolledBack $Plan 'launcher_restarted_before_swap'
}
@SWITCH_END@

$arguments = '@ROLE@ run @DIR_OPTION@ {0} --instance {1}' -f (Quote-Arg $Dir), (Quote-Arg $Instance)
$backoff = 2
while ($true) {
@SWITCH_BEGIN@
    $trialing = [IO.File]::Exists($Trial)
@SWITCH_END@
    $info = [Diagnostics.ProcessStartInfo]::new($Bin, $arguments)
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $clock = [Diagnostics.Stopwatch]::StartNew()
    try {
        $child = [Diagnostics.Process]::Start($info)
    } catch {
@SWITCH_BEGIN@
        if ($trialing) {
            Restore-Prev
            Write-RolledBack $Trial "startup_crash: cannot start ${Bin}: $($_.Exception.Message)"
            Write-Log 'restarting @ROLE@ now'
            continue
        }
@SWITCH_END@
        throw
    }
    Write-Log "started @ROLE@ pid=$($child.Id)"
@SWITCH_BEGIN@
    if ($trialing) {
        $reason = Watch-Trial $child
        if ($reason) {
            $child.Dispose()
            Restore-Prev
            Write-RolledBack $Trial $reason
            Write-Log 'restarting @ROLE@ now'
            continue
        }
    }
@SWITCH_END@
    $child.WaitForExit()
    $code = $child.ExitCode
    $ran = [int][Math]::Floor($clock.Elapsed.TotalSeconds)
    Write-Log "@ROLE@ pid=$($child.Id) exited code=$code after ${ran}s"
    $child.Dispose()
@SWITCH_BEGIN@
    if ($code -eq @SWITCH_EXIT@ -and [IO.File]::Exists($Plan)) {
        Use-Staged
        continue
    }
@SWITCH_END@
    if ($code -eq 0) {
        Write-Log "@ROLE@ exited 0; launcher exits 0"
        Remove-Item -LiteralPath $PidPath
        $lock.Dispose()
        exit 0
    }
    if ($ran -ge 15) {
        $backoff = 2
    }
    Write-Log "restarting @ROLE@ in ${backoff}s"
    Start-Sleep -Seconds $backoff
    $backoff = [Math]::Min($backoff * 2, 30)
}
