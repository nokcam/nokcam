param(
    [string]$Serial = "",
    [string]$ApkPath = "",
    [switch]$SkipBuild
)

$ErrorActionPreference = "Stop"

# Поиск adb: сначала стандартный путь инструментов, затем PATH
$adb = "D:\AI\tools\platform-tools\adb.exe"
if (-not (Test-Path $adb)) {
    $cmd = Get-Command adb -ErrorAction SilentlyContinue
    if (-not $cmd) { throw "adb не найден ни в D:\AI\tools\platform-tools, ни в PATH" }
    $adb = $cmd.Source
}

$root = Split-Path $PSScriptRoot -Parent
$androidDir = Join-Path $root "platform\android"
$deviceArgs = @()
if ($Serial -ne "") { $deviceArgs = @("-s", $Serial) }

if ($ApkPath -eq "") {
    $abi = (& $adb @deviceArgs shell getprop ro.product.cpu.abi).Trim()
    $splitApk = Join-Path $androidDir "app\build\outputs\apk\debug\app-$abi-debug.apk"
    if (Test-Path $splitApk) {
        $ApkPath = $splitApk
    } else {
        $ApkPath = Join-Path $androidDir "app\build\outputs\apk\debug\app-debug.apk"
    }
}

if (-not $SkipBuild) {
    Write-Host "Сборка debug-APK..."
    Push-Location $androidDir
    try {
        & .\gradlew.bat assembleDebug
        if ($LASTEXITCODE -ne 0) { throw "Сборка Gradle завершилась с ошибкой $LASTEXITCODE" }
    } finally {
        Pop-Location
    }
}

if (-not (Test-Path $ApkPath)) { throw "APK не найден: $ApkPath" }

# Не даём MIUI погасить экран во время установки (иначе INSTALL_FAILED_USER_RESTRICTED)
& $adb @deviceArgs shell svc power stayon usb

$remoteUi = "/data/local/tmp/nokcam_ui.xml"

function Get-NodeCenter([string]$xml, [string]$resourceId) {
    $m = [regex]::Match($xml, "text=""[^""]*""[^>]*resource-id=""$([regex]::Escape($resourceId))""[^>]*bounds=""\[(\d+),(\d+)\]\[(\d+),(\d+)\]""")
    if (-not $m.Success) {
        $m = [regex]::Match($xml, "bounds=""\[(\d+),(\d+)\]\[(\d+),(\d+)\]""[^>]*resource-id=""$([regex]::Escape($resourceId))""")
    }
    if (-not $m.Success) { return $null }
    $x = ([int]$m.Groups[1].Value + [int]$m.Groups[3].Value) / 2
    $y = ([int]$m.Groups[2].Value + [int]$m.Groups[4].Value) / 2
    return @([string][int]$x, [string][int]$y)
}

# На Xiaomi/POCO установка через USB открывает AdbInstallActivity с таймером 7 с.
# При включённой отладке по USB (настройки безопасности) shell может подтвердить его сам:
# отмечаем «Запомнить выбор» и нажимаем «Установить», чтобы не ждать человека у экрана.
$psi = [System.Diagnostics.ProcessStartInfo]::new()
$psi.FileName = $adb
$psi.Arguments = (@($deviceArgs + @("install", "-r", $ApkPath)) | ForEach-Object { '"{0}"' -f $_ }) -join " "
$psi.UseShellExecute = $false
$psi.RedirectStandardOutput = $true
$proc = [System.Diagnostics.Process]::new()
$proc.StartInfo = $psi
$null = $proc.Start()
$stdoutTask = $proc.StandardOutput.ReadToEndAsync()

$deadline = (Get-Date).AddSeconds(60)
while (-not $proc.HasExited -and (Get-Date) -lt $deadline) {
    $xml = (& $adb @deviceArgs shell "uiautomator dump $remoteUi >/dev/null 2>&1; cat $remoteUi" 2>$null) -join ""
    if ($xml -match "com\.miui\.securitycenter" -and $xml -match "do_not_ask_checkbox") {
        $checkbox = [regex]::Match($xml, 'resource-id="com\.miui\.securitycenter:id/do_not_ask_checkbox"[^>]*checked="(\w+)"')
        if ($checkbox.Success -and $checkbox.Groups[1].Value -eq "false") {
            $cbPos = Get-NodeCenter $xml "com.miui.securitycenter:id/do_not_ask_checkbox"
            if ($cbPos) { $null = & $adb @deviceArgs shell input tap $cbPos[0] $cbPos[1] }
        }
        $btnPos = Get-NodeCenter $xml "android:id/button2"
        if ($btnPos) {
            Start-Sleep -Milliseconds 250
            $null = & $adb @deviceArgs shell input tap $btnPos[0] $btnPos[1]
            Write-Host "MIUI: диалог установки подтверждён автоматически"
            break
        }
    }
    Start-Sleep -Milliseconds 400
}

if (-not $proc.WaitForExit(90000)) {
    $proc.Kill()
    throw "Установка зависла дольше 90 с"
}
$null = & $adb @deviceArgs shell rm -f $remoteUi | Out-Null

$result = $stdoutTask.Result.Trim()
if ($result -notmatch "Success") {
    throw "Установка не выполнена: $result"
}

Write-Host "Установлено: $ApkPath"
