//! Журнал исходной громкости: по нему следующий запуск исправит то,
//! что не успел вернуть аварийно завершённый процесс или закрытое приложение.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::volume;
use crate::trf;
use crate::config::write_atomic;
use crate::log_warn;

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    /// Предел нашей поправки: большее расхождение сделали не мы.
    max_shift_db: f64,
    /// Ключ устройства или сессии → громкость пользователя, дБ.
    base_db: BTreeMap<String, f64>,
}

pub struct Recovery {
    path: PathBuf,
    saved: Saved,
    dirty: bool,
}

impl Recovery {
    pub fn load(path: PathBuf) -> Self {
        let saved = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Self { path, saved, dirty: false }
    }

    /// Забирает запись и говорит, какую громкость вернуть (если надо).
    pub fn take(&mut self, key: &str, current: f64) -> Option<f64> {
        let base = self.saved.base_db.remove(key)?;
        self.dirty = true;
        volume::recovery(base, current, self.saved.max_shift_db)
    }

    pub fn remember(&mut self, key: &str, base: f64) {
        if self.saved.base_db.get(key) != Some(&base) {
            self.saved.base_db.insert(key.to_owned(), base);
            self.dirty = true;
        }
    }

    pub fn forget(&mut self, key: &str) {
        self.dirty |= self.saved.base_db.remove(key).is_some();
    }

    /// Не уменьшаем предел: старые записи могли появиться при большем.
    pub fn allow_shift(&mut self, db: f64) {
        if db > self.saved.max_shift_db {
            self.saved.max_shift_db = db;
            self.dirty = true;
        }
    }

    pub fn has_apps(&self) -> bool {
        self.saved.base_db.keys().any(|k| k.starts_with(super::apps::KEY_PREFIX))
    }

    pub fn flush(&mut self) {
        if !std::mem::take(&mut self.dirty) {
            return;
        }
        let result = if self.saved.base_db.is_empty() {
            self.saved.max_shift_db = 0.0;
            match std::fs::remove_file(&self.path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            }
        } else {
            serde_json::to_vec(&self.saved).map_err(Into::into).and_then(|b| write_atomic(&self.path, &b))
        };
        if let Err(e) = result {
            log_warn!("{}", trf!("журнал громкости не записан: {e}", "volume journal not written: {e}", "jurnalul de volum nu a fost scris: {e}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn survives_a_crash_and_cleans_up() {
        let path = std::env::temp_dir().join(format!("leveler-rec-{}.json", std::process::id()));
        let mut r = Recovery::load(path.clone());
        r.allow_shift(20.0);
        r.remember("device:x", -10.0);
        r.flush();

        let mut r = Recovery::load(path.clone());
        assert_eq!(r.take("device:y", -25.0), None);
        assert_eq!(r.take("device:x", -25.0), Some(-10.0));
        r.flush();
        assert!(!path.exists());
    }
}
