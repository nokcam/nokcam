package com.nokcam.app

/** Мост к нативному ядру nokcam_core (Rust). */
object NativeBridge {
    init {
        System.loadLibrary("nokcam_core")
    }

    @JvmStatic
    external fun abiVersion(): Int
}
