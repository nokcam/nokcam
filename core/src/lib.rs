//! Переносимое ядро nokcam (ТЗ, раздел 4).

pub mod motion;
pub mod platform;

/// Версия ядра, совпадает с версией пакета в Cargo.toml.
pub const fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// C-ABI точка входа для нативных прослоек (Android JNI и др.).
#[unsafe(no_mangle)]
pub extern "C" fn nokcam_core_abi_version() -> u32 {
    1
}

/// JNI-точка входа для `com.nokcam.app.NativeBridge.abiVersion()`.
#[unsafe(no_mangle)]
pub extern "C" fn Java_com_nokcam_app_NativeBridge_abiVersion(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
) -> i32 {
    nokcam_core_abi_version() as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_matches_package() {
        assert_eq!(version(), "0.1.0");
    }
}
