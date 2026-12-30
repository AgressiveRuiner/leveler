# Leveler

[Русский](README.md) · [English](README.en.md) · **Română**

Menține volumul constant în Windows 10/11. Un singur exe scris în Rust, fără driver, fără drepturi de administrator și fără componente terțe. Funcționează singur și împreună cu [WinRust](https://github.com/HuhDept/WinRust).

## Descărcare

Programul gata compilat este în [ultima versiune](https://github.com/AgressiveRuiner/leveler/releases/latest): descărcați `leveler.exe` și porniți-l, pictograma apare în zona de notificare. Fișierul nu este semnat, deci SmartScreen va avertiza: alegeți „Mai multe informații”, apoi „Executare oricum”.

## Cum funcționează

Leveler ascultă ieșirea prin WASAPI loopback, calculează LUFS (ponderare K, BS.1770) și modifică volumul dispozitivului. Sunetul nu trece prin program, așa că nu apare nicio întârziere.

- **Fără pompare:** pauzele nu intră în medie, există o zonă moartă, iar după atingerea plafonului câștigul nu crește timp de o jumătate de secundă.
- **Volumul dvs. are prioritate:** dacă îl schimbați, acesta devine noua bază. La ieșire și la oprire este readus. După o cădere îl readuce următoarea pornire.
- **Liniște:** după 10 s captura se închide.
- **`mode = "apps"`:** volum separat pentru fiecare aplicație, cu listă neagră și listă albă. Măsurarea este mai aproximativă, după vârfuri.

| Profil | Țintă | Plafon | Caracter |
|---|---|---|---|
| Voice/Streams (Voce/streamuri) | −18 LUFS | −3 dB | vorbire, streamuri |
| Movies (Filme) | −23 LUFS | −6 dB | lent, păstrează dinamica |
| Late Night (Noapte) | −30 LUFS | −14 dB | încet, sunetele bruște sunt reduse |
| Low Latency (Reacție rapidă) | −18 LUFS | −3 dB | cea mai rapidă reacție |

Toți parametrii: [leveler.example.ro.toml](leveler.example.ro.toml). Modificările din fișier sunt preluate într-o secundă.

## Limba

Interfața este disponibilă în rusă, engleză și română. Implicit, Leveler folosește limba Windows; dacă aceasta nu este rusa sau româna, folosește engleza. Pentru altă limbă, faceți clic dreapta pe pictograma din zona de notificare și alegeți-o la „Limbă” sau scrieți `language = "ro"` în `leveler.toml`. Numele comenzilor din căutarea WinRust se schimbă după ce rulați din nou `--install-winrust`.

## Structura

```
leveler/
├─ Cargo.toml, build.rs, app.manifest
├─ leveler.example.toml         și .en.toml, .ro.toml
├─ examples/                    probe: verificarea sunetului, mock_panel: macheta panoului WinRust
└─ src/
   ├─ main.rs                   pornire, o singură copie, închidere
   ├─ app.rs                    starea comună, starea JSON
   ├─ i18n.rs                   limba interfeței
   ├─ cli.rs, ipc.rs, logging.rs
   ├─ audio/
   │  ├─ loudness.rs            LUFS
   │  ├─ leveler.rs             regulatorul
   │  ├─ volume.rs, recovery.rs volumul de bază și readucerea lui
   │  ├─ device.rs, apps.rs     cele două moduri WASAPI
   │  └─ engine.rs              firul audio, schimbarea dispozitivului
   ├─ autostart/                Task Scheduler → HKCU\Run
   ├─ config/                   TOML și profiluri
   ├─ winrust_integration/      feature `winrust`: moduri, culorile WinRust
   └─ ui/                       Win32: fereastra, zona de notificare, dala WinRust
```

**De ce nu egui.** `eframe` ține un context grafic și o buclă de desenare pentru o singură fereastră. Aici fereastra este desenată cu GDI și GDI+, iar singura dependență mare sunt legăturile `windows`, care se compilează în apeluri API directe. Prețul: cititoarele de ecran nu sunt acceptate în fereastră (meniul din zona de notificare este cel al sistemului și le este accesibil).

## Compilare

Aveți nevoie de Rust 1.90+ și MSVC Build Tools.

```powershell
cargo build --release
```

Fără WinRust:

```powershell
cargo build --release --no-default-features
```

`LNK1104` înseamnă că calea proiectului este prea lungă: mutați folderul sau setați un `CARGO_TARGET_DIR` scurt. Pentru dimensiune minimă, profilul are deja `opt-level = "s"`, fat LTO, `strip` și `panic = "abort"`.

## Comenzi

| Comandă | Acțiune |
|---|---|
| `leveler` | fereastra (sau arată fereastra copiei pornite) |
| `--minimized` | pornire în zona de notificare, se poate combina cu `--profile` |
| `--toggle`, `--enable`, `--disable` | pornit/oprit |
| `--profile <nume>` | schimbă profilul |
| `--status-json` | starea pe un rând JSON |
| `--install-autostart`, `--uninstall-autostart` | pornire automată |
| `--install-winrust`, `--uninstall-winrust` | widgetul și comenzile WinRust |
| `--quit` | ieșire cu readucerea volumului |
| `--uninstall` | ieșire, eliminarea pornirii automate și a modurilor |

Este un program GUI, așa că PowerShell nu așteaptă încheierea lui. În scripturi trimiteți rezultatul mai departe:

```powershell
.\leveler.exe --status-json | ConvertFrom-Json
```

Câmpurile stării: `schema`, `running`, `enabled`, `state` (`active`, `idle`, `disabled`, `no_device`, `error`), `profile`, `mode`, `target_lufs`, `loudness_lufs`, `peak_dbfs`, `gain_db`, `limiting`, `device`, `apps`, `error`. Același JSON îl oferă canalul `\\.\pipe\leveler-<numărul sesiunii>` la rândul `status`.

## WinRust

### Dala din setările rapide

Când deschideți setările rapide (Win+A), Leveler ocupă prima celulă liberă din grilă. Un clic pornește și oprește egalizarea, săgeata sau butonul drept deschide setările. Culorile sunt luate din stilul dvs. WinRust.

Dala apare și dispare odată cu panoul. Prima deschidere este mai lentă cu aproximativ 0,3 s: Leveler caută o celulă liberă și o reține în `winrust-tile.json`.

WinRust nu acceptă dale străine, de aceea aceasta este o fereastră separată deasupra panoului. Fișierele WinRust nu se modifică și nu sunt necesare drepturi de administrator. De aici limitările:

- dacă nu există o celulă liberă (exact 9 sau 12 dale), dala nu apare;
- nu poate fi mutată printre celelalte dale;
- în stilul Oxid nu există, acolo așezarea este alta;
- dacă WinRust își reface panoul, dala pur și simplu nu mai apare până la actualizarea Leveler.

Dezactivare: `tile = false` în secțiunea `[winrust]` sau butonul „Dală” din fereastra Leveler. Verificare fără WinRust: `cargo run --example mock_panel -- 11 10`.

### Widgetul și comenzile

`--install-winrust` pune în `%APPDATA%\WinRust\mods` două [moduri](https://github.com/HuhDept/WinRust/blob/main/mods/README.md):

- `leveler.rhai`: widgetul de pe bară. Scripturile WinRust nu pot porni programe, așa că citește starea din propriul fișier de setări, unde o scrie Leveler. Dacă Leveler a dispărut, widgetul se ascunde într-un minut.
- `leveler-commands.txt`: comenzi în căutare și `Win+Shift+L` pentru pornit/oprit.

La dezinstalare WinRust nu atinge modurile, de aceea rulați `--uninstall` înainte de a șterge Leveler. Programul nu suprascrie și nu șterge fișierele altora cu aceleași nume.

## Verificare

Teste și linter:

```powershell
cargo test
```

```powershell
cargo clippy --all-targets
```

Volumul înainte, în timpul și după rulare (primul și ultimul trebuie să coincidă):

```powershell
cargo run --release --example probe -- volume
```

Reacția la un salt: cu `log_level = "debug"` porniți un ton încet, apoi unul tare și urmăriți `gain_db` în `--status-json`. Începeți cu volumul mic.

```powershell
cargo run --release --example probe -- tone -40 5
```

CPU în 10 secunde, în procente dintr-un nucleu:

```powershell
$p = Get-Process leveler; $a = $p.CPU; Start-Sleep 10; $p.Refresh(); ($p.CPU - $a) * 10
```

Eliminarea pornirii automate. Dezactivați-o și verificați că ambele comenzi de mai jos nu afișează nimic:

```powershell
.\leveler.exe --uninstall-autostart
```

```powershell
Get-ScheduledTask Leveler-* -ErrorAction SilentlyContinue
```

```powershell
(Get-ItemProperty HKCU:\Software\Microsoft\Windows\CurrentVersion\Run).Leveler
```

## Limitări și riscuri

- **Plafonul de vârf nu este un limitator.** Primele milisecunde ale unui sunet brusc vor trece. Un limitator exact necesită un APO sau un driver.
- **Amplificarea este limitată.** Un sunet încet poate fi ridicat doar dacă volumul este sub 100 %. Țineți-l la 40–70 %.
- **Cursorul de volum Windows se mișcă singur.** Așa este gândit. Căștile Bluetooth cu volum hardware pot reacționa cu întârziere sau cu un clic: atunci folosiți `mode = "apps"`.
- **WASAPI exclusiv și ASIO.** Un astfel de sunet ocolește mixerul: nu poate fi măsurat, starea poate deveni `error`, iar încercarea se repetă la fiecare 2 s.
- **DRM.** Un flux protejat poate ajunge în loopback ca liniște. Atunci câștigul pur și simplu nu se schimbă.
- **Semnătura.** Exe-ul nu este semnat: SmartScreen va avertiza, iar antivirusul poate deveni suspicios din cauza pornirii automate. Pentru distribuire, semnați-l: `signtool sign /fd SHA256 /tr <server de marcare temporală> /td SHA256 leveler.exe`.
- **UAC.** Nu sunt necesare drepturi de administrator. Comenzile CLI obișnuite s-ar putea să nu ajungă la o copie pornită ca administrator.
- **Pornirea automată.** Dacă o politică interzice Planificatorul, se folosește `HKCU\...\Run`. Poate fi dezactivată din Managerul de activități, iar Leveler nu va vedea asta.
- **Alte regulatoare de volum** (Loudness Equalization, utilitare pentru căști) se vor lupta cu Leveler. Păstrați unul singur.
