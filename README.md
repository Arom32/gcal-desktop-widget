# gcal-desktop-widget

A lightweight Windows desktop widget that pins your Google Calendar to the wallpaper.
Built while learning Rust.

![Month view with the day's events on the right](docs/screenshot.png)

*Shown with the public Korean holidays calendar. The UI is in Korean.*

## Features

- **Month view + day panel** — event titles as colored chips in a big month grid;
  click a day to see its events on the right (time, location, description, link to Google Calendar).
- **Several calendars** — each with its own color.
- **Stays on the desktop** — always behind other windows, survives Win+D, and clicks don't bring it forward.
  Move and resize it only in edit mode.
- **Adjustable** — refresh interval (15 min to 12 h, or manual), calendar/list ratio, background opacity,
  start with Windows.
- **Light** — OpenGL (glow) renderer, system fonts memory-mapped instead of bundled,
  working set trimmed while idle. About 50 MB private memory, most of it the graphics driver.

## How it works

The widget reads your calendar's **secret iCal address** (no Google sign-in or API key).
It parses the ICS itself, including recurring events (RRULE, EXDATE, moved occurrences) and time zones.

## Build

Requires Windows and the Rust toolchain (MSVC).

```powershell
cargo build --release
.\target\release\gcal-widget.exe
```

## Setup

1. In Google Calendar on the web, open **Settings → (your calendar) → Integrate calendar**
   and copy **Secret address in iCal format**.
2. The widget opens its settings on first run. Paste the address (📋 button), pick a color and save.
3. **⚙ → 위치·크기 조절** (move/resize) to place it, then **완료 (고정)** to pin it.

The secret address gives read access to your calendar, so keep it private.
The widget stores it only on your PC (`%APPDATA%\gcal-widget`), along with a cache of each calendar.

## Built with

[eframe/egui](https://github.com/emilk/egui) ·
[ureq](https://github.com/algesten/ureq) ·
[rrule](https://github.com/fmeringdal/rust-rrule) ·
[chrono](https://github.com/chronotope/chrono) ·
[windows-sys](https://github.com/microsoft/windows-rs)

## License

[MIT](LICENSE)
