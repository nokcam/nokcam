param(
    [string]$Serial = "",
    [string]$ApkPath = "",
    [switch]$SkipBuild,
    [switch]$SkipRust
)

$ErrorActionPreference = "Stop"

# Locate adb: first the standard tools path, then PATH
$adb = "D:\AI\tools\platform-tools\adb.exe"
if (-not (Test-Path $adb)) {
    $cmd = Get-Command adb -ErrorAction SilentlyContinue
    if (-not $cmd) { throw "adb not found in either D:\AI\tools\platform-tools or PATH" }
    $adb = $cmd.Source
}

$root = Split-Path $PSScriptRoot -Parent
$androidDir = Join-Path $root "platform\android"
$deviceArgs = @()
if ($Serial -ne "") { $deviceArgs = @("-s", $Serial) }

if ($ApkPath -eq "") {
    $abi = (& $adb @deviceArgs shell getprop ro.product.cpu.abi).Trim()
    # With Product Flavors, the bench debug build lives in the direct flavor.
    $splitApk = Join-Path $androidDir "app\build\outputs\apk\direct\debug\app-direct-$abi-debug.apk"
    if (Test-Path $splitApk) {
        $ApkPath = $splitApk
    } else {
        $ApkPath = Join-Path $androidDir "app\build\outputs\apk\direct\debug\app-direct-debug.apk"
    }
}

if (-not $SkipBuild) {
    if (-not $SkipRust) {
        # Gradle does not invoke cargo ndk on its own: without this step the APK gets a stale .so and crashes with UnsatisfiedLinkError.
        Write-Host "Building Rust core for Android (cargo ndk)..."
        Push-Location $root
        try {
            & cargo ndk --platform 24 -t arm64-v8a -t armeabi-v7a -t x86_64 -o platform/android/app/src/main/jniLibs build -p nokcam_core --release
            if ($LASTEXITCODE -ne 0) { throw "Rust core build failed with exit code $LASTEXITCODE" }
        } finally {
            Pop-Location
        }
    }
    Write-Host "Building debug APK..."
    Push-Location $androidDir
    try {
        & .\gradlew.bat assembleDebug
        if ($LASTEXITCODE -ne 0) { throw "Gradle build failed with exit code $LASTEXITCODE" }
    } finally {
        Pop-Location
    }
}

if (-not (Test-Path $ApkPath)) { throw "APK not found: $ApkPath" }

. (Join-Path $PSScriptRoot "miui-install-confirm.ps1")
Invoke-MiuiAdbInstall -AdbPath $adb -Serial $Serial -ApkPath $ApkPath
