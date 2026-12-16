param(
    [string]$Serial = "",
    [string]$ApkPath = "",
    [switch]$SkipBuild,
    [switch]$SkipRust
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
    # С появлением Product Flavors отладочная сборка для стенда лежит в flavor direct.
    $splitApk = Join-Path $androidDir "app\build\outputs\apk\direct\debug\app-direct-$abi-debug.apk"
    if (Test-Path $splitApk) {
        $ApkPath = $splitApk
    } else {
        $ApkPath = Join-Path $androidDir "app\build\outputs\apk\direct\debug\app-direct-debug.apk"
    }
}

if (-not $SkipBuild) {
    if (-not $SkipRust) {
        # Gradle не вызывает cargo ndk сам: без этого шага APK получает устаревший .so и падает с UnsatisfiedLinkError.
        Write-Host "Сборка Rust-ядра для Android (cargo ndk)..."
        Push-Location $root
        try {
            & cargo ndk --platform 24 -t arm64-v8a -t armeabi-v7a -t x86_64 -o platform/android/app/src/main/jniLibs build -p nokcam_core --release
            if ($LASTEXITCODE -ne 0) { throw "Сборка Rust-ядра завершилась с ошибкой $LASTEXITCODE" }
        } finally {
            Pop-Location
        }
    }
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
