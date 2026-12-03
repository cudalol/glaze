# Porting map

Where each feature comes from and where it goes. `refs/` is reference material only: it is read,
never built or run.

Short paths: **OBS** = `refs/obs-studio-master/obs-studio-master`, **blur** =
`refs/blur-master/blur-master`, **upflow** = `refs/upflow-main/upflow-main`.

Status: `done` works in the current build, `part` partly, `M4` etc. planned for that milestone.
Sections marked "outline read" were mapped from function lists and excerpts. Read the full source
before porting them.

## Capture (OBS)

| Feature | Source | Rust module | Status |
|---|---|---|---|
| WGC item, frame pool, session, resize | `libobs-winrt/winrt-capture.cpp`: `winrt_capture_init_internal`, `on_frame_arrived`, `winrt_capture_create_item` | `capture::wgc` | done |
| Feature checks: border, cursor, update interval | same: `winrt_capture_border_toggle_supported`, `..._cursor_toggle_supported`, `calculate_min_interval` | `capture::wgc::session_has` | done |
| Window client-area crop | same: `get_client_box` | `capture::source` | done |
| HDR format choice, SDR tone mapping | same: `get_pixel_format`, `winrt_capture_render` | `capture::convert` | part: Windows converts HDR to SDR, own tone mapping is open, untested |
| Device loss and rebuild | same: `winrt_capture_device_loss_release` / `_rebuild` | `capture::gpu` | M9 |
| DXGI duplication, access-lost handling | `libobs-d3d11/d3d11-duplicator.cpp`: `Start`, `gs_duplicator_update_frame` | `capture::dxgi` | written, never delivered a frame on the test PC; no cursor, no rotated monitors |
| Choosing WGC or DXGI per monitor | `plugins/win-capture/duplicator-monitor-capture.c`: `choose_method` | `capture::wgc` | done: WGC first, DXGI only if it fails |
| Window list and reattach by exe/class/title | `libobs/util/windows/window-helpers.c`, `plugins/win-capture/window-capture.c` | `capture::source` | done |
| Scaling and NV12 conversion | `libobs` uses shaders; here the D3D11 video processor | `capture::convert` | done (SDR) |
| Game hook injection | `plugins/win-capture/graphics-hook`, `inject-helper` | none | never, anti-cheat risk |

Differences from OBS: frames are converted as they arrive instead of copied to an intermediate
texture, and output slots are chosen by capture timestamp (`encode::pacer`).

## Encoding (OBS)

| Feature | Source | Rust module | Status |
|---|---|---|---|
| Quick Sync on D3D11 textures | `plugins/obs-qsv11/QSV_Encoder_Internal.cpp` | `encode::encoder` through FFmpeg `h264_qsv` / `hevc_qsv` | done |
| NVENC on D3D11 textures | `plugins/obs-nvenc` | `encode::encoder` through FFmpeg `h264_nvenc` / `hevc_nvenc` | done |
| AMF | `plugins/obs-ffmpeg/texture-amf.cpp` | `encode::encoder` | written, never run |
| Software encoding | `plugins/obs-x264` | `encode::encoder` (x264, x265, SVT-AV1) | done |
| Capability probing | `plugins/obs-qsv11/obs-qsv-test`, `plugins/obs-ffmpeg/obs-amf-test` | `encode::probe`, `app::capability` | done |

Findings on the UHD 620 (driver 31.0.101.2135, Media SDK API 1.35):

- The driver rejects NV12 render targets in texture arrays, so the pool uses separate textures.
- FFmpeg fails to open a second session from the device's oneVPL loader (`MFX_ERR_NOT_FOUND`), also
  in its own command line. `use_fresh_loader` in `encode::encoder` works around it and leaks one
  small loader per recording.
- `hwcontext_qsv.h` says dynamic pools need runtime 2.9+. They work here with 1.35; 16 consecutive
  decoded test-pattern frames were in the right order. Recheck on other Intel GPUs.
- FFmpeg 9.1's `h264_mf` crashed with D3D11 input here, so Media Foundation is not a fallback.

## Audio (OBS, outline read)

| Feature | Source | Rust module | Status |
|---|---|---|---|
| Device and system loopback capture | `plugins/win-wasapi/win-wasapi.cpp`: `InitDevice`, `InitClient`, `ProcessCaptureData` | `audio::device` | done; only the fallback for system sound uses it, and inputs (not run) |
| Per-process loopback | same: `InitClient` with `PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE` | `audio::device`, `audio::capture` | done, also for system sound (everything except this app) |
| Reconnect after device loss | same: `TryInitialize`, `ReconnectThread` | `audio::capture` | written, not tested by unplugging |
| Matching an app by window | `plugins/win-capture/audio-helpers.c` | `audio::capture` | done by program name instead of window |

## Replay buffer (OBS)

| Feature | Source | Rust module | Status |
|---|---|---|---|
| Evicting whole keyframe groups by time and size | `plugins/obs-ffmpeg/obs-ffmpeg-mux.c`: `purge_front`, `purge`, `replay_buffer_purge` | `replay::Ring` | done (video) |
| Reordering and timestamp rebasing on save | same: `replay_buffer_save`, `insert_packet` | `replay::save`, `encode::writer` | done |
| Writing in the background | same: `replay_buffer_mux_thread` | `app::outputs` | done |

Do not copy the rebasing as is. OBS starts every track at its own first packet, which can shift
audio by up to one AAC packet (about 21 ms) against a budget of 20 ms. Rebase all tracks by the
first video keyframe instead. OBS also keeps at least three keyframes regardless of the memory cap.

## Blur (blur)

| Feature | Source | Rust module | Status |
|---|---|---|---|
| Processing order | `src/vapoursynth/blur.py` | `blur::pipeline` | M7 |
| Weighting modes, custom lists | `src/vapoursynth/blur/weighting.py` | `blur::weighting` | M7 |
| Weighted average, gamma | `src/vapoursynth/blur/blending.py`: `average`, `average_bright` | `blur::blend` (GPU compute) | M7 |
| Frame picking for the output rate | `src/vapoursynth/blur/interpolate.py`: `change_fps` | `blur::pipeline` | M7 |
| RIFE interpolation | same: `interpolate_rife` | `blur::interpolate` | M7, after the spike |
| SVP interpolation | same: `interpolate_svp` | none | out of scope, settings preserved |
| Deduplication | `src/vapoursynth/blur/deduplicate.py`: `find_next_good_frame`, `get_interp`, `fill_drops_rife` | `blur::dedupe` | M7 |
| Config text format, concise export | `src/common/config_blur.cpp`, `config_base.h` | `blur::config` | M7 |
| Encode presets, FFmpeg arguments | `src/common/rendering.cpp`, `config_presets.cpp` | `blur::render` | M7, outline read |
| RIFE model source | `ci/build-dependencies-windows.ps1` | `docs/BUILDING.md` | M7, ask before downloading |

Details to keep: weights are ordered oldest to newest; negative weights are shifted up before
normalizing; `vegas` is uniform for odd counts, and the count is always odd; custom lists are
integers. The concise export omits `deduplicate` only when it is off, so a missing key means off.

## TikTok export (upflow)

| Feature | Source | Rust module | Status |
|---|---|---|---|
| Conversion, levels, disk-space check | `engine/src/encode.rs` | `export::encode` | M8 |
| Hardware decode and encode choice | `engine/src/acceleration.rs` | `export::acceleration` | M8, outline read |
| Two-pass retry checkpoints | `engine/src/checkpoint.rs` | `export::checkpoint` | M8, outline read |
| Probing and output validation | `engine/src/media.rs` | `export::media` | M8, outline read |
| Audio-tail patch | `engine/src/mp4.rs`, `docs/PATCHING.md` | `export::mp4` | M8, outline read |
| Output naming and delivery | `engine/src/output.rs` | `export::output` | M8, outline read |
| Process tree, cancellation | `engine/src/process.rs` | `export::process` | M8, outline read |
| Progress parsing | `engine/src/progress.rs` | `export::progress` | M8, outline read |
| Bitrate steps (16,617 kbps x 1-7) | `engine/src/settings.rs` | `export::settings` | M8 |
| Tests | `engine/src/encoding_checks.rs`, `engine/tests/transcode.rs` | `export` tests | M8 |
| Tauri app | `src-tauri/`, `src/` | none | never |

The engine is already Rust (edition 2021, Tokio, `windows-sys`). It moves over almost as is, minus
the theme setting and the Tauri-shaped error serialization.

## New code with no source

`settings` (typed TOML), `encode::pacer`, `mux`, `ui` (ASCII renderer and lily, M6).
