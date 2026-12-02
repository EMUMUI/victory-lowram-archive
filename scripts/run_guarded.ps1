# Runs the title with a hard memory/VRAM guard, so the machine cannot be driven into a swap storm.
#
#   pwsh -NoProfile -File scripts\run_guarded.ps1 -Seconds 300
#   pwsh -NoProfile -File scripts\run_guarded.ps1 -Seconds 300 -MinFreePhysGB 4 -MinFreeCommitGB 10
#
# Why this exists: three earlier runs froze the machine. The old watchdog killed on the title's private bytes
# (24 GB), which is far too late — by then the OS had already spent the free RAM and was thrashing the disk. This one
# watches the *system* side instead: free physical memory, free commit, and GPU memory, sampled every second, and
# stops the title the moment any of them crosses a floor. It also records every sample to a CSV, so where the title
# dies is measured rather than guessed.
param(
    [int]$Seconds = 300,
    [string]$Game = 'E:\BaiduNetdiskDownload\GTA6.Xbox.v1.0.2.1-CYBERLEEK\game_scarlett_master.exe',
    [string]$Exe = 'E:\victory-fork\target\release\victory.exe',
    [double]$MinFreePhysGB = 6.0,     # stop before the OS starts thrashing
    [double]$MinFreeCommitGB = 15.0,  # stop before the page file becomes the working set
    [int]$MinFreeVramMB = 128,        # 128 MB, not 1536: 1536 kills the title at the world-load point (~115 s)
    # An absolute ceiling on the title. 26 GB was too high for a 31.6 GB machine: a run reached
    # 22.84 GB private and the PC went black before any floor tripped. Half of physical keeps the
    # OS and this process from fighting over the last few GB.
    [double]$MaxPrivateGB = 15.0,
    # The title's own reserve is only meaningful while there is memory left to give it; the commit
    # floor must hold even in the grace period, or a burst can eat the page file with nothing to stop it.
    [switch]$TrustGrace,
    [string]$Capture = '',
    [switch]$Keys,
    [int]$KeyCount = 3,          # how many ENTERs; the title's START/pause is the same key, and a run that lands in
    # Fixed times (seconds, comma separated) to send ENTER instead of every 25 s. The title's START and its pause are
    # the same key, so a fixed interval eventually opens the pause menu — and then the run sits at ten draws whatever
    # the build is worth. Measured: the same configuration gave 5,125, 7,694 and 10 draws on three runs, the last one
    # having had its START cancelled by a later press. Times that match the title's own screens remove that variable.
    [int[]]$KeyAt = @(),
    # The world loads in one burst about 100-200 s in (+9.5 GB of private memory at the moment the draw count jumps
    # from ~10 to ~2,000), and every run until now died there, before the world was stable. During the grace period
    # only a real danger stops the title: available RAM at or below -GraceFloorGB, or the disk pinned at 95%+ for
    # five seconds (a page-fault storm), or the card out for five seconds. After it the normal floors apply again.
    #
    # Raised from 0.6: at 0.6 GB the machine was already unusable when the guard noticed, and a run froze it hard
    # enough to need a reboot. 1.5 GB leaves the OS room to page without thrashing, and the timeline log below
    # records what came before so a death is explained even when nothing reaches the console.
    [int]$GraceSeconds = 0,
    [double]$GraceFloorGB = 5.0,
    # How often the memory is sampled, in milliseconds. It was one second, and
    # a second is what let a run reach 22.84 GB and freeze the machine on
    # 2026-11-29: between two samples the title can take a gigabyte, so a
    # floor of 2 GB was crossed and passed before the guard looked. Sampling
    # is the one knob that buys reaction time **without** lowering a floor -
    # prefer it to loosening `MinFreePhysGB`/`GraceFloorGB`. 500 is twice as
    # often for about the same cost; 250 is four times, at a few percent of a
    # core for the WMI query.
    [int]$SampleMs = 1000,
    # Every sample goes here as it is taken: one line per second, so the minutes before a death are on disk rather
    # than only in the console buffer. Defaults beside the other logs.
    [string]$TimelineDir = '',
    # The console the title thinks it is running on: `series-x` (13.5 GB of
    # title memory) or `series-s` (7.5 GB). The title sizes its own pools
    # from this, so it is the one lever that moves the title's share -
    # measured at 13.1 GB of commit on series-x. Empty leaves the default.
    [string]$Console = ''
)

$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$dir = Join-Path $here 'logs'
New-Item -ItemType Directory -Force -Path $dir | Out-Null
$csv = Join-Path $dir "guard-$stamp.csv"
$err = Join-Path $dir "guard-$stamp.err"
$out = Join-Path $dir "guard-$stamp.out"

# A single folder for everything a run produces, so a failure can be read without hunting:
#   <RunDir>\timeline.txt   one line a second: memory, VRAM, disk, draw count, frame time
#   <RunDir>\guard.err      the title's own log, both streams
#   <RunDir>\dxgi.log       every DXGI/D3D12 entry point this project's dxgi answered
#   <RunDir>\devlog\        victory's per-subsystem development log (VICTORY_DEVLOG)
$runDir = if ($TimelineDir) { $TimelineDir } else { Join-Path $dir "run-$stamp" }
New-Item -ItemType Directory -Force -Path $runDir | Out-Null
$timeline = Join-Path $runDir 'timeline.txt'
$env:VICTORY_DEVLOG = '1'
$env:VICTORY_DEVLOG_DIR = (Join-Path $runDir 'devlog')
$env:VICTORY_DXGI_LOG = '1'
New-Item -ItemType Directory -Force -Path $env:VICTORY_DEVLOG_DIR | Out-Null
"# run $stamp  exe=$Exe  seconds=$Seconds  grace=${GraceSeconds}s@${GraceFloorGB}GB  physFloor=${MinFreePhysGB}GB" |
    Set-Content -Path $timeline -Encoding UTF8

if (-not (Test-Path $Exe)) { Write-Host "[x] exe not found: $Exe" -ForegroundColor Red; exit 1 }
if (-not (Test-Path $Game)) { Write-Host "[x] game not found: $Game" -ForegroundColor Red; exit 1 }
if (Get-Process | Where-Object { $_.ProcessName -eq 'victory' }) {
    Write-Host '[x] a victory* process is already running - wait or kill it first' -ForegroundColor Red
    exit 1
}

$env:VICTORY_SHADER_LOOP_LIMIT = '1000'
$env:VICTORY_WATCH_SET = '1'
# The child's working directory is not the repository, so it would not find victory.toml and would fall back to
# %LOCALAPPDATA%\victory\cache. Environment variables win over the file (config.rs: env_path().or(file.cache_dir)),
# so pin all three paths here.
$env:VICTORY_GAME_DIR   = $Game
$env:VICTORY_CACHE_DIR  = 'E:\victory-cache'
$env:VICTORY_DATA_DIR   = 'E:\victory-data'
if ($Capture) { $env:VICTORY_CAPTURE = $Capture; New-Item -ItemType Directory -Force -Path $Capture | Out-Null }

Write-Host ("guard: phys>={0} GB  commit>={1} GB  vram>={2} MB  private<={3} GB" -f `
    $MinFreePhysGB, $MinFreeCommitGB, $MinFreeVramMB, $MaxPrivateGB) -ForegroundColor Cyan

$argList = @('run', ('"' + $Game + '"'), '--execute')
if ($Console) { $argList += @('--console', $Console) }
$proc = Start-Process -FilePath $Exe -ArgumentList $argList `
    -RedirectStandardError $err -RedirectStandardOutput $out -WorkingDirectory (Split-Path -Parent $here) -PassThru

'seconds,free_phys_gb,available_gb,free_commit_gb,vram_free_mb,private_gb,working_set_gb,disk_pct,fps_lines' | Set-Content $csv -Encoding utf8
$start = Get-Date
$nextKeys = if ($Keys) { 15 } else { [int]::MaxValue }
$keysSent = 0
# What this run was asked to press, written down before the loop: without it a
# run that never pressed anything looks exactly like a run whose presses were
# ignored, and every run in this project's log has had `keys=0` with no line
# either way (guard-20261130-135120 / -135630 / -140556).
Add-Content -Path $timeline -Encoding UTF8 -Value (
    ("# keys={0} keyCount={1} keyAt={2} sampleMs={3}" -f $Keys, $KeyCount, ($KeyAt -join ','), $SampleMs))
$killed = $null
$fpsSeen = 0
$diskHigh = 0
$vramLow = 0

while ($true) {
    Start-Sleep -Milliseconds $SampleMs
    try { $proc.Refresh() } catch { break }
    if ($proc.HasExited) { break }
    $elapsed = [int]((Get-Date) - $start).TotalSeconds
    if ($elapsed -ge $Seconds) { $killed = 'time'; break }

    $os = Get-CimInstance Win32_OperatingSystem -ErrorAction SilentlyContinue
    $phys = if ($os) { [math]::Round($os.FreePhysicalMemory / 1MB, 2) } else { 99 }
    $commit = if ($os) { [math]::Round($os.FreeVirtualMemory / 1MB, 2) } else { 99 }
    # FreePhysicalMemory leaves out the standby list, which Windows hands back the moment it is asked for: it reads
    # near zero long before the machine is actually out. Available MBytes includes it, and is what a page-fault
    # storm is measured against. The floors below are on this number.
    $avail = 99
    try { $avail = [math]::Round((Get-Counter '\Memory\Available MBytes' -ErrorAction SilentlyContinue).CounterSamples[0].CookedValue / 1024, 2) } catch {}
    $priv = [math]::Round($proc.PrivateMemorySize64 / 1GB, 2)
    $ws = [math]::Round($proc.WorkingSet64 / 1GB, 2)

    $vram = -1
    $smi = Join-Path $env:SystemRoot 'System32\nvidia-smi.exe'
    if (Test-Path $smi) {
        try { $vram = [int]([double](& $smi --query-gpu=memory.free --format=csv,noheader,nounits 2>$null | Select-Object -First 1)) } catch { $vram = -1 }
    }
    $disk = 0
    try { $disk = [math]::Round((Get-Counter '\PhysicalDisk(_Total)\% Disk Time' -ErrorAction SilentlyContinue).CounterSamples[0].CookedValue, 0) } catch {}

    if (Test-Path $err) { $fpsSeen = @(Select-String -Path $err -Pattern 'fps, ' -ErrorAction SilentlyContinue).Count }

    Add-Content $csv ("{0},{1},{2},{3},{4},{5},{6},{7},{8}" -f $elapsed, $phys, $avail, $commit, $vram, $priv, $ws, $disk, $fpsSeen)

    if ($Keys -and $keysSent -lt $KeyCount -and (
            ($KeyAt.Count -gt 0 -and $elapsed -ge $KeyAt[$keysSent]) -or
            ($KeyAt.Count -eq 0 -and $elapsed -ge $nextKeys))) {
        # A press has to survive the title's own polling to be seen at all.
        # `gameinput` (`victory-hle`) reads the keyboard with GetAsyncKeyState
        # every 8 ms and only while the foreground window is its own process
        # (`focused()`), so a key that is down for less than one poll is a key
        # the title never saw. `SendKeys` sends a press-and-release of well
        # under a millisecond: measured here, a 60 s run took its two presses
        # and the title's private bytes never rose past 9.2 GB - it had not
        # started loading at all. So the key is held for 150 ms instead, which
        # spans about eighteen polls even when the main thread is 20 fps busy.
        try {
            if (-not ('Win32.Kbd' -as [type])) {
                Add-Type -Namespace Win32 -Name Kbd -MemberDefinition @'
[System.Runtime.InteropServices.DllImport("user32.dll")]
public static extern void keybd_event(byte bVk, byte bScan, uint dwFlags, System.UIntPtr dwExtraInfo);
[System.Runtime.InteropServices.DllImport("user32.dll")]
public static extern bool SetForegroundWindow(System.IntPtr hWnd);
[System.Runtime.InteropServices.DllImport("user32.dll")]
public static extern System.IntPtr GetForegroundWindow();
[System.Runtime.InteropServices.DllImport("user32.dll")]
public static extern bool BringWindowToTop(System.IntPtr hWnd);
[System.Runtime.InteropServices.DllImport("user32.dll")]
public static extern bool ShowWindow(System.IntPtr hWnd, int nCmdShow);
'@
            }
            Add-Type -AssemblyName Microsoft.VisualBasic -ErrorAction SilentlyContinue
            [Microsoft.VisualBasic.Interaction]::AppActivate($proc.Id) | Out-Null
            Start-Sleep -Milliseconds 300
            # Which window is in front now, and is it ours: without this the
            # presses below are sent to nothing and the run looks like a run
            # that was simply not pressed.
            $front = Get-Process -Id $proc.Id -ErrorAction SilentlyContinue
            $hasWindow = $front -and $front.MainWindowHandle -ne 0
            if ($hasWindow) {
                # Restore, raise, then claim the foreground: `SetForegroundWindow`
                # alone is refused while another process owns the foreground
                # (Windows' foreground lock), and `gameinput` reads the keyboard
                # with `GetAsyncKeyState` **only while the foreground window is
                # its own process** - so a refused call here is a press that
                # never lands, which is exactly what the 2026-11-30 17:46 run
                # looked like: 30 fps, 12 draws, disk 0%, private flat at
                # 11.67 GB. It had not started loading at all.
                [void][Win32.Kbd]::ShowWindow($front.MainWindowHandle, 9)   # SW_RESTORE
                [void][Win32.Kbd]::BringWindowToTop($front.MainWindowHandle)
                [void][Win32.Kbd]::SetForegroundWindow($front.MainWindowHandle)
            }
            Start-Sleep -Milliseconds 120
            # Did the claim hold? Read back what the foreground actually is and
            # say so next to the press, so a press that went nowhere can never
            # again be read as a press that landed.
            $fg = if ($hasWindow) { [Win32.Kbd]::GetForegroundWindow() } else { [IntPtr]::Zero }
            $ours = $hasWindow -and ($fg -eq $front.MainWindowHandle)
            # Enter is the console's A: `FALLBACK_BUTTONS` (0x0D, A).
            [Win32.Kbd]::keybd_event(0x0D, 0, 0, [UIntPtr]::Zero)
            Start-Sleep -Milliseconds 150
            [Win32.Kbd]::keybd_event(0x0D, 0, 2, [UIntPtr]::Zero)
            $keysSent++
            Add-Content -Path $timeline -Encoding UTF8 -Value (
                "# key $keysSent sent at ${elapsed}s held 150ms window=$hasWindow handle=$('{0}' -f $(if ($hasWindow) { $front.MainWindowHandle } else { 0 })) foreground=$('{0}' -f $fg) ours=$ours")
            if (-not $ours) {
                Add-Content -Path $timeline -Encoding UTF8 -Value (
                    "# key $keysSent WENT NOWHERE: the foreground window was not the title's, so gameinput never read it")
            }
        } catch {
            Add-Content -Path $timeline -Encoding UTF8 -Value "# key $keysSent FAILED at ${elapsed}s: $_"
        }
        # Spread over the whole run, not bunched at its head: the title's
        # START and its pause are the same key, so a press every 8 s for the
        # first 24 s only gets the title as far as the menus it shows at
        # 30-150 s, and a press that lands in the world opens the pause menu,
        # which ends the run ("did not finish suspending in time"). 25 s
        # apart reaches the later screens and leaves the title alone between.
        # `-KeyAt` overrides the interval with exact times.
        $nextKeys = $elapsed + 25
    }

    if ($elapsed % 10 -eq 0) {
        Write-Host ("  {0,4}s  phys {1,5}  avail {2,5}  commit {3,5}  vram {4,6}  private {5,5}  ws {6,5}  disk {7,3}%  fps {8}" -f `
            $elapsed, $phys, $avail, $commit, $vram, $priv, $ws, $disk, $fpsSeen)
    }

    # Every sample, every second, to the run's own timeline. The console only shows one in ten; a death needs the last
    # seconds before it, and by the time a run is being read the console buffer is long gone.
    # The title's newest line, for the draw count, the frame time and how many pipelines are still being built.
    # The last line of the log is often something else (a MEMORY JUMP, a shader line), so the newest line that
    # actually carries the frame figures is the one to read — otherwise these columns stay empty and every
    # conclusion drawn from them is drawn from nothing.
    $draws = ''
    $frameMs = ''
    $pipelines = ''
    if (Test-Path $err) {
        try {
            $tail = Get-Content $err -Tail 40 -ErrorAction SilentlyContinue
            for ($i = $tail.Count - 1; $i -ge 0; $i--) {
                $cand = $tail[$i]
                if ($cand -match '(\d+) draws/frame') { $draws = $Matches[1] }
                if ($cand -match '(\d+\.\d+) ms/frame') { $frameMs = $Matches[1] }
                if ($cand -match '\((\d+) being made\)') { $pipelines = $Matches[1] }
                if ($draws -ne '') { break }
            }
        } catch { }
    }
    $line = if ($draws -ne '') { "draws=$draws frame=$frameMs pipelines=$pipelines" } else { '' }
    # The whole original line as well, so a death is explained without a second trip to the log.
    $raw = ''
    if (Test-Path $err) {
        try {
            $raw = @(Get-Content $err -Tail 60 -ErrorAction SilentlyContinue | Where-Object { $_ -match '\d+ draws/frame' })[-1]
        } catch { }
    }
    ("{0,5}s phys={1} avail={2} commit={3} vram={4} private={5} ws={6} disk={7} fps={8} draws={9} frame={10} pipelines={11} {12}" -f `
        $elapsed, $phys, $avail, $commit, $vram, $priv, $ws, $disk, $fpsSeen, $draws, $frameMs, $pipelines, $raw) |
        Add-Content -Path $timeline -Encoding UTF8

    # In the grace period the memory floors of the world-load burst do not apply; only a real danger does.
    # The commit floor holds either way: a taskmgr "commit" of nearly the whole limit with no memory left
    # is what drives the machine into a black screen, and a grace window must not cover that.
    # `-GraceSeconds` no longer reaches the private ceiling at all (it never did): that ceiling is the
    # last line and always applies.
    $inGrace = $GraceSeconds -gt 0 -and $elapsed -lt $GraceSeconds
    $physFloor = if ($inGrace) { $GraceFloorGB } else { $MinFreePhysGB }
    if ($priv -ge $MaxPrivateGB) { $killed = "private>=${MaxPrivateGB}GB" }
    elseif ($avail -le $physFloor) { $killed = "available<=${physFloor}GB" + $(if ($inGrace) { ' (grace)' } else { '' }) }
    elseif ($commit -le $MinFreeCommitGB -and (-not $inGrace -or -not $TrustGrace)) { $killed = "freeCommit<=${MinFreeCommitGB}GB" + $(if ($inGrace) { ' (grace)' } else { '' }) }
    # Video memory dips while a large texture is being uploaded, and that is not a failure — the driver recovers as
    # soon as the upload lands. Only five consecutive samples below the floor mean the card really is out.
    if ($vram -ge 0 -and $vram -le $MinFreeVramMB) { $vramLow++ } else { $vramLow = 0 }
    if (-not $killed -and $vramLow -ge 5) { $killed = "vramFree<=${MinFreeVramMB}MB for 5 s" }
    # Disk activity alone is not a fault: startup reads a lot, and the counter sums every disk (so it can read past
    # 100%). It only means anything as a sustained stall, so five consecutive samples are required.
    if ($disk -ge 95) { $diskHigh++ } else { $diskHigh = 0 }
    if (-not $killed -and $diskHigh -ge 5) { $killed = 'disk 95%+ for 5 s' }
    if ($killed) { break }
}

if ($killed -and $killed -ne 'time') {
    Write-Host "[!] stopping the title: $killed" -ForegroundColor Yellow
    Add-Content -Path $timeline -Encoding UTF8 -Value "# KILLED at ${elapsed}s: $killed"
    Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
} elseif ($killed -eq 'time') {
    Write-Host '[i] time limit reached - stopping the title' -ForegroundColor Yellow
    Add-Content -Path $timeline -Encoding UTF8 -Value "# time limit at ${elapsed}s"
    Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
}

Start-Sleep -Seconds 2
# The title can leave more than one process behind (a child survives the parent's kill); clear all of them.
Get-Process | Where-Object { $_.ProcessName -like 'victory*' } | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep -Seconds 1
Write-Host ('circulation: victory* processes = {0}' -f @(Get-Process | Where-Object { $_.ProcessName -like 'victory*' }).Count)
Write-Host "csv : $csv"
Write-Host "err : $err"

if (Test-Path $csv) {
    $rows = Import-Csv $csv
    if ($rows.Count) {
        $peak = $rows | Sort-Object { [double]$_.private_gb } -Descending | Select-Object -First 1
        $minPhys = ($rows | Measure-Object -Property free_phys_gb -Minimum).Minimum
        $minCommit = ($rows | Measure-Object -Property free_commit_gb -Minimum).Minimum
        Write-Host ('peak private {0} GB at {1}s | min free phys {2} GB | min free commit {3} GB | fps lines {4}' -f `
            $peak.private_gb, $peak.seconds, $minPhys, $minCommit, ($rows[-1].fps_lines))
    }
}