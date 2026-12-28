#![windows_subsystem = "windows"]

use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use leveler::app::{Live, Shared, Status};
use leveler::cli::{self, Action};
use leveler::config::{Config, FILE_NAME, data_dir};
use leveler::i18n::{self, tr};
use leveler::{audio, autostart, ipc, log_info, log_warn, logging, trf, ui};
use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow, MB_ICONERROR, MB_OK, MessageBoxW};
use windows::core::{HSTRING, w};

type Outcome = Result<(), String>;

fn main() -> ExitCode {
    i18n::set(load_config().0.language);
    let action = match cli::parse(std::env::args().skip(1)) {
        Ok(Action::Run { minimized, profile }) => return finish(run(minimized, profile, false), true),
        Ok(action) => action,
        Err(e) => {
            cli::attach_console();
            eprintln!("{e}\n\n{}", cli::help());
            return ExitCode::from(2);
        }
    };
    cli::attach_console();
    finish(perform(action), false)
}

fn finish(outcome: Outcome, gui: bool) -> ExitCode {
    let Err(e) = outcome else { return ExitCode::SUCCESS };
    if gui {
        unsafe { MessageBoxW(None, &HSTRING::from(e), w!("Leveler"), MB_OK | MB_ICONERROR) };
    } else {
        eprintln!("{e}");
    }
    ExitCode::FAILURE
}

/// `Ok(None)`: программа не запущена.
fn ask(command: &str) -> Result<Option<String>, String> {
    // Копия, которая только стартует, может ещё не открыть канал.
    let wait = if Instance::exists() { Duration::from_secs(3) } else { Duration::ZERO };
    let reply = ipc::send(&ipc::pipe_name(), command, wait).map_err(|e| trf!("нет связи с Leveler: {e}", "cannot reach Leveler: {e}", "nu se poate comunica cu Leveler: {e}"))?;
    if let Some(text) = &reply {
        let value: serde_json::Value = serde_json::from_str(text).map_err(|e| trf!("непонятный ответ: {e}", "unexpected reply: {e}", "răspuns neînțeles: {e}"))?;
        if value.get("schema").is_none() {
            return Err(value["error"].as_str().unwrap_or(tr("ошибка", "error", "eroare")).to_owned());
        }
    }
    Ok(reply)
}

fn load_config() -> (Config, std::path::PathBuf) {
    let path = data_dir().join(FILE_NAME);
    (Config::load(&path).0, path)
}

fn perform(action: Action) -> Outcome {
    match action {
        Action::Help => println!("{}", cli::help()),
        Action::Version => println!("leveler {}", env!("CARGO_PKG_VERSION")),
        Action::StatusJson => {
            let offline = || Status::new(&load_config().0, Live::default(), false).json();
            println!("{}", ask("status")?.unwrap_or_else(offline));
        }
        Action::Toggle => {
            if ask("toggle")?.is_none() {
                return run(true, None, true);
            }
        }
        Action::Enable(on) => {
            if ask(if on { "enable" } else { "disable" })?.is_none() {
                edit_config(|c| {
                    c.enabled = on;
                    Ok(())
                })?;
            }
        }
        Action::SetProfile(name) => {
            if ask(&format!("profile {name}"))?.is_none() {
                edit_config(|c| {
                    c.profile = c.find_profile(&name).ok_or_else(|| trf!("нет профиля «{name}»", "no profile \"{name}\"", "nu există profilul „{name}”"))?;
                    Ok(())
                })?;
            }
        }
        Action::Quit => quit()?,
        Action::Autostart(true) => println!("{}", trf!("Автозапуск включён: {}", "Autostart enabled: {}", "Pornirea automată este activată: {}", autostart::install()?.title())),
        Action::Autostart(false) => {
            autostart::uninstall()?;
            println!("{}", tr("Автозапуск выключен", "Autostart disabled", "Pornirea automată este dezactivată"));
        }
        Action::WinRust(on) => winrust(on)?,
        Action::Uninstall => uninstall()?,
        Action::Run { .. } => unreachable!("обработано в main"),
    }
    Ok(())
}

fn edit_config(change: impl FnOnce(&mut Config) -> Outcome) -> Outcome {
    let (mut config, path) = load_config();
    change(&mut config)?;
    config.save(&path).map_err(|e| trf!("настройки не сохранены: {e}", "settings not saved: {e}", "setările nu au fost salvate: {e}"))
}

/// Ждёт, пока копия вернёт громкость и закроется.
fn quit() -> Outcome {
    if ask("quit")?.is_none() {
        return Ok(());
    }
    let deadline = Instant::now() + Duration::from_secs(8);
    while Instance::exists() {
        if Instant::now() > deadline {
            return Err(tr("Leveler не завершился за 8 секунд", "Leveler did not quit within 8 seconds", "Leveler nu s-a închis în 8 secunde").into());
        }
        thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

/// Проходит все шаги, даже если один не удался.
fn uninstall() -> Outcome {
    let steps = [quit(), autostart::uninstall(), winrust_remove()];
    let errors: Vec<_> = steps.into_iter().filter_map(Result::err).collect();
    if errors.is_empty() {
        println!("{}", trf!("Готово. Настройки и логи остались в {}", "Done. Settings and logs remain in {}", "Gata. Setările și jurnalele au rămas în {}", data_dir().display()));
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}

#[cfg(feature = "winrust")]
fn winrust_remove() -> Outcome {
    use leveler::winrust_integration::WinRust;
    WinRust::find().map_or(Ok(()), |w| w.uninstall()).map_err(|e| format!("WinRust: {e}"))
}

#[cfg(not(feature = "winrust"))]
fn winrust_remove() -> Outcome {
    Ok(())
}

#[cfg(feature = "winrust")]
fn winrust(on: bool) -> Outcome {
    use leveler::winrust_integration::WinRust;
    if !on {
        winrust_remove()?;
        println!("{}", tr("Виджет и команды WinRust убраны", "WinRust widget and commands removed", "Widgetul și comenzile WinRust au fost eliminate"));
        return Ok(());
    }
    let target = WinRust::find().ok_or_else(|| tr("WinRust не найден в %APPDATA%\\WinRust", "WinRust not found in %APPDATA%\\WinRust", "WinRust nu a fost găsit în %APPDATA%\\WinRust"))?;
    std::env::current_exe()
        .and_then(|exe| target.install(&load_config().0, &exe))
        .map_err(|e| format!("WinRust: {e}"))?;
    println!("{}", tr("Виджет и команды добавлены. Откройте поиск WinRust (Alt+Space), чтобы он их загрузил", "Widget and commands added. Open WinRust search (Alt+Space) to load them", "Widgetul și comenzile au fost adăugate. Deschideți căutarea WinRust (Alt+Space) ca să le încarce"));
    Ok(())
}

#[cfg(not(feature = "winrust"))]
fn winrust(_: bool) -> Outcome {
    Err(tr("собрано без поддержки WinRust", "built without WinRust support", "compilat fără suport WinRust").into())
}

/// Замок единственной копии на сеанс пользователя.
struct Instance(HANDLE);

impl Instance {
    fn acquire() -> Option<Self> {
        unsafe {
            let handle = CreateMutexW(None, false, w!("Local\\Leveler.SingleInstance"));
            // Код ошибки читаем до любых других вызовов.
            let exists = GetLastError() == ERROR_ALREADY_EXISTS;
            let lock = Self(handle.ok()?);
            (!exists).then_some(lock)
        }
    }

    fn exists() -> bool {
        Self::acquire().is_none()
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn run(minimized: bool, profile: Option<String>, enable: bool) -> Outcome {
    let Some(_instance) = Instance::acquire() else {
        if let Some(name) = profile {
            ask(&format!("profile {name}"))?;
        }
        if enable {
            ask("enable")?;
        }
        if !minimized {
            // Разрешаем уже запущенной копии выйти на передний план.
            let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
            ask("show")?;
        }
        return Ok(());
    };

    let dir = data_dir();
    let path = dir.join(FILE_NAME);
    let first_run = !path.exists();
    let (config, problem) = Config::load(&path);
    logging::init(&dir, config.log_level);
    log_info!("{}", trf!("запуск {} из {}", "starting {} from {}", "pornire {} din {}", env!("CARGO_PKG_VERSION"), dir.display()));
    if let Some(problem) = problem {
        log_warn!("{problem}");
    }
    let shared = Arc::new(Shared::new(dir, config));
    if let Some(name) = profile {
        shared.set_profile(&name)?;
    }
    if first_run || enable {
        shared.update(|c| c.enabled |= enable);
    }

    let spawn = |name: &str, body: Box<dyn FnOnce() + Send>| {
        thread::Builder::new().name(name.into()).spawn(body).map_err(|e| trf!("поток {name}: {e}", "thread {name}: {e}", "firul {name}: {e}"))
    };
    let s = shared.clone();
    let engine = spawn("audio", Box::new(move || audio::engine::run(&s)))?;
    let s = shared.clone();
    let keeper = spawn("maintenance", Box::new(move || maintenance(&s)))?;
    let s = shared.clone();
    spawn("ipc", Box::new(move || {
        ipc::serve(&ipc::pipe_name(), |line| ipc::dispatch(&s, line, |what| ui::request(&s, what)));
    }))?;

    let threads = Mutex::new(vec![engine, keeper]);
    let s = shared.clone();
    let on_exit = move || {
        s.stop();
        let deadline = Instant::now() + Duration::from_secs(4);
        // drain: при завершении сеанса Windows вызов может повториться.
        for handle in threads.lock().map(|mut t| std::mem::take(&mut *t)).unwrap_or_default() {
            handle.thread().unpark();
            while !handle.is_finished() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            if !handle.is_finished() {
                log_warn!("{}", trf!("поток {:?} не остановился вовремя", "thread {:?} did not stop in time", "firul {:?} nu s-a oprit la timp", handle.thread().name()));
            }
        }
        log_info!("{}", tr("завершение", "shutting down", "închidere"));
    };
    ui::run(shared, minimized, Box::new(on_exit)).map_err(|e| trf!("окно не создано: {e}", "window not created: {e}", "fereastra nu a fost creată: {e}"))
}

/// Раз в секунду: сохранение настроек, перечитывание файла, мост к WinRust.
fn maintenance(shared: &Shared) {
    autostart::repair();
    #[cfg(feature = "winrust")]
    let (mut bridge, mut seen) = (leveler::winrust_integration::Bridge::default(), None);
    while !shared.stopping() {
        shared.maintain();
        #[cfg(feature = "winrust")]
        {
            let generation = Some(shared.generation());
            let mut result = bridge.publish(&shared.status());
            if seen != generation {
                seen = generation;
                result = result.and(bridge.repair(&shared.config()));
            }
            if let Err(e) = result {
                log_warn!("WinRust: {e}");
            }
        }
        thread::park_timeout(Duration::from_secs(1));
    }
    #[cfg(feature = "winrust")]
    bridge.clear();
    shared.save_now();
}
