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
if ($ApkPath -eq "") {
    $ApkPath = Join-Path $androidDir "app\build\outputs\apk\debug\app-debug.apk"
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

$deviceArgs = @()
if ($Serial -ne "") { $deviceArgs = @("-s", $Serial) }

# Не даём MIUI погасить экран во время установки (иначе INSTALL_FAILED_USER_RESTRICTED)
& $adb @deviceArgs shell svc power stayon usb

$remoteTmp = "/data/local/tmp/nokcam_install.apk"
& $adb @deviceArgs push $ApkPath $remoteTmp | Out-Null

# На Xiaomi/POCO потоковый `adb install` открывает AdbInstallActivity с ручным подтверждением,
# а установка из shell через `pm install -r` проходит без диалога и сохраняет данные приложения.
try {
    $result = & $adb @deviceArgs shell pm install -r $remoteTmp | Out-String
    if ($result -notmatch "Success") {
        throw "pm install не выполнен: $($result.Trim())"
    }
} finally {
    & $adb @deviceArgs shell rm -f $remoteTmp | Out-Null
}

Write-Host "Установлено без подтверждения MIUI: $ApkPath"
