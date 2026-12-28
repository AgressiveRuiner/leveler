//! Режим приложений: у каждой аудиосессии своя громкость.

use windows::Win32::Foundation::{CloseHandle, S_OK};
use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::CLSCTX_ALL;
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::core::{Interface, PWSTR, Result};

use super::device::{EVENT_CONTEXT, take_string};
use super::leveler::Leveler;
use super::loudness::{PeakLoudness, SILENCE_DB, amp_to_db, db_to_amp};
use super::recovery::Recovery;
use super::volume::VolumeTracker;
use super::{AppGain, Telemetry};
use crate::trf;
use crate::config::{Apps, Profile};
use crate::{log_debug, log_info};

pub const KEY_PREFIX: &str = "app:";
const MIN_DB: f64 = -60.0;

fn exe_name(pid: u32) -> Option<String> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(process);
        ok.ok()?;
        String::from_utf16_lossy(&buf[..len as usize]).rsplit('\\').next().map(str::to_owned)
    }
}

fn read_db(volume: &ISimpleAudioVolume) -> Result<f64> {
    Ok(amp_to_db(f64::from(unsafe { volume.GetMasterVolume()? })).max(MIN_DB))
}

fn write_db(volume: &ISimpleAudioVolume, db: f64) -> Result<()> {
    unsafe { volume.SetMasterVolume(db_to_amp(db).clamp(0.0, 1.0) as f32, &EVENT_CONTEXT) }
}

struct Session {
    /// Уникален для запущенной сессии.
    instance: String,
    /// Одинаков при каждом запуске приложения: под ним Windows хранит громкость.
    key: String,
    exe: String,
    control: IAudioSessionControl2,
    volume: ISimpleAudioVolume,
    meter: IAudioMeterInformation,
    tracker: VolumeTracker,
    leveler: Leveler,
    loudness: PeakLoudness,
}

impl Session {
    fn restore(&mut self) -> Result<()> {
        self.tracker.observe(read_db(&self.volume)?);
        match self.tracker.restore() {
            Some(base) => write_db(&self.volume, base),
            None => Ok(()),
        }
    }
}

pub struct AppsBackend {
    manager: IAudioSessionManager2,
    sessions: Vec<Session>,
    silent: f64,
}

impl AppsBackend {
    pub fn open(device: &IMMDevice) -> Result<Self> {
        let manager = unsafe { device.Activate(CLSCTX_ALL, None)? };
        Ok(Self { manager, sessions: Vec::new(), silent: 0.0 })
    }

    /// Живые сессии чужих приложений.
    fn enumerate(&self) -> Result<Vec<(String, IAudioSessionControl2)>> {
        let mut found = Vec::new();
        unsafe {
            let list = self.manager.GetSessionEnumerator()?;
            for i in 0..list.GetCount()? {
                // Сессия могла исчезнуть между вызовами, это не ошибка.
                let Ok(control) = list.GetSession(i).and_then(|c| c.cast::<IAudioSessionControl2>()) else { continue };
                let expired = control.GetState().is_ok_and(|s| s == AudioSessionStateExpired);
                if expired || control.IsSystemSoundsSession() == S_OK {
                    continue;
                }
                if let Ok(id) = control.GetSessionInstanceIdentifier() {
                    found.push((take_string(id), control));
                }
            }
        }
        Ok(found)
    }

    /// Возвращает громкость приложениям, которые закрылись раньше, чем мы успели.
    pub fn recover(&self, recovery: &mut Recovery) -> Result<()> {
        for (_, control) in self.enumerate()? {
            let Ok(key) = session_key(&control) else { continue };
            let volume: ISimpleAudioVolume = control.cast()?;
            if let Some(base) = recovery.take(&key, read_db(&volume)?) {
                write_db(&volume, base)?;
            }
        }
        Ok(())
    }

    pub fn refresh(&mut self, filter: &Apps, recovery: &mut Recovery) -> Result<()> {
        let mut found = self.enumerate()?;
        let mut i = 0;
        while i < self.sessions.len() {
            let session = &self.sessions[i];
            let alive = found.iter().position(|(id, _)| *id == session.instance);
            if let Some(at) = alive {
                found.swap_remove(at);
            }
            if alive.is_some() && filter.allows(&session.exe) {
                recovery.remember(&session.key, session.tracker.base());
                i += 1;
                continue;
            }
            let mut gone = self.sessions.swap_remove(i);
            log_debug!("{}", trf!("{}: сессия отпущена", "{}: session released", "{}: sesiune eliberată", gone.exe));
            // Для закрытого приложения запись остаётся: Windows могла
            // сохранить сниженную громкость, проверим при новом запуске.
            if gone.restore().is_ok() && alive.is_some() {
                recovery.forget(&gone.key);
            }
        }
        for (instance, control) in found {
            match Self::adopt(instance, control, filter, recovery) {
                Ok(Some(session)) => {
                    log_debug!("{}", trf!("{}: сессия под управлением", "{}: session under control", "{}: sesiune preluată", session.exe));
                    self.sessions.push(session);
                }
                Ok(None) => {}
                Err(e) => log_debug!("{}", trf!("сессия пропущена: {e}", "session skipped: {e}", "sesiune omisă: {e}")),
            }
        }
        Ok(())
    }

    fn adopt(
        instance: String,
        control: IAudioSessionControl2,
        filter: &Apps,
        recovery: &mut Recovery,
    ) -> Result<Option<Session>> {
        let pid = unsafe { control.GetProcessId()? };
        let Some(exe) = exe_name(pid).filter(|_| pid != std::process::id()) else { return Ok(None) };
        let volume: ISimpleAudioVolume = control.cast()?;
        let key = session_key(&control)?;
        let mut current = read_db(&volume)?;
        if let Some(base) = recovery.take(&key, current) {
            log_info!("{}", trf!("{exe}: возвращаю громкость {current:.1} → {base:.1} дБ", "{exe}: restoring volume {current:.1} → {base:.1} dB", "{exe}: readuc volumul {current:.1} → {base:.1} dB"));
            write_db(&volume, base)?;
            current = read_db(&volume)?;
        }
        if !filter.allows(&exe) {
            return Ok(None);
        }
        let tracker = VolumeTracker::new(current, MIN_DB, 0.0, 0.0);
        recovery.remember(&key, tracker.base());
        Ok(Some(Session {
            instance,
            key,
            exe,
            meter: control.cast()?,
            control,
            volume,
            tracker,
            leveler: Leveler::default(),
            loudness: PeakLoudness::default(),
        }))
    }

    pub fn tick(&mut self, p: &Profile, dt: f64) -> Result<Telemetry> {
        let mut out = Telemetry::default();
        let mut loudest = SILENCE_DB;
        for s in &mut self.sessions {
            // Ошибка одной сессии (приложение закрылось) не мешает остальным.
            let Ok(peak) = (unsafe { s.meter.GetPeakValue() }) else { continue };
            let reading = s.loudness.push(f64::from(peak), dt, p);
            let Ok(current) = read_db(&s.volume) else { continue };
            s.tracker.observe(current);
            let gain = s.leveler.step(reading, p, dt);
            if let Some(level) = s.tracker.plan(gain) {
                if write_db(&s.volume, level).is_err() {
                    continue;
                }
                s.tracker.wrote(read_db(&s.volume).unwrap_or(level));
            }
            let active = unsafe { s.control.GetState() }.is_ok_and(|v| v == AudioSessionStateActive);
            if active {
                out.apps.push(AppGain { exe: s.exe.clone(), gain_db: s.tracker.applied() });
            }
            if reading.fast > loudest {
                loudest = reading.fast;
                out.reading = Some(reading);
                out.gain_db = s.tracker.applied();
                out.activity = s.leveler.activity;
            }
        }
        self.silent = if loudest > SILENCE_DB + 20.0 { 0.0 } else { self.silent + dt };
        out.idle = self.silent > 2.0;
        Ok(out)
    }

    pub fn close(mut self, recovery: &mut Recovery) {
        for mut session in self.sessions.drain(..) {
            match session.restore() {
                Ok(()) => recovery.forget(&session.key),
                Err(_) => recovery.remember(&session.key, session.tracker.base()),
            }
        }
    }
}

fn session_key(control: &IAudioSessionControl2) -> Result<String> {
    Ok(format!("{KEY_PREFIX}{}", take_string(unsafe { control.GetSessionIdentifier()? })))
}
