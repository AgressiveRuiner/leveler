//! Регулятор: по громкости и пикам решает, сколько дБ добавить или убрать.
//! Чистая математика без обращений к системе.

use super::loudness::Reading;
use crate::config::Profile;

/// Насколько короткое окно должно обогнать длинное, чтобы считаться скачком, дБ.
const FAST_MARGIN_DB: f64 = 6.0;
/// После срабатывания потолка gain не растёт столько секунд: иначе он «дышит».
const LIMITER_HOLD_S: f64 = 0.5;
/// Движение прекращается, когда до цели осталось столько дБ.
const SETTLED_DB: f64 = 0.25;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Activity {
    #[default]
    /// Ниже порога шума: gain заморожен.
    Gated,
    Holding,
    Moving,
    Limiting,
}

#[derive(Clone, Debug, Default)]
pub struct Leveler {
    gain: f64,
    moving: bool,
    hold: f64,
    pub activity: Activity,
}

impl Leveler {
    pub fn gain(&self) -> f64 {
        self.gain
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// `dt` в секундах. Возвращает новый gain в дБ.
    pub fn step(&mut self, input: Reading, p: &Profile, dt: f64) -> f64 {
        self.hold = (self.hold - dt).max(0.0);
        self.gain = self.gain.clamp(-p.max_cut_db, p.max_boost_db);

        let loudness = input.loudness.max(input.fast - FAST_MARGIN_DB);
        if !loudness.is_finite() || input.fast.is_nan() || input.fast < p.gate_lufs {
            self.moving = false;
            self.activity = Activity::Gated;
            return self.gain;
        }

        // Потолок важнее цели: пик уже звучит, убавляем сразу.
        let ceiling_gain = p.ceiling_db - input.peak;
        if self.gain > ceiling_gain {
            self.gain = ceiling_gain.max(-p.max_cut_db);
            self.hold = LIMITER_HOLD_S;
            self.moving = false;
            self.activity = Activity::Limiting;
            return self.gain;
        }

        let desired = (p.target_lufs - loudness).clamp(-p.max_cut_db, p.max_boost_db);
        let error = desired - self.gain;
        self.moving = error.abs() > if self.moving { SETTLED_DB } else { p.deadband_db.max(SETTLED_DB) };
        if !self.moving || (error > 0.0 && self.hold > 0.0) {
            self.activity = Activity::Holding;
            return self.gain;
        }

        let (tau_ms, rate) = if error < 0.0 {
            (p.attack_ms, p.max_fall_db_s)
        } else {
            (p.release_ms, p.max_rise_db_s)
        };
        let step = error * (1.0 - (-dt / (tau_ms.max(1.0) / 1000.0)).exp());
        self.gain += step.clamp(-rate * dt, rate * dt);
        self.activity = Activity::Moving;
        self.gain
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::loudness::{LoudnessMeter, db_to_amp};

    const DT: f64 = 0.02;

    fn at(loudness: f64, peak: f64) -> Reading {
        Reading { loudness, fast: loudness, peak }
    }

    fn profile() -> Profile {
        Profile { target_lufs: -20.0, ceiling_db: -1.0, ..Profile::default() }
    }

    fn run(l: &mut Leveler, r: Reading, p: &Profile, secs: f64) -> f64 {
        for _ in 0..(secs / DT) as usize {
            l.step(r, p, DT);
        }
        l.gain()
    }

    #[test]
    fn converges_to_target_both_ways() {
        let p = profile();
        let mut l = Leveler::default();
        assert!((run(&mut l, at(-10.0, -6.0), &p, 5.0) + 10.0).abs() < 0.3);
        assert!((run(&mut l, at(-24.0, -16.0), &p, 60.0) - 4.0).abs() < 0.3);
    }

    #[test]
    fn attack_is_faster_than_release() {
        let p = profile();
        let mut down = Leveler::default();
        let mut up = Leveler::default();
        assert!(run(&mut down, at(-15.0, -10.0), &p, 0.5).abs() > run(&mut up, at(-25.0, -20.0), &p, 0.5).abs() * 2.0);
    }

    #[test]
    fn gain_respects_limits() {
        let p = profile();
        let mut l = Leveler::default();
        assert!(run(&mut l, at(-49.0, -40.0), &p, 120.0) <= p.max_boost_db);
        assert!(run(&mut l, at(20.0, -60.0), &p, 60.0) >= -p.max_cut_db);
    }

    #[test]
    fn silence_and_nan_freeze_gain() {
        let p = profile();
        let mut l = Leveler::default();
        let g = run(&mut l, at(-10.0, -6.0), &p, 5.0);
        assert_eq!(run(&mut l, Reading::SILENCE, &p, 30.0), g);
        assert_eq!(run(&mut l, at(f64::NAN, f64::NAN), &p, 1.0), g);
        assert_eq!(l.activity, Activity::Gated);
    }

    #[test]
    fn small_deviations_do_not_pump() {
        let p = profile();
        let mut l = Leveler::default();
        let g = run(&mut l, at(-14.0, -10.0), &p, 5.0);
        for i in 0..500 {
            let wobble = if i % 20 < 10 { 0.5 } else { -0.5 };
            l.step(at(-14.0 + wobble, -10.0), &p, DT);
        }
        assert!((l.gain() - g).abs() < 0.6, "{} vs {g}", l.gain());
    }

    #[test]
    fn peak_over_ceiling_cuts_in_one_step_then_holds() {
        let p = Profile { ceiling_db: -12.0, ..profile() };
        let mut l = Leveler::default();
        assert_eq!(l.step(at(-30.0, -2.0), &p, DT), -10.0);
        assert_eq!(l.activity, Activity::Limiting);
        assert_eq!(run(&mut l, at(-30.0, -30.0), &p, 0.4), -10.0);
        assert!(run(&mut l, at(-30.0, -30.0), &p, 1.0) > -10.0);
    }

    #[test]
    fn sudden_jump_uses_the_fast_window() {
        let p = profile();
        let mut l = Leveler::default();
        let jump = Reading { loudness: -20.0, fast: -6.0, peak: -4.0 };
        assert!(run(&mut l, jump, &p, 0.5) < -5.0);
    }

    /// Речь: слоги 4 Гц с размахом 14 дБ и пауза каждые три секунды.
    fn speech(rate: u32, level_db: f64, t: f64, secs: f64) -> Vec<f32> {
        let mut out = Vec::new();
        for i in 0..(f64::from(rate) * secs) as usize {
            let t = t + i as f64 / f64::from(rate);
            let pause = t % 3.0 > 2.5;
            let syllable = 7.0 * (std::f64::consts::TAU * 4.0 * t).sin() + 4.0 * (std::f64::consts::TAU * 0.7 * t).sin();
            let amp = if pause { 0.0 } else { db_to_amp(level_db + syllable) };
            let s = (amp * (std::f64::consts::TAU * 997.0 * t).sin()) as f32;
            out.extend([s, s]);
        }
        out
    }

    #[test]
    fn speech_does_not_pump_but_a_loud_ad_is_caught() {
        for (id, limit) in [("voice", 2.0), ("movies", 2.0), ("late-night", 2.0)] {
            let p = crate::config::Config::default().profiles[id].clone();
            let mut meter = LoudnessMeter::new(48_000, 2, p.window_ms);
            let mut l = Leveler::default();
            let level = p.target_lufs - 1.0;
            let (mut lo, mut hi, mut t) = (f64::MAX, f64::MIN, 0.0);
            while t < 30.0 {
                meter.push(&speech(48_000, level, t, DT));
                let g = l.step(meter.read(p.gate_lufs), &p, DT);
                if t > 12.0 {
                    lo = lo.min(g);
                    hi = hi.max(g);
                }
                t += DT;
            }
            assert!(hi - lo < limit, "{id}: gain гуляет на {:.1} дБ", hi - lo);

            // Реклама на 14 дБ громче: за две секунды убираем большую часть.
            let before = l.gain();
            for _ in 0..100 {
                meter.push(&speech(48_000, level + 14.0, 0.0, DT));
                l.step(meter.read(p.gate_lufs), &p, DT);
            }
            assert!(before - l.gain() > 8.0, "{id}: реклама убавлена на {:.1} дБ", before - l.gain());
        }
    }
}
