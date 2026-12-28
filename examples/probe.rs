//! Ручная проверка на живой системе.
//!   probe volume             громкость устройства и сессий
//!   probe set <дБ>           выставить громкость устройства
//!   probe tone <dBFS> <с>    стереотон 997 Гц заданного уровня

use leveler::audio::loudness::{amp_to_db, db_to_amp};
use windows::Win32::Media::Audio::Endpoints::{IAudioEndpointVolume, IAudioMeterInformation};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
use windows::core::{Interface, PCWSTR, Result};

fn wav(db: f64, secs: f64) -> Vec<u8> {
    let rate = 48_000u32;
    let frames = (f64::from(rate) * secs) as u32;
    let bytes = frames * 4;
    let mut out = Vec::with_capacity(44 + bytes as usize);
    out.extend(b"RIFF");
    out.extend((36 + bytes).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend([1, 0, 2, 0]);
    out.extend(rate.to_le_bytes());
    out.extend((rate * 4).to_le_bytes());
    out.extend([4, 0, 16, 0]);
    out.extend(b"data");
    out.extend(bytes.to_le_bytes());
    let amp = db_to_amp(db) * 32767.0;
    for i in 0..frames {
        let phase = std::f64::consts::TAU * 997.0 * f64::from(i) / f64::from(rate);
        let s = ((amp * phase.sin()).round() as i16).to_le_bytes();
        out.extend([s[0], s[1], s[0], s[1]]);
    }
    out
}

fn volume() -> Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let device = devices.GetDefaultAudioEndpoint(eRender, eConsole)?;
        let volume: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None)?;
        let meter: IAudioMeterInformation = device.Activate(CLSCTX_ALL, None)?;
        let (mut lo, mut hi, mut step) = (0.0, 0.0, 0.0);
        volume.GetVolumeRange(&mut lo, &mut hi, &mut step)?;
        println!(
            "device {:.2} dB ({:.0}%), range {lo}..{hi} step {step}, mute {}, peak {:.1} dBFS",
            volume.GetMasterVolumeLevel()?,
            volume.GetMasterVolumeLevelScalar()? * 100.0,
            volume.GetMute()?.as_bool(),
            amp_to_db(meter.GetPeakValue()?.into())
        );
        let manager: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None)?;
        let list = manager.GetSessionEnumerator()?;
        for i in 0..list.GetCount()? {
            let control: IAudioSessionControl2 = list.GetSession(i)?.cast()?;
            let level: ISimpleAudioVolume = control.cast()?;
            let meter: IAudioMeterInformation = control.cast()?;
            println!(
                "  pid {} state {} volume {:.3} peak {:.1} dBFS",
                control.GetProcessId().unwrap_or(0),
                control.GetState()?.0,
                level.GetMasterVolume()?,
                amp_to_db(meter.GetPeakValue()?.into())
            );
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["set", db] => unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let volume: IAudioEndpointVolume =
                devices.GetDefaultAudioEndpoint(eRender, eConsole)?.Activate(CLSCTX_ALL, None)?;
            volume.SetMasterVolumeLevel(db.parse().expect("дБ"), std::ptr::null())
        },
        ["tone", db, secs] => {
            let data = wav(db.parse().expect("dBFS"), secs.parse().expect("секунды"));
            let ok = unsafe { PlaySoundW(PCWSTR(data.as_ptr().cast()), None, SND_MEMORY | SND_SYNC | SND_NODEFAULT) };
            println!("tone {}", if ok.as_bool() { "ok" } else { "failed" });
            Ok(())
        }
        _ => volume(),
    }
}
