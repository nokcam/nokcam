# JNI-методы вызываются из нативной библиотеки Rust по имени — не обфусцировать.
-keepclasseswithmembernames class com.nokcam.app.NativeBridge {
    native <methods>;
}
-keepclassmembers class * {
    @android.webkit.JavascriptInterface <methods>;
}

# WebRTC SDK не содержит consumer ProGuard-правил: нативная библиотека
# ищет классы org.jni_zero и org.webrtc через JNI при загрузке .so.
-keep class org.jni_zero.** { *; }
-keep class org.webrtc.** { *; }
# Служебный класс генератора JNI Chromium, не входит в AAR.
-dontwarn org.jni_zero.JniZeroJni
