# One run, watched from outside. PowerShell rather than cmd: `start /b cmd /c
# "python "path" args"` loses the nested quotes, so the watcher died before its
# first sample twice on 2026-11-30 - the CSV held only its header both times.
#
#   .\run_watched.ps1 -Seconds 150
#
# The watcher is a separate process started with its own output files, so it
# keeps sampling while the guard kills the title, and its record survives.

param(
    [int]$Seconds = 150,
    [string]$Name = "game_scarlett_master",
    [int]$Ms = 1000
)

$repo = "E:\victory-fork"
$stamp = Get-Date -Format "yyyyMMdd-HHmmss"
$csv = Join-Path $repo "captures\watch-$stamp.csv"
$log = Join-Path $repo "captures\watch-$stamp.out.txt"
New-Item -ItemType Directory -Force -Path (Join-Path $repo "captures") | Out-Null

$py = (Get-Command python -ErrorAction Stop).Source
Write-Host "watcher: $py" -ForegroundColor DarkGray
Write-Host "outside view: $csv" -ForegroundColor Cyan

$watch = Start-Process -FilePath $py `
    -ArgumentList @("-u", "$repo\scripts\watch_proc.py", "--name", $Name, "--ms", "$Ms",
                    "--max", "$($Seconds + 40)", "--out", $csv) `
    -RedirectStandardOutput $log `
    -RedirectStandardError "$log.err" `
    -WorkingDirectory $repo -PassThru -WindowStyle Hidden

Start-Sleep -Milliseconds 1500
if ($watch.HasExited) {
    Write-Host "the watcher exited at once:" -ForegroundColor Red
    Get-Content $log -ErrorAction SilentlyContinue | Select-Object -First 20
    Get-Content "$log.err" -ErrorAction SilentlyContinue | Select-Object -First 20
} else {
    Write-Host "watcher running as pid $($watch.Id)" -ForegroundColor Green
}

# The run itself, in the foreground so its guard output is what this shell shows.
Push-Location $repo
& cmd /c "run_past_burst.bat $Seconds"
Pop-Location

Start-Sleep -Seconds 3
if (-not $watch.HasExited) { $watch | Stop-Process -Force -ErrorAction SilentlyContinue }

$rows = 0
if (Test-Path $csv) { $rows = (Get-Content $csv | Measure-Object -Line).Lines - 1 }
Write-Host ""
Write-Host "outside view: $csv  ($rows samples)" -ForegroundColor Cyan
if ($rows -gt 0) {
    Write-Host "--- every 10th sample ---"
    Get-Content $csv | Select-Object -First 1
    $all = Get-Content $csv | Select-Object -Skip 1
    $i = 0
    foreach ($line in $all) { if ($i % 10 -eq 0) { $line }; $i++ }
} else {
    Write-Host "no samples - see $log" -ForegroundColor Yellow
    Get-Content $log -ErrorAction SilentlyContinue | Select-Object -First 20
}
