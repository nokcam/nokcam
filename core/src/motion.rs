//! Детектор движения по сетке 16×9 (ТЗ, п. 5.4).
//! Без ИИ: скользящее среднее фона в каждой клетке, порог разницы и защита от смены освещения.

pub const GRID_COLS: usize = 16;
pub const GRID_ROWS: usize = 9;
pub const CELL_COUNT: usize = GRID_COLS * GRID_ROWS;

#[derive(Debug, Clone, Copy)]
pub struct MotionConfig {
    /// Насколько клетка должна отличаться от фона (0..255).
    pub cell_threshold: f32,
    /// Доля изменившихся активных клеток для начала события (0..1).
    pub min_changed_ratio: f32,
    /// Скорость обучения фона вне события (0..1).
    pub background_alpha: f32,
    /// Минимальный размер связной области изменившихся клеток (1 — любое движение, ≥2 — без одиночных бликов).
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
    /// Перевод ползунка 0–100 % в параметры детектора (50 % — сбалансированный режим).
    pub fn from_sensitivity(percent: u8, large_only: bool) -> Self {
        let p = percent.min(100) as f32 / 100.0;
        Self {
            // Высокая чувствительность (100 %) → порог яркости 14; низкая (0 %) → 48.
            cell_threshold: 48.0 - 34.0 * p,
            // Высокая чувствительность → 2 % клеток; низкая → 12 % клеток.
            min_changed_ratio: 0.12 - 0.10 * p,
            background_alpha: 0.02,
            min_blob_cells: if large_only { 2 } else { 1 },
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MotionFrameResult {
    /// Средняя яркость кадра 0..255 (для определения темноты и «света в темноте»).
    pub mean_luma: f32,
    /// Средняя яркость предыдущего кадра (None на первом кадре).
    pub prev_mean_luma: Option<f32>,
    /// Доля изменившихся активных клеток.
    pub changed_ratio: f32,
    /// Битовая карта изменившихся клеток (144 бита).
    pub changed_cells: [u64; 3],
    /// Размер наибольшей 4-связной области изменившихся клеток.
    pub largest_blob_cells: usize,
    /// Общее движение кадра (равномерная смена освещения движением не считается).
    pub is_motion: bool,
    /// Освещение изменилось почти по всему кадру.
    pub illumination_shift: bool,
}

/// Размер наибольшей связной группы изменившихся клеток (соседи по вертикали/горизонтали).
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
        }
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

    /// Кисть «не следить» по клетке сетки (ТЗ, п. 5.4).
    pub fn set_masked(&mut self, col: usize, row: usize, masked: bool) {
        if col < GRID_COLS && row < GRID_ROWS {
            self.masked[row * GRID_COLS + col] = masked;
        }
    }

    pub fn clear_masks(&mut self) {
        self.masked = [false; CELL_COUNT];
    }

    /// Горячее обновление чувствительности без сброса выученного фона.
    pub fn set_config(&mut self, config: MotionConfig) {
        self.config = config;
    }

    /// Атомарная замена всех 144 масок зон «не следить».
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

    /// Принять очередной чёрно-белый кадр любого размера и обновить фон.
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

        // Усредняем пиксели в клетки 16×9 — дешёво даже на слабом Android 7.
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

        let mut changed_cells = [0u64; 3];
        let mut active_count = 0usize;
        let mut changed_count = 0usize;
        let mut positive_changed = 0usize;
        let mut negative_changed = 0usize;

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
            active_count += 1;
            if diff > self.config.cell_threshold {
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

        // Равномерная смена яркости (свет включили/выключили, автоэкспозиция):
        // почти все активные клетки сдвинулись в одну сторону относительно фона (ТЗ, п. 5.4).
        // Проверка по changed_ratio также ловит «хвост» перестройки на следующих кадрах.
        let illumination_shift = was_initialized
            && dominant_shift_ratio >= 0.85
            && (global_delta > self.config.cell_threshold || changed_ratio >= 0.85);

        // Фон обновляем всегда, но во время локального движения — медленнее,
        // чтобы движущийся объект не «врастал» в фон мгновенно.
        for i in 0..CELL_COUNT {
            if self.masked[i] {
                continue;
            }
            let is_changed = (changed_cells[i / 64] & (1u64 << (i % 64))) != 0;
            if !illumination_shift && is_changed {
                continue;
            }
            let alpha = if illumination_shift {
                0.35
            } else {
                self.config.background_alpha
            };
            self.background[i] += (cells[i] - self.background[i]) * alpha;
        }

        let blob = largest_blob_cells(changed_cells);
        self.last_changed_ratio = changed_ratio;
        self.last_changed_cells = changed_cells;
        Some(MotionFrameResult {
            mean_luma,
            prev_mean_luma: prev_mean,
            changed_ratio,
            changed_cells,
            largest_blob_cells: blob,
            is_motion: was_initialized
                && !illumination_shift
                && changed_ratio >= self.config.min_changed_ratio
                && blob >= self.config.min_blob_cells
                && active_count > 0,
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
        let res = grid.process_frame(&person, 160, 90).unwrap();
        assert!(res.is_motion);
        assert!(res.changed_ratio > 0.05);
        assert!(!res.illumination_shift);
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
        // Одиночная клетка 10×10 в одном узле сетки 16×9.
        let single = frame(160, 90, 100, Some((10, 10, 10, 10)));
        let res = grid.process_frame(&single, 160, 90).unwrap();
        assert_eq!(res.largest_blob_cells, 1);
        assert!(!res.is_motion);

        // Две соседние клетки — уже проходят порог связности.
        let pair = frame(160, 90, 100, Some((10, 10, 20, 10)));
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
        // Фон не сброшен: статичный кадр по-прежнему не даёт движения.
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
        let spot = frame(160, 90, 12, Some((50, 20, 40, 30)));
        let res = grid.process_frame(&spot, 160, 90).unwrap();
        assert!(res.is_motion);
        assert!(!res.illumination_shift);
        assert!(res.prev_mean_luma.unwrap() < 30.0);
    }
}
