//! Измерение громкости по ITU-R BS.1770: K-взвешивание и скользящее окно.

use std::collections::VecDeque;
use std::f64::consts::PI;

/// Значение для тишины; ниже него измерять нечего.
pub const SILENCE_DB: f64 = -120.0;

/// Длина одного блока накопления энергии, мс.
const BLOCK_MS: f64 = 10.0;

pub fn power_to_db(power: f64) -> f64 {
    if power.is_finite() && power > 1e-12 {
        10.0 * power.log10()
    } else {
        SILENCE_DB
    }
}

pub fn amp_to_db(amp: f64) -> f64 {
    power_to_db(amp * amp)
}

pub fn db_to_amp(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

#[derive(Clone, Copy, Default)]
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    z: [f64; 2],
}

impl Biquad {
    fn run(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y
    }

    /// Первая ступень: полка, имитирующая влияние головы.
    fn shelf(rate: f64) -> Self {
        let (f0, gain, q) = (1_681.974_450_955_533, 3.999_843_853_973_347, 0.707_175_236_955_419_6);
        let k = (PI * f0 / rate).tan();
        let vh = 10f64.powf(gain / 20.0);
        let vb = vh.powf(0.499_666_774_154_541_6);
        let a0 = 1.0 + k / q + k * k;
        Self {
            b: [
                (vh + vb * k / q + k * k) / a0,
                2.0 * (k * k - vh) / a0,
                (vh - vb * k / q + k * k) / a0,
            ],
            a: [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0],
            z: [0.0; 2],
        }
    }

    /// Вторая ступень: ФВЧ (RLB).
    fn highpass(rate: f64) -> Self {
        let (f0, q) = (38.135_470_876_024_44, 0.500_327_037_323_877_3);
        let k = (PI * f0 / rate).tan();
        let a0 = 1.0 + k / q + k * k;
        Self {
            b: [1.0, -2.0, 1.0],
            a: [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0],
            z: [0.0; 2],
        }
    }
}

fn fast_window_ms(window_ms: f64) -> f64 {
    (window_ms / 5.0).clamp(100.0, 400.0).min(window_ms)
}

/// Вес канала: LFE не учитывается, тыловые и боковые идут с +1.5 дБ.
fn channel_weight(index: usize, channels: usize) -> f64 {
    match (channels, index) {
        (6 | 8, 3) => 0.0,
        (6 | 8, 4..) => 1.41,
        _ => 1.0,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reading {
    /// Громкость за окно без пауз (блоки ниже порога не считаются), LUFS.
    pub loudness: f64,
    /// Громкость за последние 100–400 мс: замечает скачки и паузы.
    pub fast: f64,
    /// Пик с прошлого чтения, dBFS.
    pub peak: f64,
}

impl Reading {
    pub const SILENCE: Self = Self { loudness: SILENCE_DB, fast: SILENCE_DB, peak: SILENCE_DB };
}

pub struct LoudnessMeter {
    channels: usize,
    filters: Vec<(Biquad, Biquad, f64)>,
    block_frames: usize,
    acc: f64,
    acc_frames: usize,
    blocks: VecDeque<f64>,
    capacity: usize,
    peak: f64,
}

impl LoudnessMeter {
    pub fn new(rate: u32, channels: u16, window_ms: f64) -> Self {
        let channels = usize::from(channels.max(1));
        let rate = f64::from(rate.max(8_000));
        let mut meter = Self {
            channels,
            filters: (0..channels)
                .map(|i| (Biquad::shelf(rate), Biquad::highpass(rate), channel_weight(i, channels)))
                .collect(),
            block_frames: (rate * BLOCK_MS / 1000.0) as usize,
            acc: 0.0,
            acc_frames: 0,
            blocks: VecDeque::new(),
            capacity: 1,
            peak: 0.0,
        };
        meter.set_window(window_ms);
        meter
    }

    pub fn set_window(&mut self, window_ms: f64) {
        self.capacity = ((window_ms / BLOCK_MS).round() as usize).max(1);
        while self.blocks.len() > self.capacity {
            self.blocks.pop_front();
        }
    }

    /// Чередующиеся сэмплы f32.
    pub fn push(&mut self, samples: &[f32]) {
        for frame in samples.chunks_exact(self.channels) {
            for (sample, (shelf, highpass, weight)) in frame.iter().zip(&mut self.filters) {
                // NaN/Inf навсегда испортили бы состояние фильтра.
                let x = if sample.is_finite() { f64::from(*sample) } else { 0.0 };
                self.peak = self.peak.max(x.abs());
                let y = highpass.run(shelf.run(x));
                self.acc += *weight * y * y;
            }
            self.advance(1);
        }
    }

    /// Тишина, для которой WASAPI не отдаёт данных.
    pub fn push_silence(&mut self, mut frames: usize) {
        // Длиннее окна обрабатывать незачем: оно уже целиком пустое.
        frames = frames.min((self.capacity + 1) * self.block_frames);
        for (shelf, highpass, _) in &mut self.filters {
            shelf.z = [0.0; 2];
            highpass.z = [0.0; 2];
        }
        while frames > 0 {
            let step = frames.min(self.block_frames - self.acc_frames);
            self.advance(step);
            frames -= step;
        }
    }

    fn advance(&mut self, frames: usize) {
        self.acc_frames += frames;
        if self.acc_frames >= self.block_frames {
            if self.blocks.len() == self.capacity {
                self.blocks.pop_front();
            }
            self.blocks.push_back(self.acc / self.acc_frames as f64);
            self.acc = 0.0;
            self.acc_frames = 0;
        }
    }

    pub fn read(&mut self, gate_lufs: f64) -> Reading {
        let mean = |n: usize| {
            let n = n.min(self.blocks.len());
            if n == 0 { 0.0 } else { self.blocks.iter().rev().take(n).sum::<f64>() / n as f64 }
        };
        let lufs = |power: f64| {
            if power > 1e-12 { (power_to_db(power) - 0.691).max(SILENCE_DB) } else { SILENCE_DB }
        };
        // Паузы между фразами не должны тянуть среднее вниз: иначе gain
        // подрастает в каждой паузе и падает на каждом слове.
        let gate = 10f64.powf((gate_lufs + 0.691) / 10.0);
        let (sum, count) =
            self.blocks.iter().filter(|b| **b > gate).fold((0.0, 0u32), |(s, n), b| (s + b, n + 1));
        let reading = Reading {
            loudness: lufs(if count == 0 { 0.0 } else { sum / f64::from(count) }),
            fast: lufs(mean((fast_window_ms(self.capacity as f64 * BLOCK_MS) / BLOCK_MS) as usize)),
            peak: amp_to_db(self.peak),
        };
        self.peak = 0.0;
        reading
    }
}

/// Грубая оценка для режима приложений: там доступны только пики.
pub struct PeakLoudness {
    power: f64,
    fast: f64,
}

/// Типичная разница между короткими пиками и средней громкостью, дБ.
const PEAK_TO_LOUDNESS_DB: f64 = 8.0;

impl Default for PeakLoudness {
    fn default() -> Self {
        Self { power: 0.0, fast: 0.0 }
    }
}

impl PeakLoudness {
    pub fn push(&mut self, peak: f64, dt: f64, p: &crate::config::Profile) -> Reading {
        let peak = if peak.is_finite() { peak.max(0.0) } else { 0.0 };
        let k = |ms: f64| 1.0 - (-dt / (ms / 1000.0)).exp();
        // Тот же приём, что и в LoudnessMeter: паузы среднее не меняют.
        if amp_to_db(peak) - PEAK_TO_LOUDNESS_DB > p.gate_lufs {
            self.power += (peak * peak - self.power) * k(p.window_ms);
        }
        self.fast += (peak * peak - self.fast) * k(fast_window_ms(p.window_ms));
        let estimate = |p: f64| (power_to_db(p) - PEAK_TO_LOUDNESS_DB).max(SILENCE_DB);
        Reading { loudness: estimate(self.power), fast: estimate(self.fast), peak: amp_to_db(peak) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(rate: u32, channels: usize, active: usize, amp: f64, secs: f64) -> Vec<f32> {
        let frames = (f64::from(rate) * secs) as usize;
        let mut out = Vec::with_capacity(frames * channels);
        for i in 0..frames {
            let s = (amp * (2.0 * PI * 997.0 * i as f64 / f64::from(rate)).sin()) as f32;
            out.extend((0..channels).map(|c| if c < active { s } else { 0.0 }));
        }
        out
    }

    #[test]
    fn reference_tone_matches_bs1770() {
        for rate in [44_100, 48_000, 96_000] {
            // Норма: 997 Гц, 0 dBFS в одном канале = -3.01 LUFS.
            for (active, expected) in [(1, -3.01), (2, 0.0)] {
                let mut m = LoudnessMeter::new(rate, 2, 400.0);
                m.push(&sine(rate, 2, active, 1.0, 1.0));
                let r = m.read(-70.0);
                assert!((r.loudness - expected).abs() < 0.1, "{rate}/{active}: {}", r.loudness);
                assert!(r.peak.abs() < 0.1);
            }
        }
    }

    #[test]
    fn lfe_is_ignored_and_level_is_linear() {
        let mut m = LoudnessMeter::new(48_000, 6, 400.0);
        let mut data = vec![0f32; 48_000 * 6];
        data.as_chunks_mut::<6>().0.iter_mut().enumerate().for_each(|(i, f)| f[3] = if i % 40 < 20 { 0.9 } else { -0.9 });
        m.push(&data);
        assert_eq!(m.read(-70.0).loudness, SILENCE_DB);

        let mut m = LoudnessMeter::new(48_000, 2, 400.0);
        m.push(&sine(48_000, 2, 2, 0.1, 1.0));
        assert!((m.read(-70.0).loudness + 20.0).abs() < 0.1);
    }

    #[test]
    fn silence_and_nan_do_not_poison_the_filter() {
        let mut m = LoudnessMeter::new(48_000, 2, 400.0);
        m.push(&[f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::NAN]);
        m.push(&sine(48_000, 2, 2, 1.0, 1.0));
        assert!(m.read(-70.0).loudness.abs() < 0.1);
        m.push_silence(usize::MAX);
        assert_eq!(m.read(-70.0), Reading::SILENCE);
    }

    #[test]
    fn fast_window_sees_a_jump_first() {
        let mut m = LoudnessMeter::new(48_000, 2, 400.0);
        m.push(&sine(48_000, 2, 2, 0.05, 1.0));
        m.push(&sine(48_000, 2, 2, 0.8, 0.1));
        let r = m.read(-70.0);
        assert!(r.fast > r.loudness + 5.0);
    }
}
