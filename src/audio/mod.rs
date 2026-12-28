//! Измерение и регулировка громкости.

mod apps;
mod device;
pub mod engine;
pub mod leveler;
pub mod loudness;
pub mod recovery;
pub mod volume;

use serde::Serialize;

use leveler::Activity;
use loudness::Reading;

/// Итог одного шага для UI и `--status-json`.
#[derive(Clone, Debug, Default)]
pub struct Telemetry {
    pub reading: Option<Reading>,
    pub gain_db: f64,
    pub activity: Activity,
    pub idle: bool,
    pub apps: Vec<AppGain>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct AppGain {
    pub exe: String,
    pub gain_db: f64,
}
