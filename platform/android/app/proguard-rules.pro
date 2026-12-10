# JNI-методы вызываются из нативной библиотеки Rust по имени — не обфусцировать.
-keepclasseswithmembernames class com.nokcam.app.NativeBridge {
    native <methods>;
}
-keepclassmembers class * {
    @android.webkit.JavascriptInterface <methods>;
}
