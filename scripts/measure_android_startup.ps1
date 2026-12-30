#requires -Version 5.1
<#
.SYNOPSIS
  Measure Android app startup (cold and hot) with "adb shell am start -W".

.DESCRIPTION
  For each iteration the script runs "am start -W" and parses TotalTime/WaitTime/LaunchState.
  Cold: force-stop the package, optional settle delay, then start.
  Hot : warm up once, HOME, settle delay, then start each iteration.
  Reports median / p95 / min / max / mean. No claims beyond am start -W TotalTime
  (first drawn frame needs gfxinfo / Perfetto; see docs/PERFORMANCE.md).

.EXAMPLE
  .\scripts\measure_android_startup.ps1 -Serial emulator-5554 -Runs 10 -JsonOut startup.json
#>
[CmdletBinding()]
param(
    [string]$Package = "com.audiosync.receiver",
    [string]$Activity = ".MainActivity",
    [string]$Serial = "",
    [int]$Runs = 10,
    [int]$ColdSettleMs = 1500,
    [int]$HotHomeSettleMs = 1500,
    [int]$HotWarmup = 1,
    [string]$Adb = "adb",
    [string]$JsonOut = ""
)

$ErrorActionPreference = "Stop"
if ($Runs -lt 1) { throw "-Runs must be >= 1" }

function Invoke-Adb {
    param([string[]]$AdbArgs)
    $all = @()
    if ($Serial) { $all += @("-s", $Serial) }
    $all += $AdbArgs
    $output = & $Adb @all 2>&1
    if ($LASTEXITCODE -ne 0) {
        throw ("adb " + ($AdbArgs -join " ") + " failed with exit code " + $LASTEXITCODE + ":`n" + ($output -join "`n"))
    }
    return ($output -join "`n")
}

function Get-LaunchSample {
    param([string]$Text)
    $mTotal = [regex]::Match($Text, "(?m)^\s*TotalTime:\s*(\d+)")
    if (-not $mTotal.Success) { throw ("Unable to parse TotalTime from am start -W output:`n" + $Text) }
    $mWait = [regex]::Match($Text, "(?m)^\s*WaitTime:\s*(\d+)")
    $mState = [regex]::Match($Text, "(?m)^\s*LaunchState:\s*(\w+)")
    $waitMs = $null
    if ($mWait.Success) { $waitMs = [double]$mWait.Groups[1].Value }
    $launchState = "UNKNOWN"
    if ($mState.Success) { $launchState = $mState.Groups[1].Value }
    return [pscustomobject]@{
        TotalTimeMs = [double]$mTotal.Groups[1].Value
        WaitTimeMs  = $waitMs
        LaunchState = $launchState
    }
}

function Get-Percentile {
    param([double[]]$Sorted, [double]$Percentile)
    if ($Sorted.Count -eq 0) { return $null }
    $rank = [Math]::Ceiling($Percentile / 100.0 * $Sorted.Count)
    $idx = [Math]::Min($Sorted.Count - 1, [Math]::Max(0, [int]$rank - 1))
    return $Sorted[$idx]
}

function Get-Summary {
    param([object[]]$Samples)
    $times = @($Samples | ForEach-Object { [double]$_.TotalTimeMs } | Sort-Object)
    if ($times.Count -eq 0) { return [ordered]@{ count = 0 } }
    $sum = 0.0
    foreach ($t in $times) { $sum += $t }
    $stateGroups = @($Samples | ForEach-Object { $_.LaunchState } | Group-Object | Sort-Object Name)
    $states = @()
    foreach ($g in $stateGroups) { $states += [ordered]@{ state = $g.Name; count = $g.Count } }
    return [ordered]@{
        count    = $times.Count
        medianMs = [double](Get-Percentile -Sorted $times -Percentile 50)
        p95Ms    = [double](Get-Percentile -Sorted $times -Percentile 95)
        minMs    = [double]$times[0]
        maxMs    = [double]$times[$times.Count - 1]
        meanMs   = [double]($sum / $times.Count)
        states   = $states
    }
}

if ($Activity.Contains("/")) {
    $component = $Activity
} else {
    $component = $Package + "/" + $Activity
}

$state = (Invoke-Adb @("get-state")).Trim()
if ($Serial) { Write-Host ("device: " + $state + " (" + $Serial + ")") } else { Write-Host ("device: " + $state) }
Write-Host ("component: " + $component)
Write-Host ("runs: " + $Runs + " (cold + hot); cold via force-stop, hot via HOME then restart")

$cold = @()
for ($i = 1; $i -le $Runs; $i++) {
    Invoke-Adb @("shell", "am", "force-stop", $Package) | Out-Null
    Start-Sleep -Milliseconds $ColdSettleMs
    $text = Invoke-Adb @("shell", "am", "start", "-W", "-n", $component)
    $sample = Get-LaunchSample -Text $text
    $cold += $sample
    Write-Host ("[cold " + $i + "/" + $Runs + "] TotalTime=" + $sample.TotalTimeMs + " ms WaitTime=" + $sample.WaitTimeMs + " ms state=" + $sample.LaunchState)
}

for ($w = 1; $w -le $HotWarmup; $w++) {
    Invoke-Adb @("shell", "am", "start", "-W", "-n", $component) | Out-Null
}
Invoke-Adb @("shell", "input", "keyevent", "KEYCODE_HOME") | Out-Null
Start-Sleep -Milliseconds $HotHomeSettleMs

$hot = @()
for ($i = 1; $i -le $Runs; $i++) {
    Invoke-Adb @("shell", "input", "keyevent", "KEYCODE_HOME") | Out-Null
    Start-Sleep -Milliseconds $HotHomeSettleMs
    $text = Invoke-Adb @("shell", "am", "start", "-W", "-n", $component)
    $sample = Get-LaunchSample -Text $text
    $hot += $sample
    Write-Host ("[hot  " + $i + "/" + $Runs + "] TotalTime=" + $sample.TotalTimeMs + " ms WaitTime=" + $sample.WaitTimeMs + " ms state=" + $sample.LaunchState)
}

$coldSummary = Get-Summary -Samples @($cold)
$hotSummary = Get-Summary -Samples @($hot)

function Write-Summary {
    param([string]$Label, $Summary)
    if ($Summary.count -eq 0) { return }
    Write-Host ("{0}: n={1} median={2:N1} ms p95={3:N1} ms min={4:N1} max={5:N1} mean={6:N1} ms" -f $Label, $Summary.count, $Summary.medianMs, $Summary.p95Ms, $Summary.minMs, $Summary.maxMs, $Summary.meanMs)
}
Write-Summary -Label "COLD" -Summary $coldSummary
Write-Summary -Label "HOT " -Summary $hotSummary
Write-Host "Note: am start -W TotalTime is activity-display timing, not exact first-frame present; use gfxinfo/Perfetto for first frame. Hot state may report COLD if the system killed the process."

if ($JsonOut) {
    $result = [ordered]@{
        generatedAt = (Get-Date).ToString("o")
        package     = $Package
        activity    = $component
        deviceState = $state
        runs        = $Runs
        cold        = $coldSummary
        hot         = $hotSummary
        rawCold     = @($cold)
        rawHot      = @($hot)
    }
    $result | ConvertTo-Json -Depth 8 | Set-Content -Encoding UTF8 -Path $JsonOut
    Write-Host ("JSON written to " + $JsonOut)
}
