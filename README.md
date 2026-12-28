# OpenXiaomiBuds

An **unofficial**, open-source, pure-Rust **Windows 10/11 WinUI 3** desktop companion for mainstream **Xiaomi** and **Redmi** TWS earbuds.

> **Disclaimer:** OpenXiaomiBuds is an independent community project and is not affiliated with, endorsed by, or sponsored by Xiaomi Corporation.

## Features

- **Noise Control:** Switch between Noise cancellation, Transparency, and Off; adjust continuous ANC depth or transparency modes; toggle Smart, Adaptive, Personalized ANC, and Immersive commute.
- **Sound & Equalizer:** Switch Audio balance presets, tune a vertical 10-band graphic Custom EQ with live preview and debounced save, and configure Dimensional audio (Xiaomi & Dolby Audio modes, Track head movement, Scene rendering, Immersive sound, Immersive sound prompts, Notification sound volume) and Adaptive audio.
- **Gestures & Noise Control Cycle:** Remap per-ear touch gestures (`0x02`) while preserving phone-only actions, and customize per-ear long-press noise control cycles (`0x0A`) with minimum-two-mode enforcement.
- **Device & Multi-Bud Management:** Auto-connect to OS-connected earbuds, switch between multiple paired Xiaomi/Redmi earbuds with cached official per-color artwork, toggle In-ear detection, Take calls automatically, Voice detection, Dual connection, and Low latency, run the Ear tip fit test with a tuned royalty-free acoustic cue, rename paired earphones, and ring individual or both earbuds with Find your earphones.
- **Desktop Integration:** Minimal system tray mode (active only when a global shortcut, low-battery notifications, or `Keep connected in background` is enabled; releases the MiWear session immediately when hidden unless `Keep connected in background` is turned on), customizable global noise control shortcut (automatically targeting the active Windows audio output when multiple earbuds are connected, with on-demand MiWear connect and a 5-second idle disconnect when not kept connected), event-driven per-bud and case low-battery Windows Toast notifications (`20%` / `10%` / `5%` tiers with 30-minute reconnect cooldown, via passive `0xFD2D` and `0xFF` BLE adverts and live RCSP when connected), `Start with Windows` (`--minimized`), `Clear cache`, and a self-contained Inno Setup per-user installer (`installer/OpenXiaomiBuds.iss`).

## Architecture

| Crate | Role | Platforms |
|---|---|---|
| `crates/buds-protocol` | OS-agnostic RCSP (`FE DC BA ... EF`) frame codec, TLV parsers, 8-round authentication cipher `T(R)`, BLE/SPP auth state machines, `0xFD2D` and `0xFF` passive advertisement parsers, cloud product catalog parser, and write-safety allowlist | All OS |
| `crates/buds-transport` | Windows WinRT BLE GATT primary transport (`0xAF00`, `AF07`/`AF08` fallback `AF05`/`AF06`), WinRT RFCOMM/SPP fallback (`0xFD2D` → Xiaomi SPP → standard SPP), passive `0xFD2D`/`0xFF` advertisement watcher, OS Bluetooth connection watcher, and authenticated single-in-flight `BudsSession` with read-before-write enforcement | Windows (stubs compile cross-platform) |
| `crates/buds-ui` | Native Windows 10/11 **WinUI 3** (`OpenXiaomiBuds.exe`, `windows-reactor 0.101.0`, `Mica` backdrop, Fluent `CardBackground` sections, WinHTTP cloud catalog/artwork cache, minimal Win32 system tray & global hotkey, WinRT Toast notifications, embedded multi-resolution Fluent icon) | Windows |

## Safety & Scope Boundaries

- **Read-before-write enforcement:** `BudsSession` blocks stateful config writes unless that config ID has been successfully read in the active session (write-only triggers such as device rename, time sync, ear tip fit test, and Find your earphones are handled separately).
- **Hard write allowlist:** Only in-scope user-facing configs and vendor types (`0x04` noise mode, `0x06` inverted wear detection) can be encoded for transmission. OTA/DFU, factory reset, XiaoAi, cloud/account, recording, translation, TTS, and niche hardware IDs are permanently excluded.

## Building on Windows 10/11

Requires Rust `1.95+` (MSVC toolchain) and Windows 10/11 (Windows' built-in `curl.exe` and `tar.exe` are used on first build by `windows-reactor-setup` to stage the self-contained Windows App Runtime).

```powershell
# Run cross-platform protocol & transport unit tests
cargo test -p buds-protocol -p buds-transport

# Build and launch OpenXiaomiBuds
cargo run -p buds-ui --bin OpenXiaomiBuds

# Optional: build the self-contained per-user installer (requires Inno Setup `iscc` and staged `dist\`)
iscc installer\OpenXiaomiBuds.iss
```

## License

Licensed under the [GNU General Public License v3.0](LICENSE) (`GPL-3.0-only`).
