"""Builds Glaze without the paths of this PC in it, puts everything a user needs into
dist/Glaze, and makes the installer dist/Glaze-Setup.exe and a zip from it."""
import os, shutil, struct, subprocess
from pathlib import Path

root = Path(__file__).resolve().parent
ffmpeg = root / "third_party/ffmpeg/ffmpeg-9.1-full_build-shared"
out = root / "dist/Glaze"
shutil.rmtree(out, ignore_errors=True)
(out / "licenses").mkdir(parents=True)

home = Path.home()
places = {home / ".cargo": "cargo", home / ".rustup": "rustup", root: "glaze"}
flags = " ".join(f"--remap-path-prefix={path}={name}" for path, name in places.items())
build = ["cargo", "build", "--release", "--offline", "-p", "glaze", "-p", "glaze-setup", "--target-dir", "target/public"]
subprocess.run(build, cwd=root, env={**os.environ, "RUSTFLAGS": flags}, check=True)

exe = bytearray((root / "target/public/release/glaze.exe").read_bytes())
(out / "glaze-cli.exe").write_bytes(exe)
# The same program as a window app: Windows opens no console for subsystem 2.
header = struct.unpack_from("<I", exe, 0x3C)[0]
field = header + 4 + 20 + 68
assert exe[header : header + 4] == bytes([80, 69, 0, 0]) and struct.unpack_from("<H", exe, field)[0] == 3
struct.pack_into("<H", exe, field, 2)
(out / "glaze.exe").write_bytes(exe)

for file in [*(ffmpeg / "bin").glob("*.dll"), ffmpeg / "bin/ffmpeg.exe", ffmpeg / "bin/ffprobe.exe"]:
    shutil.copy(file, out)
shutil.copy(root / "LICENSE", out)
shutil.copy(root / "NOTICE.md", out)
shutil.copy(ffmpeg / "LICENSE", out / "licenses/FFmpeg.txt")
for name, file in {"liquid-glass-skill.txt": "LICENSE", "liquid-glass-js.txt": "LICENSE-liquid-glass-js"}.items():
    found = [*(root / ".claude/skills/liquid-glass").rglob(file), *(root / "docs/licenses").glob(name)]
    if found:
        shutil.copy(found[0], out / "licenses" / name)
    else:
        print("MISSING license:", name)
print(shutil.make_archive(str(root / "dist/Glaze-0.2.0-windows"), "zip", root / "dist", "Glaze"))
setup = root / "dist/Glaze-Setup.exe"
subprocess.run([root / "target/public/release/glaze-setup.exe", "--pack", out, setup], check=True)
print(setup)
