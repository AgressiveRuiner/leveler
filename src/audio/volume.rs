//! Учёт «базы»: громкости, которую выбрал пользователь, отдельно от нашей поправки.

/// Расхождение, которое ещё считаем округлением драйвера, а не рукой пользователя, дБ.
const MANUAL_DB: f64 = 0.1;
/// Меньшие изменения не пишем в устройство: их не слышно.
const WRITE_DB: f64 = 0.1;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VolumeTracker {
    base: f64,
    last: f64,
    min: f64,
    max: f64,
    /// Меньшее изменение писать бессмысленно: устройство его округлит.
    write: f64,
}

impl VolumeTracker {
    pub fn new(current: f64, min: f64, max: f64, step: f64) -> Self {
        let current = current.clamp(min, max);
        Self { base: current, last: current, min, max, write: WRITE_DB.max(step * 0.6) }
    }

    pub fn base(&self) -> f64 {
        self.base
    }

    /// Фактическая поправка с учётом границ устройства.
    pub fn applied(&self) -> f64 {
        self.last - self.base
    }

    /// Сообщает текущую громкость. `true`, если её сдвинул кто-то кроме нас.
    pub fn observe(&mut self, current: f64) -> bool {
        if !current.is_finite() || (current - self.last).abs() <= MANUAL_DB {
            return false;
        }
        self.base = (self.base + current - self.last).clamp(self.min, self.max);
        self.last = current;
        true
    }

    /// Громкость, которую надо выставить, или `None`, если менять нечего.
    pub fn plan(&self, gain: f64) -> Option<f64> {
        // Пользователь увёл громкость в ноль: не «оживляем» звук усилением.
        let gain = if self.base <= self.min + 1.0 { 0.0 } else { gain };
        let wanted = (self.base + gain).clamp(self.min, self.max);
        ((wanted - self.last).abs() >= self.write).then_some(wanted)
    }

    /// Громкость, которую надо вернуть при выходе: точно, без порога записи.
    pub fn restore(&self) -> Option<f64> {
        ((self.base - self.last).abs() > 0.01).then_some(self.base)
    }

    /// Фиксирует значение, которое устройство реально приняло.
    pub fn wrote(&mut self, actual: f64) {
        self.last = actual;
    }
}

/// Решает, какую громкость вернуть после аварийного завершения.
/// Большое расхождение значит, что пользователь уже всё поменял сам.
pub fn recovery(saved_base: f64, current: f64, max_shift: f64) -> Option<f64> {
    let shift = (saved_base - current).abs();
    (saved_base.is_finite() && shift > MANUAL_DB && shift <= max_shift + MANUAL_DB).then_some(saved_base)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gain_is_relative_to_base_and_clamped() {
        let mut v = VolumeTracker::new(-10.0, -65.0, 0.0, 0.0);
        assert_eq!(v.plan(-5.0), Some(-15.0));
        assert_eq!(v.plan(15.0), Some(0.0));
        assert_eq!(v.plan(0.05), None);
        v.wrote(-15.0);
        assert_eq!(v.applied(), -5.0);
        assert_eq!(v.plan(0.0), Some(-10.0));
    }

    #[test]
    fn manual_change_moves_the_base() {
        let mut v = VolumeTracker::new(-10.0, -65.0, 0.0, 0.0);
        v.wrote(-16.0);
        assert!(!v.observe(-16.05));
        assert!(v.observe(-20.0));
        assert_eq!(v.base(), -14.0);
        assert_eq!(v.plan(-6.0), None);
    }

    #[test]
    fn manual_change_to_max_keeps_base_in_range() {
        let mut v = VolumeTracker::new(-3.0, -65.0, 0.0, 0.0);
        v.wrote(-13.0);
        assert!(v.observe(0.0));
        assert_eq!(v.base(), 0.0);
    }

    #[test]
    fn coarse_devices_are_not_rewritten_every_tick() {
        let mut v = VolumeTracker::new(-10.0, -65.0, 0.0, 0.5);
        assert_eq!(v.plan(-0.2), None);
        assert_eq!(v.plan(-0.4), Some(-10.4));
        v.wrote(-10.2);
        assert_eq!(v.restore(), Some(-10.0));
    }

    #[test]
    fn zero_volume_stays_silent() {
        assert_eq!(VolumeTracker::new(-65.0, -65.0, 0.0, 0.0).plan(9.0), None);
    }

    #[test]
    fn recovery_only_undoes_our_own_shift() {
        assert_eq!(recovery(-10.0, -22.0, 20.0), Some(-10.0));
        assert_eq!(recovery(-10.0, -10.05, 20.0), None);
        assert_eq!(recovery(0.0, -50.0, 20.0), None);
        assert_eq!(recovery(f64::NAN, -10.0, 20.0), None);
    }
}
