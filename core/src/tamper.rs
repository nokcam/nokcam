//! Accelerometer-based tamper and damage detection (spec, 5.8).
//! All calculations are strictly local: no GPS or network used.

const GRAVITY: f32 = 9.81;
const IMPACT_THRESHOLD: f32 = 14.0;
const MOVE_ANGLE_COS: f32 = 0.82; // ~35° from the initial orientation
const MOVE_HOLD_MS: i64 = 1_500;
const COOLDOWN_MS: i64 = 300_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TamperKind {
    Moved,
    Impact,
}

#[derive(Debug, Default)]
pub struct TamperDetector {
    baseline: Option<(f32, f32, f32)>,
    tilt_since_ms: Option<i64>,
    last_event_ms: Option<i64>,
}

impl TamperDetector {
    pub fn reset(&mut self) {
        self.baseline = None;
        self.tilt_since_ms = None;
    }

    fn cooled_down(&self, now_ms: i64) -> bool {
        self.last_event_ms
            .map(|t| now_ms - t >= COOLDOWN_MS)
            .unwrap_or(true)
    }

    /// Processes an accelerometer sample (m/s², including gravity).
    pub fn process_sample(&mut self, x: f32, y: f32, z: f32, now_ms: i64) -> Option<TamperKind> {
        if !x.is_finite() || !y.is_finite() || !z.is_finite() {
            return None;
        }
        let mag = (x * x + y * y + z * z).sqrt();
        if mag < 0.5 {
            return None;
        }
        let Some((bx, by, bz)) = self.baseline else {
            // Record the resting baseline vector on the first sample after arming.
            self.baseline = Some((x / mag, y / mag, z / mag));
            return None;
        };

        let deviation =
            ((x - bx * GRAVITY).powi(2) + (y - by * GRAVITY).powi(2) + (z - bz * GRAVITY).powi(2))
                .sqrt();
        if deviation >= IMPACT_THRESHOLD && self.cooled_down(now_ms) {
            self.last_event_ms = Some(now_ms);
            self.tilt_since_ms = None;
            return Some(TamperKind::Impact);
        }

        let cos_angle = ((x * bx + y * by + z * bz) / mag).clamp(-1.0, 1.0);
        if cos_angle < MOVE_ANGLE_COS {
            let since = self.tilt_since_ms.get_or_insert(now_ms);
            if now_ms - *since >= MOVE_HOLD_MS && self.cooled_down(now_ms) {
                self.last_event_ms = Some(now_ms);
                self.tilt_since_ms = None;
                return Some(TamperKind::Moved);
            }
        } else {
            self.tilt_since_ms = None;
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_surface_and_small_vibrations_do_not_trigger() {
        let mut det = TamperDetector::default();
        for i in 0..200 {
            let jitter = (i % 3) as f32 * 0.15;
            assert_eq!(
                det.process_sample(0.0, jitter, GRAVITY, i * 50),
                None,
                "мелкая вибрация вентилятора не должна быть вскрытием"
            );
        }
    }

    #[test]
    fn sharp_impact_is_detected_immediately() {
        let mut det = TamperDetector::default();
        assert_eq!(det.process_sample(0.0, 0.0, GRAVITY, 0), None);
        assert_eq!(
            det.process_sample(18.0, 0.0, GRAVITY, 100),
            Some(TamperKind::Impact)
        );
        // A repeated impact within 5 minutes does not spam events.
        assert_eq!(det.process_sample(20.0, 0.0, GRAVITY, 200), None);
    }

    #[test]
    fn sustained_tilt_triggers_moved_after_hold_time() {
        let mut det = TamperDetector::default();
        assert_eq!(det.process_sample(0.0, 0.0, GRAVITY, 0), None);
        // Camera tilted by 90° (Z axis became horizontal).
        for t in (100..1_500).step_by(100) {
            assert_eq!(det.process_sample(GRAVITY, 0.0, 0.0, t), None);
        }
        assert_eq!(
            det.process_sample(GRAVITY, 0.0, 0.0, 1_600),
            Some(TamperKind::Moved)
        );
    }
}
