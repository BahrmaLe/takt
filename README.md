# Takt

> **Ultra-lightweight (< 1 MB) native Rust Windows 11 companion.** Precision Touchpad gestures, Mission Control, 3-finger tap Look Up, Tote recent-files shelf, OLED Focus Dimmer, RU/EN auto layout switcher, and macOS-style shortcuts — zero Electron, zero .NET, zero telemetry.

## Features

- **macOS-Style 3-Finger Precision Touchpad Gestures**
  - **Swipe Left / Right**: smooth spring-physics window switching directly from raw Windows HID touchpad contacts.
  - **Swipe Up / Down**: Mission Control / Exposé overview with live desktop thumbnails and keyboard/click selection.
- **3-Finger Tap Look Up** (`Alt+Shift+L` or 3-finger tap)
  - Instant frosted card over the word under your cursor with translation, color swatch (`#HEX`), unit/currency conversion, Unix timestamp, or inline math.
- **Tote Recent-Files Shelf** (`Alt+Shift+T` or top-right hot corner)
  - Drag-and-drop shelf for recent screenshots and downloads with native OLE `DoDragDrop` (`CF_HDROP`), click-to-copy, RMB folder reveal, and **instant async Frame-0 GIF previews** (even for 500+ MB GIF recordings).
- **OLED Focus Dimmer** (`Win+Alt+D`)
  - Softly dims inactive background windows around the active floating window to reduce glare and OLED burn-in risk.
- **Automatic RU/EN Layout Switcher**
  - Lightweight keyboard-hook switcher with one-tap undo (`Double Left Shift`), per-app layout memory, password-field immunity, and CapsLock inversion recovery.
- **macOS Shortcuts & Windows Ergonomics**
  - Optional `Alt`-mapped editing shortcuts (`Alt+C/V/X/Z/A/F`), `Alt+Click` path opener, smart Open/Save dialog jumping, hot-corner quick notes, and **2-finger pinch-to-zoom bridge for Telegram Desktop Media Viewer**.

## Default Shortcuts

| Gesture / Shortcut | Action |
| --- | --- |
| `3-finger swipe Left / Right` | Switch between windows |
| `3-finger swipe Up / Down` | Open / close Mission Control overview |
| `3-finger tap` / `Alt + Shift + L` | Look Up word, color, unit, or formula under cursor |
| `Alt + Shift + T` (or top-right corner) | Open / close Tote recent-files shelf |
| `Win + Alt + D` | Toggle OLED Focus Dimmer |
| `Double Left Shift` | Retoggle last typed word layout (RU ↔ EN) |
| `Pause` | Pause / resume automatic layout switching |

## Architecture

```text
crates/
├── takt-core/   Pure Rust TOML config, path parsing, exception lists
├── takt-lang/   Bidirectional RU/EN keymap, bigram/dictionary classifier, typing buffer
├── takt-win/    Raw HID Precision Touchpad tracker, UIA Look Up, window switcher, guards
└── takt-app/    Native Win32/Direct2D/DWM shell (tray, swipe stage, tote, lookup card, dimmer)
```

## Build & Verify

Requires Windows 11 with Rust stable (`x86_64-pc-windows-msvc`) and Windows SDK (`rc.exe` for embedding `app.ico`).

```powershell
cargo test --workspace --no-fail-fast
cargo build --release
```

Binary output: `target\release\takt.exe` (~0.95 MB).

## Configuration

Auto-generated on first launch at `%LOCALAPPDATA%\Takt\config.toml`.
Every subsystem (layout switcher, touchpad gestures, Look Up, Tote dirs, Focus Dimmer, macOS keys) can be toggled individually.

## SmartScreen & Transparency

Because Takt uses low-level Windows hooks (`WH_KEYBOARD_LL` / `WH_MOUSE_LL`) and is distributed without a paid EV code-signing certificate, Windows SmartScreen may show a warning on first launch. Release binaries are built transparently via GitHub Actions on `windows-latest` directly from this source tree.

## Project Status

Developed primarily for personal daily use on Windows 11 laptops with Precision Touchpads; edge cases on third-party touchpad drivers or unusual multi-monitor setups may exist. Issues and pull requests are welcome.

## Audio Attribution

Embedded tactile UI sounds (`crates/takt-app/assets/*.wav`) are trimmed mono PCM conversions of Google Material Design Product Sounds, licensed under [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). See `crates/takt-app/assets/NOTICE.txt`.

## License

[MIT](LICENSE)
