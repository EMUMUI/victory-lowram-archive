# Runs a submitted fork's own victory.exe with its own settings, under this project's watchdog.
#
#   pwsh -NoProfile -File scripts\run_submitted.ps1 -Portable "E:\...\DKING-GTA6-3070-portable" -Seconds 300
#
# Why this exists: a submitted bundle ships its own exe and its own environment
# (dozens of VICTORY_* switches tuned for one machine), and its launcher runs the
# title directly with no guard at all - one earlier run of ours reached 22.84 GB
# private and the PC went black. This keeps the bundle's settings, because a fork
# measured under someone else's settings is not measured, and adds only the
# watchdog: the memory and disk floors, a timeline, and a kill before the OS is
# pushed into a page-fault storm.
#
# What it does NOT copy from the bundle: its launcher's environment scrubbing
# (the set below is the bundle's, written out) and its `VICTORY_LOG=warn`, which
# would keep the per-second frame lines the measurement is read from. The log is
# left at `info` for that reason and nothing else is changed.
param(
    [Parameter(Mandatory = $true)][string]$Portable,
    [int]$Seconds = 300,
    [string]$Game = 'E:\BaiduNetdiskDownload\GTA6.Xbox.v1.0.2.1-CYBERLEEK\game_scarlett_master.exe',
    # Half of this machine's 31.6 GB: a run that reached 22.84 GB with no ceiling
    # took the PC down (notes/INPLACE-THIRD-CUT.md, section 9).
    [double]$MaxPrivateGB = 18.0,
    [double]$MinFreePhysGB = 3.5,
    [double]$MinFreeCommitGB = 8.0,
    [int]$MinFreeVramMB = 128,
    [int]$GraceSeconds = 200,
    [double]$GraceFloorGB = 2.5,
    [switch]$Keys,
    [int]$KeyCount = 12,
    [string]$Console = 'series-s',
    # The bundle keeps its caches beside its exe. Its exe refuses to do that
    # when the bundle sits inside a VIctory source tree (it finds a Cargo.toml
    # above it and calls the data game-derived), which is where this checkout
    # put it - on a player's machine the bundle stands alone and this never
    # comes up. These default outside any tree.
    [string]$CacheDir = 'E:\dk-test-cache',
    [string]$DataDir = 'E:\dk-test-data'
)
$ErrorActionPreference = 'Stop'
$exe = Join-Path $Portable 'victory.exe'
if (-not (Test-Path -LiteralPath $exe)) { throw "no victory.exe in $Portable" }
if (-not (Test-Path -LiteralPath $Game)) { throw "no game at $Game" }
if (Get-Process victory -ErrorAction SilentlyContinue) { throw 'a victory process is already running' }

$here = Split-Path -Parent $PSScriptRoot
$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$runDir = Join-Path $here "logs\submitted-$stamp"
New-Item -ItemType Directory -Force -Path $runDir | Out-Null
$timeline = Join-Path $runDir 'timeline.txt'
$err = Join-Path $runDir 'run.err'
$out = Join-Path $runDir 'run.out'
$csv = Join-Path $runDir 'guard.csv'

# The bundle's own directories, so its caches and saves are used as it expects.
$cacheDir = $CacheDir
$dataDir = $DataDir
New-Item -ItemType Directory -Force -Path $cacheDir, $dataDir | Out-Null

# Exactly the bundle's settings (scripts\play-portable.ps1), with the log level
# raised so the frame lines exist to read.
$set = [ordered]@{
    VICTORY_GAME_DIR             = (Split-Path -Parent (Resolve-Path -LiteralPath $Game))
    VICTORY_CACHE_DIR            = $cacheDir
    VICTORY_DATA_DIR             = $dataDir
    VICTORY_PIPELINE_BOOK        = '1'
    VICTORY_LOG                  = 'info'
    VICTORY_FRAME_INTERVAL_MS    = '33.333'
    VICTORY_DYNAMIC_SLOTS        = '524288'
    VICTORY_MAX_PRELUDES         = '32'
    VICTORY_CARD_BUFFERS_MB      = '1024'
    VICTORY_CARD_WINDOWS_MB      = '512'
    VICTORY_TEXTURE_MIP_DROP     = '1'
    VICTORY_TEXTURE_ROOM_PERCENT = '94'
    VICTORY_PAGE_POOL            = '1'
    VICTORY_STAGING_PACK         = '1'
    VICTORY_LEVELS_ON_DEMAND     = '0'
    VICTORY_WAIT_RESIDENT        = '0'
    VICTORY_JOIN_COPIES          = '0'
    VICTORY_REFRESH_ONCE         = '1'
    VICTORY_CARD_REHASH_RUNS     = '1'
    VICTORY_BACK_OWN_VIEW        = '1'
    VICTORY_WIDE_MERGE           = '1'
    VICTORY_MIRROR_FAST          = '1'
    VICTORY_PIPELINE_WAIT_MS     = '20'
    VICTORY_ASYNC_SUBMIT         = '1'
    VICTORY_QUEUE2               = '1'
    VICTORY_INDIRECT_WINDOW      = '1'
    VICTORY_TEXTURE_NO_WAIT      = '1'
    VICTORY_COPY_PLAIN           = '1'
    VICTORY_WIDE_TEXTURES        = '1'
    VICTORY_INDIRECT_GATHER      = '1'
    VICTORY_LATE_WAIT_LISTS      = '1024'
    VICTORY_CARD_FILLS_BATCH     = '0'
    VICTORY_GATHER_DISPATCH      = '0'
    VICTORY_RELAY                = '2'
    VICTORY_WIDE_BACK            = '1'
    VICTORY_RELAY_COPY           = '1'
    VICTORY_CARD_STEPS           = '2'
    VICTORY_INDIRECT_BATCH       = '2'
    VICTORY_MAP_THREADS          = '1'
    VICTORY_CARD_AWAKE           = '0'
    VICTORY_SHOW_AFTER           = '1'
    VICTORY_JOIN_PARTS           = '8'
    VICTORY_UPLOAD_AHEAD         = '1'
    VICTORY_CARD_BUFFERS_MIN_KB  = '64'
    VICTORY_POOL_DISCARD         = '1'
    VICTORY_FILL_TITLE           = '1'
    VICTORY_PARTIAL_DELTA        = '1'
    VICTORY_BAKE_DELTA           = '1'
    VICTORY_MAP_LOCK_FINE        = '1'
    VICTORY_POOL_CAP             = '1'
    VICTORY_TABLE_MEMO           = '1'
    VICTORY_LIST_ALIAS_EXACT     = '1'
    VICTORY_LIST_HOLD            = '1'
    VICTORY_EARLY_TEXTURES_MS    = '40'
    VICTORY_BAKE_TEXTURES_MS     = '10000'
    VICTORY_HEAP_PASS_MAX        = '0'
    VICTORY_HEAP_CHANGED_MAX     = '0'
    VICTORY_LEAVE_OUT            = '02384a60fda6f2d0'
    VICTORY_WC_NO_BACK           = '1'
    VICTORY_WC_NO_BACK_MIN_KB    = '1024'
    VICTORY_SYNC_IN_PLACE        = '1'
    VICTORY_SPANS_QUICK          = '1'
    VICTORY_SYNC_FINE            = '1'
    VICTORY_HEAP_SYNC_FIRST      = '1'
    VICTORY_HEAP_SYNC_AT_SUBMIT  = '1'
    VICTORY_SOFT_VIEWS           = 'copies'
    VICTORY_SAMPLERS_MADE        = '1'
    VICTORY_TABLE_NAMED_ONLY     = '1'
    VICTORY_QUEUE_MARKS          = '1'
    VICTORY_PORT_CONSTANTS       = '1'
    VICTORY_EARLY_DEPTH          = '1'
    VICTORY_AMBIENT              = '0.8'
    VICTORY_AMBIENT_AIR          = '1.5'
}
foreach ($k in $set.Keys) { Set-Item -Path "Env:$k" -Value $set[$k] }

"# submitted run $stamp  portable=$Portable  console=$Console  seconds=$Seconds  grace=${GraceSeconds}s@${GraceFloorGB}GB  physFloor=${MinFreePhysGB}GB  privateCeiling=${MaxPrivateGB}GB" |
    Set-Content -Path $timeline -Encoding UTF8

$argList = @('run', ('"' + $Game + '"'), '--execute', '--console', $Console)
$proc = Start-Process -FilePath $exe -ArgumentList $argList -RedirectStandardError $err -RedirectStandardOutput $out `
    -WorkingDirectory $Portable -PassThru

'seconds,free_phys_gb,available_gb,free_commit_gb,vram_free_mb,private_gb,working_set_gb,disk_pct,fps_lines' |
    Set-Content -Path $csv -Encoding utf8
$start = Get-Date
$keysSent = 0
$nextKeys = 15
$killed = $null
$diskHigh = 0
$vramLow = 0

while (-not $proc.HasExited) {
    Start-Sleep -Seconds 1
    $elapsed = [int]((Get-Date) - $start).TotalSeconds
    $os = Get-CimInstance Win32_OperatingSystem -ErrorAction SilentlyContinue
    $avail = if ($os) { [math]::Round($os.FreePhysicalMemory / 1MB, 2) } else { -1 }
    $phys = $avail
    $commit = if ($os) { [math]::Round(($os.TotalVirtualMemorySize - $os.FreeVirtualMemory) / 1MB, 2) } else { -1 }
    $freeCommit = if ($os) { [math]::Round($os.FreeVirtualMemory / 1MB, 2) } else { -1 }
    $priv = 0.0; $ws = 0.0; $vram = -1
    $proc.Refresh()
    if (-not $proc.HasExited) {
        $priv = [math]::Round($proc.PrivateMemorySize64 / 1GB, 2)
        $ws = [math]::Round($proc.WorkingSet64 / 1GB, 2)
    }
    try { $vram = [math]::Round(((Get-Counter '\GPU Adapter Memory(*)\Dedicated Usage' -ErrorAction SilentlyContinue).CounterSamples | Measure-Object CookedValue -Sum).Sum / 1MB, 0) } catch {}
    $disk = 0
    try { $disk = [math]::Round((Get-Counter '\PhysicalDisk(_Total)\% Disk Time' -ErrorAction SilentlyContinue).CounterSamples[0].CookedValue, 0) } catch {}
    $fpsSeen = if (Test-Path $err) { @(Select-String -Path $err -Pattern 'fps, ' -ErrorAction SilentlyContinue).Count } else { 0 }
    Add-Content $csv ("{0},{1},{2},{3},{4},{5},{6},{7},{8}" -f $elapsed, $phys, $avail, $freeCommit, $vram, $priv, $ws, $disk, $fpsSeen)

    if ($Keys -and $keysSent -lt $KeyCount -and $elapsed -ge $nextKeys) {
        try {
            Add-Type -AssemblyName Microsoft.VisualBasic -ErrorAction SilentlyContinue
            Add-Type -AssemblyName System.Windows.Forms -ErrorAction SilentlyContinue
            [Microsoft.VisualBasic.Interaction]::AppActivate($proc.Id) | Out-Null
            Start-Sleep -Milliseconds 300
            [System.Windows.Forms.SendKeys]::SendWait('{ENTER}')
            $keysSent++
            Add-Content -Path $timeline -Encoding UTF8 -Value "# key $keysSent sent at ${elapsed}s"
        } catch {}
        $nextKeys = $elapsed + 25
    }

    $inGrace = $GraceSeconds -gt 0 -and $elapsed -lt $GraceSeconds
    $physFloor = if ($inGrace) { $GraceFloorGB } else { $MinFreePhysGB }
    if ($priv -ge $MaxPrivateGB) { $killed = "private>=${MaxPrivateGB}GB" }
    elseif ($avail -gt 0 -and $avail -le $physFloor) { $killed = "available<=${physFloor}GB" + $(if ($inGrace) { ' (grace)' } else { '' }) }
    elseif ($freeCommit -gt 0 -and $freeCommit -le $MinFreeCommitGB) { $killed = "freeCommit<=${MinFreeCommitGB}GB" + $(if ($inGrace) { ' (grace)' } else { '' }) }
    if ($disk -ge 95) { $diskHigh++ } else { $diskHigh = 0 }
    if (-not $killed -and $diskHigh -ge 5) { $killed = 'disk 95%+ for 5 s' }
    if ($killed) { break }
    if ($elapsed -ge $Seconds) { $killed = 'time'; break }

    if ($elapsed % 10 -eq 0) {
        Write-Host ("  {0,4}s  avail {1,6}  freeCommit {2,6}  private {3,6}  ws {4,6}  disk {5,3}%  fpsLines {6}" -f `
            $elapsed, $avail, $freeCommit, $priv, $ws, $disk, $fpsSeen)
    }
}

if ($killed -and $killed -ne 'time') {
    Write-Host "[!] stopping the title: $killed" -ForegroundColor Yellow
    Add-Content -Path $timeline -Encoding UTF8 -Value "# KILLED at ${elapsed}s: $killed"
} else {
    Add-Content -Path $timeline -Encoding UTF8 -Value "# time limit at ${elapsed}s"
}
Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
Start-Sleep -Seconds 2
Get-Process victory -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue

# The frame lines, which is what was asked for.
$frames = @()
if (Test-Path $err) {
    $frames = Select-String -Path $err -Pattern 'fps, ' -ErrorAction SilentlyContinue | ForEach-Object { $_.Line }
}
$frames | Set-Content -Path (Join-Path $runDir 'frames.txt') -Encoding utf8
$draws = if (Test-Path $err) {
    Select-String -Path $err -Pattern 'draws' -ErrorAction SilentlyContinue | Select-Object -Last 6 | ForEach-Object { $_.Line }
} else { @() }
$draws | Set-Content -Path (Join-Path $runDir 'draws.txt') -Encoding utf8

Write-Host ""
Write-Host "run dir : $runDir"
Write-Host "frames  : $($frames.Count) lines"
if ($frames.Count -gt 0) { $frames | Select-Object -Last 8 | ForEach-Object { Write-Host "  $_" } }