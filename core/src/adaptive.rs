//! Самообучение детектора простой автоматикой без ИИ (ТЗ, п. 5.4 и 5.9).
//! Почасовая подстройка порога по отметкам «ложное», тепловая карта клеток и совет по зонам.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::motion::CELL_COUNT;

/// Сериализация массивов 144 клетки через срез (serde из коробки поддерживает массивы только до 32).
mod serde_cells {
    use super::*;

    pub fn serialize<T, S>(data: &[T; CELL_COUNT], serializer: S) -> Result<S::Ok, S::Error>
    where
        T: Serialize,
        S: Serializer,
    {
        data.as_slice().serialize(serializer)
    }

    pub fn deserialize<'de, T, D>(deserializer: D) -> Result<[T; CELL_COUNT], D::Error>
    where
        T: Deserialize<'de> + Copy + Default,
        D: Deserializer<'de>,
    {
        let vec = Vec::<T>::deserialize(deserializer)?;
        if vec.len() != CELL_COUNT {
            return Err(serde::de::Error::invalid_length(vec.len(), &"144 элемента"));
        }
        let mut out = [T::default(); CELL_COUNT];
        out.copy_from_slice(&vec);
        Ok(out)
    }
}

/// Максимальная добавка к базовой доле изменившихся клеток (база 0,04 → потолок 0,08).
pub const MAX_EXTRA_RATIO: f32 = 0.04;
/// Шаг подстройки за одну уникальную отметку «ложное».
pub const TUNING_STEP: f32 = 0.005;
/// Время плавного возврата добавки к нулю без новых ложных отметок (7 суток).
pub const DECAY_MS: i64 = 7 * 24 * 60 * 60 * 1_000;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct HourSlot {
    pub extra_ratio: f32,
    pub last_false_ms: i64,
}

impl Default for HourSlot {
    fn default() -> Self {
        Self {
            extra_ratio: 0.0,
            last_false_ms: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TuningResult {
    pub hour: u8,
    pub old_ratio: f32,
    pub new_ratio: f32,
    pub reached_cap: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdaptiveProfile {
    pub hours: [HourSlot; 24],
    /// Сколько раз каждая клетка участвовала в отмеченных ложных событиях за окно.
    #[serde(with = "serde_cells")]
    pub cell_hits: [u32; CELL_COUNT],
    /// Время последней ложной отметки по каждой клетке (для скользящего окна 7 суток).
    #[serde(with = "serde_cells")]
    pub cell_last_hit_ms: [i64; CELL_COUNT],
    pub last_suggestion_ms: Option<i64>,
}

impl Default for AdaptiveProfile {
    fn default() -> Self {
        Self {
            hours: [HourSlot::default(); 24],
            cell_hits: [0; CELL_COUNT],
            cell_last_hit_ms: [0; CELL_COUNT],
            last_suggestion_ms: None,
        }
    }
}

impl AdaptiveProfile {
    pub fn extra_for_hour(&self, hour: u8, now_ms: i64) -> f32 {
        let slot = &self.hours[(hour % 24) as usize];
        if slot.extra_ratio <= 0.0 || slot.last_false_ms == 0 {
            return 0.0;
        }
        let elapsed = now_ms.saturating_sub(slot.last_false_ms);
        if elapsed >= DECAY_MS {
            return 0.0;
        }
        let factor = 1.0 - (elapsed as f32 / DECAY_MS as f32);
        slot.extra_ratio * factor
    }

    pub fn effective_ratio(&self, hour: u8, now_ms: i64, base_ratio: f32) -> f32 {
        (base_ratio + self.extra_for_hour(hour, now_ms)).min(base_ratio + MAX_EXTRA_RATIO)
    }

    /// Отметка «Это было ложное»: поднимает порог конкретного часа и запоминает активные клетки.
    pub fn mark_false_alarm(
        &mut self,
        hour: u8,
        base_ratio: f32,
        changed_cells: [u64; 3],
        now_ms: i64,
    ) -> TuningResult {
        let idx = (hour % 24) as usize;
        let old_extra = self.extra_for_hour(hour, now_ms);
        let new_extra = (old_extra + TUNING_STEP).min(MAX_EXTRA_RATIO);
        let slot = &mut self.hours[idx];
        slot.extra_ratio = new_extra;
        slot.last_false_ms = now_ms;

        for i in 0..CELL_COUNT {
            if (changed_cells[i / 64] >> (i % 64)) & 1 != 0 {
                self.cell_hits[i] = self.cell_hits[i].saturating_add(1);
                self.cell_last_hit_ms[i] = now_ms;
            }
        }

        TuningResult {
            hour: idx as u8,
            old_ratio: base_ratio + old_extra,
            new_ratio: base_ratio + new_extra,
            reached_cap: new_extra >= MAX_EXTRA_RATIO,
        }
    }

    /// Отмена последней отметки для часа: убирает добавку, не трогая остальные часы.
    pub fn undo_false_alarm(&mut self, hour: u8) -> bool {
        let slot = &mut self.hours[(hour % 24) as usize];
        if slot.extra_ratio <= 0.0 {
            return false;
        }
        slot.extra_ratio = (slot.extra_ratio - TUNING_STEP).max(0.0);
        true
    }

    /// Совет по зонам: не чаще одного раза в 7 суток, если ≥3 клетки срабатывали ≥2 раз за неделю.
    pub fn mask_suggestion(&mut self, now_ms: i64, min_hits: u32) -> Option<Vec<usize>> {
        if let Some(last) = self.last_suggestion_ms {
            if now_ms.saturating_sub(last) < DECAY_MS {
                return None;
            }
        }
        let cells: Vec<usize> = (0..CELL_COUNT)
            .filter(|&i| {
                self.cell_hits[i] >= min_hits
                    && now_ms.saturating_sub(self.cell_last_hit_ms[i]) < DECAY_MS
            })
            .collect();
        if cells.len() < 3 {
            return None;
        }
        self.last_suggestion_ms = Some(now_ms);
        Some(cells)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn false_alarm_raises_only_that_hour_and_decays() {
        let mut p = AdaptiveProfile::default();
        let mut bits = [0u64; 3];
        bits[0] |= 1 << 5;
        let r1 = p.mark_false_alarm(14, 0.04, bits, 1_000);
        assert!((r1.new_ratio - 0.045).abs() < 1e-6);
        assert!(!r1.reached_cap);
        assert!((p.effective_ratio(14, 1_000, 0.04) - 0.045).abs() < 1e-6);
        assert!((p.effective_ratio(15, 1_000, 0.04) - 0.04).abs() < 1e-6);

        // Через половину срока добавка уменьшилась вдвое, через 7 суток исчезла.
        let mid = p.effective_ratio(14, 1_000 + DECAY_MS / 2, 0.04);
        assert!((mid - 0.0425).abs() < 1e-5);
        assert!((p.effective_ratio(14, 1_000 + DECAY_MS + 1, 0.04) - 0.04).abs() < 1e-6);
    }

    #[test]
    fn cap_and_undo_work() {
        let mut p = AdaptiveProfile::default();
        let mut last = None;
        for i in 0..12 {
            last = Some(p.mark_false_alarm(3, 0.04, [0; 3], i * 1_000));
        }
        let last = last.unwrap();
        assert!(last.reached_cap);
        assert!((last.new_ratio - 0.08).abs() < 1e-6);
        assert!(p.undo_false_alarm(3));
        assert!(p.extra_for_hour(3, 20_000) < MAX_EXTRA_RATIO);
        assert!(!p.undo_false_alarm(5));
    }

    #[test]
    fn mask_suggestion_requires_repeated_cells_and_respects_cooldown() {
        let mut p = AdaptiveProfile::default();
        let mut bits = [0u64; 3];
        for cell in [10usize, 11, 12] {
            bits[cell / 64] |= 1u64 << (cell % 64);
        }
        p.mark_false_alarm(18, 0.04, bits, 1_000);
        assert!(p.mask_suggestion(2_000, 2).is_none());
        p.mark_false_alarm(18, 0.04, bits, 3_000);
        assert_eq!(p.mask_suggestion(4_000, 2), Some(vec![10, 11, 12]));
        assert!(p.mask_suggestion(5_000, 2).is_none());
    }
}
