//! Команды запущенной копии через named pipe: строка туда, строка JSON обратно.
//!
//! Имя содержит номер сеанса Windows, поэтому пользователи не мешают друг другу.
//! Права по умолчанию разрешают запись только владельцу, сеть отключена.

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::windows::io::FromRawHandle;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED};
use windows::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::core::HSTRING;

use crate::app::Shared;
use crate::i18n::tr;
use crate::{log_warn, trf};

const MAX_LINE: u64 = 4096;

pub fn pipe_name() -> String {
    let mut session = 0;
    let _ = unsafe { ProcessIdToSessionId(std::process::id(), &mut session) };
    format!(r"\\.\pipe\leveler-{session}")
}

/// Обслуживает клиентов по одному до завершения процесса.
pub fn serve(name: &str, handle: impl Fn(&str) -> String) {
    loop {
        if let Err(e) = serve_one(name, &handle) {
            log_warn!("{}", trf!("канал команд: {e}", "command pipe: {e}", "canal de comenzi: {e}"));
            std::thread::sleep(Duration::from_secs(1));
        }
    }
}

fn serve_one(name: &str, handle: &impl Fn(&str) -> String) -> io::Result<()> {
    let pipe = unsafe {
        CreateNamedPipeW(
            &HSTRING::from(name),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            16 * 1024,
            4096,
            0,
            None,
        )
    };
    if pipe.is_invalid() {
        return Err(io::Error::last_os_error());
    }
    // File закроет дескриптор на любом пути выхода.
    let mut file = unsafe { File::from_raw_handle(pipe.0) };
    if let Err(e) = unsafe { ConnectNamedPipe(pipe, None) }
        && e.code() != ERROR_PIPE_CONNECTED.to_hresult()
    {
        return Err(e.into());
    }
    let mut line = String::new();
    // Клиент, который отвалился на полпути, для сервера не ошибка.
    if BufReader::new((&file).take(MAX_LINE)).read_line(&mut line).is_ok() {
        let reply = handle(line.trim());
        if file.write_all(format!("{reply}\n").as_bytes()).is_ok() {
            // Ждёт, пока клиент дочитает ответ.
            let _ = file.sync_all();
        }
    }
    Ok(())
}

/// `Ok(None)`: никто не слушает, то есть программа не запущена.
pub fn send(name: &str, command: &str, wait: Duration) -> io::Result<Option<String>> {
    let deadline = Instant::now() + wait;
    let mut pipe = loop {
        match OpenOptions::new().read(true).write(true).open(name) {
            Ok(pipe) => break pipe,
            Err(e) => {
                let busy = e.raw_os_error() == Some(ERROR_PIPE_BUSY.0 as i32);
                let missing = e.kind() == io::ErrorKind::NotFound;
                if !busy && !missing {
                    return Err(e);
                }
                if Instant::now() >= deadline {
                    return if missing { Ok(None) } else { Err(e) };
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    };
    pipe.write_all(format!("{command}\n").as_bytes())?;
    let mut reply = String::new();
    BufReader::new(pipe).read_line(&mut reply)?;
    Ok(Some(reply.trim().to_owned()))
}

fn error_json(text: &str) -> String {
    serde_json::json!({ "error": text }).to_string()
}

/// Выполняет команду и отвечает новым статусом.
pub fn dispatch(shared: &Shared, line: &str, ui: impl Fn(UiRequest)) -> String {
    let (command, argument) = line.split_once(' ').unwrap_or((line, ""));
    match command {
        "status" => {}
        "toggle" => shared.update(|c| c.enabled = !c.enabled),
        "enable" => shared.update(|c| c.enabled = true),
        "disable" => shared.update(|c| c.enabled = false),
        "profile" => {
            if let Err(e) = shared.set_profile(argument) {
                return error_json(&e);
            }
        }
        "show" => ui(UiRequest::Show),
        "quit" => ui(UiRequest::Quit),
        _ => return error_json(tr("неизвестная команда", "unknown command", "comandă necunoscută")),
    }
    shared.status().json()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiRequest {
    Show,
    Quit,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn round_trip_over_a_real_pipe() {
        let name = format!(r"\\.\pipe\leveler-test-{}", std::process::id());
        assert!(send(&name, "status", Duration::ZERO).unwrap().is_none());
        let server = name.clone();
        std::thread::spawn(move || {
            let shared = Shared::new(std::env::temp_dir().join("leveler-ipc-none"), Config::default());
            serve(&server, |line| dispatch(&shared, line, |_| {}));
        });
        let ask = |c: &str| -> serde_json::Value {
            serde_json::from_str(&send(&name, c, Duration::from_secs(5)).unwrap().unwrap()).unwrap()
        };
        assert_eq!(ask("status")["enabled"], true);
        assert_eq!(ask("toggle")["enabled"], false);
        assert_eq!(ask("profile Late Night")["profile"], "late-night");
        assert!(ask("profile нет такого")["error"].is_string());
        assert!(ask("format c:")["error"].is_string());
    }
}
