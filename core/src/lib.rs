//! Portable nokcam core (spec, section 4).

pub mod adaptive;
#[cfg(target_os = "android")]
mod android_jni;
pub mod archive;
pub mod backup;
pub mod connectivity;
pub mod devices;
pub mod diagnostics;
pub mod email;
pub mod guest;
pub mod journal;
pub mod live;
pub mod mediabuffer;
pub mod motion;
pub mod night;
pub mod notify;
pub mod oauth;
pub mod p2p;
pub mod platform;
pub mod power;
pub mod ram;
pub mod relay;
pub mod reports;
pub mod runtime;
pub mod security;
pub mod settings;
pub mod sites;
pub mod storage;
pub mod tamper;
pub mod telegram;
pub mod update;
pub mod vault;
pub mod webhook;
pub mod wizard;

/// Core version, matching the package version in Cargo.toml.
pub const fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// C-ABI version of the bridge for native platform layers.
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
