//! Fast local scoreboard verification (`<15 ms`) before encoding & uploading PNG.
//!
//! Uses a color-agnostic horizontal edge profile over the central table region:
//! real War Thunder `Tab` scoreboards form a contiguous run of 6+ evenly spaced
//! text bands (pitch tolerance ±15%, similar heights, deep low-edge valleys
//! between consecutive rows), whereas outdoor gameplay/foliage fails the valley
//! and contiguity checks.

/// Minimum number of contiguous evenly spaced text bands required to accept a scoreboard.
const MIN_SCOREBOARD_BANDS: usize = 6;

#[derive(Debug, Clone, Copy)]
struct TextBand {
    y0: usize,
    y1: usize,
    peak: u32,
}

impl TextBand {
    const fn height(self) -> usize {
        self.y1.saturating_sub(self.y0)
    }

    const fn mid(self) -> usize {
        usize::midpoint(self.y0, self.y1)
    }
}

/// Computes per-row count of pixels whose color differs sharply from a pixel `step` px to the right.
pub fn horizontal_edge_profile(
    rgba: &[u8],
    width: usize,
    height: usize,
    step: usize,
    threshold: i32,
) -> Vec<u32> {
    let Some(min_len) = width.checked_mul(height).and_then(|n| n.checked_mul(4)) else {
        return Vec::new();
    };
    if width <= step || height == 0 || rgba.len() < min_len {
        return Vec::new();
    }
    let t2 = threshold * threshold;
    // War Thunder centers the Tab scoreboard within a 16:9 region on 21:9/32:9 ultrawide displays.
    let eval_w = ((height * 16) / 9).min(width);
    let x_pad = width.saturating_sub(eval_w) / 2;
    let margin = eval_w / 10;
    let start_x = x_pad + margin;
    let end_x = (x_pad + eval_w).saturating_sub(margin + step);
    if end_x <= start_x {
        return vec![0; height];
    }

    let mut profile = vec![0_u32; height];
    for (y, slot) in profile.iter_mut().enumerate() {
        let row_base = y * width * 4;
        let mut count = 0_u32;
        for x in start_x..end_x {
            let i = row_base + x * 4;
            let j = i + step * 4;
            let dr = i32::from(rgba[i]) - i32::from(rgba[j]);
            let dg = i32::from(rgba[i + 1]) - i32::from(rgba[j + 1]);
            let db = i32::from(rgba[i + 2]) - i32::from(rgba[j + 2]);
            if dr * dr + dg * dg + db * db > t2 {
                count += 1;
            }
        }
        *slot = count;
    }
    profile
}

fn extract_bands(
    profile: &[u32],
    top_y: usize,
    bottom_y: usize,
    edge_threshold: u32,
    min_h: usize,
    max_h: usize,
) -> Vec<TextBand> {
    let mut bands = Vec::new();
    let mut y = top_y;
    while y < bottom_y {
        if profile[y] > edge_threshold {
            let y0 = y;
            let mut peak = profile[y];
            while y < bottom_y && profile[y] > edge_threshold {
                peak = peak.max(profile[y]);
                y += 1;
            }
            let h = y - y0;
            if h >= min_h && h <= max_h {
                bands.push(TextBand { y0, y1: y, peak });
            }
        } else {
            y += 1;
        }
    }
    bands
}

/// Checks that consecutive bands have a genuine low-edge inter-row valley (unlike noisy foliage).
fn has_clean_valley(profile: &[u32], prev: TextBand, next: TextBand) -> bool {
    if next.y0 <= prev.y1 + 1 {
        return false;
    }
    let min_valley = profile[prev.y1..next.y0]
        .iter()
        .copied()
        .min()
        .unwrap_or(u32::MAX);
    let ref_peak = prev.peak.min(next.peak);
    ref_peak > 0 && u64::from(min_valley) * 100 <= u64::from(ref_peak) * 58
}

fn has_regular_run(profile: &[u32], bands: &[TextBand], max_pitch: usize) -> bool {
    if bands.len() < MIN_SCOREBOARD_BANDS {
        return false;
    }

    for i in 0..bands.len() {
        let base_h = bands[i].height();
        if base_h == 0 {
            continue;
        }
        let max_j = (i + 3).min(bands.len());
        for j in (i + 1)..max_j {
            let pitch = bands[j].mid().saturating_sub(bands[i].mid());
            // Pitch must leave clear row spacing (not merged blocks) and fit realistic table rows.
            if pitch * 100 < base_h * 115 || pitch > max_pitch {
                continue;
            }
            let h_ratio_j = bands[j].height() * 100 / base_h;
            if !(55..=220).contains(&h_ratio_j) || !has_clean_valley(profile, bands[i], bands[j]) {
                continue;
            }
            let skips_between = |from: usize, to: usize| -> bool {
                bands[(from + 1)..to].iter().any(|b| {
                    b.height() * 100 >= base_h * 60
                        && b.mid().abs_diff(bands[from].mid()) * 100 > pitch * 30
                        && b.mid().abs_diff(bands[to].mid()) * 100 > pitch * 30
                })
            };
            if skips_between(i, j) {
                continue;
            }

            let tol = (pitch * 15 / 100).max(2);
            let mut run = 2_usize;
            let mut last_idx = j;
            let mut last_mid = bands[j].mid();
            let mut filled = 0_usize;

            loop {
                let target = last_mid + pitch;
                let find_near = |center: usize| -> Option<usize> {
                    bands[(last_idx + 1)..]
                        .iter()
                        .enumerate()
                        .find_map(|(offset, b)| {
                            let h_ratio = b.height() * 100 / base_h;
                            if b.mid().abs_diff(center) <= tol && (55..=220).contains(&h_ratio) {
                                Some(last_idx + 1 + offset)
                            } else {
                                None
                            }
                        })
                };

                if let Some(k) = find_near(target)
                    && !skips_between(last_idx, k)
                    && has_clean_valley(profile, bands[last_idx], bands[k])
                {
                    run += 1;
                    last_idx = k;
                    last_mid = bands[k].mid();
                } else if filled < 1
                    && let Some(k) = find_near(last_mid + 2 * pitch)
                    && !skips_between(last_idx, k)
                {
                    filled += 1;
                    run += 1;
                    last_idx = k;
                    last_mid = bands[k].mid();
                } else {
                    break;
                }

                if run >= MIN_SCOREBOARD_BANDS {
                    return true;
                }
            }
        }
    }
    false
}

/// Fast heuristic checking whether an RGBA frame contains a War Thunder `Tab` scoreboard table.
pub fn looks_like_scoreboard(rgba: &[u8], width: usize, height: usize) -> bool {
    if width < 640 || height < 360 {
        return false;
    }
    let eval_w = ((height * 16) / 9).min(width);
    let step = (eval_w / 640).max(2);
    let profile = horizontal_edge_profile(rgba, width, height, step, 40);
    if profile.is_empty() {
        return false;
    }

    let top_y = height / 8;
    let bottom_y = (height * 7) / 8;
    let min_h = (height / 240).max(4);
    let max_h = (height / 26).max(24);
    let max_pitch = (height / 14).max(36);
    let base_floor = u32::try_from((eval_w / 45).max(16)).unwrap_or(u32::MAX);

    // Probe several adaptive thresholds (like scoreboard-image.ts) so high-contrast dark panels
    // pass while high-noise outdoor frames fail the clean-valley + contiguity checks.
    let mut slice: Vec<u32> = profile[top_y..bottom_y].to_vec();
    slice.sort_unstable();
    let p25 = slice[slice.len() / 4];
    let p80 = slice[(slice.len() * 4) / 5];
    let p95 = slice[(slice.len() * 19) / 20];
    let max_val = *slice.last().unwrap_or(&0);
    if max_val < base_floor {
        return false;
    }
    // Compare against `p95` rather than `p80` because 8v8 scoreboards span only ~10-15% of the
    // vertical band (so `p80` itself lands in background rows on textured forest/urban maps).
    if p95 > 0 && u64::from(p25) * 100 > u64::from(p95) * 65 && p25 > base_floor {
        return false;
    }

    let candidates = [
        base_floor,
        base_floor.max(p25.saturating_add((p80.saturating_sub(p25)) / 3)),
        base_floor.max(p25.saturating_add((p80.saturating_sub(p25)) / 2)),
        base_floor.max(p25.saturating_add((p95.saturating_sub(p25)) / 3)),
        base_floor.max(p25.saturating_add((p95.saturating_sub(p25)) / 2)),
        base_floor.max((max_val * 25) / 100),
    ];
    for thr in candidates {
        let bands = extract_bands(&profile, top_y, bottom_y, thr, min_h, max_h);
        if has_regular_run(&profile, &bands, max_pitch) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_synthetic_eight_row_scoreboard_and_rejects_flat_and_noisy_frames() {
        let width = 800;
        let height = 450;
        let mut frame = vec![20_u8; width * height * 4];
        assert!(!looks_like_scoreboard(&frame, width, height));

        // High-frequency outdoor noise across the whole image must NOT trigger a scoreboard hit.
        let mut noisy = vec![0_u8; width * height * 4];
        for y in 0..height {
            for x in 0..width {
                let v = if ((x * 7 + y * 13) % 5) < 2 {
                    210_u8
                } else {
                    40_u8
                };
                let i = (y * width + x) * 4;
                noisy[i] = v;
                noisy[i + 1] = v.saturating_sub(20);
                noisy[i + 2] = 30;
                noisy[i + 3] = 255;
            }
        }
        assert!(!looks_like_scoreboard(&noisy, width, height));

        // Paint 8 evenly spaced high-contrast text-like rows over a dark panel.
        for row in 0..8 {
            let y0 = 110 + row * 26;
            for y in y0..(y0 + 10) {
                for x in (140..660).step_by(4) {
                    let i = (y * width + x) * 4;
                    frame[i] = 235;
                    frame[i + 1] = 235;
                    frame[i + 2] = 235;
                    frame[i + 3] = 255;
                }
            }
        }
        assert!(looks_like_scoreboard(&frame, width, height));
    }

    #[test]
    fn detects_compact_eight_row_scoreboard_over_textured_outdoor_background() {
        let width = 1280;
        let height = 720;
        // Simulate textured forest/urban outdoor background with moderate high-frequency contrast.
        let mut frame = vec![0_u8; width * height * 4];
        for y in 0..height {
            for x in 0..width {
                let v = if ((x * 5 + y * 11) % 7) < 2 {
                    120_u8
                } else {
                    45_u8
                };
                let i = (y * width + x) * 4;
                frame[i] = v;
                frame[i + 1] = v;
                frame[i + 2] = v;
                frame[i + 3] = 255;
            }
        }
        // Compact 8v8 scoreboard panel (~16% of vertical span) with dark backdrop and 8 crisp rows.
        for y in 210..420 {
            for x in 200..1080 {
                let i = (y * width + x) * 4;
                frame[i] = 22;
                frame[i + 1] = 24;
                frame[i + 2] = 28;
                frame[i + 3] = 255;
            }
        }
        for row in 0..8 {
            let y0 = 225 + row * 22;
            for y in y0..(y0 + 9) {
                for x in (220..1050).step_by(3) {
                    let i = (y * width + x) * 4;
                    frame[i] = 240;
                    frame[i + 1] = 240;
                    frame[i + 2] = 240;
                    frame[i + 3] = 255;
                }
            }
        }
        assert!(looks_like_scoreboard(&frame, width, height));
    }
}
