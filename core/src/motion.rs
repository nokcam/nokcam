//! Motion detector on a 16×9 grid (spec, 5.4).
//! No AI: per-cell background moving average, difference threshold, and illumination change rejection.

pub const GRID_COLS: usize = 16;
pub const GRID_ROWS: usize = 9;
pub const CELL_COUNT: usize = GRID_COLS * GRID_ROWS;

#[derive(Debug, Clone, Copy)]
pub struct MotionConfig {
    /// How much a cell must differ from the background (0..255).
    pub cell_threshold: f32,
    /// Ratio of changed active cells required to trigger an event (0..1).
    pub min_changed_ratio: f32,
    /// Background learning rate outside events (0..1).
    pub background_alpha: f32,
    /// Minimum connected blob size of changed cells (1 = any motion, ≥2 = ignores single-cell glints).
    pub min_blob_cells: usize,
}

impl Default for MotionConfig {
    fn default() -> Self {
        Self {
            cell_threshold: 24.0,
            min_changed_ratio: 0.04,
            background_alpha: 0.02,
            min_blob_cells: 1,
        }
    }
}

impl MotionConfig {
    /// Maps a 0–100% sensitivity slider to detector parameters (50% = balanced mode).
    pub fn from_sensitivity(percent: u8, large_only: bool) -> Self {
        let p = percent.min(100) as f32 / 100.0;
        Self {
            // High sensitivity (100%) → luma threshold 14; low (0%) → 48.
            cell_threshold: 48.0 - 34.0 * p,
            // High sensitivity → 2% of cells; low → 12% of cells.
            min_changed_ratio: 0.12 - 0.10 * p,
            background_alpha: 0.02,
            min_blob_cells: if large_only { 2 } else { 1 },
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MotionFrameResult {
    /// Mean frame luma 0..255 (used for darkness and "light in the dark" detection).
    pub mean_luma: f32,
    /// Mean luma of the previous frame (None on the first frame).
    pub prev_mean_luma: Option<f32>,
    /// Ratio of changed active cells.
    pub changed_ratio: f32,
    /// Bitmap of changed cells (144 bits).
    pub changed_cells: [u64; 3],
    /// Size of the largest 4-connected region of changed cells.
    pub largest_blob_cells: usize,
    /// Overall frame motion (uniform illumination changes are not counted as motion).
    pub is_motion: bool,
    /// Illumination changed across nearly the entire frame.
    pub illumination_shift: bool,
}

/// Size of the largest connected group of changed cells (vertical/horizontal neighbors).
pub fn largest_blob_cells(bits: [u64; 3]) -> usize {
    let mut seen = [false; CELL_COUNT];
    let mut best = 0usize;
    let mut stack = [0usize; CELL_COUNT];
    for start in 0..CELL_COUNT {
        if seen[start] || (bits[start / 64] >> (start % 64)) & 1 == 0 {
            continue;
        }
        let mut sp = 0usize;
        let mut size = 0usize;
        stack[sp] = start;
        sp += 1;
        seen[start] = true;
        while sp > 0 {
            sp -= 1;
            let cur = stack[sp];
            size += 1;
            let col = cur % GRID_COLS;
            let row = cur / GRID_COLS;
            let neighbors = [
                col.checked_sub(1).map(|c| row * GRID_COLS + c),
                if col + 1 < GRID_COLS {
                    Some(row * GRID_COLS + col + 1)
                } else {
                    None
                },
                row.checked_sub(1).map(|r| r * GRID_COLS + col),
                if row + 1 < GRID_ROWS {
                    Some((row + 1) * GRID_COLS + col)
                } else {
                    None
                },
            ];
            for n in neighbors.into_iter().flatten() {
                if !seen[n] && (bits[n / 64] >> (n % 64)) & 1 != 0 {
                    seen[n] = true;
                    stack[sp] = n;
                    sp += 1;
                }
            }
        }
        if size > best {
            best = size;
        }
    }
    best
}

pub struct MotionGrid {
    config: MotionConfig,
    background: [f32; CELL_COUNT],
    masked: [bool; CELL_COUNT],
    initialized: bool,
    last_mean_luma: Option<f32>,
    last_prev_mean_luma: Option<f32>,
    last_changed_ratio: f32,
    last_changed_cells: [u64; 3],
    /// Smoothed median per-cell jitter (luma units) — adapts the threshold to sensor noise in dim rooms.
    noise_floor: f32,
    /// Number of consecutive candidate motion frames; 2 are required before confirming an alert.
    consecutive_candidates: u8,
    last_rejection: Option<&'static str>,
    last_residual_ratio: f32,
    /// Frames to ignore after a lighting shift while the background converges to the new brightness.
    lighting_cooldown_frames: u8,
    prev_strong_candidate: bool,
    /// Most recent per-cell frame, kept so rebaseline() can adopt it as the new background.
    last_cells: [f32; CELL_COUNT],
    /// Consecutive frames of a wholly-changed but static scene (camera relocation, post-flash restore).
    replacement_static_frames: u8,
}

impl MotionGrid {
    pub fn new(config: MotionConfig) -> Self {
        Self {
            config,
            background: [0.0; CELL_COUNT],
            masked: [false; CELL_COUNT],
            initialized: false,
            last_mean_luma: None,
            last_prev_mean_luma: None,
            last_changed_ratio: 0.0,
            last_changed_cells: [0; 3],
            noise_floor: 0.0,
            consecutive_candidates: 0,
            last_rejection: None,
            last_residual_ratio: 0.0,
            lighting_cooldown_frames: 0,
            prev_strong_candidate: false,
            last_cells: [0.0; CELL_COUNT],
            replacement_static_frames: 0,
        }
    }

    /// Adopts the most recent frame as the new background in one step.
    ///
    /// Used after the quiet-period refresh (owner decision: long-term reference) and after
    /// scene-replacement detection. A moving object does not get blended in: callers invoke this
    /// only when the scene has been static or the frame stream is event-free.
    pub fn rebaseline(&mut self) {
        self.background = self.last_cells;
        self.consecutive_candidates = 0;
        self.replacement_static_frames = 0;
        self.lighting_cooldown_frames = 0;
    }

    pub fn last_rejection(&self) -> Option<&'static str> {
        self.last_rejection
    }

    pub fn last_residual_ratio(&self) -> f32 {
        self.last_residual_ratio
    }

    pub fn last_prev_mean_luma(&self) -> Option<f32> {
        self.last_prev_mean_luma
    }

    pub fn last_changed_ratio(&self) -> f32 {
        self.last_changed_ratio
    }

    pub fn last_mean_luma(&self) -> f32 {
        self.last_mean_luma.unwrap_or(0.0)
    }

    pub fn last_changed_cells(&self) -> [u64; 3] {
        self.last_changed_cells
    }

    /// "Do not watch" brush for a single grid cell (spec, 5.4).
    pub fn set_masked(&mut self, col: usize, row: usize, masked: bool) {
        if col < GRID_COLS && row < GRID_ROWS {
            self.masked[row * GRID_COLS + col] = masked;
        }
    }

    pub fn clear_masks(&mut self) {
        self.masked = [false; CELL_COUNT];
    }

    /// Hot-updates sensitivity without resetting the learned background.
    pub fn set_config(&mut self, config: MotionConfig) {
        self.config = config;
    }

    /// Atomically replaces all 144 "do not watch" zone masks.
    pub fn set_masked_cells(&mut self, bits: [u64; 3]) {
        for i in 0..CELL_COUNT {
            self.masked[i] = (bits[i / 64] >> (i % 64)) & 1 != 0;
        }
    }

    pub fn masked_bits(&self) -> [u64; 3] {
        let mut bits = [0u64; 3];
        for i in 0..CELL_COUNT {
            if self.masked[i] {
                bits[i / 64] |= 1u64 << (i % 64);
            }
        }
        bits
    }

    pub fn masked_count(&self) -> usize {
        self.masked.iter().filter(|&&m| m).count()
    }

    /// Processes the next grayscale frame of any size and updates the background.
    pub fn process_frame(
        &mut self,
        pixels: &[u8],
        width: usize,
        height: usize,
    ) -> Option<MotionFrameResult> {
        if width == 0 || height == 0 || pixels.len() < width * height {
            return None;
        }

        let mut cells = [0.0f32; CELL_COUNT];
        let mut counts = [0u32; CELL_COUNT];
        let mut total_luma = 0u64;

        // Average pixels into 16×9 cells — cheap even on low-end Android 7.
        for y in 0..height {
            let row = (y * GRID_ROWS) / height;
            for x in 0..width {
                let col = (x * GRID_COLS) / width;
                let luma = pixels[y * width + x];
                cells[row * GRID_COLS + col] += f32::from(luma);
                counts[row * GRID_COLS + col] += 1;
                total_luma += u64::from(luma);
            }
        }

        for i in 0..CELL_COUNT {
            if counts[i] > 0 {
                cells[i] /= counts[i] as f32;
            }
        }

        let mean_luma = total_luma as f32 / (width * height) as f32;
        let prev_mean = self.last_mean_luma.replace(mean_luma);
        self.last_prev_mean_luma = prev_mean;
        let global_delta = prev_mean.map(|p| (mean_luma - p).abs()).unwrap_or(0.0);
        // Effective threshold uses the previous frames' smoothed noise estimate.
        let effective_threshold = self.config.cell_threshold.max(self.noise_floor * 3.0);
        let mut changed_cells = [0u64; 3];
        let mut active_count = 0usize;
        let mut changed_count = 0usize;
        let mut positive_changed = 0usize;
        let mut negative_changed = 0usize;
        let mut active_diffs = [0.0f32; CELL_COUNT];

        for i in 0..CELL_COUNT {
            if !self.initialized {
                self.background[i] = cells[i];
                continue;
            }
            let signed_diff = cells[i] - self.background[i];
            let diff = signed_diff.abs();
            if self.masked[i] {
                continue;
            }
            active_diffs[active_count] = diff;
            active_count += 1;
            if diff > effective_threshold {
                changed_count += 1;
                if signed_diff > 0.0 {
                    positive_changed += 1;
                } else {
                    negative_changed += 1;
                }
                changed_cells[i / 64] |= 1u64 << (i % 64);
            }
        }

        let was_initialized = self.initialized;
        self.initialized = true;
        let changed_ratio = if active_count == 0 {
            0.0
        } else {
            changed_count as f32 / active_count as f32
        };
        let dominant_shift_ratio = if active_count == 0 {
            0.0
        } else {
            positive_changed.max(negative_changed) as f32 / active_count as f32
        };

        // Uniform brightness change (lights turned on/off, auto-exposure):
        // almost all active cells shifted in the same direction from the background (spec, 5.4).
        // The changed_ratio check also catches the adjustment "tail" on subsequent frames.
        let illumination_shift = was_initialized
            && dominant_shift_ratio >= 0.85
            && (global_delta > effective_threshold || changed_ratio >= 0.85);

        // Median absolute cell deviation is unaffected by a person or object covering <50% of the frame.
        // Updating the noise floor slowly keeps isolated glitches from desensitizing the detector.
        if !illumination_shift && was_initialized && active_count > 0 {
            let slice = &mut active_diffs[..active_count];
            slice.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            let median_diff = slice[active_count / 2];
            self.noise_floor += (median_diff - self.noise_floor) * 0.05;
        }

        let blob = largest_blob_cells(changed_cells);

        // Scene replacement (owner decision): when the camera is relocated (дача → гараж) or the
        // view is restored after a flashlight burst, nearly every cell differs from the background,
        // but the new view is static frame-to-frame. A person may cover many cells, yet never stays
        // perfectly still across consecutive frames, so requiring inter-frame stability keeps real
        // intrusions on the alert path while a relocated scene is accepted as the new norm.
        let replacement_like = was_initialized
            && !illumination_shift
            && active_count > 0
            && changed_ratio >= 0.70
            && blob * 5 >= active_count * 3;
        let mut scene_replacement = false;
        let mut replacement_stable = false;
        if replacement_like {
            let mut frame_delta = 0.0f32;
            for i in 0..CELL_COUNT {
                if self.masked[i] {
                    continue;
                }
                frame_delta += (cells[i] - self.last_cells[i]).abs();
            }
            replacement_stable = frame_delta / active_count as f32 <= effective_threshold;
            if replacement_stable {
                self.replacement_static_frames = self.replacement_static_frames.saturating_add(1);
                if self.replacement_static_frames >= 3 {
                    self.replacement_static_frames = 0;
                    self.background = cells;
                    self.consecutive_candidates = 0;
                    scene_replacement = true;
                }
            } else {
                self.replacement_static_frames = 0;
            }
        } else {
            self.replacement_static_frames = 0;
        }

        let raw_candidate = was_initialized
            && !illumination_shift
            && !scene_replacement
            && !replacement_stable
            && changed_ratio >= self.config.min_changed_ratio
            && blob >= self.config.min_blob_cells
            && active_count > 0;

        // Self-check ("before vs after"): subtract the frame's global brightness shift from each cell.
        // If the apparent motion was only a light ramp / auto-exposure step across the ceiling or a wall,
        // the residual contrast collapses and no alert is raised.
        let mean_delta = mean_luma - prev_mean.unwrap_or(mean_luma);
        if !scene_replacement {
            self.last_rejection = None;
        }
        let mut lighting_only = false;
        let residual_checked = raw_candidate && mean_delta.abs() > effective_threshold * 0.5;
        if residual_checked {
            let mut residual_changed = 0usize;
            for i in 0..CELL_COUNT {
                if self.masked[i] {
                    continue;
                }
                if ((cells[i] - self.background[i]) - mean_delta).abs() > effective_threshold {
                    residual_changed += 1;
                }
            }
            self.last_residual_ratio = residual_changed as f32 / active_count as f32;
            if self.last_residual_ratio < self.config.min_changed_ratio {
                lighting_only = true;
                self.last_rejection = Some("illumination_shift");
            }
        } else if scene_replacement {
            self.last_residual_ratio = 0.0;
            self.last_rejection = Some("scene_replacement");
        } else if illumination_shift {
            self.last_residual_ratio = 0.0;
        } else {
            self.last_residual_ratio = changed_ratio;
        }

        // Update the background continuously, but more slowly during local motion
        // so a moving object does not instantly blend into the background. During the post-shift
        // cooldown the tail must converge too: freezing changed cells there would leave a permanent
        // mismatch that fires a false alert as soon as candidates are allowed again.
        for i in 0..CELL_COUNT {
            if self.masked[i] {
                continue;
            }
            let is_changed = (changed_cells[i / 64] & (1u64 << (i % 64))) != 0;
            if !illumination_shift
                && !lighting_only
                && is_changed
                && self.lighting_cooldown_frames == 0
            {
                continue;
            }
            let alpha = if illumination_shift || lighting_only {
                0.50
            } else if self.lighting_cooldown_frames > 0 {
                // Post-shift tail: the background must finish converging inside the cooldown
                // window, otherwise the residual mismatch fires a false alert the moment
                // candidates are allowed again.
                0.25
            } else {
                self.config.background_alpha
            };
            self.background[i] += (cells[i] - self.background[i]) * alpha;
        }

        // Strong local contrast (a person entering during the light-switch ripple) still passes;
        // only the weak tail of the illumination shift is held back while the background converges.
        let strong_local = raw_candidate
            && !lighting_only
            && ((residual_checked
                && self.last_residual_ratio >= (self.config.min_changed_ratio * 1.5).max(0.05))
                || (self.prev_strong_candidate && self.lighting_cooldown_frames > 0));
        self.prev_strong_candidate = strong_local;
        let candidate =
            raw_candidate && !lighting_only && (self.lighting_cooldown_frames == 0 || strong_local);
        if lighting_only || illumination_shift {
            self.lighting_cooldown_frames = 8;
        } else if self.lighting_cooldown_frames > 0 {
            self.lighting_cooldown_frames -= 1;
        }
        // A single-frame glitch (AE step, compression burst, passing headlight reflection on a ceiling)
        // must not page the owner. Confirm motion only when two consecutive frames agree (~100–200 ms).
        self.consecutive_candidates = if candidate {
            self.consecutive_candidates.saturating_add(1)
        } else {
            0
        };
        let is_motion = self.consecutive_candidates >= 2;

        self.last_changed_ratio = changed_ratio;
        self.last_changed_cells = changed_cells;
        self.last_cells = cells;
        Some(MotionFrameResult {
            mean_luma,
            prev_mean_luma: prev_mean,
            changed_ratio,
            changed_cells,
            largest_blob_cells: blob,
            is_motion,
            illumination_shift,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(
        width: usize,
        height: usize,
        base: u8,
        bright_rect: Option<(usize, usize, usize, usize)>,
    ) -> Vec<u8> {
        let mut pixels = vec![base; width * height];
        if let Some((rx, ry, rw, rh)) = bright_rect {
            for y in ry..(ry + rh).min(height) {
                for x in rx..(rx + rw).min(width) {
                    pixels[y * width + x] = 235;
                }
            }
        }
        pixels
    }

    #[test]
    fn relocated_static_scene_is_accepted_as_new_norm() {
        let mut grid = MotionGrid::new(MotionConfig::default());
        let home = frame(160, 90, 100, None);
        for _ in 0..4 {
            grid.process_frame(&home, 160, 90);
        }
        // Camera moved to a new place: darker room with a lit picture on the wall. Nearly every
        // cell differs from the learned background, but the new view is static frame-to-frame.
        let garage = frame(160, 90, 30, Some((48, 20, 64, 50)));
        let mut replacement_seen = false;
        for i in 0..6 {
            let res = grid.process_frame(&garage, 160, 90).unwrap();
            assert!(
                !res.is_motion,
                "relocation frame {i} must not raise a motion alert"
            );
            if grid.last_rejection() == Some("scene_replacement") {
                replacement_seen = true;
            }
        }
        assert!(
            replacement_seen,
            "static relocation must be adopted via scene_replacement"
        );
        // Subsequent real motion in the new scene is still detected against the fresh background.
        let intruder = frame(160, 90, 30, Some((10, 20, 40, 40)));
        assert!(!grid.process_frame(&intruder, 160, 90).unwrap().is_motion);
        assert!(grid.process_frame(&intruder, 160, 90).unwrap().is_motion);
    }

    #[test]
    fn moving_intruder_covering_most_of_frame_still_alerts() {
        let mut grid = MotionGrid::new(MotionConfig::default());
        let home = frame(160, 90, 100, None);
        for _ in 0..4 {
            grid.process_frame(&home, 160, 90);
        }
        // A person walking up to the camera covers most of the frame, but never stays still:
        // the bright region shifts between frames, so scene replacement must not engage.
        let mut alerted = false;
        for i in 0..5 {
            let scene = frame(160, 90, 30, Some((20 + i * 22, 20, 50, 45)));
            let res = grid.process_frame(&scene, 160, 90).unwrap();
            if res.is_motion {
                alerted = true;
                break;
            }
        }
        assert!(
            alerted,
            "a moving person covering most of the frame must still alert"
        );
        assert_ne!(grid.last_rejection(), Some("scene_replacement"));
    }

    #[test]
    fn manual_rebaseline_adopts_current_scene() {
        let mut grid = MotionGrid::new(MotionConfig::default());
        let empty = frame(160, 90, 100, None);
        grid.process_frame(&empty, 160, 90);
        let person = frame(160, 90, 100, Some((60, 20, 40, 50)));
        grid.process_frame(&person, 160, 90);
        assert!(grid.process_frame(&person, 160, 90).unwrap().is_motion);
        // Quiet-period refresh: the current static view becomes the reference in one step.
        grid.rebaseline();
        let settled = grid.process_frame(&person, 160, 90).unwrap();
        assert!(
            !settled.is_motion,
            "after rebaseline the previously moving object must be part of the background"
        );
        assert!(settled.changed_ratio < 0.05);
    }

    #[test]
    fn flashlight_restore_is_accepted_without_alert() {
        let mut grid = MotionGrid::new(MotionConfig::default());
        let day = frame(160, 90, 100, None);
        for _ in 0..4 {
            grid.process_frame(&day, 160, 90);
        }
        // Torch burst lights the whole view, then the scene falls back to darkness. The lit frames
        // converge via the illumination path; the dark restore is a uniform shift handled the same
        // way — in both cases there must be no alert and the background must settle back.
        let lit = frame(160, 90, 150, Some((48, 20, 64, 50)));
        for _ in 0..6 {
            grid.process_frame(&lit, 160, 90);
        }
        for i in 0..8 {
            let res = grid.process_frame(&day, 160, 90).unwrap();
            assert!(!res.is_motion, "restore frame {i} must not alert");
        }
        let settled = grid.process_frame(&day, 160, 90).unwrap();
        assert!(
            settled.changed_ratio < 0.1,
            "after the restore the dark scene must be the background again"
        );
    }

    #[test]
    fn static_scene_is_not_motion() {
        let mut grid = MotionGrid::new(MotionConfig::default());
        let pixels = frame(160, 90, 100, None);
        let first = grid.process_frame(&pixels, 160, 90).unwrap();
        assert!(!first.is_motion);
        for _ in 0..5 {
            let res = grid.process_frame(&pixels, 160, 90).unwrap();
            assert!(!res.is_motion);
            assert_eq!(res.changed_ratio, 0.0);
        }
    }

    #[test]
    fn moving_object_triggers_motion() {
        let mut grid = MotionGrid::new(MotionConfig::default());
        let empty = frame(160, 90, 100, None);
        grid.process_frame(&empty, 160, 90);
        let person = frame(160, 90, 100, Some((60, 20, 40, 50)));
        let first = grid.process_frame(&person, 160, 90).unwrap();
        assert!(!first.is_motion, "first candidate frame must not alert yet");
        let res = grid.process_frame(&person, 160, 90).unwrap();
        assert!(res.is_motion);
        assert!(res.changed_ratio > 0.05);
        assert!(!res.illumination_shift);
    }

    #[test]
    fn single_frame_glitch_is_rejected() {
        let mut grid = MotionGrid::new(MotionConfig::default());
        let empty = frame(160, 90, 100, None);
        grid.process_frame(&empty, 160, 90);
        // One-frame auto-exposure step or passing headlight reflection on a ceiling.
        let glitch = frame(160, 90, 100, Some((60, 20, 40, 50)));
        assert!(!grid.process_frame(&glitch, 160, 90).unwrap().is_motion);
        assert!(!grid.process_frame(&empty, 160, 90).unwrap().is_motion);
        assert!(!grid.process_frame(&empty, 160, 90).unwrap().is_motion);
    }

    #[test]
    fn partial_lighting_ramp_is_rejected_by_self_check() {
        let mut grid = MotionGrid::new(MotionConfig::default());
        let base = frame(160, 90, 100, None);
        grid.process_frame(&base, 160, 90);
        // Sunlight or a lamp brightens the left half of the ceiling by +40 luma (mean shift +20).
        let mut lit_half = base.clone();
        for y in 0..90 {
            for x in 0..80 {
                lit_half[y * 160 + x] = 140;
            }
        }
        let first = grid.process_frame(&lit_half, 160, 90).unwrap();
        assert!(!first.is_motion);
        assert_eq!(grid.last_rejection(), Some("illumination_shift"));
        for _ in 0..3 {
            let res = grid.process_frame(&lit_half, 160, 90).unwrap();
            assert!(
                !res.is_motion,
                "partial lighting ramp must not be confirmed as motion"
            );
        }
    }

    #[test]
    fn dim_noisy_scene_adapts_threshold_and_ignores_grain() {
        let mut grid = MotionGrid::new(MotionConfig::from_sensitivity(100, false));
        let mut seed = 7u32;
        let mut next_noise = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((seed >> 24) % 19) as i32 - 9
        };
        // Dim room (mean luma ~25) with strong sensor grain (±9 per pixel).
        for _ in 0..40 {
            let mut noisy = vec![25u8; 160 * 90];
            for p in &mut noisy {
                *p = (25 + next_noise()).clamp(0, 255) as u8;
            }
            let res = grid.process_frame(&noisy, 160, 90).unwrap();
            assert!(!res.is_motion, "sensor grain in a dim room must not alert");
        }
        // A real person (bright silhouette) still triggers on the second frame.
        let mut person = vec![25u8; 160 * 90];
        for p in &mut person {
            *p = (25 + next_noise()).clamp(0, 255) as u8;
        }
        for y in 15..75 {
            for x in 55..100 {
                person[y * 160 + x] = 180;
            }
        }
        assert!(!grid.process_frame(&person, 160, 90).unwrap().is_motion);
        assert!(grid.process_frame(&person, 160, 90).unwrap().is_motion);
    }

    #[test]
    fn masked_zone_ignores_motion() {
        let mut grid = MotionGrid::new(MotionConfig::default());
        let empty = frame(160, 90, 100, None);
        grid.process_frame(&empty, 160, 90);
        for col in 0..GRID_COLS {
            for row in 0..GRID_ROWS {
                grid.set_masked(col, row, true);
            }
        }
        let person = frame(160, 90, 100, Some((60, 20, 40, 50)));
        let res = grid.process_frame(&person, 160, 90).unwrap();
        assert!(!res.is_motion);
        assert_eq!(res.changed_ratio, 0.0);
    }

    #[test]
    fn uniform_light_switch_is_not_motion() {
        let mut grid = MotionGrid::new(MotionConfig::default());
        let dark = frame(160, 90, 80, None);
        grid.process_frame(&dark, 160, 90);
        let brighter = frame(160, 90, 140, None);
        let res = grid.process_frame(&brighter, 160, 90).unwrap();
        assert!(res.illumination_shift);
        assert!(!res.is_motion);
    }

    #[test]
    fn rejects_truncated_frame() {
        let mut grid = MotionGrid::new(MotionConfig::default());
        assert!(grid.process_frame(&[0; 10], 160, 90).is_none());
        assert!(grid.process_frame(&[], 0, 0).is_none());
    }

    #[test]
    fn isolated_single_cell_is_filtered_when_large_only() {
        let mut cfg = MotionConfig::from_sensitivity(100, true);
        cfg.min_changed_ratio = 0.0;
        let mut grid = MotionGrid::new(cfg);
        grid.process_frame(&frame(160, 90, 100, None), 160, 90);
        // A single 10×10 cell inside one node of the 16×9 grid.
        let single = frame(160, 90, 100, Some((10, 10, 10, 10)));
        let res = grid.process_frame(&single, 160, 90).unwrap();
        assert_eq!(res.largest_blob_cells, 1);
        assert!(!res.is_motion);

        // Two adjacent cells already pass the connectivity threshold.
        let pair = frame(160, 90, 100, Some((10, 10, 20, 10)));
        grid.process_frame(&pair, 160, 90);
        let res2 = grid.process_frame(&pair, 160, 90).unwrap();
        assert!(res2.largest_blob_cells >= 2);
        assert!(res2.is_motion);
    }

    #[test]
    fn hot_config_and_mask_bits_preserve_background() {
        let mut grid = MotionGrid::new(MotionConfig::default());
        grid.process_frame(&frame(160, 90, 100, None), 160, 90);
        grid.set_config(MotionConfig::from_sensitivity(80, false));
        grid.set_masked_cells([1 | (1 << 62), 0, 0]);
        assert_eq!(grid.masked_count(), 2);
        assert_eq!(grid.masked_bits(), [1 | (1 << 62), 0, 0]);
        // Background was not reset: a static frame still produces no motion.
        let res = grid
            .process_frame(&frame(160, 90, 100, None), 160, 90)
            .unwrap();
        assert!(!res.is_motion);
    }

    #[test]
    fn flashlight_spot_in_dark_room_is_motion_with_dark_history() {
        let mut grid = MotionGrid::new(MotionConfig::default());
        let dark = frame(160, 90, 12, None);
        grid.process_frame(&dark, 160, 90);
        let spot = frame(160, 90, 12, Some((50, 20, 30, 24)));
        grid.process_frame(&spot, 160, 90);
        let res = grid.process_frame(&spot, 160, 90).unwrap();
        assert!(res.is_motion);
        assert!(!res.illumination_shift);
        assert!(res.prev_mean_luma.unwrap() < 30.0);
    }

    #[test]
    fn day_night_light_switch_with_exposure_ripple_is_not_motion() {
        let mut grid = MotionGrid::new(MotionConfig::default());
        let day = frame(160, 90, 175, None);
        for _ in 0..20 {
            assert!(!grid.process_frame(&day, 160, 90).unwrap().is_motion);
        }
        // Sudden lights-off: auto-exposure oscillates for 3 frames before settling into darkness.
        for base in [70u8, 35, 18, 12, 12, 12] {
            let res = grid
                .process_frame(&frame(160, 90, base, None), 160, 90)
                .unwrap();
            assert!(
                !res.is_motion,
                "lights-off frame at luma {base} raised a false alert"
            );
        }
        // Sensor noise in the dark and a real local movement (person with a flashlight).
        let noisy_dark = frame(160, 90, 12, None);
        assert!(!grid.process_frame(&noisy_dark, 160, 90).unwrap().is_motion);
        let person = frame(160, 90, 12, Some((70, 25, 30, 40)));
        grid.process_frame(&person, 160, 90);
        assert!(grid.process_frame(&person, 160, 90).unwrap().is_motion);
        // Sudden lights-on in the morning: bright frame then slight overexposure ripple.
        for base in [175u8, 195, 182, 180, 180] {
            let res = grid
                .process_frame(&frame(160, 90, base, None), 160, 90)
                .unwrap();
            assert!(
                !res.is_motion,
                "lights-on frame at luma {base} raised a false alert"
            );
        }
    }
}
