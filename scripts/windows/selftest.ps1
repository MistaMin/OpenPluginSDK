<#
.SYNOPSIS
Checks run_in_desktop.ps1 and screenshot.ps1 on this machine.

.DESCRIPTION
Runs from SSH (session 0). Checks that the runner returns stdout, stderr and
the exit code, that a timeout kills the command and exits 124, that a command
given up before Windows started it does not run afterwards, that non-ASCII
paths, arguments and output work, that a folder or an output file the command
cannot use is an error, and that a
WinForms window opened through the runner is visible on the desktop: it
screenshots the window by title and checks the PNG's size and that it is not
blank. Leaves the PNG at -OutDir\window.png (and desktop.png) to look at.
Exit 0 when everything passed.
#>
param([string] $OutDir = (Join-Path $env:TEMP 'openplugin-desktop-selftest'))

$ErrorActionPreference = 'Stop'
$runner = Join-Path $PSScriptRoot 'run_in_desktop.ps1'
$shot = Join-Path $PSScriptRoot 'screenshot.ps1'
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$failed = 0
# The runner as its own process, as a caller over SSH runs it, so its stdout
# and stderr are real streams.
function Run-Desktop {
    $ErrorActionPreference = 'Continue'
    & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $runner @args
}
function Check([string] $name, $ok, [string] $detail) {
    if ([bool]$ok) { "PASS $name" } else { "FAIL $name : $detail"; $script:failed++ }
}

# 1. Output, error output and exit code come back.
$clock = [Diagnostics.Stopwatch]::StartNew()
$o = Run-Desktop -TimeoutSec 180 -Command "'hello from session ' + (Get-Process -Id `$PID).SessionId; [Console]::Error.WriteLine('to stderr'); exit 3" 2> (Join-Path $OutDir 'err1.txt')
$c = $LASTEXITCODE
$e = [string](Get-Content -Raw (Join-Path $OutDir 'err1.txt'))
Check 'exit code' ($c -eq 3) "got $c"
Check 'stdout, not session 0' (("$o" -match 'hello from session [1-9]')) "got '$o'"
Check 'stderr' ($e -match 'to stderr') "got '$e'"

# 2. A timeout kills the command and its children. It must come after the command has
# started, which takes Windows up to a minute on a loaded machine: step 1 took that long too.
$timeout = 20 + 2 * [int]$clock.Elapsed.TotalSeconds
$pidFile = Join-Path $OutDir 'sleeper.pid'
Remove-Item -LiteralPath $pidFile -ErrorAction SilentlyContinue
$clock = [Diagnostics.Stopwatch]::StartNew()
Run-Desktop -TimeoutSec $timeout -Command "`$PID | Set-Content -LiteralPath '$pidFile'; Start-Sleep -Seconds 900" 2> (Join-Path $OutDir 'err2.txt') | Out-Null
$c = $LASTEXITCODE
Check 'timeout exit 124' ($c -eq 124) "got $c; $(Get-Content -Raw (Join-Path $OutDir 'err2.txt'))"
Check 'timeout is prompt' ($clock.Elapsed.TotalSeconds -lt $timeout + 22) "took $($clock.Elapsed.TotalSeconds) s of $timeout"
$sleeper = if (Test-Path -LiteralPath $pidFile) { [int](Get-Content -Raw -LiteralPath $pidFile).Trim() } else { 0 }
Check 'timeout: command had started' ($sleeper -ne 0) 'no pid written'
Check 'timeout killed the command' (-not (Get-Process -Id $sleeper -ErrorAction SilentlyContinue)) "pid $sleeper still running"

# 3. A command given up before Windows started it does not run afterwards. Running the
# wrapper here is what a late start of the task does.
$late = Join-Path $OutDir 'late'
$marker = Join-Path $OutDir 'late.txt'
Remove-Item -LiteralPath $marker -ErrorAction SilentlyContinue
Run-Desktop -TimeoutSec 1 -RunDir $late -Command "Start-Sleep -Seconds 5; 'ran' | Set-Content -LiteralPath '$marker'" 2> (Join-Path $OutDir 'err3.txt') | Out-Null
Check 'early timeout exit 124' ($LASTEXITCODE -eq 124) "got $LASTEXITCODE; $(Get-Content -Raw (Join-Path $OutDir 'err3.txt'))"
& powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $late 'wrapper.ps1')
Check 'a late start does not run the command' (($LASTEXITCODE -eq 125) -and -not (Test-Path -LiteralPath $marker)) "exit $LASTEXITCODE"

# 4. Non-ASCII in the run folder, working directory, script path, argument and output. The
# characters are built from their codes: this file is ASCII. No code page but UTF-8 has them all.
$odd = -join [char[]](0xE9, 0x142, 0x65E5, 0x672C)
$oddDir = Join-Path $OutDir "work $odd"
$oddRun = Join-Path $OutDir "run $odd"
New-Item -ItemType Directory -Force -Path $oddDir | Out-Null
$utf8 = New-Object Text.UTF8Encoding $true
$ps1 = Join-Path $oddDir "$odd.ps1"
[IO.File]::WriteAllText($ps1, 'param($a) "$a|$((Get-Location).ProviderPath)|$PSScriptRoot"; [Console]::Error.WriteLine($a); exit 7', $utf8)
$cmd = Join-Path $oddDir "$odd.cmd"
[IO.File]::WriteAllText($cmd, "@echo %~1^|%CD%`r`n@exit /b 8`r`n", (New-Object Text.ASCIIEncoding))
# Whole files as bytes, so that a byte order mark or a stray character fails the check.
function Test-Bytes([string] $file, [string] $text) {
    [BitConverter]::ToString([IO.File]::ReadAllBytes($file)) -eq [BitConverter]::ToString([Text.Encoding]::UTF8.GetBytes($text))
}
$oddOut = Join-Path $oddRun 'stdout.txt'
$oddErr = Join-Path $oddRun 'stderr.txt'
Run-Desktop -TimeoutSec 180 -RunDir $oddRun -WorkingDirectory $oddDir -Script $ps1 -ArgumentList "a $odd" 2>$null | Out-Null
Check 'non-ASCII .ps1 exit code' ($LASTEXITCODE -eq 7) "got $LASTEXITCODE"
Check 'non-ASCII .ps1 output' (Test-Bytes $oddOut "a $odd|$oddDir|$oddDir`r`n") "see $oddOut"
Check 'non-ASCII .ps1 error output' (Test-Bytes $oddErr "a $odd`r`n") "see $oddErr"
Run-Desktop -TimeoutSec 180 -RunDir $oddRun -WorkingDirectory $oddDir -Script $cmd -ArgumentList "a $odd" 2>$null | Out-Null
Check 'non-ASCII .cmd exit code' ($LASTEXITCODE -eq 8) "got $LASTEXITCODE"
Check 'non-ASCII .cmd output' (Test-Bytes $oddOut "a $odd|$oddDir`r`n") "see $oddOut"
Run-Desktop -TimeoutSec 180 -RunDir $oddRun -Command "'$odd'" 2>$null | Out-Null
Check 'non-ASCII -Command' (($LASTEXITCODE -eq 0) -and (Test-Bytes $oddOut "$odd`r`n")) "exit $LASTEXITCODE, see $oddOut"
Run-Desktop -TimeoutSec 180 -RunDir $oddRun -Command "'plain'" 2>$null | Out-Null
Check 'ASCII output is unchanged' (($LASTEXITCODE -eq 0) -and (Test-Bytes $oddOut "plain`r`n")) "exit $LASTEXITCODE, see $oddOut"

# 5. An output file or a working directory that cannot be used is an error, never exit 0.
# payload.cmd runs here directly for what the runner itself refuses earlier.
$payload = Join-Path $oddRun 'payload.cmd'
foreach ($file in $oddOut, $oddErr) {
    $leaf = Split-Path -Leaf $file
    $lock = [IO.File]::Open($file, 'Open', 'Read', 'Read')
    try {
        Run-Desktop -TimeoutSec 180 -RunDir $oddRun -Command "'plain'" 2>$null | Out-Null
        Check "$leaf in use: runner exit 125" ($LASTEXITCODE -eq 125) "got $LASTEXITCODE"
        if (-not (Test-Path -LiteralPath $oddOut)) { [IO.File]::WriteAllText($oddOut, '') }
        & { $ErrorActionPreference = 'Continue'; & $env:ComSpec /d /c $payload 2>&1 | Out-Null }
        Check "$leaf in use: payload exit 125" ($LASTEXITCODE -eq 125) "got $LASTEXITCODE"
    } finally { $lock.Dispose() }
}
$gone = Join-Path $OutDir 'gone'
New-Item -ItemType Directory -Force -Path $gone | Out-Null
Run-Desktop -TimeoutSec 180 -RunDir $oddRun -WorkingDirectory $gone -Command "'plain'" 2>$null | Out-Null
Check 'working directory: exit 0' ($LASTEXITCODE -eq 0) "got $LASTEXITCODE"
Remove-Item -LiteralPath $gone
& $env:ComSpec /d /c $payload
Check 'working directory gone: payload exit 125' ($LASTEXITCODE -eq 125) "got $LASTEXITCODE"

# 6. A window opened through the runner shows on the desktop.
$title = "OpenPluginSDK desktop check $([Guid]::NewGuid().ToString('N').Substring(0, 6))"
$form = Join-Path $OutDir 'window.ps1'
@"
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
`$f = New-Object Windows.Forms.Form
`$f.Text = '$title'
`$f.Width = 520; `$f.Height = 220; `$f.StartPosition = 'CenterScreen'; `$f.TopMost = `$true
`$f.BackColor = [Drawing.Color]::FromArgb(30, 90, 160)
`$l = New-Object Windows.Forms.Label
`$l.Text = 'Shown by run_in_desktop.ps1'
`$l.ForeColor = [Drawing.Color]::White
`$l.Font = New-Object Drawing.Font('Segoe UI', 20)
`$l.AutoSize = `$true; `$l.Left = 20; `$l.Top = 50
`$f.Controls.Add(`$l)
`$t = New-Object Windows.Forms.Timer
`$t.Interval = 30000; `$t.Add_Tick({ `$f.Close() }); `$t.Start()
[void]`$f.ShowDialog()
"@ | Set-Content -LiteralPath $form -Encoding UTF8
Run-Desktop -TimeoutSec 180 -Command "Start-Process powershell.exe -ArgumentList ('-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File ' + [char]34 + '$form' + [char]34)" 2>$null | Out-Null
Check 'window launched' ($LASTEXITCODE -eq 0) "runner exit $LASTEXITCODE"
$png = Join-Path $OutDir 'window.png'
Remove-Item -LiteralPath $png -ErrorAction SilentlyContinue
& $shot -Title $title -WaitSec 20 -Path $png
Check 'window screenshot' (($LASTEXITCODE -eq 0) -and (Test-Path -LiteralPath $png)) "screenshot exit $LASTEXITCODE"
if (Test-Path -LiteralPath $png) {
    Add-Type -AssemblyName System.Drawing
    $b = [Drawing.Bitmap]::FromFile($png)
    # The middle-left of the client area is the form's blue background.
    $px = $b.GetPixel([int]($b.Width * 0.03), [int]($b.Height * 0.9))
    $size = "$($b.Width)x$($b.Height)"
    $b.Dispose()
    Check 'window size' ($size -ne '0x0') $size
    Check 'window pixels are the form' (($px.B -gt 120) -and ($px.R -lt 80)) "pixel $px"
}
& $shot -Path (Join-Path $OutDir 'desktop.png') | Out-Null
Check 'desktop screenshot' ($LASTEXITCODE -eq 0) "exit $LASTEXITCODE"
# Close the check window now rather than waiting for its timer.
Get-CimInstance Win32_Process -Filter "Name='powershell.exe'" | Where-Object { $_.CommandLine -like "*$form*" } |
    ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }

if ($failed) { "$failed check(s) failed"; exit 1 }
"all checks passed; pictures in $OutDir"
exit 0
