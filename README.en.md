# Leveler

[Русский](README.md) · **English** · [Română](README.ro.md)

Keeps Windows 10/11 at an even loudness. A single Rust exe with no driver, no administrator rights and no third-party runtimes. Works on its own and with [WinRust](https://github.com/HuhDept/WinRust).

## Download

The ready program is in the [latest release](https://github.com/AgressiveRuiner/leveler/releases/latest): download `leveler.exe` and run it, its icon appears in the tray. The file is not signed, so SmartScreen will warn: choose “More info”, then “Run anyway”.

## How it works

Leveler listens to the output through WASAPI loopback, measures LUFS (BS.1770 K-weighting) and moves the device volume. The sound itself does not pass through the program, so it adds no latency.

- **No pumping:** pauses are left out of the average, there is a dead zone, and after the ceiling triggers the gain does not rise for half a second.
- **Your volume comes first:** turn the knob and that becomes the new base. It is restored when you quit or turn Leveler off. After a crash, the next start restores it.
- **Silence:** capture closes after 10 s.
- **`mode = "apps"`:** a separate volume for each app, with a blacklist and a whitelist. The measurement is rougher, based on peaks.

| Profile | Target | Ceiling | Character |
|---|---|---|---|
| Voice/Streams | −18 LUFS | −3 dB | speech, streams |
| Movies | −23 LUFS | −6 dB | slow, preserves dynamics |
| Late Night | −30 LUFS | −14 dB | quiet, sudden sounds held down |
| Low Latency | −18 LUFS | −3 dB | the fastest reaction |

All parameters: [leveler.example.en.toml](leveler.example.en.toml). Edits to the file are picked up within a second.

## Language

The interface is available in Russian, English and Romanian. By default Leveler follows the Windows language; if that is neither Russian nor Romanian, it uses English. To choose another one, right-click the tray icon and look under "Language", or set `language = "en"` in `leveler.toml`. The command names in WinRust search change after you run `--install-winrust` again.

## Structure

```
leveler/
├─ Cargo.toml, build.rs, app.manifest
├─ leveler.example.toml         also .en.toml and .ro.toml
├─ examples/                    probe: sound check, mock_panel: mock WinRust panel
└─ src/
   ├─ main.rs                   startup, single instance, shutdown
   ├─ app.rs                    shared state, JSON status
   ├─ i18n.rs                   interface language
   ├─ cli.rs, ipc.rs, logging.rs
   ├─ audio/
   │  ├─ loudness.rs            LUFS
   │  ├─ leveler.rs             controller
   │  ├─ volume.rs, recovery.rs base volume and restoring it
   │  ├─ device.rs, apps.rs     two WASAPI modes
   │  └─ engine.rs              audio thread, device changes
   ├─ autostart/                Task Scheduler → HKCU\Run
   ├─ config/                   TOML and profiles
   ├─ winrust_integration/      `winrust` feature: mods, WinRust colors
   └─ ui/                       Win32: window, tray, WinRust tile
```

**Why not egui.** `eframe` keeps a graphics context and a render loop for the sake of one window. Here the window is drawn with GDI and GDI+, and the only heavy dependency is the `windows` bindings, which compile to direct API calls. The price: screen readers are not supported in the window (the tray menu is a system one and is accessible to them).

## Building

You need Rust 1.90+ and MSVC Build Tools.

```powershell
cargo build --release
```

Without WinRust:

```powershell
cargo build --release --no-default-features
```

`LNK1104` means the project path is too long: move the folder or set a short `CARGO_TARGET_DIR`. For the smallest size, the profile already enables `opt-level = "s"`, fat LTO, `strip` and `panic = "abort"`.

## Commands

| Command | Action |
|---|---|
| `leveler` | the window (or show the window of the running copy) |
| `--minimized` | start in the tray, can be combined with `--profile` |
| `--toggle`, `--enable`, `--disable` | on/off |
| `--profile <name>` | change the profile |
| `--status-json` | status as a line of JSON |
| `--install-autostart`, `--uninstall-autostart` | autostart |
| `--install-winrust`, `--uninstall-winrust` | WinRust widget and commands |
| `--quit` | quit and restore the volume |
| `--uninstall` | quit, remove autostart and the mods |

This is a GUI program, so PowerShell does not wait for it to finish. In scripts, pipe the output on:

```powershell
.\leveler.exe --status-json | ConvertFrom-Json
```

Status fields: `schema`, `running`, `enabled`, `state` (`active`, `idle`, `disabled`, `no_device`, `error`), `profile`, `mode`, `target_lufs`, `loudness_lufs`, `peak_dbfs`, `gain_db`, `limiting`, `device`, `apps`, `error`. The pipe `\\.\pipe\leveler-<session number>` returns the same JSON for the line `status`.

## WinRust

### Tile in quick settings

When you open quick settings (Win+A), Leveler takes the first empty cell of the grid. A click turns leveling on and off, the arrow or the right button opens the settings. The colors come from your WinRust style.

The tile appears and fades together with the panel. The very first opening is about 0.3 s slower: Leveler looks for an empty cell and remembers it in `winrust-tile.json`.

WinRust does not accept third-party tiles, so this is a separate window on top of the panel. WinRust files are not changed and administrator rights are not needed. Hence the limitations:

- if there is no empty cell (exactly 9 or 12 tiles), the tile does not appear;
- it cannot be dragged among the other tiles;
- it is not available in the Oxid style, which has a different layout;
- if WinRust redesigns the panel, the tile simply stops appearing until Leveler is updated.

To turn it off: `tile = false` in the `[winrust]` section or the "Tile" button in the Leveler window. To check without WinRust: `cargo run --example mock_panel -- 11 10`.

### Widget and commands

`--install-winrust` puts two [mods](https://github.com/HuhDept/WinRust/blob/main/mods/README.md) into `%APPDATA%\WinRust\mods`:

- `leveler.rhai`: a widget on the bar. WinRust scripts cannot start programs, so it reads the status from its own settings file, where Leveler writes it. If Leveler is gone, the widget hides within a minute.
- `leveler-commands.txt`: search commands and `Win+Shift+L` for on/off.

WinRust leaves mods in place when it is uninstalled, so run `--uninstall` before removing Leveler. The program does not overwrite or delete other people's files with the same names.

## Checking

Tests and linter:

```powershell
cargo test
```

```powershell
cargo clippy --all-targets
```

Volume before, during and after a run (the first and last must match):

```powershell
cargo run --release --example probe -- volume
```

Reaction to a jump: with `log_level = "debug"`, play a quiet tone, then a loud one, and watch `gain_db` in `--status-json`. Start at a low volume.

```powershell
cargo run --release --example probe -- tone -40 5
```

CPU over 10 seconds, as a percentage of one core:

```powershell
$p = Get-Process leveler; $a = $p.CPU; Start-Sleep 10; $p.Refresh(); ($p.CPU - $a) * 10
```

Rolling back autostart. Remove it and make sure both commands below print nothing:

```powershell
.\leveler.exe --uninstall-autostart
```

```powershell
Get-ScheduledTask Leveler-* -ErrorAction SilentlyContinue
```

```powershell
(Get-ItemProperty HKCU:\Software\Microsoft\Windows\CurrentVersion\Run).Leveler
```

## Limitations and risks

- **The peak ceiling is not a limiter.** The first milliseconds of a sudden sound will get through. An exact limiter needs an APO or a driver.
- **Boost is limited.** Quiet sound can be raised only if the volume is below 100%. Keep it at 40–70%.
- **The Windows volume slider moves by itself.** That is intended. Bluetooth headphones with hardware volume may respond with a delay or a click: in that case use `mode = "apps"`.
- **Exclusive WASAPI and ASIO.** Such sound bypasses the mixer: it cannot be measured, the status may become `error`, and Leveler retries every 2 s.
- **DRM.** A protected stream may arrive in loopback as silence. The gain then simply does not change.
- **Signature.** The exe is not signed: SmartScreen will warn, and an antivirus may be suspicious of the autostart. To distribute it, sign it: `signtool sign /fd SHA256 /tr <timestamp server> /td SHA256 leveler.exe`.
- **UAC.** Administrator rights are not needed. Ordinary CLI commands may not reach a copy started as administrator.
- **Autostart.** If a policy forbids Task Scheduler, `HKCU\...\Run` is used. It can be disabled in Task Manager, and Leveler will not see that.
- **Other volume controllers** (Loudness Equalization, headset utilities) will fight with Leveler. Keep only one of them.
