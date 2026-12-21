//! Golden synthetic scenarios for the motion detector (spec, section 5.16).
//! Frames are generated deterministically using integer arithmetic — identical output across all OSes.

use nokcam_core::motion::{MotionConfig, MotionGrid};
use nokcam_core::night::{DarkLightEvent, NightConfig, detect_dark_light};

const W: usize = 160;
const H: usize = 90;

#[derive(Debug, Clone, PartialEq)]
struct ExpectedEvent {
    frame: usize,
    label: &'static str,
}

fn base_frame(luma: u8) -> Vec<u8> {
    vec![luma; W * H]
}

/// Pseudo-random but deterministic noise using integer arithmetic only.
fn add_noise(pixels: &mut [u8], seed: u32, amplitude: u8) {
    let mut x = seed.wrapping_add(0x9E37_79B9);
    for p in pixels.iter_mut() {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        let delta = (x % (u32::from(amplitude) * 2 + 1)) as i32 - i32::from(amplitude);
        *p = (i32::from(*p) + delta).clamp(0, 255) as u8;
    }
}

fn draw_rect(pixels: &mut [u8], x0: usize, y0: usize, w: usize, h: usize, luma: u8) {
    for y in y0..(y0 + h).min(H) {
        for x in x0..(x0 + w).min(W) {
            pixels[y * W + x] = luma;
        }
    }
}

fn run_scenario(frames: &[Vec<u8>]) -> Vec<(usize, bool, Option<DarkLightEvent>)> {
    let mut grid = MotionGrid::new(MotionConfig::default());
    let night_cfg = NightConfig::default();
    let mut out = Vec::new();
    for (idx, pixels) in frames.iter().enumerate() {
        let res = grid.process_frame(pixels, W, H).unwrap();
        let dark = detect_dark_light(
            &night_cfg,
            res.prev_mean_luma,
            res.mean_luma,
            res.illumination_shift,
            res.is_motion,
        );
        out.push((idx, res.is_motion, dark));
    }
    out
}

#[test]
fn synthetic_video_scenarios_match_golden_timeline() {
    let mut frames = Vec::new();
    // 0..20: empty room with light sensor noise (±2).
    for i in 0..20 {
        let mut f = base_frame(110);
        add_noise(&mut f, i as u32, 2);
        frames.push(f);
    }
    // 20..32: a cat walks past at the bottom (small 24×18 object).
    for i in 0..12 {
        let mut f = base_frame(110);
        add_noise(&mut f, (100 + i) as u32, 2);
        draw_rect(&mut f, 20 + i * 5, 64, 24, 18, 210);
        frames.push(f);
    }
    // 32..48: pause.
    for i in 0..16 {
        let mut f = base_frame(110);
        add_noise(&mut f, (200 + i) as u32, 2);
        frames.push(f);
    }
    // 48..64: a person walks past (large 48×70 object).
    for i in 0..16 {
        let mut f = base_frame(110);
        add_noise(&mut f, (300 + i) as u32, 2);
        draw_rect(&mut f, 30 + i * 4, 12, 48, 70, 225);
        frames.push(f);
    }
    // 64..80: tree branch outside the window — small isolated cells.
    for i in 0..16 {
        let mut f = base_frame(110);
        add_noise(&mut f, (400 + i) as u32, 2);
        draw_rect(&mut f, 12, 8 + (i % 4) * 6, 10, 10, 190);
        frames.push(f);
    }
    // 80..96: sudden darkness (evening).
    for i in 0..16 {
        let mut f = base_frame(14);
        add_noise(&mut f, (500 + i) as u32, 1);
        frames.push(f);
    }
    // 96..104: a stranger's flashlight — a bright spot moves across the dark room.
    for i in 0..8 {
        let mut f = base_frame(14);
        add_noise(&mut f, (600 + i) as u32, 1);
        draw_rect(&mut f, 30 + i * 8, 35, 22, 22, 235);
        frames.push(f);
    }
    // 104..112: ceiling light turns on in the room.
    for i in 0..8 {
        let mut f = base_frame(165);
        add_noise(&mut f, (700 + i) as u32, 2);
        frames.push(f);
    }

    let results = run_scenario(&frames);
    let first_motion = results.iter().find(|&&(_, m, _)| m).map(|r| r.0);
    assert_eq!(
        first_motion,
        Some(28),
        "cat must be confirmed on frame 28 after two consecutive motion frames"
    );

    let mut grid = MotionGrid::new(MotionConfig::default());
    let night_cfg = NightConfig::default();
    let mut events = Vec::new();
    for (idx, pixels) in frames.iter().enumerate() {
        let res = grid.process_frame(pixels, W, H).unwrap();
        if let Some(ev) = detect_dark_light(
            &night_cfg,
            res.prev_mean_luma,
            res.mean_luma,
            res.illumination_shift,
            res.is_motion,
        ) {
            events.push(ExpectedEvent {
                frame: idx,
                label: match ev {
                    DarkLightEvent::LightTurnedOn => "light_on",
                    DarkLightEvent::MovingLightSpot => "moving_spot",
                },
            });
        }
    }
    assert_eq!(events.first().map(|e| e.label), Some("moving_spot"));
    assert!(
        events
            .iter()
            .any(|e| e.label == "light_on" && e.frame == 104)
    );
    // Golden expectation: 81..96 — darkness with no false motion.
    for (idx, (_, motion, _)) in results.iter().enumerate().take(96).skip(81) {
        assert!(
            !motion,
            "переход в темноту не должен считаться движением (кадр {idx})"
        );
    }
}
