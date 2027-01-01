# OpenSound

A lightweight Windows audio player, tagger, and media converter inspired by Resonic, written in Rust.

## Features

- **Playback & Audio Engine**
  - WASAPI output via `cpal` with `symphonia` native decoding (WAV, FLAC, MP3, OGG, M4A, AAC, AIFF, ALAC) and `ffmpeg` fallback.
  - Background queue auto-advance (continues seamlessly when minimized, closed to tray, or on an inactive workspace).
  - Windows System Media Transport Controls (SMTC) integration for hardware media keys and the Windows media flyout.
  - Optional Close to System Tray and per-user Windows default audio player registration.

- **Visualizers & Metering**
  - Stack up to 4 visualizers vertically, dock at **Top**, **Bottom**, or switch to a **Compact Playbar**.
  - Modes: Live Spectrum + Wave, Live Digital Bars, Live Oscilloscope, Stereo Vectorscope, Spectrogram, Peak History, Stereo Balance, Classic Waveform, Mirror Bars, Neon Glow, and Minimal Ribbon.
  - Right-click any visualizer to change style, stack/reorder/remove visualizers, change position, or pick a color swatch / custom RGB color.
  - Right-side stereo Peak/RMS, phase correlation (`-1..+1`), and momentary LUFS meter.

- **Library, Drag-and-Drop & Renaming**
  - Fast folder browser with breadcrumb/editable address bar (`Ctrl+L`), subfolders in the main list, content zoom (`Ctrl+Wheel`), and rubber-band marquee selection.
  - Native Windows OLE drag-and-drop (`CF_HDROP`) out to DAWs, Discord, Explorer, or onto sidebar/subfolder targets, plus `Ctrl+C` / `Ctrl+X` file clipboard support.
  - Multi-cursor inline batch rename (`F2`) directly in the file list, plus pattern/tag-template batch rename (`Ctrl+Shift+R`).

- **Tagging, Cover Lookup & BPM / Key Detection**
  - Reads and writes tags across WAV (dual `ID3v2` + `RIFF LIST/INFO` chunks with bit-exact PCM preservation), FLAC, MP3, OGG, OPUS, M4A, and AIFF.
  - Built-in online tag and cover art lookup (iTunes, Deezer, and optional Genius API token).
  - Local DSP BPM and musical key detection (from Tag Editor or right-click menu).

- **Downloader & FFmpeg Converter (`Convert` Tab)**
  - `yt-dlp` and `spotdl` audio/playlist downloads with automatic URL routing and playlist mode (`Auto` / `Playlist` / `Single Track`).
  - FFmpeg converter frontend for audio and video files (`.mp4`, `.mkv`, `.webm`, `.wav`, `.flac`, etc.) plus right-click quick export (`MP3 320k`, `WAV`, `FLAC`, `M4A`, `OPUS`).
  - Built-in terminal installer for missing CLI tools (`ffmpeg`, `yt-dlp`, `spotdl`).

## Keyboard Shortcuts

| Shortcut | Action |
| :--- | :--- |
| `Space` | Play / Pause |
| `Up` / `Down` | Navigate list (Explorer focus) or Volume ±5% (Playbar focus) |
| `Left` / `Right` | Parent / Open folder (Explorer focus) or Seek ±5s (Playbar focus) |
| `Shift+Left` / `Shift+Right` | Seek ±5s (always) |
| `Enter` | Open folder or play track |
| `Ctrl+L` / `Alt+D` | Focus address bar |
| `Alt+Left` / `Alt+Right` / `Alt+Up` / `Backspace` | Back / Forward / Parent folder |
| `Ctrl+F` / `F3` / `/` | Filter current folder |
| `Ctrl+A` | Select all |
| `Ctrl+C` / `Ctrl+X` / `Ctrl+Shift+C` | Copy files / Cut files / Copy path(s) |
| `F2` | Multi-cursor inline rename |
| `Ctrl+Shift+R` | Pattern batch rename |
| `Ctrl+T` / `Alt+Enter` | Tag Editor |
| `Ctrl+D` / `Ctrl+E` | Switch to Download / Convert tab |
| `Ctrl+Wheel` / `Ctrl+=` / `Ctrl+-` / `Ctrl+0` | Content zoom |
| `Ctrl+Alt+=` / `Ctrl+Alt+-` / `Ctrl+Alt+0` | Global UI scale |
| `Ctrl+B` | Toggle sidebar |
| `Ctrl+,` | Preferences |
| `Ctrl+R` / `F5` | Refresh folder |
| `Ctrl+W` / `Ctrl+Q` | Close window (or hide to tray) / Quit |

## Build from Source

```powershell
cargo build --release
```

Produces `target\release\OpenSound.exe`. Configuration is stored in `%APPDATA%\OpenSound\config.json`.

## License

Licensed under the [GNU General Public License v3.0](LICENSE).
