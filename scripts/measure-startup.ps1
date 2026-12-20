# NFR-P1: cold start under 2.0 s. Starts the release app on a data folder holding one engagement of
# 100,000 hosts, and reads how long it took from `run()` to the first screen being painted and
# interactive (the window's `app_ready` call, recorded in RECONIO_STARTUP_LOG), and from launch to that
# moment as seen from outside. Each run uses a fresh WebView2 profile, so the web runtime starts cold too
# (the OS file cache stays warm after the first run, as it does for a user's second launch of the day).
#
#   cargo build --release           (or: npm run tauri build)
#   $env:RECONIO_PERF_DATA = "$env:TEMP\reconio-perf-data"
#   cargo test --profile perf --test perf prepare_startup_data -- --ignored     (in src-tauri)
#   powershell -File scripts/measure-startup.ps1 -Exe src-tauri\target\release\reconio.exe -Data $env:RECONIO_PERF_DATA
param(
  [Parameter(Mandatory)] [string] $Exe,
  [Parameter(Mandatory)] [string] $Data,
  [int] $Runs = 7
)
$ErrorActionPreference = "Stop"
$inner = @(); $outer = @()
for ($i = 1; $i -le $Runs; $i++) {
  $log = Join-Path $env:TEMP "reconio-startup-$PID-$i.log"
  Remove-Item $log -ErrorAction SilentlyContinue
  # The app is closed on its way out and writes to the data folder: work on a copy so every run starts alike.
  $work = Join-Path $env:TEMP "reconio-startup-data-$PID"
  Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
  Copy-Item $Data $work -Recurse
  $env:RECONIO_DATA_DIR = $work
  $env:RECONIO_STARTUP_LOG = $log
  $env:WEBVIEW2_USER_DATA_FOLDER = Join-Path $env:TEMP "reconio-startup-wv2-$PID-$i"
  $sw = [Diagnostics.Stopwatch]::StartNew()
  $p = Start-Process -FilePath $Exe -PassThru
  while (-not (Test-Path $log) -and $sw.Elapsed.TotalSeconds -lt 30) { Start-Sleep -Milliseconds 5 }
  $outer += $sw.Elapsed.TotalMilliseconds
  if (-not (Test-Path $log)) { Stop-Process -Id $p.Id -Force; throw "run ${i}: the app never reported ready" }
  $inner += [double](Get-Content $log -TotalCount 1)
  Stop-Process -Id $p.Id -Force
  Start-Sleep -Milliseconds 500
  Remove-Item $env:WEBVIEW2_USER_DATA_FOLDER -Recurse -Force -ErrorAction SilentlyContinue
}
Remove-Item (Join-Path $env:TEMP "reconio-startup-data-$PID") -Recurse -Force -ErrorAction SilentlyContinue
function Show($name, $v) { "{0,-34} min {1,6:N0} ms  median {2,6:N0} ms  max {3,6:N0} ms  [{4}]" -f $name, ($v | Measure-Object -Minimum).Minimum, ($v | Sort-Object)[[int][math]::Floor($v.Count / 2)], ($v | Measure-Object -Maximum).Maximum, (($v | % { [int]$_ }) -join ", ") }
Show "run() to first screen interactive" $inner
Show "launch to first screen (outside)" $outer
