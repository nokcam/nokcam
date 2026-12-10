package com.nokcam.app

/** Мост к нативному ядру nokcam_core (Rust). */
object NativeBridge {
    init {
        System.loadLibrary("nokcam_core")
    }

    @JvmStatic
    external fun abiVersion(): Int

    @JvmStatic
    external fun processGrayFrame(data: ByteArray, width: Int, height: Int): Int

    @JvmStatic
    external fun statusJson(): String
}
