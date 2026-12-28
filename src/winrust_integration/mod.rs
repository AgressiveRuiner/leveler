//! Адаптер WinRust. Ядро о нём не знает: сборка без feature `winrust` его не содержит.
//!
//! Моды WinRust (`%APPDATA%\WinRust\mods`) двух видов:
//! - `.rhai` работает в песочнице и не запускает программы, но читает свой
//!   файл настроек. Через него мы передаём текст виджета на панель;
//! - `.txt` запускает команды, на нём кнопки и горячая клавиша.
//!
//! Описание: https://github.com/HuhDept/WinRust/blob/main/mods/README.md

pub mod look;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToFileTime};

use crate::app::{State, Status};
use crate::config::{Config, write_atomic};
use crate::i18n::{profile_title, tr};
use crate::trf;

const WIDGET: &str = "leveler.rhai";
const COMMANDS: &str = "leveler-commands.txt";
const SETTINGS: &str = "leveler.ini";
/// По этой метке отличаем свои файлы от чужих с тем же именем.
const SETTINGS_MARK: &str = "written by Leveler";
const MARK: &str = "generated-by: leveler";

/// Сколько секунд виджет верит статусу, если программа внезапно исчезла.
const TTL_S: u64 = 60;
const RENEW: Duration = Duration::from_secs(30);

const WIDGET_SOURCE: &str = r#"// name: Leveler
// author: leveler
// description: shows the loudness leveler state on the bar
// generated-by: leveler

// Leveler writes `status` and `until` into this mod's settings file.
// Once `until` has passed, Leveler is gone and the widget hides.
widget "Leveler" 2.sec {
    let ends = setting("until", "")
    if ends != "" && now() < ends { setting("status", "") } else { "" }
}
"#;

pub struct WinRust {
    mods: PathBuf,
}

impl WinRust {
    /// `None`, если WinRust у этого пользователя не установлен.
    pub fn find() -> Option<Self> {
        let root = PathBuf::from(std::env::var_os("APPDATA")?).join("WinRust");
        root.is_dir().then(|| Self { mods: root.join("mods") })
    }

    fn file(&self, name: &str) -> PathBuf {
        self.mods.join(name)
    }

    fn settings(&self) -> PathBuf {
        self.mods.join("settings").join(SETTINGS)
    }

    pub fn installed(&self) -> bool {
        is_ours(&self.file(WIDGET))
    }

    pub fn install(&self, config: &Config, exe: &Path) -> io::Result<()> {
        let files = [(WIDGET, WIDGET_SOURCE.to_owned()), (COMMANDS, commands(config, exe))];
        for (name, _) in &files {
            let path = self.file(name);
            if path.exists() && !is_ours(&path) {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    trf!("{} создан не нами, не перезаписываю", "{} was not created by Leveler, not overwriting", "{} nu a fost creat de Leveler, nu îl suprascriu", path.display()),
                ));
            }
        }
        for (name, text) in files {
            let path = self.file(name);
            // Лишняя запись заставила бы WinRust перезагрузить мод.
            if fs::read_to_string(&path).ok().as_deref() != Some(&text) {
                write_atomic(&path, text.as_bytes())?;
            }
        }
        Ok(())
    }

    pub fn uninstall(&self) -> io::Result<()> {
        // Виджет могли удалить из магазина модов, а файл настроек остался.
        let mut paths = vec![self.file(COMMANDS)];
        let written = fs::read_to_string(self.settings()).is_ok_and(|t| t.contains(SETTINGS_MARK));
        if written || self.installed() {
            paths.push(self.settings());
        }
        paths.push(self.file(WIDGET));
        for path in paths {
            if path == self.settings() || is_ours(&path) {
                match fs::remove_file(&path) {
                    Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                    _ => {}
                }
            }
        }
        Ok(())
    }
}

fn is_ours(path: &Path) -> bool {
    fs::read_to_string(path).is_ok_and(|t| t.contains(MARK))
}

fn commands(config: &Config, exe: &Path) -> String {
    let exe = exe.display();
    let toggle = tr("Вкл / Выкл", "On / Off", "Pornit / Oprit");
    let settings = tr("Настройки", "Settings", "Setări");
    let mut out = format!(
        "# name: Leveler\n# author: leveler\n# description: loudness leveler commands\n# {MARK}\ncommand Leveler: {toggle} = \"{exe}\" --toggle\ncommand Leveler: {settings} = \"{exe}\"\n"
    );
    for (id, profile) in &config.profiles {
        // `=` и перевод строки сломали бы разбор строки мода.
        let title: String = profile_title(&profile.title).chars().filter(|c| !c.is_control() && *c != '=').collect();
        if id.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_') {
            out += &format!("command Leveler: {title} = \"{exe}\" --profile {id}\n");
        }
    }
    let hotkey = config.winrust.hotkey.trim();
    if !hotkey.is_empty() && hotkey.chars().all(|c| c.is_ascii_alphanumeric() || c == '+') {
        out += &format!("hotkey {hotkey} = \"{exe}\" --toggle\n");
    }
    out
}

/// Текст виджета; WinRust показывает не больше 40 знаков.
fn widget_text(s: &Status) -> String {
    let text = match s.state {
        State::Disabled => tr("🔈 выкл", "🔈 off", "🔈 oprit").to_owned(),
        State::NoDevice | State::Error => tr("🔇 нет звука", "🔇 no audio", "🔇 fără sunet").to_owned(),
        State::Idle | State::Active => {
            let title: String = s.profile_title.chars().filter(|c| !c.is_control()).collect();
            // Целые дБ: иначе файл переписывался бы при каждом колебании.
            trf!("🔊 {title} {:+.0} дБ", "🔊 {title} {:+.0} dB", "🔊 {title} {:+.0} dB", s.gain_db.round() + 0.0)
        }
    };
    text.chars().take(40).collect()
}

/// Время в формате функции `now()` языка модов.
fn local_time_after(secs: u64) -> String {
    let mut time = unsafe { GetLocalTime() };
    let mut file = FILETIME::default();
    unsafe {
        if SystemTimeToFileTime(&time, &mut file).is_ok() {
            let ticks = ((u64::from(file.dwHighDateTime) << 32) | u64::from(file.dwLowDateTime)) + secs * 10_000_000;
            file = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
            let mut later = SYSTEMTIME::default();
            if FileTimeToSystemTime(&file, &mut later).is_ok() {
                time = later;
            }
        }
    }
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        time.wYear, time.wMonth, time.wDay, time.wHour, time.wMinute, time.wSecond
    )
}

/// Передаёт статус виджету, пока тот установлен.
pub struct Bridge {
    target: Option<WinRust>,
    last: Option<(String, Instant)>,
}

impl Default for Bridge {
    fn default() -> Self {
        Self { target: WinRust::find(), last: None }
    }
}

impl Bridge {
    /// Обновляет путь к exe в командах, если программу перенесли.
    pub fn repair(&self, config: &Config) -> io::Result<()> {
        match &self.target {
            Some(w) if w.installed() => w.install(config, &std::env::current_exe()?),
            _ => Ok(()),
        }
    }

    pub fn publish(&mut self, status: &Status) -> io::Result<()> {
        let Some(target) = self.target.as_ref().filter(|w| w.installed()) else { return Ok(()) };
        let text = widget_text(status);
        if self.last.as_ref().is_some_and(|(t, at)| *t == text && at.elapsed() < RENEW) {
            return Ok(());
        }
        let body = format!("# leveler: written by Leveler\nstatus = {text}\nuntil = {}\n", local_time_after(TTL_S));
        write_atomic(&target.settings(), body.as_bytes())?;
        self.last = Some((text, Instant::now()));
        Ok(())
    }

    /// Прячет виджет сразу, не дожидаясь истечения срока.
    pub fn clear(&mut self) {
        if let Some(target) = self.target.as_ref().filter(|w| w.installed()) {
            let _ = write_atomic(&target.settings(), b"# leveler: written by Leveler\nstatus = \nuntil = \n");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Live;

    fn fixture(name: &str) -> WinRust {
        let mods = std::env::temp_dir().join(format!("leveler-wr-{name}-{}", std::process::id()));
        fs::create_dir_all(&mods).unwrap();
        WinRust { mods }
    }

    #[test]
    fn install_publish_uninstall_leaves_nothing() {
        let w = fixture("clean");
        let mods = w.mods.clone();
        w.install(&Config::default(), Path::new(r"C:\Program Files\Leveler\leveler.exe")).unwrap();
        let text = fs::read_to_string(w.file(COMMANDS)).unwrap();
        assert!(text.contains("hotkey Win+Shift+L = \"C:\\Program Files\\Leveler\\leveler.exe\" --toggle"));
        assert!(text.contains("--profile late-night"));

        let mut bridge = Bridge { target: Some(w), last: None };
        bridge.publish(&Status::new(&Config::default(), Live::default(), true)).unwrap();
        let ini = fs::read_to_string(mods.join("settings").join(SETTINGS)).unwrap();
        assert!(ini.contains("status = 🔊 Voice/Streams +0 dB"), "{ini}");
        bridge.clear();
        bridge.target.unwrap().uninstall().unwrap();
        assert_eq!(fs::read_dir(&mods).unwrap().filter(|e| e.as_ref().unwrap().path().is_file()).count(), 0);
        assert_eq!(fs::read_dir(mods.join("settings")).unwrap().count(), 0);
        fs::remove_dir_all(&mods).unwrap();
    }

    #[test]
    fn foreign_mod_with_our_name_is_untouched() {
        let w = fixture("foreign");
        fs::write(w.file(WIDGET), "// name: something else").unwrap();
        assert!(w.install(&Config::default(), Path::new("x.exe")).is_err());
        assert!(!w.file(COMMANDS).exists());
        w.uninstall().unwrap();
        assert!(w.file(WIDGET).exists());
        fs::remove_dir_all(&w.mods).unwrap();
    }

    #[test]
    fn widget_text_fits_and_time_sorts() {
        let mut c = Config::default();
        c.active_mut().title = "Очень длинное название профиля для панели".into();
        assert!(widget_text(&Status::new(&c, Live::default(), true)).chars().count() <= 40);
        assert!(local_time_after(0) < local_time_after(60));
        assert_eq!(local_time_after(0).len(), "2026-11-29 12:34:56".len());
    }
}
