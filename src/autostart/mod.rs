//! Автозапуск текущего пользователя без прав администратора:
//! Task Scheduler, а если он запрещён, ключ `Run` в HKCU.

use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{
    CloseHandle, ERROR_FILE_NOT_FOUND, HANDLE, HLOCAL, LocalFree, RPC_E_CHANGED_MODE, WIN32_ERROR,
};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
};
use windows::Win32::System::TaskScheduler::{
    ITaskFolder, ITaskService, TASK_CREATE_OR_UPDATE, TASK_LOGON_INTERACTIVE_TOKEN, TaskScheduler,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{BSTR, Error, HSTRING, PCWSTR, PWSTR, Result, w};

use crate::i18n::tr;
use crate::{log_info, log_warn, trf};

const RUN_KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const RUN_VALUE: PCWSTR = w!("Leveler");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    TaskScheduler,
    RunKey,
}

impl Method {
    pub fn title(self) -> &'static str {
        match self {
            Self::TaskScheduler => tr("Планировщик заданий", "Task Scheduler", "Planificatorul de activități"),
            Self::RunKey => tr(r"реестр HKCU\...\Run", r"registry HKCU\...\Run", r"registrul HKCU\...\Run"),
        }
    }
}

struct Com(bool);

impl Com {
    fn init() -> Result<Self> {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        // Поток уже настроен иначе: COM работает, но закрывать его не нам.
        if hr == RPC_E_CHANGED_MODE {
            return Ok(Self(false));
        }
        hr.ok().map(|()| Self(true))
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

fn user_sid() -> Result<String> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        // u64 даёт выравнивание, нужное TOKEN_USER.
        let mut buf = [0u64; 32];
        let mut len = 0;
        let info = GetTokenInformation(token, TokenUser, Some(buf.as_mut_ptr().cast()), 256, &mut len);
        let _ = CloseHandle(token);
        info?;
        let user = &*buf.as_ptr().cast::<TOKEN_USER>();
        let mut raw = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut raw)?;
        let sid = raw.to_string().unwrap_or_default();
        LocalFree(Some(HLOCAL(raw.0.cast())));
        Ok(sid)
    }
}

/// Имена заданий общие для всех пользователей, поэтому добавляем свой номер.
fn task_name(sid: &str) -> String {
    format!("Leveler-{}", sid.rsplit('-').next().unwrap_or("user"))
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn xml_unescape(s: &str) -> String {
    s.replace("&quot;", "\"").replace("&apos;", "'").replace("&gt;", ">").replace("&lt;", "<").replace("&amp;", "&")
}

fn task_xml(exe: &str, sid: &str) -> String {
    let exe = xml_escape(exe);
    let description = tr("Leveler: выравнивание громкости при входе в систему", "Leveler: loudness leveling at sign-in", "Leveler: egalizarea volumului la conectare");
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>{description}</Description></RegistrationInfo>
  <Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{sid}</UserId></LogonTrigger></Triggers>
  <Principals><Principal id="Author"><UserId>{sid}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>6</Priority>
  </Settings>
  <Actions Context="Author"><Exec><Command>{exe}</Command><Arguments>--minimized</Arguments></Exec></Actions>
</Task>"#
    )
}

fn command_from_xml(xml: &str) -> Option<PathBuf> {
    let start = xml.find("<Command>")? + "<Command>".len();
    let end = start + xml[start..].find("</Command>")?;
    Some(PathBuf::from(xml_unescape(&xml[start..end])))
}

fn root_folder() -> Result<ITaskFolder> {
    unsafe {
        let service: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        let empty = VARIANT::default();
        service.Connect(&empty, &empty, &empty, &empty)?;
        service.GetFolder(&BSTR::from("\\"))
    }
}

fn is_missing(e: &Error) -> bool {
    e.code() == ERROR_FILE_NOT_FOUND.to_hresult()
}

fn task_install(exe: &Path) -> Result<()> {
    let sid = user_sid()?;
    let xml = task_xml(&exe.to_string_lossy(), &sid);
    let empty = VARIANT::default();
    unsafe {
        root_folder()?.RegisterTask(
            &BSTR::from(task_name(&sid)),
            &BSTR::from(xml),
            TASK_CREATE_OR_UPDATE.0,
            &empty,
            &empty,
            TASK_LOGON_INTERACTIVE_TOKEN,
            &empty,
        )?;
    }
    Ok(())
}

fn task_command() -> Result<Option<PathBuf>> {
    let name = BSTR::from(task_name(&user_sid()?));
    match unsafe { root_folder()?.GetTask(&name).and_then(|t| t.Xml()) } {
        Ok(xml) => Ok(Some(command_from_xml(&String::from_utf16_lossy(&xml)).unwrap_or_default())),
        Err(e) if is_missing(&e) => Ok(None),
        Err(e) => Err(e),
    }
}

fn task_remove() -> Result<()> {
    let name = BSTR::from(task_name(&user_sid()?));
    match unsafe { root_folder()?.DeleteTask(&name, 0) } {
        Err(e) if !is_missing(&e) => Err(e),
        _ => Ok(()),
    }
}

fn check(code: WIN32_ERROR) -> Result<()> {
    if code.is_ok() { Ok(()) } else { Err(Error::from_hresult(code.to_hresult())) }
}

fn run_install(exe: &Path) -> Result<()> {
    let value = HSTRING::from(format!("\"{}\" --minimized", exe.display()));
    let bytes = ((value.len() + 1) * 2) as u32;
    check(unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE, REG_SZ.0, Some(value.as_ptr().cast()), bytes) })
}

fn run_command() -> Option<PathBuf> {
    let mut buf = [0u16; 1024];
    let mut size = (buf.len() * 2) as u32;
    let code = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            RUN_KEY,
            RUN_VALUE,
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    check(code).ok()?;
    let text = String::from_utf16_lossy(&buf[..(size as usize / 2).min(buf.len())]);
    let text = text.trim_end_matches('\0');
    text.strip_prefix('"').and_then(|t| t.split('"').next()).or(Some(text)).map(PathBuf::from)
}

fn run_remove() -> Result<()> {
    let code = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE) };
    if code == ERROR_FILE_NOT_FOUND { Ok(()) } else { check(code) }
}

/// Включён ли автозапуск, каким способом и на какой exe указывает.
pub fn status() -> Option<(Method, PathBuf)> {
    let _com = Com::init().ok()?;
    match task_command() {
        Ok(Some(path)) => return Some((Method::TaskScheduler, path)),
        Ok(None) => {}
        Err(e) => log_warn!("{}", trf!("планировщик недоступен: {e}", "Task Scheduler unavailable: {e}", "Planificatorul de activități este indisponibil: {e}")),
    }
    run_command().map(|p| (Method::RunKey, p))
}

pub fn install() -> std::result::Result<Method, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let _com = Com::init().map_err(|e| e.to_string())?;
    let method = match task_install(&exe) {
        Ok(()) => {
            // Не оставляем второй способ: программа стартовала бы дважды.
            let _ = run_remove();
            Method::TaskScheduler
        }
        Err(task) => {
            log_warn!("{}", trf!("планировщик отказал ({task}), использую реестр", "Task Scheduler refused ({task}), using the registry", "Planificatorul a refuzat ({task}), folosesc registrul"));
            run_install(&exe).map_err(|run| trf!("планировщик: {task}; реестр: {run}", "Task Scheduler: {task}; registry: {run}", "planificator: {task}; registru: {run}"))?;
            Method::RunKey
        }
    };
    log_info!("{}", trf!("автозапуск включён: {}", "autostart enabled: {}", "pornire automată activată: {}", method.title()));
    Ok(method)
}

/// Убирает оба способа, даже если один из них сломан.
pub fn uninstall() -> std::result::Result<(), String> {
    let _com = Com::init().map_err(|e| e.to_string())?;
    let errors: Vec<_> = [(Method::TaskScheduler, task_remove()), (Method::RunKey, run_remove())]
        .into_iter()
        .filter_map(|(method, r)| r.err().map(|e| format!("{}: {e}", method.title())))
        .collect();
    if errors.is_empty() {
        log_info!("{}", tr("автозапуск выключен", "autostart disabled", "pornire automată dezactivată"));
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

/// Если exe перенесли, запись автозапуска указывает в пустоту.
pub fn repair() {
    let Ok(exe) = std::env::current_exe() else { return };
    if let Some((_, path)) = status()
        && path != exe
        && !path.exists()
    {
        log_info!("{}", trf!("автозапуск указывал на {}, обновляю", "autostart pointed to {}, updating", "pornirea automată indica {}, actualizez", path.display()));
        if let Err(e) = install() {
            log_warn!("{}", trf!("автозапуск не обновлён: {e}", "autostart not updated: {e}", "pornirea automată nu a fost actualizată: {e}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_survives_special_characters() {
        let path = r"C:\R&D <x>\it's\leveler.exe";
        let xml = task_xml(path, "S-1-5-21-1-2-3-1001");
        assert_eq!(command_from_xml(&xml), Some(PathBuf::from(path)));
        assert!(xml.contains("LeastPrivilege") && xml.contains("--minimized"));
        assert_eq!(task_name("S-1-5-21-1-2-3-1001"), "Leveler-1001");
    }

    #[test]
    fn current_user_has_a_sid() {
        assert!(user_sid().unwrap().starts_with("S-1-"));
    }
}
