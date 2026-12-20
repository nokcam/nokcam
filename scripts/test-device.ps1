param(
    [string]$Serial = "ecc9ecb1",
    [string]$Class = "",
    [string]$TurnUrl = "",
    [switch]$SkipBuild
)

$ErrorActionPreference = "Stop"
$adb = "D:\AI\tools\platform-tools\adb.exe"
if (-not (Test-Path $adb)) { $adb = "C:\Users\raski\AppData\Local\Android\Sdk\platform-tools\adb.exe" }
$root = Split-Path $PSScriptRoot -Parent
$androidDir = Join-Path $root "platform\android"
$env:ANDROID_SERIAL = $Serial

if (-not $SkipBuild) {
    Push-Location $androidDir
    try {
        & .\gradlew.bat assembleDebug assembleDebugAndroidTest --console=plain
        if ($LASTEXITCODE -ne 0) { throw "Gradle build failed with exit code $LASTEXITCODE" }
    } finally {
        Pop-Location
    }
}

& (Join-Path $PSScriptRoot "install-dev.ps1") -Serial $Serial -SkipBuild

# Install the test APK once; subsequent runs go through am instrument without reinstalling or MIUI dialogs.
. (Join-Path $PSScriptRoot "miui-install-confirm.ps1")
$testApk = Join-Path $androidDir "app\build\outputs\apk\androidTest\debug\app-debug-androidTest.apk"
Invoke-MiuiAdbInstall -AdbPath $adb -Serial $Serial -ApkPath $testApk -TimeoutSeconds 60

# From the PC, permissions apply immediately; inside the test process MIUI applies them with a delay.
& $adb -s $Serial shell "pm grant com.nokcam.app.dev android.permission.CAMERA; pm grant com.nokcam.app.dev android.permission.RECORD_AUDIO; pm grant com.nokcam.app.dev android.permission.NEARBY_WIFI_DEVICES" | Out-Null

$runnerArgs = if ($Class -ne "") { "-e class '$Class'" } elseif ($TurnUrl -eq "") { "-e notClass com.nokcam.app.WebRtcLoopbackTest" } else { "-e turnUrl '$TurnUrl'" }
$raw = (& $adb -s $Serial shell "am instrument -w -r $runnerArgs com.nokcam.app.dev.test/androidx.test.runner.AndroidJUnitRunner" 2>&1) -join "`n"

$failures = 0
$lines = $raw -split "`n"
for ($i = 0; $i -lt $lines.Count; $i++) {
    if ($lines[$i] -match "^INSTRUMENTATION_STATUS: stream=") {
        $msg = $lines[$i + 1]
        if ($msg -match "^INSTRUMENTATION_STATUS: id=") { continue }
        if ($msg -match "FAILURES|OK \(|Tests run:|^Error in |expected:<|AssertionError|SocketTimeout|SecurityException") {
            Write-Host $msg
        }
        if ($msg -match "^Error in |^FAILURES") { $failures++ }
    }
}
if ($raw -notmatch "INSTRUMENTATION_CODE: -1") { $failures++ }
if ($failures -gt 0) {
    Write-Host "Instrumentation test failures (code $failures)"
    exit 1
}
Write-Host "Instrumentation tests passed"
exit 0
