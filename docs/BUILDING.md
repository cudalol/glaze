# Building

Needs Rust 1.92+ (MSVC), Visual Studio 2022 C++ tools and a Windows SDK. Verified with MSVC
14.44.35207 and SDK 10.0.26100.

Two pinned downloads go into `third_party/` (git-ignored). `.cargo/config.toml` points at them, so
nothing has to be on `PATH`.

| What | Source | Size | SHA-256 | Unpack to |
|---|---|---|---|---|
| FFmpeg 9.1 full shared build (GPLv3) | `https://github.com/GyanD/codexffmpeg/releases/download/9.1/ffmpeg-9.1-full_build-shared.zip` | 104,990,867 bytes | `d010a19b78d5eae62dca8d4c7f195acd56dae8ed6fb85f72821edd9437da2898` | `third_party/ffmpeg/` |
| libclang 18.1.1, build time only | `libclang-18.1.1-py2.py3-none-win_amd64.whl` on PyPI (a ZIP file) | 26,415,083 bytes | `4dd2d3b82fab35e2bf9ca717d7b63ac990a3519c7e312f19fa8e86dcc712f7fb` | `third_party/libclang/` |

Then:

```powershell
cargo build --release
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

The build copies the four FFmpeg DLLs the app needs next to `glaze.exe`. The Quick Sync test
prints `SKIPPED` when no monitor is driven by an Intel GPU; use `-- --nocapture` to see it.

## Without Visual Studio (Rust GNU toolchain)

Also builds with `x86_64-pc-windows-gnu` and MinGW-w64 (checked with Rust 1.98.1 and WinLibs GCC
16.2.0). `cargo` and MinGW's `bin` must be on `PATH`.

The libclang wheel has no C headers of its own, and clang 18 can't read GCC 16's vector headers. Make
a folder `third_party/clang-shim/` with:

- `stddef.h`, `stdarg.h`, `stdbool.h`, `float.h`, `stdalign.h`, `stdnoreturn.h`, `iso646.h`, copied from
  MinGW's `lib/gcc/x86_64-w64-mingw32/<version>/include`
- empty files named `x86intrin.h`, `immintrin.h`, `emmintrin.h`, `xmmintrin.h`, `mmintrin.h`, `pmmintrin.h`,
  `tmmintrin.h`, `smmintrin.h`, `nmmintrin.h`, `wmmintrin.h`, `ammintrin.h`, `mm3dnow.h`, `mm_malloc.h`,
  `cpuid.h`, `x86gprintrin.h`, `ia32intrin.h`

Then set this before building, with your own paths (forward slashes, no spaces):

```powershell
$env:BINDGEN_EXTRA_CLANG_ARGS = "--target=x86_64-w64-mingw32 -isystem C:/path/glaze/third_party/clang-shim -isystem C:/path/mingw64/x86_64-w64-mingw32/include"
```
