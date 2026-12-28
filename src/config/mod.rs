//! Настройки в TOML: рядом с exe (portable) или в `%APPDATA%\Leveler`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::{fs, io};

use serde::{Deserialize, Serialize};

use crate::i18n::{Language, profile_title};
use crate::trf;

pub const FILE_NAME: &str = "leveler.toml";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    /// Общая громкость устройства, измерение в LUFS.
    #[default]
    Device,
    /// Громкость каждого приложения отдельно, измерение по пикам.
    Apps,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FilterMode {
    #[default]
    Off,
    /// Регулировать всё, кроме перечисленного.
    Blacklist,
    /// Регулировать только перечисленное.
    Whitelist,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LogLevel {
    Error,
    Warn,
    #[default]
    Info,
    Debug,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub title: String,
    pub target_lufs: f64,
    pub gate_lufs: f64,
    pub attack_ms: f64,
    pub release_ms: f64,
    /// Потолок пиков, dBFS.
    pub ceiling_db: f64,
    pub max_boost_db: f64,
    pub max_cut_db: f64,
    /// Отклонение от цели, на которое не реагируем.
    pub deadband_db: f64,
    pub max_rise_db_s: f64,
    pub max_fall_db_s: f64,
    pub window_ms: f64,
    pub tick_ms: u32,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            title: String::new(),
            target_lufs: -20.0,
            gate_lufs: -50.0,
            attack_ms: 100.0,
            release_ms: 2500.0,
            ceiling_db: -3.0,
            max_boost_db: 9.0,
            max_cut_db: 20.0,
            deadband_db: 1.5,
            max_rise_db_s: 6.0,
            max_fall_db_s: 60.0,
            window_ms: 2_500.0,
            tick_ms: 20,
        }
    }
}

impl Profile {
    fn sanitize(&mut self, id: &str) {
        let d = Self::default();
        let fix = |v: &mut f64, lo: f64, hi: f64, default: f64| {
            *v = if v.is_finite() { v.clamp(lo, hi) } else { default };
        };
        fix(&mut self.target_lufs, -50.0, -5.0, d.target_lufs);
        fix(&mut self.gate_lufs, -90.0, -20.0, d.gate_lufs);
        // Порог выше цели отключил бы выравнивание тихих мест целиком.
        self.gate_lufs = self.gate_lufs.min(self.target_lufs - 3.0);
        fix(&mut self.attack_ms, 5.0, 2_000.0, d.attack_ms);
        fix(&mut self.release_ms, 50.0, 30_000.0, d.release_ms);
        fix(&mut self.ceiling_db, -40.0, 0.0, d.ceiling_db);
        fix(&mut self.max_boost_db, 0.0, 20.0, d.max_boost_db);
        fix(&mut self.max_cut_db, 0.0, 40.0, d.max_cut_db);
        fix(&mut self.deadband_db, 0.0, 6.0, d.deadband_db);
        fix(&mut self.max_rise_db_s, 0.5, 60.0, d.max_rise_db_s);
        fix(&mut self.max_fall_db_s, 1.0, 300.0, d.max_fall_db_s);
        fix(&mut self.window_ms, 100.0, 10_000.0, d.window_ms);
        self.tick_ms = self.tick_ms.clamp(5, 100);
        if self.title.trim().is_empty() {
            self.title = id.to_owned();
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Apps {
    pub filter: FilterMode,
    /// Имена исполняемых файлов: `["game.exe", "discord.exe"]`.
    pub list: Vec<String>,
}

impl Apps {
    pub fn allows(&self, exe: &str) -> bool {
        let listed = self.list.iter().any(|n| {
            let n = n.trim();
            n.eq_ignore_ascii_case(exe) || exe.to_ascii_lowercase().strip_suffix(".exe") == Some(&n.to_ascii_lowercase())
        });
        match self.filter {
            FilterMode::Off => true,
            FilterMode::Blacklist => !listed,
            FilterMode::Whitelist => listed,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WinRust {
    /// Сочетание для вкл/выкл в WinRust; пустая строка отключает его.
    pub hotkey: String,
    /// Плитка в пустой ячейке быстрых настроек.
    pub tile: bool,
}

impl Default for WinRust {
    fn default() -> Self {
        Self { hotkey: "Win+Shift+L".into(), tile: true }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub enabled: bool,
    pub profile: String,
    pub mode: Mode,
    pub log_level: LogLevel,
    pub language: Language,
    pub apps: Apps,
    pub winrust: WinRust,
    pub profiles: BTreeMap<String, Profile>,
}

impl Default for Config {
    fn default() -> Self {
        let base = Profile::default;
        let profiles = [
            ("voice", Profile {
                title: "Voice/Streams".into(),
                target_lufs: -18.0,
                attack_ms: 80.0,
                release_ms: 1500.0,
                ..base()
            }),
            ("movies", Profile {
                title: "Movies".into(),
                window_ms: 4_000.0,
                target_lufs: -23.0,
                attack_ms: 150.0,
                release_ms: 4000.0,
                ceiling_db: -6.0,
                deadband_db: 2.0,
                max_rise_db_s: 3.0,
                ..base()
            }),
            ("late-night", Profile {
                title: "Late Night".into(),
                target_lufs: -30.0,
                gate_lufs: -60.0,
                attack_ms: 40.0,
                release_ms: 6000.0,
                ceiling_db: -14.0,
                max_boost_db: 6.0,
                max_cut_db: 30.0,
                max_rise_db_s: 2.0,
                max_fall_db_s: 120.0,
                ..base()
            }),
            ("low-latency", Profile {
                title: "Low Latency".into(),
                target_lufs: -18.0,
                attack_ms: 20.0,
                release_ms: 800.0,
                max_boost_db: 6.0,
                max_fall_db_s: 200.0,
                window_ms: 400.0,
                tick_ms: 10,
                ..base()
            }),
        ];
        Self {
            enabled: true,
            profile: "voice".into(),
            mode: Mode::default(),
            log_level: LogLevel::default(),
            language: Language::default(),
            apps: Apps::default(),
            winrust: WinRust::default(),
            profiles: profiles.into_iter().map(|(k, v)| (k.to_owned(), v)).collect(),
        }
    }
}

fn normalize(name: &str) -> String {
    name.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

fn merge(base: &mut toml::Table, over: toml::Table) {
    for (key, value) in over {
        match (base.get_mut(&key), value) {
            (Some(toml::Value::Table(b)), toml::Value::Table(o)) => merge(b, o),
            (_, value) => {
                base.insert(key, value);
            }
        }
    }
}

impl Config {
    /// Файл накладывается на встроенные значения, поэтому может быть неполным.
    pub fn parse(text: &str) -> Result<Self, String> {
        let user: toml::Table = text.trim_start_matches('\u{feff}').parse().map_err(|e| format!("{e}"))?;
        let mut merged = toml::Table::try_from(Self::default()).map_err(|e| e.to_string())?;
        merge(&mut merged, user);
        let mut config: Self = merged.try_into().map_err(|e| format!("{e}"))?;
        config.sanitize();
        Ok(config)
    }

    fn sanitize(&mut self) {
        for (id, profile) in &mut self.profiles {
            profile.sanitize(id);
        }
        self.profile = self.find_profile(&self.profile).unwrap_or_else(|| "voice".into());
    }

    /// Ищет профиль по id или названию без учёта регистра и знаков.
    pub fn find_profile(&self, name: &str) -> Option<String> {
        let wanted = normalize(name);
        if wanted.is_empty() {
            return None;
        }
        self.profiles
            .iter()
            .find(|(id, p)| [id, p.title.as_str(), profile_title(&p.title)].iter().any(|n| normalize(n) == wanted))
            .map(|(id, _)| id.clone())
    }

    pub fn active(&self) -> Profile {
        self.profiles.get(&self.profile).cloned().unwrap_or_default()
    }

    pub fn active_mut(&mut self) -> &mut Profile {
        self.profiles.entry(self.profile.clone()).or_default()
    }

    pub fn load(path: &Path) -> (Self, Option<String>) {
        match fs::read_to_string(path) {
            Ok(text) => match Self::parse(&text) {
                Ok(config) => (config, None),
                Err(error) => {
                    // Следующее сохранение затёрло бы правки пользователя.
                    let backup = path.with_extension("toml.bad");
                    let copied = fs::copy(path, &backup).is_ok();
                    let note = if copied { trf!(", копия: {}", ", copy: {}", ", copie: {}", backup.display()) } else { String::new() };
                    (Self::default(), Some(trf!("ошибка в {}: {error}{note}", "error in {}: {error}{note}", "eroare în {}: {error}{note}", path.display())))
                }
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => (Self::default(), None),
            Err(e) => (Self::default(), Some(trf!("не читается {}: {e}", "cannot read {}: {e}", "nu se poate citi {}: {e}", path.display()))),
        }
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let text = toml::to_string_pretty(self).map_err(io::Error::other)?;
        write_atomic(path, text.as_bytes())
    }
}

/// Пишет через временный файл: обрыв не оставит половину настроек.
pub fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".{}.tmp", std::process::id()));
    fs::write(&tmp, data)?;
    fs::rename(&tmp, path).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

/// Папка для настроек, состояния и логов.
pub fn data_dir() -> PathBuf {
    let exe_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_owned));
    if let Some(dir) = exe_dir.as_ref().filter(|d| d.join(FILE_NAME).is_file()) {
        return dir.clone();
    }
    std::env::var_os("APPDATA")
        .map(|p| PathBuf::from(p).join("Leveler"))
        .or(exe_dir)
        .unwrap_or_else(|| PathBuf::from("."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_file_keeps_builtin_values() {
        let c = Config::parse("\u{feff}profile = \"Late Night\"\n[profiles.movies]\ntarget_lufs = -25.0\n").unwrap();
        assert_eq!(c.profile, "late-night");
        assert_eq!(c.profiles["movies"].target_lufs, -25.0);
        assert_eq!(c.profiles["movies"].release_ms, 4000.0);
        assert_eq!(c.profiles.len(), 4);
    }

    #[test]
    fn integers_and_custom_profiles_work() {
        let c = Config::parse("profile = 'game'\n[profiles.game]\ntarget_lufs = -16\n").unwrap();
        assert_eq!(c.active().target_lufs, -16.0);
        assert_eq!(c.active().title, "game");
    }

    #[test]
    fn dangerous_values_are_clamped() {
        let c = Config::parse("[profiles.voice]\ntarget_lufs = 40.0\ngate_lufs = 0.0\nattack_ms = nan\ntick_ms = 0\n").unwrap();
        let p = &c.profiles["voice"];
        assert_eq!((p.target_lufs, p.gate_lufs, p.attack_ms, p.tick_ms), (-5.0, -20.0, 100.0, 5));
    }

    #[test]
    fn round_trip() {
        let c = Config::default();
        assert_eq!(Config::parse(&toml::to_string_pretty(&c).unwrap()).unwrap(), c);
    }

    #[test]
    fn language_is_optional_and_checked() {
        assert_eq!(Config::parse("enabled = true").unwrap().language, Language::Auto);
        assert_eq!(Config::parse("language = 'ro'").unwrap().language, Language::Ro);
        assert!(Config::parse("language = 'de'").is_err());
    }

    #[test]
    fn examples_are_valid_and_equal() {
        let ru = Config::parse(include_str!("../../leveler.example.toml")).unwrap();
        assert_eq!(Config::parse(include_str!("../../leveler.example.en.toml")).unwrap(), ru);
        assert_eq!(Config::parse(include_str!("../../leveler.example.ro.toml")).unwrap(), ru);
    }

    #[test]
    fn profile_names_are_forgiving() {
        let c = Config::default();
        for name in ["late-night", "Late Night", "LATENIGHT"] {
            assert_eq!(c.find_profile(name).as_deref(), Some("late-night"));
        }
        assert_eq!(c.find_profile("voice/streams").as_deref(), Some("voice"));
        assert_eq!(c.find_profile("nope"), None);
        assert_eq!(c.find_profile("--"), None);
    }

    #[test]
    fn broken_file_is_preserved() {
        let dir = std::env::temp_dir().join(format!("leveler-cfg-{}", std::process::id()));
        let path = dir.join(FILE_NAME);
        write_atomic(&path, b"enabled = maybe").unwrap();
        let (config, error) = Config::load(&path);
        assert_eq!(config, Config::default());
        assert!(error.is_some());
        assert_eq!(fs::read(dir.join("leveler.toml.bad")).unwrap(), b"enabled = maybe");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn app_filter() {
        let mut a = Apps { filter: FilterMode::Blacklist, list: vec!["Game.exe".into(), "discord".into()] };
        assert!(!a.allows("game.EXE") && !a.allows("Discord.exe") && a.allows("vlc.exe"));
        a.filter = FilterMode::Whitelist;
        assert!(a.allows("game.exe") && !a.allows("vlc.exe"));
        a.filter = FilterMode::Off;
        assert!(a.allows("vlc.exe"));
    }
}
