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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_matches_package() {
        assert_eq!(version(), "0.1.0");
    }
}
