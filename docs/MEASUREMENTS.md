# Measurements

## Milestone 2, 2 December 2026

PC: i5-8265U, Intel UHD 620 (driver 31.0.101.2135), Windows 10 build 19045. The only monitor is
1920x1080 and was running at **48 Hz**. Before the repeat runs the laptop was **on battery** with the
CPU at 800 MHz; the power state during the first runs was not recorded. Release build, 20 Mbps target, no
audio, with a moving `ffplay` test pattern in a corner window unless noted.

| Run | File (ffprobe) | Delivered | Dropped | Duplicated | CPU, whole processor |
|---|---|---|---|---|---|
| H.264, 60 FPS, 60 s | 1920x1080, 3600 frames, 60.0 s, playable | 48.0 FPS | 0 | 721 | 3.3% |
| HEVC, 60 FPS, 15 s | 1920x1080, 891 frames, 15.07 s, playable | 47.1 FPS | **14** | 181 | 3.7% |
| HEVC, 60 FPS, 10 s, twice | not probed | 47.9 and 47.8 FPS | 0 | 122 and 123 | 2.8% and 3.3% |
| H.264, 48 FPS, 15 s | 1920x1080, 725 frames, 15.1 s, playable | 47.7 FPS | 0 | 5 | 3.7% |
| H.264, 60 FPS, 10 s, no pattern | not probed | 48.0 FPS | 0 | 121 | 3.1% |
| H.264, process killed after about 8 s | 480 frames, decodes without errors, no duration in the header | | | | |

Duplicates are expected: a 48 Hz screen can't supply 60 different frames a second.

CPU counts only this process. Work done by the Windows compositor and the GPU driver's own services is
not included. An early 8 s run reported 0.3%; six later runs gave 2.8-3.7%, so the 0.3% is treated
as an outlier. Its cause is unknown.

| Budget (PROMPT.md section 9) | Result |
|---|---|
| CPU at 1080p60 with a hardware encoder < 5% | 2.8-3.7%, met, with 48 real FPS |
| RAM < 120 MB | **Missed: 166 MB** private memory, flat between 10 s and 55 s. Not profiled yet |
| Binary < 25 MB | 0.8 MB without FFmpeg |
| Dropped frames, 30 min | Not run; the longest recording was 60 s |
| Others | Not applicable yet |

The first frame arrived about 1.6 s after starting a recording in one debug run, mostly spent
opening the encoder. It is not in the table and has no budget, but it matters for the hotkey later.

## Open issue: one recording ended abruptly

The first run of a freshly built release binary (H.264, 5 s) stopped without a summary, a saved
message or an error in the log. Its file had 240 frames (4.0 s) and was readable. The exit code and
error output were not captured. It did not happen again in 76 further runs: 46 with output to files
(40 x 1 s, 6 x 5 s) and 30 x 5 s through a pipe. Cause unknown: a crash, or something ending the
process. Windows crash records can't rule out a crash, because programs started from Git Bash leave
none here. Check this before relying on long recordings, and stress it again in milestone 9.

Both cut-off files ended on a whole second (480 and 240 frames), so data seems to reach the disk
about once a second. Expect a crash to lose up to the last second.

## Frame order

Sixteen consecutive decoded frames of a numbered pattern were in the right order with correct
colours. The rest of the recordings were not checked frame by frame.

## Untested

- NVENC, AMF and software encoding: not written yet (milestone 3)
- A real 60 Hz or faster screen, 120-240 FPS, 1440p and 4K
- AC power, recording while a game runs, sessions longer than 60 s
- HDR, resolution changes while recording, several monitors, device loss, full disk
- Ctrl+C as a way to stop (timed recordings were used)
- Windows 11 and any other GPU

## Replay buffer, 2 December 2026

- Clips of 8-16 s saved in 60-327 ms, and once in 1579 ms while the PC was busy. Saving does not re-encode.
- A killed MP4 recording still played (480 frames). Finished MP4s have the ordinary, unfragmented layout.
- The 15-minute soak was stopped after about 3 minutes: the 30 s buffer had reserved 8.8 GB (about 225 MB in
  use), and 22 frames were dropped in 171 s. All 5 clips it asked for were saved.
- After the fix (`Packet::compact`), about 20 s after starting with the 60 s default: 28444 private 161 MB, working set 130 MB, title [] 
- Not tested: a full soak after the fix, clips without drops under load, opening files from the viewer.
- The unit and hardware tests were not rerun after the last changes (packet copy and viewer); clippy was.

## NVENC on a second PC, 2 December 2026

PC: Ryzen 5 5600X, RTX 4070 (driver 32.0.16.2114), Windows 11 build 26200, one 2560x1440 monitor at
240 Hz. Built with the Rust GNU toolchain. Full-monitor recordings of 15 s, no audio, with a moving
480x270 `ffplay` pattern that asked for 240 FPS. Files checked with ffprobe: frame counts matched.

| Run | Delivered | Dropped | Duplicated | CPU, whole processor |
|---|---|---|---|---|
| H.264, 60 FPS, 20 Mbps (OBS encoding too) | 58.5 FPS | 0 | 22 | 0.4% |
| HEVC, 60 FPS, 20 Mbps (OBS encoding too) | 58.9 FPS | 0 | 16 | 0.6% |
| H.264, 144 FPS, 40 Mbps | 120.4 FPS | 0 | 355 | 0.6% |
| H.264, 240 FPS, 60 Mbps | 167.2 FPS | 0 | 1095 | 0.9% |
| HEVC, 240 FPS, 60 Mbps | 176.4 FPS | 0 | 956 | 0.7% |

- With OBS encoding 1440p at about 120 FPS on the same chip (78% encoder load), the 144 and 240 FPS runs
  dropped 379 to 2045 frames. With OBS output off they dropped none.
- Windows delivered about 190-210 frames a second, unevenly spaced. Whether the pattern, the desktop or
  capture limits this is not known, so 240 different frames a second is **not shown to work**.

### Replay buffer soak, 60 s buffer, H.264 60 FPS 20 Mbps, 16 minutes, normal desktop use and games

- Private memory 259-478 MB, going up and down without climbing. The 8.8 GB problem did not appear. This is
  NVENC; **the fix was not re-measured on Quick Sync**. The RAM budget (120 MB without the buffer) was not
  measured separately.
- 41 of 41 clips saved and decoded without errors, in 29-202 ms (median 44 ms).
- **19 frames dropped: 1 at about 60 s and 18 at about 467 s.** No clip was being saved at either time, so
  saving is not the cause here. Cause unknown. Drops are now written to the log with the time.
- Hotkeys: 20 of 20 presses arrived. With Shift also held, 0 of 3 did, so an extra modifier does block a
  hotkey. Keys were injected, not typed. This fits the two missed presses but doesn't prove it.

### Abrupt stops, same PC, Roblox open, OBS closed

- 40 of 40 short recordings (35 x 2 s, 5 x 5 s, H.264 and HEVC in turn, 1440p60) exited normally, printed a
  summary and had every frame. No drops. The abrupt stop did not happen again; its cause is still unknown.
- 6 recordings killed about 6 s after starting (mp4, mkv, mov, twice each) had 300 frames each and decoded
  without errors.

### Not done

- Quick Sync after the encoder was split into two backends: it compiles, but was not run
- A user report: the mouse cursor was not visible on screen in fullscreen Minecraft while the soak ran, and
  was fine later with no capture running. The open 26.3 instance used exclusive fullscreen. Suspect: monitor
  capture. Not confirmed, because it has not been compared with and without `replay`.
  Reported again on 3 December with only the window open, whose live preview captured the monitor with the cursor.
  Since 0.2.0 there is no preview, and while a program covers a monitor, WGC no longer captures the cursor; Glaze
  draws it into the frame (`crates/capture/src/cursor.rs`). Checked: fullscreen Minecraft is detected, and the drawn
  cursor is in the frame (144 pixels). Not checked: whether the cursor now stays visible on the owner's screen.
  In a fullscreen program whose picture stands still, the recorded cursor only moves when the picture changes.
- A key that another program registered as a hotkey reaches nobody else, not even as raw input (tested with F24).

## Milestone 3, 2 December 2026, RTX 4070 PC, OBS closed

Source: `crates/capture/examples/steady.rs`, an always-on-top 640x360 window that draws a moving bar once
per refresh and reports its own rate (240 FPS). 8 s each, 60 Mbps, frame counts checked with ffprobe.

| Run | Delivered | Dropped | Duplicated |
|---|---|---|---|
| Monitor 1440p, 60 / 120 / 144 / 240 FPS, H.264 | 60.0 / 120.0 / 144.0 / 240.0 | 0 | 0 |
| Monitor 1440p, 240 FPS, AV1 | 239.9 | 0 | 1 |
| Window, 240 FPS, H.264 | 239.9 | 0 | 1 |
| Window, 144 FPS, during a 500 ms stall | 132.4 | **10** | 83 |
| After the change below: monitor 1440p, 240 FPS | 238.8 | 0 | 10 |

- **240 real frames a second at 1440p work.** The earlier 167-176 came from `ffplay`, which isn't steady.
- **Drops and stalls:** in the 144 FPS run the test window itself reported a gap of 500.4 ms, so more than
  this app stalled. The soak's burst of 18 drops came about 32 s after a Minecraft instance was started.
  That fits a stall but is a match in time, not proof. The encoder may now fall a third of a second behind
  before frames are skipped (was 8 frames). The change wasn't tested in a real stall or a new soak.
- Windows are recorded with the title bar cropped, in the right colours, with bars for other shapes: checked
  by eye on a test pattern. Scaling, all three rate modes, software H.264 and AV1, a closed and reopened
  window, and replay with a window were run. Every codec, container and rate mode listed in
  `crates/mux/tests/hardware_file.rs` passes with NVENC and software.
- `probe`: NVENC H.264 stops before 7680x4320 (4096 wide); HEVC and AV1 accept it.
- `test`, with Roblox open: NVENC at 2560x1440 reached 333 (H.264), 297 (HEVC) and 394 (AV1) FPS; at
  3840x2160 it reached 150, 140 and 182.

### Problems and gaps

- **DXGI capture delivered no frame.** FFmpeg's own `ddagrab` printed none either within 6 s, so the cause
  is probably outside this app, but our DXGI code is unverified. `auto` uses WGC.
- The WGC `Closed` event never arrived, so closed windows are found with `IsWindow`.
- Not tested: AMF, Quick Sync since the rewrite, HDR, several monitors, scaled displays, hiding the cursor
  (the option ran, the picture wasn't checked), a 4K monitor, and 4K at 240 FPS (the measured speed says it
  will drop frames).

## Milestone 4 (audio), 2 December 2026, RTX 4070 PC

Measured with `crates/capture/examples/sync.rs`: once a second a window gets brighter and a quiet beep is
scheduled for the moment the device should play it. Recorded at 240 FPS, decoded, and compared. The test
itself is accurate to about one screen refresh. Negative means sound is early. The default output device
runs at 44.1 kHz.

| Case | Median offset |
|---|---|
| One program, mp4 / mkv / mov, separate runs | -0.2 to -9.2 ms |
| System sound, capturing the output device | **-19.5 to -24.1 ms, once -61.1 ms**; now only a fallback |
| System sound, capturing everything except this app | -2.9 to -8.4 ms |
| Replay clips and a hotkey recording | -4.3 to -4.5 ms |
| Files killed after about 6 s (mp4, mkv) | -8.1 and -3.1 ms |
| 5 minutes, one program, 300 of 300 beeps matched | -6.7 ms, range -13.8 to -5.2 |

- **The budget is 20 ms after 60 minutes. Only 5 minutes were recorded.** The offset moved from -8.3 ms (first
  five beeps) to -5.3 ms (last five). A simulated hour with a clock 500 ppm off stayed within 5 ms.
- One mkv run had an offset of -41.9 ms in at least one beep while the test window itself froze for over a
  second. Two repeats were clean (-7.6 and -7.9 ms).
- 5 minutes at 240 FPS with audio: 0 dropped, 80 duplicated, 0.6% CPU for this process.
- Also run: volume 50% (half the level), mute (silent), audio off (no audio track), a program that starts its
  sound 5 s into the recording, and a separate track for a program.
- The clip sound was recorded at first, because `MessageBeep` plays in another process. It now comes from this
  process: audible (-11 dB, measured from a second process) and absent from system sound (-91 dB).
- MP4 and MOV lost the offset of audio that starts later than the video, up to 21 ms. `delay_moov` fixes it. The
  price: a crash within the first second leaves no playable file.

Not tested: **microphones and other inputs**, unplugging or changing devices while recording, Windows 10,
several sources at once, 60 minutes, and exclusive-mode or protected audio.

## Milestone 5 (replay buffer, hotkeys, clips), 2 December 2026, RTX 4070 PC

- **Soak, 16 minutes**, whole monitor, H.264 60 FPS 20 Mbps, 60 s buffer, one silent audio track: **0 dropped**
  (19 in the soak before milestone 3), private memory 255-325 MB without climbing, 0.31% CPU for this process.
  5 of 5 clips decoded, saved in 185-201 ms including the wait for their last audio. Light desktop use; no
  game start happened during it, so the stall theory is still unproven.
- **Clips could lose their first second of sound**: the buffer moved on while a clip waited for its last audio.
  Reproduced in 6 of 24 clips (and 1 of 5 in the soak). After the fix 0 of 24.
- Hotkeys with Shift or Ctrl held: each saved its clip. Keys were injected.
- Popup: Windows reports display affinity 0x11 (excluded from capture), the focused window didn't change, it
  disappears after its time. Its look was checked by drawing it into a file, not on the real screen. Not
  checked: over games, in exclusive fullscreen, with a scaled display, or by recording the screen.
- A closed output pipe made the app panic. Fixed: a recording with closed output had all its frames.
- The memory limit now includes audio. Only the video part of the limit has a test.
- Not built: the actions `QUEUE BLUR` and `QUEUE BLUR + TIKTOK EXPORT` after a clip (need milestones 7 and 8).

## Window and blur (3 December 2026)

- Window open: at most 0.1% of all processor cores, GPU 0-2% (nvidia-smi, coarse). Memory about 120 MB idle, 320 MB
  with replay buffer, recording and preview. It appears after about 0.7 s.
- Blur of 6 s of 1080p at 240 FPS to 60 FPS with gamma 2, 12 threads, HEVC on NVENC: 38 output frames per second
  (24 before frames were read ahead and mixed in small blocks; both outputs are identical).
- A Smoothie recipe with interpolation to 480 FPS: about 1 output frame per second.
