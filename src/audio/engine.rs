//! Аудиопоток: выбирает режим, следит за сменой устройства, публикует статус.

use std::time::{Duration, Instant};

use windows::Win32::Foundation::ERROR_NOT_FOUND;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::core::Result;

use super::apps::AppsBackend;
use super::device::{DeviceBackend, default_device, device_name};
use super::recovery::Recovery;
use super::Telemetry;
use crate::app::{Live, Shared, State};
use crate::i18n::tr;
use crate::trf;
use crate::config::{Config, Mode, Profile};
use crate::{log_info, log_warn};

const RETRY: Duration = Duration::from_secs(2);
const IDLE_TICK: Duration = Duration::from_millis(100);
const HOUSEKEEPING: Duration = Duration::from_secs(1);

enum Kind {
    Device(Box<DeviceBackend>),
    Apps(AppsBackend),
}

struct Backend {
    kind: Kind,
    device_id: String,
    device_name: String,
}

impl Backend {
    fn open(config: &Config, recovery: &mut Recovery) -> Result<Self> {
        let (device, device_id) = default_device()?;
        let device_name = device_name(&device);
        let kind = match config.mode {
            Mode::Device => Kind::Device(Box::new(DeviceBackend::open(device, &device_id, recovery)?)),
            Mode::Apps => {
                let mut apps = AppsBackend::open(&device)?;
                apps.refresh(&config.apps, recovery)?;
                Kind::Apps(apps)
            }
        };
        log_info!("{}", trf!("устройство: {device_name}, режим {:?}", "device: {device_name}, mode {:?}", "dispozitiv: {device_name}, mod {:?}", config.mode));
        Ok(Self { kind, device_id, device_name })
    }

    fn mode(&self) -> Mode {
        match self.kind {
            Kind::Device(_) => Mode::Device,
            Kind::Apps(_) => Mode::Apps,
        }
    }

    fn tick(&mut self, profile: &Profile, dt: f64, recovery: &mut Recovery) -> Result<Telemetry> {
        match &mut self.kind {
            Kind::Device(d) => d.tick(profile, dt, recovery),
            Kind::Apps(a) => a.tick(profile, dt),
        }
    }

    /// Раз в секунду. `false`: устройство по умолчанию сменилось.
    fn housekeeping(&mut self, config: &Config, recovery: &mut Recovery) -> Result<bool> {
        if default_device()?.1 != self.device_id {
            return Ok(false);
        }
        if let Kind::Apps(apps) = &mut self.kind {
            apps.refresh(&config.apps, recovery)?;
        }
        Ok(true)
    }

    fn close(self, recovery: &mut Recovery) {
        match self.kind {
            Kind::Device(d) => d.close(recovery),
            Kind::Apps(a) => a.close(recovery),
        }
        recovery.flush();
    }
}

pub fn run(shared: &Shared) {
    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let mut recovery = Recovery::load(shared.dir.join("volume-state.json"));
    drive(shared, &mut recovery);
    recovery.flush();
    if com.is_ok() {
        unsafe { CoUninitialize() };
    }
}

fn drive(shared: &Shared, recovery: &mut Recovery) {
    let mut backend: Option<Backend> = None;
    let mut last_error = String::new();
    let mut last_tick = Instant::now();
    let mut last_check = Instant::now();
    let mut last_app_recovery: Option<Instant> = None;
    let mut generation = u64::MAX;
    let mut config = Config::default();
    let mut profile = Profile::default();

    while !shared.stopping() {
        if shared.generation() != generation {
            generation = shared.generation();
            config = shared.config();
            profile = config.active();
            recovery.allow_shift(profile.max_cut_db.max(profile.max_boost_db));
        }

        if (!config.enabled || backend.as_ref().is_some_and(|b| b.mode() != config.mode))
            && let Some(b) = backend.take()
        {
            b.close(recovery);
        }
        if !config.enabled {
            shared.set_live(Live { state: State::Disabled, ..Live::default() });
            shared.wait(None);
            continue;
        }

        if recovery.has_apps() && last_app_recovery.is_none_or(|t| t.elapsed() > Duration::from_secs(10)) {
            last_app_recovery = Some(Instant::now());
            if config.mode == Mode::Device {
                let _ = default_device().and_then(|(d, _)| AppsBackend::open(&d)).and_then(|a| a.recover(recovery));
            }
        }

        let result = match &mut backend {
            None => Backend::open(&config, recovery).map(|b| {
                recovery.flush();
                last_tick = Instant::now();
                last_check = Instant::now();
                last_error.clear();
                backend = Some(b);
                None
            }),
            Some(b) => {
                let now = Instant::now();
                // После сна компьютера dt огромен, регулятору он не нужен.
                let dt = (now - last_tick).as_secs_f64().clamp(0.001, 0.25);
                last_tick = now;
                b.tick(&profile, dt, recovery).and_then(|t| {
                    if last_check.elapsed() >= HOUSEKEEPING {
                        last_check = now;
                        let same = b.housekeeping(&config, recovery)?;
                        recovery.flush();
                        if !same {
                            return Ok(None);
                        }
                    }
                    Ok(Some((t, b.device_name.clone())))
                })
            }
        };

        match result {
            Ok(Some((telemetry, device))) => {
                let pause = if telemetry.idle { IDLE_TICK } else { Duration::from_millis(profile.tick_ms.into()) };
                shared.set_live(Live {
                    state: if telemetry.reading.is_some() { State::Active } else { State::Idle },
                    telemetry,
                    device,
                    error: None,
                });
                shared.wait(Some(pause));
            }
            Ok(None) => {
                // Только что открылись или сменилось устройство.
                let changed = backend.as_ref().is_some_and(|b| default_device().is_ok_and(|d| d.1 != b.device_id));
                if changed {
                    log_info!("{}", tr("устройство по умолчанию сменилось", "default device changed", "dispozitivul implicit s-a schimbat"));
                    if let Some(b) = backend.take() {
                        b.close(recovery);
                    }
                }
            }
            Err(e) => {
                if let Some(b) = backend.take() {
                    b.close(recovery);
                }
                let state = if e.code() == ERROR_NOT_FOUND.to_hresult() { State::NoDevice } else { State::Error };
                let text = format!("{} ({:#010x})", e.message(), e.code().0);
                if text != last_error {
                    log_warn!("{}", trf!("аудио недоступно: {text}", "audio unavailable: {text}", "audio indisponibil: {text}"));
                    last_error.clone_from(&text);
                }
                shared.set_live(Live { state, error: Some(text), ..Live::default() });
                shared.wait(Some(RETRY));
            }
        }
    }
    if let Some(b) = backend.take() {
        b.close(recovery);
    }
}
