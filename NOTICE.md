# Notices

Glaze is licensed under GPL-3.0-or-later. See `LICENSE`.

It is derived from, or designed after, these projects:

- **OBS Studio**, GPL-2.0-or-later, Copyright (C) 2023 by Lain Bailey and contributors.
  `crates/capture/src/wgc.rs` follows `libobs-winrt/winrt-capture.cpp`.
  `crates/replay/src/lib.rs` follows `plugins/obs-ffmpeg/obs-ffmpeg-mux.c`.
- **blur** by f0e, GPL-3.0. `crates/blur` reads its configs and follows its weighting and blending.
- **upflow**, GPL-3.0. `crates/export/src/mp4.rs` is its audio patch, and the bitrate steps are its own.

It links to **FFmpeg** 9.1, built by gyan.dev with `--enable-gpl --enable-version3` (GPLv3).
Its license is in `licenses/` of release packages. Source: https://github.com/FFmpeg/FFmpeg (tag n9.1), builds: https://www.gyan.dev/ffmpeg/builds/

## Fonts

IBM Plex Mono (Regular, Bold), Copyright 2017 IBM Corp. with Reserved Font Name "Plex", SIL Open Font
License 1.1. Files and license in `assets/fonts/`, from github.com/IBM/plex at commit
`ba3013d72a8419a22c758cc51c44e04ac7ea565b`, unchanged.

## Liquid glass

The refraction in `crates/ui/src/glass.hlsl` is adapted from **liquid-glass-js**, MIT, Copyright (c) 2025 Armagan
Amcalar, through the **liquid-glass** skill, MIT, by Aref Azizian (github.com/stormaref/LiquidGlassSkill).
Both license texts are in `docs/licenses/`, and in `licenses/` of release packages.
