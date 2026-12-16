# Сборка подписанного релизного APK.
# Пароль читается локально из ~/.claude/secrets/passwords.md (раздел nokcam) или из переменных окружения.
# Сам пароль не печатается и не сохраняется в файлы проекта.
param(
    [ValidateSet("direct", "play")]
    [string]$Flavor = "direct"
)
$ErrorActionPreference = "Stop"

$root = Split-Path $PSScriptRoot -Parent
$androidDir = Join-Path $root "platform\android"
$secretsFile = Join-Path $env:USERPROFILE ".claude\secrets\passwords.md"

if (-not $env:NOKCAM_KEYSTORE_PASSWORD) {
    if (-not (Test-Path $secretsFile)) {
        throw "Файл $secretsFile не найден. Задайте NOKCAM_KEYSTORE_PATH и NOKCAM_KEYSTORE_PASSWORD вручную."
    }
    $text = [System.IO.File]::ReadAllText($secretsFile, [System.Text.Encoding]::UTF8)
    $sec = [regex]::Split($text, "(?m)^## nokcam")[1]
    if (-not $sec) { throw "В $secretsFile нет раздела '## nokcam' с параметрами ключа." }

    $ks = [regex]::Match($sec, "(?m)^-\s*Keystore:\s*(.+)$").Groups[1].Value.Trim()
    $alias = [regex]::Match($sec, "(?m)^-\s*Alias:\s*(.+)$").Groups[1].Value.Trim()
    $pw = [regex]::Match($sec, "(?m)^-\s*(?:Password|Пароль)[^:]*:\s*(.+)$").Groups[1].Value.Trim()

    if (-not $ks -or -not $pw) { throw "В разделе nokcam не удалось прочитать Keystore или Пароль." }
    $env:NOKCAM_KEYSTORE_PATH = $ks
    $env:NOKCAM_KEY_ALIAS = if ($alias) { $alias } else { "nokcam" }
    $env:NOKCAM_KEYSTORE_PASSWORD = $pw
    $env:NOKCAM_KEY_PASSWORD = $pw
}

try {
    Push-Location $androidDir
    $taskName = "assemble" + $Flavor.Substring(0, 1).ToUpper() + $Flavor.Substring(1) + "Release"
    & .\gradlew.bat $taskName
    if ($LASTEXITCODE -ne 0) { throw "Сборка релиза завершилась с ошибкой $LASTEXITCODE" }
    $apkDir = Join-Path $androidDir "app\build\outputs\apk\$Flavor\release"
    Get-ChildItem $apkDir -Filter "*-release.apk" | ForEach-Object { Write-Host "Подписанный APK ($Flavor): $($_.FullName)" }
} finally {
    Pop-Location
    Remove-Item Env:NOKCAM_KEYSTORE_PASSWORD, Env:NOKCAM_KEY_PASSWORD -ErrorAction SilentlyContinue
}
