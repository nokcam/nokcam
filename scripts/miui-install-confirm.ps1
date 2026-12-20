# Shared helper for installing an APK via ADB with automatic confirmation of the MIUI / HyperOS dialog.
# On HyperOS, the "Install" button is disabled for the first few countdown seconds (enabled="false"),
# so we wait for an enabled semantic button in the UI XML instead of blindly tapping a stale ID.

function Get-NodeBoundsCenter {
    param([string]$NodeXml)
    $b = [regex]::Match($NodeXml, 'bounds="\[(\d+),(\d+)\]\[(\d+),(\d+)\]"')
    if (-not $b.Success) { return $null }
    $x = [string][int](([int]$b.Groups[1].Value + [int]$b.Groups[3].Value) / 2)
    $y = [string][int](([int]$b.Groups[2].Value + [int]$b.Groups[4].Value) / 2)
    return @($x, $y)
}

function Invoke-MiuiAdbInstall {
    param(
        [Parameter(Mandatory)][string]$AdbPath,
        [Parameter(Mandatory)][string]$Serial,
        [Parameter(Mandatory)][string]$ApkPath,
        [int]$TimeoutSeconds = 90
    )

    # Wake the screen and dismiss the unsecured keyguard: otherwise HyperOS hides the USB install dialog.
    & $AdbPath -s $Serial shell input keyevent 224 | Out-Null
    & $AdbPath -s $Serial shell wm dismiss-keyguard | Out-Null
    & $AdbPath -s $Serial shell svc power stayon usb | Out-Null

    $remoteUi = "/data/local/tmp/nokcam_install_ui.xml"
    $tag = [guid]::NewGuid().ToString("N").Substring(0, 8)
    $outFile = Join-Path $env:TEMP "nokcam_install_$tag.out"
    $errFile = Join-Path $env:TEMP "nokcam_install_$tag.err"
    $proc = Start-Process -FilePath $AdbPath -ArgumentList @("-s", $Serial, "install", "-r", "`"$ApkPath`"") -PassThru -NoNewWindow -RedirectStandardOutput $outFile -RedirectStandardError $errFile

    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    $tapped = $false
    $needConfirmChecked = $false
    while (-not $proc.HasExited -and (Get-Date) -lt $deadline) {
        if (-not $needConfirmChecked) {
            $needConfirm = ((& $AdbPath -s $Serial shell settings get global adb_install_need_confirm 2>$null) -join "").Trim()
            if ($needConfirm -eq "1") {
                Write-Host "Hint: USB install confirmation is enabled on the device (adb_install_need_confirm=1)."
            }
            $needConfirmChecked = $true
        }
        if (-not $tapped) {
            $focus = (& $AdbPath -s $Serial shell "dumpsys window | grep mCurrentFocus" 2>$null) -join " "
            if ($focus -match "com\.miui\.(securitycenter|packageinstaller)|com\.android\.packageinstaller") {
                $xml = (& $AdbPath -s $Serial shell "uiautomator dump $remoteUi >/dev/null 2>&1; cat $remoteUi" 2>$null) -join ""
                if ($xml -match "<node") {
                    $cb = [regex]::Match($xml, '<node[^>]*resource-id="com\.miui\.securitycenter:id/do_not_ask_checkbox"[^>]*>')
                    if ($cb.Success -and $cb.Value -match 'checked="false"') {
                        $cbPos = Get-NodeBoundsCenter $cb.Value
                        if ($cbPos) {
                            & $AdbPath -s $Serial shell input tap $cbPos[0] $cbPos[1] | Out-Null
                            Start-Sleep -Milliseconds 150
                        }
                    }
                    $nodes = [regex]::Matches($xml, '<node[^>]*>')
                    foreach ($n in $nodes) {
                        $s = $n.Value
                        if ($s -match 'text="(Установить|Установить приложение|Продолжить установку|Install|Update|Continue)"' -and
                            $s -match 'enabled="true"' -and $s -match 'clickable="true"') {
                            $pos = Get-NodeBoundsCenter $s
                            if ($pos) {
                                & $AdbPath -s $Serial shell input tap $pos[0] $pos[1] | Out-Null
                                $tapped = $true
                                Write-Host "MIUI/HyperOS: install dialog confirmed automatically"
                                break
                            }
                        }
                    }
                }
            }
        }
        Start-Sleep -Milliseconds 250
    }

    if (-not $proc.WaitForExit(10000)) {
        $proc.Kill()
        Remove-Item $outFile, $errFile -Force -ErrorAction SilentlyContinue
        throw "Installation hung for more than $TimeoutSeconds s"
    }
    & $AdbPath -s $Serial shell rm -f $remoteUi | Out-Null
    $result = ((Get-Content $outFile -Raw -ErrorAction SilentlyContinue) + "`n" + (Get-Content $errFile -Raw -ErrorAction SilentlyContinue)).Trim()
    Remove-Item $outFile, $errFile -Force -ErrorAction SilentlyContinue
    if ($result -notmatch "Success") {
        if ($result -match "INSTALL_FAILED_USER_RESTRICTED") {
            throw "MIUI/HyperOS rejected the unconfirmed install. On the phone once: Settings → Additional settings → Developer options → 'Install via USB' (and 'USB debugging (Security settings)') → enable for nokcam. After that, the dialog no longer appears."
        }
        throw "Installation failed: $result"
    }
    Write-Host "Installed: $ApkPath"
}
