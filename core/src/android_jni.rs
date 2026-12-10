//! JNI-мост между Android-прослойкой (Kotlin) и ядром.
//! Собирается только под Android; настольные сборки его не видят.

use std::sync::{Mutex, OnceLock};

use jni::JNIEnv;
use jni::objects::{JByteArray, JClass};
use jni::sys::{jint, jstring};
use serde::Serialize;

use crate::motion::{MotionConfig, MotionGrid};

struct CoreState {
    grid: MotionGrid,
    frames_processed: u64,
    motion_active: bool,
    last_changed_ratio: f32,
    last_mean_luma: f32,
    last_changed_map: String,
}

impl Default for CoreState {
    fn default() -> Self {
        Self {
            grid: MotionGrid::new(MotionConfig::default()),
            frames_processed: 0,
            motion_active: false,
            last_changed_ratio: 0.0,
            last_mean_luma: 0.0,
            last_changed_map: "0".repeat(144),
        }
    }
}

fn changed_map_string(bits: [u64; 3]) -> String {
    let mut out = String::with_capacity(144);
    for i in 0..144 {
        out.push(if (bits[i / 64] >> (i % 64)) & 1 != 0 { '1' } else { '0' });
    }
    out
}

#[derive(Serialize)]
struct StatusJson {
    version: &'static str,
    abi: u32,
    frames_processed: u64,
    motion_active: bool,
    changed_ratio: f32,
    mean_luma: f32,
    /// Строка из 144 символов '0'/'1' — какие клетки сетки 16×9 изменились.
    changed_map: String,
}

fn state() -> &'static Mutex<CoreState> {
    static STATE: OnceLock<Mutex<CoreState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(CoreState::default()))
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_abiVersion(
    _env: JNIEnv,
    _class: JClass,
) -> jint {
    crate::nokcam_core_abi_version() as jint
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_processGrayFrame(
    env: JNIEnv,
    _class: JClass,
    data: JByteArray,
    width: jint,
    height: jint,
) -> jint {
    if width <= 0 || height <= 0 {
        return -1;
    }
    let Ok(len) = env.get_array_length(&data) else {
        return -1;
    };
    if len < width * height {
        return -1;
    }
    let mut pixels = vec![0u8; len as usize];
    let mut signed = vec![0i8; len as usize];
    if env.get_byte_array_region(&data, 0, &mut signed).is_err() {
        return -1;
    }
    for (dst, src) in pixels.iter_mut().zip(signed.into_iter()) {
        *dst = src as u8;
    }

    let Ok(mut guard) = state().lock() else {
        return -1;
    };
    let Some(result) = guard
        .grid
        .process_frame(&pixels, width as usize, height as usize)
    else {
        return -1;
    };
    guard.frames_processed += 1;
    guard.motion_active = result.is_motion;
    guard.last_changed_ratio = result.changed_ratio;
    guard.last_mean_luma = result.mean_luma;
    guard.last_changed_map = changed_map_string(result.changed_cells);
    if result.is_motion { 1 } else { 0 }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_statusJson(
    env: JNIEnv,
    _class: JClass,
) -> jstring {
    let payload = match state().lock() {
        Ok(guard) => StatusJson {
            version: crate::version(),
            abi: crate::nokcam_core_abi_version(),
            frames_processed: guard.frames_processed,
            motion_active: guard.motion_active,
            changed_ratio: guard.last_changed_ratio,
            mean_luma: guard.last_mean_luma,
            changed_map: guard.last_changed_map.clone(),
        },
        Err(_) => StatusJson {
            version: crate::version(),
            abi: crate::nokcam_core_abi_version(),
            frames_processed: 0,
            motion_active: false,
            changed_ratio: 0.0,
            mean_luma: 0.0,
            changed_map: "0".repeat(144),
        },
    };
    let Ok(json) = serde_json::to_string(&payload) else {
        return std::ptr::null_mut();
    };
    match env.new_string(json) {
        Ok(s) => s.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}
