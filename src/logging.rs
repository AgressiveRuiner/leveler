//! Журнал в файл с уровнями и ротацией.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use windows::Win32::System::SystemInformation::GetLocalTime;

use crate::config::LogLevel;
use crate::trf;

const MAX_BYTES: u64 = 512 * 1024;
const KEEP: u32 = 2;

struct Logger {
    path: PathBuf,
    file: Option<File>,
    size: u64,
    level: LogLevel,
}

static LOGGER: Mutex<Option<Logger>> = Mutex::new(None);

impl Logger {
    fn open(path: PathBuf, level: LogLevel) -> Self {
        let _ = path.parent().map(fs::create_dir_all);
        let file = OpenOptions::new().create(true).append(true).open(&path).ok();
        let size = file.as_ref().and_then(|f| f.metadata().ok()).map_or(0, |m| m.len());
        Self { path, file, size, level }
    }

    fn write(&mut self, line: &str) {
        if self.size + line.len() as u64 > MAX_BYTES {
            self.file = None;
            rotate(&self.path);
            *self = Self::open(std::mem::take(&mut self.path), self.level);
        }
        if let Some(file) = &mut self.file
            && file.write_all(line.as_bytes()).is_ok()
        {
            self.size += line.len() as u64;
        }
    }
}

fn numbered(path: &Path, n: u32) -> PathBuf {
    path.with_extension(format!("log.{n}"))
}

fn rotate(path: &Path) {
    for n in (1..KEEP).rev() {
        let _ = fs::rename(numbered(path, n), numbered(path, n + 1));
    }
    let _ = fs::rename(path, numbered(path, 1));
}

pub fn init(dir: &Path, level: LogLevel) {
    *LOGGER.lock().unwrap() = Some(Logger::open(dir.join("leveler.log"), level));
    std::panic::set_hook(Box::new(|info| write(LogLevel::Error, &trf!("паника: {info}", "panic: {info}", "panică: {info}"))));
}

pub fn set_level(level: LogLevel) {
    if let Some(logger) = LOGGER.lock().unwrap().as_mut() {
        logger.level = level;
    }
}

pub fn write(level: LogLevel, text: &str) {
    // try_lock: паника внутри самого журнала не должна всё подвесить.
    let Ok(mut guard) = LOGGER.try_lock().or_else(|_| {
        std::thread::sleep(std::time::Duration::from_millis(5));
        LOGGER.try_lock()
    }) else {
        return;
    };
    if let Some(logger) = guard.as_mut().filter(|l| level <= l.level) {
        let t = unsafe { GetLocalTime() };
        logger.write(&format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03} {level:<5?} {text}\n",
            t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds
        ));
    }
}

#[macro_export]
macro_rules! log_warn { ($($t:tt)*) => { $crate::logging::write($crate::config::LogLevel::Warn, &format!($($t)*)) } }
#[macro_export]
macro_rules! log_info { ($($t:tt)*) => { $crate::logging::write($crate::config::LogLevel::Info, &format!($($t)*)) } }
#[macro_export]
macro_rules! log_debug { ($($t:tt)*) => { $crate::logging::write($crate::config::LogLevel::Debug, &format!($($t)*)) } }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotates_and_keeps_a_bounded_number_of_files() {
        let dir = std::env::temp_dir().join(format!("leveler-log-{}", std::process::id()));
        let mut logger = Logger::open(dir.join("leveler.log"), LogLevel::Info);
        let line = "x".repeat(200 * 1024);
        for _ in 0..12 {
            logger.write(&line);
        }
        drop(logger);
        let files: Vec<_> = fs::read_dir(&dir).unwrap().map(|e| e.unwrap()).collect();
        assert_eq!(files.len(), 1 + KEEP as usize);
        assert!(files.iter().all(|f| f.metadata().unwrap().len() <= MAX_BYTES));
        fs::remove_dir_all(&dir).unwrap();
    }
}
