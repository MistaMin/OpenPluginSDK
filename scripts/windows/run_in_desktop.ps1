<#
.SYNOPSIS
Runs a command in the logged-on user's interactive desktop session and
returns its exit code, stdout and stderr.

.DESCRIPTION
Programs started over SSH run in session 0, where windows cannot be shown.
This script registers a one-off scheduled task with an interactive logon for
the user who is logged on at the console (no password: an interactive task
for a logged-on user needs none), starts it, waits until the command has
finished or the timeout has passed, and always deletes the task again.

The command's stdout and stderr go to files in a run folder; when it ends,
this script writes them to its own stdout and stderr and exits with the
command's exit code. Exit 124 means the timeout passed (the command and every
process it started are killed); exit 125 means the runner itself failed. In
both cases a command that had not started yet never will.

The task runs with the user's normal logon environment, not the SSH
session's: variables set in the calling shell are not seen. Pass what the
command needs inside the command itself.

.PARAMETER Command
PowerShell code to run (Windows PowerShell 5.1). The exit code is the code's
`exit N`, else the last native program's exit code, else 1 when the last
statement failed, else 0.

.PARAMETER Script
A file to run instead: a .ps1 (run with powershell -File), a .cmd or .bat,
or an .exe. Arguments go in -ArgumentList.

.PARAMETER ArgumentList
Arguments for -Script.

.PARAMETER TimeoutSec
How long to wait before killing the command (default 300). The time Windows
takes to start the task counts; that part may take at most 120 s.

.PARAMETER WorkingDirectory
Where the command starts (default: the current directory).

.PARAMETER RunDir
The run folder for stdout.txt, stderr.txt and exitcode.txt (default: a new
folder under $env:TEMP\openplugin-desktop-runs). It is kept afterwards.

.PARAMETER User
The account to run as (default: the user running this script).

.EXAMPLE
powershell -NoProfile -File scripts\windows\run_in_desktop.ps1 -TimeoutSec 60 -Command "cargo test -p example-editor --test win32"

.EXAMPLE
powershell -NoProfile -File scripts\windows\run_in_desktop.ps1 -Script C:\path\gui_check.ps1 -ArgumentList one,two
#>
[CmdletBinding(DefaultParameterSetName = 'Command')]
param(
    [Parameter(Mandatory = $true, ParameterSetName = 'Command', Position = 0)]
    [string] $Command,
    [Parameter(Mandatory = $true, ParameterSetName = 'Script')]
    [string] $Script,
    [Parameter(ParameterSetName = 'Script')]
    [string[]] $ArgumentList = @(),
    [int] $TimeoutSec = 300,
    [string] $WorkingDirectory = (Get-Location).ProviderPath,
    [string] $RunDir,
    [string] $User = [Security.Principal.WindowsIdentity]::GetCurrent().Name
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$TaskPath = '\OpenPluginSDK\'

function Say([string] $text) { [Console]::Error.WriteLine("run_in_desktop: $text") }

# cmd.exe quoting for one argument.
function Quote-Cmd([string] $s) {
    if ($s -eq '') { return '""' }
    if ($s -notmatch '[\s"&|<>^()%!,;=]') { return $s }
    return '"' + ($s -replace '"', '""') + '"'
}

# Tasks a killed runner left behind: each one's description holds the time
# after which it can be removed. Running ones and other agents' live ones stay.
function Remove-StaleTasks {
    $now = [DateTime]::UtcNow
    foreach ($t in @(Get-ScheduledTask -TaskPath $TaskPath -ErrorAction SilentlyContinue)) {
        if ($t.TaskName -notlike 'run-*' -or $t.State -eq 'Running') { continue }
        if ($t.Description -match 'remove-after=(\S+)') {
            $after = [DateTime]::Parse($Matches[1], $null, [Globalization.DateTimeStyles]::RoundtripKind)
            if ($now -gt $after) {
                Unregister-ScheduledTask -TaskName $t.TaskName -TaskPath $TaskPath -Confirm:$false -ErrorAction SilentlyContinue
            }
        }
    }
}

# Ends the run and says how. Windows may start the task's process long after it
# was asked to, even when the task is gone, so a wrapper that has not started is
# kept from running: whoever makes the PID file first, it or this, has the run.
# One that has started is killed with everything it started.
function Stop-Run([string] $pidFile) {
    # taskkill reports already-gone processes on stderr; that is not an error.
    $ErrorActionPreference = 'Continue'
    try { [IO.File]::Open($pidFile, 'CreateNew').Dispose() } catch { $why = $_ }
    if (-not (Test-Path -LiteralPath $pidFile)) { return "the command may still start ($why)" }
    $wrapperPid = [int]"$(Get-Content -LiteralPath $pidFile)"
    if (-not $wrapperPid) { return 'the command had not started and will not run' }
    if (-not (Get-Process -Id $wrapperPid -ErrorAction SilentlyContinue)) { return 'the command had ended' }
    & taskkill.exe /T /F /PID $wrapperPid 2>&1 | Out-Null
    Wait-Process -Id $wrapperPid -Timeout 10 -ErrorAction SilentlyContinue
    if (Get-Process -Id $wrapperPid -ErrorAction SilentlyContinue) { return "could not kill process $wrapperPid" }
    return 'killed'
}

# Reads a file another process may still have open (a killed command's
# output file is released a moment after the kill).
function Read-Shared([string] $file) {
    if (-not (Test-Path -LiteralPath $file)) { return '' }
    $stream = New-Object IO.FileStream($file, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]'ReadWrite, Delete')
    try { return (New-Object IO.StreamReader($stream)).ReadToEnd() } finally { $stream.Dispose() }
}

$name = 'run-{0}-{1}' -f (Get-Date -Format 'yyyyMMdd-HHmmss'), ([Guid]::NewGuid().ToString('N').Substring(0, 8))
if (-not $RunDir) { $RunDir = Join-Path $env:TEMP "openplugin-desktop-runs\$name" }
$code = 125
$registered = $false
try {
    Remove-StaleTasks
    New-Item -ItemType Directory -Force -Path $RunDir | Out-Null
    $RunDir = (Resolve-Path -LiteralPath $RunDir).ProviderPath
    $WorkingDirectory = (Resolve-Path -LiteralPath $WorkingDirectory).ProviderPath
    $out = Join-Path $RunDir 'stdout.txt'
    $err = Join-Path $RunDir 'stderr.txt'
    $done = Join-Path $RunDir 'exitcode.txt'
    # Named after the run: a late start of an earlier run in the same -RunDir finds its own.
    $pidFile = Join-Path $RunDir "$name.pid"
    # One that is still open elsewhere cannot be removed: that is an error, not an old result to return.
    foreach ($f in $out, $err, $done, $pidFile) { if (Test-Path -LiteralPath $f) { Remove-Item -LiteralPath $f -Force } }

    $ps = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'
    if ($PSCmdlet.ParameterSetName -eq 'Command') {
        $payload = Join-Path $RunDir 'payload.ps1'
        # $? is also false after a native program that failed, so its exit code goes first.
        $body = $Command + "`r`n" + '$ok = $?; if ($LASTEXITCODE) { exit $LASTEXITCODE }; if (-not $ok) { exit 1 }; exit 0' + "`r`n"
        [IO.File]::WriteAllText($payload, $body, (New-Object Text.UTF8Encoding $true))
        $line = "$(Quote-Cmd $ps) -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $(Quote-Cmd $payload)"
    } else {
        $target = (Resolve-Path -LiteralPath $Script).ProviderPath
        $quotedArgs = ($ArgumentList | ForEach-Object { Quote-Cmd $_ }) -join ' '
        switch ([IO.Path]::GetExtension($target).ToLowerInvariant()) {
            '.ps1' { $line = "$(Quote-Cmd $ps) -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $(Quote-Cmd $target) $quotedArgs" }
            { $_ -in '.cmd', '.bat' } { $line = "call $(Quote-Cmd $target) $quotedArgs" }
            default { $line = "$(Quote-Cmd $target) $quotedArgs" }
        }
    }

    # payload.cmd does the redirection (cmd.exe passes bytes through as they
    # are); wrapper.ps1 records its own PID so a timeout can kill the tree
    # (Move fails when the runner has already given the run up: see Stop-Run),
    # then publishes the exit code with a rename so a reader never sees a
    # half-written file. The file is UTF-8 and chcp makes cmd.exe read it so; a console
    # program's output is then UTF-8 too, which Read-Shared expects. A failed redirection
    # does not set ERRORLEVEL, so cd tries both files first: any failure there is a 125.
    $payloadCmd = Join-Path $RunDir 'payload.cmd'
    $cmdText = "@echo off`r`nchcp 65001 >nul`r`ncd /d $(Quote-Cmd $WorkingDirectory) > $(Quote-Cmd $out) 2> $(Quote-Cmd $err) || exit /b 125`r`n$line < NUL > $(Quote-Cmd $out) 2> $(Quote-Cmd $err)`r`nexit /b %ERRORLEVEL%`r`n"
    [IO.File]::WriteAllText($payloadCmd, $cmdText, (New-Object Text.UTF8Encoding $false))
    $wrapper = Join-Path $RunDir 'wrapper.ps1'
    $q = { param($s) "'" + ($s -replace "'", "''") + "'" }
    $wrapperText = @"
`$PID | Set-Content -LiteralPath $(& $q "$pidFile.tmp") -Encoding ASCII
try { [IO.File]::Move($(& $q "$pidFile.tmp"), $(& $q $pidFile)) } catch { exit 125 }
& `$env:ComSpec /d /c $(& $q $payloadCmd)
`$c = `$LASTEXITCODE
Set-Content -LiteralPath $(& $q "$done.tmp") -Value `$c -Encoding ASCII
Move-Item -LiteralPath $(& $q "$done.tmp") -Destination $(& $q $done) -Force
exit `$c
"@
    [IO.File]::WriteAllText($wrapper, $wrapperText, (New-Object Text.UTF8Encoding $true))

    $removeAfter = [DateTime]::UtcNow.AddSeconds($TimeoutSec + 600).ToString('o')
    $action = New-ScheduledTaskAction -Execute $ps -Argument "-NoProfile -NonInteractive -ExecutionPolicy Bypass -WindowStyle Hidden -File `"$wrapper`"" -WorkingDirectory $WorkingDirectory
    # Only an elevated caller may register an elevated task (an administrator's SSH session is
    # one). Any other caller's command runs at the normal level, which windows do not mind.
    $caller = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
    $level = if ($caller.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { 'Highest' } else { 'Limited' }
    $principal = New-ScheduledTaskPrincipal -UserId $User -LogonType Interactive -RunLevel $level
    # Priority 4 is a normal process. The default, 7, is below normal: on a busy machine the
    # command then starts up to a minute late, and runs slowly.
    $settings = New-ScheduledTaskSettingsSet -Priority 4 -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries `
        -ExecutionTimeLimit (New-TimeSpan -Seconds ($TimeoutSec + 120)) -MultipleInstances IgnoreNew
    Register-ScheduledTask -TaskName $name -TaskPath $TaskPath -Action $action -Principal $principal -Settings $settings `
        -Description "OpenPluginSDK run_in_desktop.ps1; remove-after=$removeAfter" | Out-Null
    $registered = $true
    Start-ScheduledTask -TaskName $name -TaskPath $TaskPath

    $clock = [Diagnostics.Stopwatch]::StartNew()
    $startLimit = [Math]::Min(120, $TimeoutSec)
    $timedOut = $false
    while (-not (Test-Path -LiteralPath $done)) {
        if ($clock.Elapsed.TotalSeconds -ge $TimeoutSec) { $timedOut = $true; break }
        # The task never started: usually nobody is logged on at the desktop.
        if (-not (Test-Path -LiteralPath $pidFile) -and $clock.Elapsed.TotalSeconds -ge $startLimit) {
            $info = Get-ScheduledTaskInfo -TaskName $name -TaskPath $TaskPath
            throw "the task did not start within $startLimit s (last result $($info.LastTaskResult)); is $User logged on at the desktop? (query user)"
        }
        Start-Sleep -Milliseconds 200
    }

    if ($timedOut) {
        $outcome = Stop-Run $pidFile
        Stop-ScheduledTask -TaskName $name -TaskPath $TaskPath -ErrorAction SilentlyContinue
        $code = 124
    } else {
        $code = [int]((Get-Content -LiteralPath $done -Raw).Trim())
    }
    $s = Read-Shared $out; if ($s) { [Console]::Out.Write($s) }
    $s = Read-Shared $err; if ($s) { [Console]::Error.Write($s) }
    if ($timedOut) { Say "timed out after $TimeoutSec s; $outcome. Run folder: $RunDir" }
    else { Say "exit $code. Run folder: $RunDir" }
} catch {
    Say "error: $($_.Exception.Message)"
    if ($registered) { Say (Stop-Run $pidFile) }
    $code = 125
} finally {
    if ($registered) {
        Unregister-ScheduledTask -TaskName $name -TaskPath $TaskPath -Confirm:$false -ErrorAction SilentlyContinue
    }
}
exit $code
