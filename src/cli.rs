//! Разбор аргументов и вывод в консоль родителя.

use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Console::{
    ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle,
};
use windows::core::w;

use crate::i18n::tr;
use crate::trf;

pub fn help() -> &'static str {
    tr(HELP_RU, HELP_EN, HELP_RO)
}

const HELP_RU: &str = "\
Leveler: автоматическое выравнивание громкости

  leveler                        открыть окно (или показать уже запущенное)
  leveler --minimized            запуститься в трее
  leveler --toggle               вкл/выкл; если не запущен, запустить включённым
  leveler --enable | --disable   включить или выключить
  leveler --profile <имя>        выбрать профиль
  leveler --status-json          статус одной строкой JSON
  leveler --quit                 завершить, вернув исходную громкость

  leveler --install-autostart    включить автозапуск
  leveler --uninstall-autostart  выключить автозапуск
  leveler --install-winrust      добавить виджет и команды в WinRust
  leveler --uninstall-winrust    убрать их
  leveler --uninstall            завершить и убрать автозапуск и моды WinRust

Коды возврата: 0 успех, 1 ошибка, 2 неверные аргументы.";

const HELP_EN: &str = "\
Leveler: automatic loudness leveling

  leveler                        open the window (or show the running copy)
  leveler --minimized            start in the tray
  leveler --toggle               on/off; starts Leveler turned on if it is not running
  leveler --enable | --disable   turn on or off
  leveler --profile <name>       choose a profile
  leveler --status-json          status as one line of JSON
  leveler --quit                 quit and restore the original volume

  leveler --install-autostart    enable autostart
  leveler --uninstall-autostart  disable autostart
  leveler --install-winrust      add the widget and commands to WinRust
  leveler --uninstall-winrust    remove them
  leveler --uninstall            quit, remove autostart and the WinRust mods

Exit codes: 0 success, 1 error, 2 invalid arguments.";

const HELP_RO: &str = "\
Leveler: egalizarea automată a volumului

  leveler                        deschide fereastra (sau arată copia pornită)
  leveler --minimized            pornește în zona de notificare
  leveler --toggle               pornit/oprit; dacă nu rulează, îl lansează pornit
  leveler --enable | --disable   pornește sau oprește
  leveler --profile <nume>       alege un profil
  leveler --status-json          starea pe un rând JSON
  leveler --quit                 închide și readuce volumul inițial

  leveler --install-autostart    activează pornirea automată
  leveler --uninstall-autostart  dezactivează pornirea automată
  leveler --install-winrust      adaugă widgetul și comenzile în WinRust
  leveler --uninstall-winrust    le elimină
  leveler --uninstall            închide, elimină pornirea automată și modurile WinRust

Coduri de ieșire: 0 succes, 1 eroare, 2 argumente greșite.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Запуститься (или показать окно запущенной копии).
    Run { minimized: bool, profile: Option<String> },
    SetProfile(String),
    Toggle,
    Enable(bool),
    StatusJson,
    Quit,
    Autostart(bool),
    WinRust(bool),
    Uninstall,
    Help,
    Version,
}

pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Action, String> {
    let mut minimized = false;
    let mut profile = None;
    let mut action = None;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let (name, inline) = match arg.split_once('=') {
            Some((n, v)) => (n.to_owned(), Some(v.to_owned())),
            None => (arg.clone(), None),
        };
        if inline.is_some() && name != "--profile" {
            return Err(trf!("неизвестный аргумент: {arg}", "unknown argument: {arg}", "argument necunoscut: {arg}"));
        }
        let next = match name.as_str() {
            "--minimized" => {
                minimized = true;
                continue;
            }
            "--profile" => {
                let value = inline.or_else(|| args.next()).filter(|v| !v.is_empty() && !v.starts_with("--"));
                profile = Some(value.ok_or_else(|| tr("после --profile нужно имя профиля", "--profile needs a profile name", "--profile are nevoie de numele profilului"))?);
                continue;
            }
            "--toggle" => Action::Toggle,
            "--enable" => Action::Enable(true),
            "--disable" => Action::Enable(false),
            "--status-json" => Action::StatusJson,
            "--quit" => Action::Quit,
            "--install-autostart" => Action::Autostart(true),
            "--uninstall-autostart" => Action::Autostart(false),
            "--install-winrust" => Action::WinRust(true),
            "--uninstall-winrust" => Action::WinRust(false),
            "--uninstall" => Action::Uninstall,
            "--help" | "-h" | "/?" => Action::Help,
            "--version" | "-V" => Action::Version,
            _ => return Err(trf!("неизвестный аргумент: {arg}", "unknown argument: {arg}", "argument necunoscut: {arg}")),
        };
        if action.replace(next).is_some() {
            return Err(tr("можно указать только одно действие", "only one action is allowed", "este permisă o singură acțiune").into());
        }
    }
    match (action, profile, minimized) {
        (Some(_), Some(_), _) => Err(tr("--profile нельзя сочетать с другим действием", "--profile cannot be combined with another action", "--profile nu poate fi combinat cu altă acțiune").into()),
        (Some(action), None, _) => Ok(action),
        (None, Some(profile), false) => Ok(Action::SetProfile(profile)),
        (None, profile, minimized) => Ok(Action::Run { minimized, profile }),
    }
}

/// Программа без своей консоли: подключаемся к той, из которой нас вызвали.
/// Перенаправленный вывод (`leveler --status-json > file`) не трогаем.
pub fn attach_console() {
    unsafe {
        let missing = |h| GetStdHandle(h).map_or(true, |h| h.is_invalid());
        if !missing(STD_OUTPUT_HANDLE) || AttachConsole(ATTACH_PARENT_PROCESS).is_err() {
            return;
        }
        for handle in [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            if missing(handle)
                && let Ok(console) = CreateFileW(
                    w!("CONOUT$"),
                    GENERIC_READ.0 | GENERIC_WRITE.0,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    None,
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    None,
                )
            {
                let _ = SetStdHandle(handle, console);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(args: &[&str]) -> Result<Action, String> {
        parse(args.iter().map(|s| (*s).to_owned()))
    }

    #[test]
    fn documented_flags() {
        assert_eq!(p(&[]), Ok(Action::Run { minimized: false, profile: None }));
        assert_eq!(p(&["--minimized"]), Ok(Action::Run { minimized: true, profile: None }));
        assert_eq!(p(&["--profile", "Late Night"]), Ok(Action::SetProfile("Late Night".into())));
        assert_eq!(p(&["--profile=movies"]), Ok(Action::SetProfile("movies".into())));
        assert_eq!(
            p(&["--minimized", "--profile", "movies"]),
            Ok(Action::Run { minimized: true, profile: Some("movies".into()) })
        );
        assert_eq!(p(&["--toggle"]), Ok(Action::Toggle));
        assert_eq!(p(&["--status-json"]), Ok(Action::StatusJson));
        assert_eq!(p(&["--install-autostart"]), Ok(Action::Autostart(true)));
        assert_eq!(p(&["--uninstall-autostart"]), Ok(Action::Autostart(false)));
    }

    #[test]
    fn mistakes_are_reported() {
        for bad in [&["--nope"][..], &["--profile"], &["--profile", "--toggle"], &["--toggle", "--quit"], &["--toggle=1"]] {
            assert!(p(bad).is_err(), "{bad:?}");
        }
    }
}
