# SubBurner

A Windows app that burns a video's built-in subtitles into the picture, so they show everywhere: Google Drive, phones, TVs. Made for anime episodes. Written in Rust (egui) on top of FFmpeg.

**Download:** open the [latest release](../../releases/latest) and get `SubBurner.exe`.
Every push to `main` builds a new exe automatically (GitHub Actions).

## Features

- Drag and drop episodes or whole folders, and burn a batch in one go
- Picks the full English dialogue subtitles (skips Signs & Songs) and Japanese audio automatically
- Uses your GPU: NVIDIA NVENC/NVDEC (10-bit to 8-bit conversion on the GPU), Intel QSV or AMD AMF, and falls back to the CPU if the GPU fails
- Burns 1–3 episodes at once
- Speed presets: Fastest, Balanced or Best quality
- File-size limit (for example 100 MB for Google Drive direct links) and 480p/720p/1080p output
- 20-second preview before a full burn
- Live stats: progress, speed, fps, time left, and a speed graph
- Remembers your settings

## Needs

FFmpeg + ffprobe, on PATH or next to the exe. If it's missing, the app offers to install it (`winget install Gyan.FFmpeg`).

## Build it yourself

On Windows: install Rust from https://rustup.rs, then run `cargo build --release` in this folder. The exe is `target\release\subburner.exe`.

## Credits

- [FFmpeg](https://ffmpeg.org) does the video work (not bundled)
- [egui / eframe](https://github.com/emilk/egui) for the interface
- [rfd](https://github.com/PolyMeilian/rfd) for file pickers
