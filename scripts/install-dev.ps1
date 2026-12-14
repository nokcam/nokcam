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

. (Join-Path $PSScriptRoot "miui-install-confirm.ps1")
Invoke-MiuiAdbInstall -AdbPath $adb -Serial $Serial -ApkPath $ApkPath
