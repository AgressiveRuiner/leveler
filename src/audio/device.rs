//! Режим устройства: loopback-захват → LUFS → общая громкость.

use std::ptr;

use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::Endpoints::{IAudioEndpointVolume, IAudioMeterInformation};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree, STGM_READ};
use windows::core::{Error, GUID, PWSTR, Result};

use super::leveler::Leveler;
use super::loudness::{LoudnessMeter, SILENCE_DB};
use super::recovery::Recovery;
use super::volume::VolumeTracker;
use super::Telemetry;
use crate::i18n::tr;
use crate::trf;
use crate::config::Profile;
use crate::{log_debug, log_info};

/// Метка наших изменений громкости для других программ.
pub const EVENT_CONTEXT: GUID = GUID::from_u128(0x6d0f2a5e_31c4_4b7b_9a5e_7f1c0b8e4d21);

/// Через столько секунд тишины захват закрывается: открытый поток
/// нагружает аудиосистему и может не дать компьютеру уснуть.
const CLOSE_CAPTURE_AFTER_S: f64 = 10.0;
/// Пакеты приходят раз в ~10 мс; более долгая пауза уже означает тишину.
const GAP_S: f64 = 0.06;
const BUFFER_100NS: i64 = 2_000_000;

const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;

/// Копирует строку COM и освобождает её.
pub fn take_string(raw: PWSTR) -> String {
    if raw.is_null() {
        return String::new();
    }
    unsafe {
        let text = raw.to_string().unwrap_or_default();
        CoTaskMemFree(Some(raw.0.cast()));
        text
    }
}

pub fn default_device() -> Result<(IMMDevice, String)> {
    unsafe {
        let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?;
        let id = take_string(device.GetId()?);
        Ok((device, id))
    }
}

pub fn device_name(device: &IMMDevice) -> String {
    unsafe {
        device
            .OpenPropertyStore(STGM_READ)
            .and_then(|store| store.GetValue(&PKEY_Device_FriendlyName))
            .and_then(|value| PropVariantToStringAlloc(&value))
            .map(take_string)
            .unwrap_or_default()
    }
}

struct Capture {
    client: IAudioClient,
    reader: IAudioCaptureClient,
    channels: usize,
    rate: u32,
}

impl Capture {
    fn open(device: &IMMDevice) -> Result<Self> {
        unsafe {
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            let format = client.GetMixFormat()?;
            let opened = Self::start(client, format);
            CoTaskMemFree(Some(format.cast()));
            opened
        }
    }

    unsafe fn start(client: IAudioClient, format: *const WAVEFORMATEX) -> Result<Self> {
        unsafe {
            let head = ptr::read_unaligned(format);
            let is_float = match head.wFormatTag {
                WAVE_FORMAT_IEEE_FLOAT => true,
                WAVE_FORMAT_EXTENSIBLE => {
                    let sub = ptr::read_unaligned(format.cast::<WAVEFORMATEXTENSIBLE>()).SubFormat;
                    sub == GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71)
                }
                _ => false,
            };
            if !is_float || head.wBitsPerSample != 32 || head.nChannels == 0 {
                return Err(Error::new(AUDCLNT_E_UNSUPPORTED_FORMAT, tr("формат микшера не float32", "mixer format is not float32", "formatul mixerului nu este float32")));
            }
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK, BUFFER_100NS, 0, format, None)?;
            let reader = client.GetService()?;
            client.Start()?;
            Ok(Self { client, reader, channels: usize::from(head.nChannels), rate: head.nSamplesPerSec })
        }
    }

    /// Отдаёт всё накопленное в измеритель, возвращает число кадров.
    fn drain(&self, meter: &mut LoudnessMeter) -> Result<usize> {
        let mut total = 0;
        unsafe {
            while self.reader.GetNextPacketSize()? > 0 {
                let (mut data, mut frames, mut flags) = (ptr::null_mut(), 0u32, 0u32);
                self.reader.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                let count = frames as usize;
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                    meter.push_silence(count);
                } else {
                    meter.push(std::slice::from_raw_parts(data.cast::<f32>(), count * self.channels));
                }
                self.reader.ReleaseBuffer(frames)?;
                total += count;
            }
        }
        Ok(total)
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        let _ = unsafe { self.client.Stop() };
    }
}

pub struct DeviceBackend {
    device: IMMDevice,
    key: String,
    volume: IAudioEndpointVolume,
    peak: IAudioMeterInformation,
    tracker: VolumeTracker,
    leveler: Leveler,
    capture: Option<(Capture, LoudnessMeter)>,
    window_ms: f64,
    gap: f64,
    silent: f64,
}

impl DeviceBackend {
    pub fn open(device: IMMDevice, id: &str, recovery: &mut Recovery) -> Result<Self> {
        unsafe {
            let volume: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None)?;
            let peak = device.Activate(CLSCTX_ALL, None)?;
            let (mut min, mut max, mut step) = (0f32, 0f32, 0f32);
            volume.GetVolumeRange(&mut min, &mut max, &mut step)?;
            let key = format!("device:{id}");
            let mut current = f64::from(volume.GetMasterVolumeLevel()?);
            if let Some(base) = recovery.take(&key, current) {
                log_info!("{}", trf!("возвращаю громкость после сбоя: {current:.1} → {base:.1} дБ", "restoring volume after a crash: {current:.1} → {base:.1} dB", "readuc volumul după o cădere: {current:.1} → {base:.1} dB"));
                volume.SetMasterVolumeLevel(base as f32, &EVENT_CONTEXT)?;
                current = f64::from(volume.GetMasterVolumeLevel()?);
            }
            log_debug!("{}", trf!("диапазон устройства {min:.1}…{max:.1} дБ, шаг {step:.2}", "device range {min:.1}…{max:.1} dB, step {step:.2}", "intervalul dispozitivului {min:.1}…{max:.1} dB, pas {step:.2}"));
            let tracker = VolumeTracker::new(current, min.into(), max.into(), step.into());
            recovery.remember(&key, tracker.base());
            Ok(Self {
                device,
                key,
                volume,
                peak,
                tracker,
                leveler: Leveler::default(),
                capture: None,
                window_ms: 0.0,
                gap: 0.0,
                silent: 0.0,
            })
        }
    }

    pub fn tick(&mut self, p: &Profile, dt: f64, recovery: &mut Recovery) -> Result<Telemetry> {
        if self.capture.is_none() {
            if unsafe { self.peak.GetPeakValue()? } <= 1e-5 {
                self.sync_base(recovery)?;
                return Ok(Telemetry { gain_db: self.tracker.applied(), idle: true, ..Default::default() });
            }
            let capture = Capture::open(&self.device)?;
            log_debug!("{}", trf!("захват: {} Гц, каналов {}", "capture: {} Hz, channels {}", "captură: {} Hz, canale {}", capture.rate, capture.channels));
            let meter = LoudnessMeter::new(capture.rate, capture.channels as u16, p.window_ms);
            self.window_ms = p.window_ms;
            self.capture = Some((capture, meter));
            self.silent = 0.0;
            self.gap = 0.0;
        }
        let Some((capture, meter)) = &mut self.capture else { unreachable!() };
        if self.window_ms != p.window_ms {
            self.window_ms = p.window_ms;
            meter.set_window(p.window_ms);
        }

        // Пока ничего не играет, loopback не присылает пакетов вообще.
        if capture.drain(meter)? > 0 {
            self.gap = 0.0;
        } else {
            self.gap += dt;
            if self.gap > GAP_S {
                meter.push_silence((dt * f64::from(capture.rate)) as usize);
            }
        }
        let reading = meter.read(p.gate_lufs);
        self.silent = if reading.fast <= SILENCE_DB { self.silent + dt } else { 0.0 };

        self.sync_base(recovery)?;
        let gain = self.leveler.step(reading, p, dt);
        if let Some(level) = self.tracker.plan(gain) {
            unsafe {
                self.volume.SetMasterVolumeLevel(level as f32, &EVENT_CONTEXT)?;
                self.tracker.wrote(f64::from(self.volume.GetMasterVolumeLevel()?));
            }
        }
        if self.silent > CLOSE_CAPTURE_AFTER_S {
            log_debug!("{}", tr("тишина, захват закрыт", "silence, capture closed", "liniște, captura a fost închisă"));
            self.capture = None;
        }
        Ok(Telemetry {
            reading: Some(reading).filter(|r| r.fast > SILENCE_DB),
            gain_db: self.tracker.applied(),
            activity: self.leveler.activity,
            idle: false,
            apps: Vec::new(),
        })
    }

    /// Замечает ручную регулировку и принимает её за новую базу.
    fn sync_base(&mut self, recovery: &mut Recovery) -> Result<()> {
        let current = f64::from(unsafe { self.volume.GetMasterVolumeLevel()? });
        if self.tracker.observe(current) {
            log_debug!("{}", trf!("громкость изменил пользователь, база {:.1} дБ", "volume changed by the user, base {:.1} dB", "volum schimbat de utilizator, bază {:.1} dB", self.tracker.base()));
            recovery.remember(&self.key, self.tracker.base());
        }
        Ok(())
    }

    pub fn close(mut self, recovery: &mut Recovery) {
        let restored = self.sync_base(recovery).and_then(|()| match self.tracker.restore() {
            Some(base) => unsafe { self.volume.SetMasterVolumeLevel(base as f32, &EVENT_CONTEXT) },
            None => Ok(()),
        });
        match restored {
            Ok(()) => recovery.forget(&self.key),
            // Устройство отключено: запись останется до его возвращения.
            Err(e) => log_info!("{}", trf!("громкость устройства вернём позже: {e}", "device volume will be restored later: {e}", "volumul dispozitivului va fi readus mai târziu: {e}")),
        }
    }
}
