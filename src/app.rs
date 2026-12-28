//! Общее состояние потоков: настройки, статус, события остановки и пробуждения.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering::SeqCst};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use serde::Serialize;

use crate::audio::{AppGain, Telemetry};
use crate::audio::leveler::Activity;
use crate::config::{Config, FILE_NAME, Mode};
use crate::i18n::{self, profile_title, tr};
use crate::{log_info, log_warn, logging, trf};

/// Версия формата JSON: растёт только при несовместимых изменениях.
pub const STATUS_SCHEMA: u32 = 1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    #[default]
    Idle,
    Active,
    Disabled,
    NoDevice,
    Error,
}

#[derive(Clone, Debug, Default)]
pub struct Live {
    pub state: State,
    pub telemetry: Telemetry,
    pub device: String,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Status {
    pub schema: u32,
    pub running: bool,
    pub version: &'static str,
    pub pid: u32,
    pub enabled: bool,
    pub state: State,
    pub profile: String,
    pub profile_title: String,
    pub mode: Mode,
    pub target_lufs: f64,
    /// `null`, пока ничего не играет.
    pub loudness_lufs: Option<f64>,
    pub peak_dbfs: Option<f64>,
    pub gain_db: f64,
    pub limiting: bool,
    pub device: String,
    pub apps: Vec<AppGain>,
    pub error: Option<String>,
}

fn round1(v: f64) -> f64 {
    // `+ 0.0` убирает «-0.0».
    (v * 10.0).round() / 10.0 + 0.0
}

impl Status {
    pub fn new(config: &Config, live: Live, running: bool) -> Self {
        let profile = config.active();
        let t = live.telemetry;
        Self {
            schema: STATUS_SCHEMA,
            running,
            version: env!("CARGO_PKG_VERSION"),
            pid: if running { std::process::id() } else { 0 },
            enabled: config.enabled,
            state: live.state,
            profile: config.profile.clone(),
            profile_title: profile_title(&profile.title).to_owned(),
            mode: config.mode,
            target_lufs: profile.target_lufs,
            loudness_lufs: t.reading.map(|r| round1(r.loudness)),
            peak_dbfs: t.reading.map(|r| round1(r.peak)),
            gain_db: round1(t.gain_db),
            limiting: t.activity == Activity::Limiting,
            device: live.device,
            apps: t.apps.into_iter().map(|a| AppGain { gain_db: round1(a.gain_db), ..a }).collect(),
            error: live.error,
        }
    }

    pub fn json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|e| format!("{{\"error\":\"{e}\"}}"))
    }
}

pub struct Shared {
    pub dir: PathBuf,
    config: Mutex<Config>,
    live: Mutex<Live>,
    generation: AtomicU64,
    dirty: AtomicBool,
    stop: AtomicBool,
    signal: Mutex<bool>,
    wake: Condvar,
    file_time: Mutex<Option<SystemTime>>,
    /// Окно UI, 0 до его создания.
    pub hwnd: AtomicIsize,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    pub fn new(dir: PathBuf, config: Config) -> Self {
        let shared = Self {
            dir,
            config: Mutex::new(config),
            live: Mutex::default(),
            generation: AtomicU64::new(0),
            dirty: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            signal: Mutex::new(false),
            wake: Condvar::new(),
            file_time: Mutex::new(None),
            hwnd: AtomicIsize::new(0),
        };
        *lock(&shared.file_time) = shared.mtime();
        shared
    }

    pub fn config_path(&self) -> PathBuf {
        self.dir.join(FILE_NAME)
    }

    fn mtime(&self) -> Option<SystemTime> {
        std::fs::metadata(self.config_path()).and_then(|m| m.modified()).ok()
    }

    pub fn config(&self) -> Config {
        lock(&self.config).clone()
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(SeqCst)
    }

    /// Меняет настройки; на диск они попадут из `maintain`.
    pub fn update<R>(&self, change: impl FnOnce(&mut Config) -> R) -> R {
        let result = change(&mut lock(&self.config));
        self.dirty.store(true, SeqCst);
        self.generation.fetch_add(1, SeqCst);
        self.notify();
        result
    }

    pub fn set_profile(&self, name: &str) -> Result<(), String> {
        self.update(|c| {
            let id = c.find_profile(name).ok_or_else(|| {
                let known: Vec<_> = c.profiles.keys().map(String::as_str).collect();
                trf!("нет профиля «{name}», есть: {}", "no profile \"{name}\", available: {}", "nu există profilul „{name}”, disponibile: {}", known.join(", "))
            })?;
            c.profile = id;
            Ok(())
        })
    }

    pub fn save_now(&self) {
        if self.dirty.swap(false, SeqCst) {
            if let Err(e) = self.config().save(&self.config_path()) {
                log_warn!("{}", trf!("настройки не сохранены: {e}", "settings not saved: {e}", "setările nu au fost salvate: {e}"));
            }
            *lock(&self.file_time) = self.mtime();
        }
    }

    /// Раз в секунду: сохраняет свои изменения или подхватывает правки файла.
    pub fn maintain(&self) {
        if self.dirty.load(SeqCst) {
            self.save_now();
            return;
        }
        let now = self.mtime();
        if now.is_none() || now == *lock(&self.file_time) {
            return;
        }
        *lock(&self.file_time) = now;
        let (config, error) = Config::load(&self.config_path());
        if let Some(error) = error {
            log_warn!("{}", trf!("правка не применена, {error}", "edit not applied, {error}", "modificarea nu a fost aplicată, {error}"));
            return;
        }
        log_info!("{}", tr("настройки перечитаны", "settings reloaded", "setările au fost reîncărcate"));
        logging::set_level(config.log_level);
        i18n::set(config.language);
        *lock(&self.config) = config;
        self.generation.fetch_add(1, SeqCst);
        self.notify();
    }

    pub fn set_live(&self, live: Live) {
        *lock(&self.live) = live;
    }

    pub fn status(&self) -> Status {
        let live = lock(&self.live).clone();
        Status::new(&self.config(), live, true)
    }

    pub fn stopping(&self) -> bool {
        self.stop.load(SeqCst)
    }

    pub fn stop(&self) {
        self.stop.store(true, SeqCst);
        self.notify();
    }

    fn notify(&self) {
        *lock(&self.signal) = true;
        self.wake.notify_all();
    }

    /// Пауза аудиопотока, которую прерывают остановка и смена настроек.
    pub fn wait(&self, timeout: Option<Duration>) {
        let mut signaled = lock(&self.signal);
        if !*signaled {
            signaled = match timeout {
                Some(t) => self.wake.wait_timeout(signaled, t).unwrap_or_else(PoisonError::into_inner).0,
                None => self.wake.wait_while(signaled, |s| !*s).unwrap_or_else(PoisonError::into_inner),
            };
        }
        *signaled = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_json_has_a_stable_shape() {
        let v: serde_json::Value =
            serde_json::from_str(&Status::new(&Config::default(), Live::default(), false).json()).unwrap();
        assert_eq!(v["schema"], 1);
        assert_eq!(v["running"], false);
        assert_eq!(v["profile"], "voice");
        assert_eq!(v["mode"], "device");
        assert_eq!(v["state"], "idle");
        assert!(v["loudness_lufs"].is_null());
        assert_eq!(v["gain_db"].to_string(), "0.0");
    }

    #[test]
    fn external_edit_is_picked_up_and_broken_edit_is_ignored() {
        let dir = std::env::temp_dir().join(format!("leveler-app-{}", std::process::id()));
        let shared = Shared::new(dir.clone(), Config::default());
        shared.set_profile("Movies").unwrap();
        assert!(shared.set_profile("nope").is_err());
        shared.maintain();
        assert_eq!(Config::load(&shared.config_path()).0.profile, "movies");

        std::thread::sleep(Duration::from_millis(30));
        std::fs::write(shared.config_path(), "profile = 'late-night'").unwrap();
        shared.maintain();
        assert_eq!(shared.config().profile, "late-night");

        std::thread::sleep(Duration::from_millis(30));
        std::fs::write(shared.config_path(), "profile = ").unwrap();
        shared.maintain();
        assert_eq!(shared.config().profile, "late-night");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
