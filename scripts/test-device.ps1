param(
    [string]$Serial = "ecc9ecb1",
    [string]$Class = "",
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
        if ($LASTEXITCODE -ne 0) { throw "Сборка Gradle завершилась с ошибкой $LASTEXITCODE" }
    } finally {
        Pop-Location
    }
}

& (Join-Path $PSScriptRoot "install-dev.ps1") -Serial $Serial -SkipBuild

# Тестовый APK ставим один раз, дальше прогоны идут через am instrument без переустановки и диалогов MIUI.
$testApk = Join-Path $androidDir "app\build\outputs\apk\androidTest\debug\app-debug-androidTest.apk"
$outFile = Join-Path $env:TEMP "nokcam_test_install.txt"
$proc = Start-Process -FilePath $adb -ArgumentList @("-s", $Serial, "install", "-r", "`"$testApk`"") -PassThru -NoNewWindow -RedirectStandardOutput $outFile
$deadline = (Get-Date).AddSeconds(40)
while (-not $proc.HasExited -and (Get-Date) -lt $deadline) {
    $xml = (& $adb -s $Serial shell "uiautomator dump /data/local/tmp/nk_inst.xml >/dev/null 2>&1; cat /data/local/tmp/nk_inst.xml" 2>$null) -join ""
    if ($xml -match "com\.miui\.securitycenter" -and $xml -match "do_not_ask_checkbox") {
        $cb = [regex]::Match($xml, 'resource-id="com\.miui\.securitycenter:id/do_not_ask_checkbox"[^>]*checked="(\w+)"')
        if ($cb.Success -and $cb.Groups[1].Value -eq "false") {
            $mCb = [regex]::Match($xml, 'bounds="\[(\d+),(\d+)\]\[(\d+),(\d+)\]"[^>]*resource-id="com\.miui\.securitycenter:id/do_not_ask_checkbox"')
            if (-not $mCb.Success) { $mCb = [regex]::Match($xml, 'resource-id="com\.miui\.securitycenter:id/do_not_ask_checkbox"[^>]*bounds="\[(\d+),(\d+)\]\[(\d+),(\d+)\]"') }
            if ($mCb.Success) {
                & $adb -s $Serial shell input tap ([string][int](([int]$mCb.Groups[1].Value + [int]$mCb.Groups[3].Value) / 2)) ([string][int](([int]$mCb.Groups[2].Value + [int]$mCb.Groups[4].Value) / 2)) | Out-Null
            }
        }
        $btn = [regex]::Match($xml, 'resource-id="android:id/button2"[^>]*bounds="\[(\d+),(\d+)\]\[(\d+),(\d+)\]"')
        if (-not $btn.Success) { $btn = [regex]::Match($xml, 'bounds="\[(\d+),(\d+)\]\[(\d+),(\d+)\]"[^>]*resource-id="android:id/button2"') }
        if ($btn.Success) {
            Start-Sleep -Milliseconds 200
            & $adb -s $Serial shell input tap ([string][int](([int]$btn.Groups[1].Value + [int]$btn.Groups[3].Value) / 2)) ([string][int](([int]$btn.Groups[2].Value + [int]$btn.Groups[4].Value) / 2)) | Out-Null
            Write-Host "MIUI: диалог установки тестового APK подтверждён"
        }
    }
    Start-Sleep -Milliseconds 500
}
$proc.WaitForExit(30000) | Out-Null
$installResult = (Get-Content $outFile -Raw).Trim()
if ($installResult -notmatch "Success") { throw "Не удалось установить тестовый APK: $installResult" }

# С ПК разрешения применяются мгновенно; внутри тестового процесса MIUI делает это с задержкой.
& $adb -s $Serial shell "pm grant com.nokcam.app.dev android.permission.CAMERA; pm grant com.nokcam.app.dev android.permission.RECORD_AUDIO; pm grant com.nokcam.app.dev android.permission.NEARBY_WIFI_DEVICES" | Out-Null

$runnerArgs = if ($Class -ne "") { "-e class '$Class'" } else { "" }
$raw = (& $adb -s $Serial shell "am instrument -w -r $runnerArgs com.nokcam.app.dev.test/androidx.test.runner.AndroidJUnitRunner" 2>&1) -join "`n"
& $adb -s $Serial shell rm -f /data/local/tmp/nk_inst.xml | Out-Null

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
    Write-Host "Есть сбои инструментальных тестов (код $failures)"
    exit 1
}
Write-Host "Инструментальные тесты прошли"
exit 0
