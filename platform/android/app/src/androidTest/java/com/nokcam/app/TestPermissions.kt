package com.nokcam.app

import android.content.Context
import android.os.ParcelFileDescriptor
import androidx.test.platform.app.InstrumentationRegistry

/** Grants runtime permissions in instrumented tests: Gradle UTP reinstalls the APK and resets them. */
object TestPermissions {
    fun grantCameraAndMicrophone(ctx: Context) {
        grant(
            ctx,
            android.Manifest.permission.CAMERA,
            android.Manifest.permission.RECORD_AUDIO,
        )
    }

    fun grantNearbyWifi(ctx: Context) {
        val perm = if (android.os.Build.VERSION.SDK_INT >= 33) {
            android.Manifest.permission.NEARBY_WIFI_DEVICES
        } else {
            android.Manifest.permission.ACCESS_FINE_LOCATION
        }
        grant(ctx, perm)
    }

    private fun grant(ctx: Context, vararg perms: String) {
        val pkg = ctx.packageName
        // Calling UiAutomation.grantRuntimePermission from a background thread on MIUI/Android 13
        // can fail with "already registered", so use shell pm grant and wait for it to take effect.
        val automation = InstrumentationRegistry.getInstrumentation().uiAutomation
        val pfd = automation.executeShellCommand(perms.joinToString("; ") { "pm grant $pkg $it" })
        ParcelFileDescriptor.AutoCloseInputStream(pfd).bufferedReader().use { it.readText() }
        val deadline = System.currentTimeMillis() + 5_000
        while (System.currentTimeMillis() < deadline) {
            val allGranted = perms.all {
                androidx.core.content.ContextCompat.checkSelfPermission(ctx, it) ==
                    android.content.pm.PackageManager.PERMISSION_GRANTED
            }
            if (allGranted) return
            Thread.sleep(100)
        }
        android.util.Log.w("TestPermissions", "Разрешения не подтверждены системой: ${perms.joinToString()}")
    }
}
