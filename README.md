# Glaze

![Glaze](assets/glaze-256.png)

A native Windows screen recorder, clipper and motion-blur app with a liquid glass window. `docs/MEASUREMENTS.md` says what
works and what is untested.

- Replay buffer and recording with hotkeys, up to 240 FPS, with sound per app
- Motion blur with f0e blur configs and Smoothie recipes, TikTok export, trimming
- Themes Glaze, Light and Dark

Build it with `docs/BUILDING.md`, then run `python make-release.py`. It makes `dist/Glaze-Setup.exe`, the installer,
and a zip. `glaze.exe` opens the window, `glaze-cli.exe
help` lists the commands. Recordings go to `Videos\Glaze`, settings and the log are in `%APPDATA%\Glaze`.
The website is in `website/`.

## How Rust is it?

All code written for this project is Rust. It links to one native library, FFmpeg, which is wrapped
in the `encode` crate. FFmpeg in turn uses the GPU driver's encoder. A neural-network runtime may be
added in milestone 7.

## Docs

- `docs/BUILDING.md`: pinned dependencies and build commands
- `docs/PORTING.md`: what comes from which source project
- `docs/MEASUREMENTS.md`: measured performance and what is untested
- `NOTICE.md`: licenses and credits
