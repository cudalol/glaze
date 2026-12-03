//! Opening WASAPI streams: device loopback, inputs and single programs.
//!
//! Follows OBS Studio's `plugins/win-wasapi/win-wasapi.cpp` (GPL-2.0-or-later).

use crate::lane::{RATE, Sample};
use std::{
    mem::ManuallyDrop,
    sync::{
        OnceLock,
        mpsc::{SyncSender, sync_channel},
    },
    time::Duration,
};
use windows::{
    Win32::{
        Devices::FunctionDiscovery::PKEY_Device_FriendlyName,
        Foundation::{CloseHandle, E_FAIL},
        Media::Audio::*,
        System::{
            Com::{
                BLOB, CLSCTX_ALL, CoCreateInstance, CoIncrementMTAUsage, CoTaskMemFree, STGM_READ,
                StructuredStorage::{
                    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
                },
            },
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                TH32CS_SNAPPROCESS,
            },
            Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
            Variant::VT_BLOB,
        },
    },
    core::{Error, HRESULT, IUnknown, Interface, Ref, Result, implement},
};

/// How much audio Windows keeps for us, in 100 ns units.
const BUFFER: i64 = 2_000_000;
static SILENCE: [Sample; 480] = [[0.0; 2]; 480];

/// The time on the clock that capture times use, in 100 ns units.
pub fn now() -> i64 {
    let (mut count, mut frequency) = (0, 0);
    // SAFETY: both pointers are valid; these calls cannot fail on supported Windows versions.
    unsafe {
        let _ = QueryPerformanceCounter(&mut count);
        let _ = QueryPerformanceFrequency(&mut frequency);
    }
    (i128::from(count) * 10_000_000 / i128::from(frequency.max(1))) as i64
}

/// Keeps the multithreaded COM apartment alive until the process ends, for every thread.
pub(crate) fn start_com() -> Result<()> {
    static STARTED: OnceLock<Result<()>> = OnceLock::new();
    STARTED
        // SAFETY: no preconditions. The cookie is dropped on purpose and never released.
        .get_or_init(|| unsafe { CoIncrementMTAUsage() }.map(|_| ()))
        .clone()
}

fn enumerator() -> Result<IMMDeviceEnumerator> {
    start_com()?;
    // SAFETY: COM is running and the class is part of Windows.
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

fn id(device: &IMMDevice) -> Result<String> {
    // SAFETY: Windows allocates the string, which is copied and then freed once.
    unsafe {
        let text = device.GetId()?;
        let id = text.to_string().unwrap_or_default();
        CoTaskMemFree(Some(text.as_ptr().cast()));
        Ok(id)
    }
}

fn name(device: &IMMDevice) -> Result<String> {
    // SAFETY: plain property access on a live device.
    unsafe {
        let store = device.OpenPropertyStore(STGM_READ)?;
        Ok(store.GetValue(&PKEY_Device_FriendlyName)?.to_string())
    }
}

/// Names of the connected microphones and other inputs.
pub fn inputs() -> Result<Vec<String>> {
    // SAFETY: plain enumeration; every index is below the count.
    unsafe {
        let list = enumerator()?.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)?;
        (0..list.GetCount()?)
            .map(|i| name(&list.Item(i)?))
            .collect()
    }
}

#[derive(Debug)]
pub(crate) enum Target<'a> {
    /// Everything that plays, except this program, so that its clip sound isn't recorded.
    System,
    /// Everything the default output plays, for Windows versions without the above. Its timing
    /// depends on the device: 20 ms early, once 61 ms, on the PC it was measured on.
    Output,
    /// An input by name; empty means the default one.
    Input(&'a str),
    /// A process and its children.
    Process(u32),
}

impl Target<'_> {
    fn device(&self) -> Result<Option<IMMDevice>> {
        // SAFETY: plain lookups; every index is below the count.
        unsafe {
            let all = enumerator()?;
            match self {
                Self::Process(_) | Self::System => Ok(None),
                Self::Output => all.GetDefaultAudioEndpoint(eRender, eConsole).map(Some),
                Self::Input("") => all.GetDefaultAudioEndpoint(eCapture, eConsole).map(Some),
                Self::Input(wanted) => {
                    let list = all.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)?;
                    for i in 0..list.GetCount()? {
                        let device = list.Item(i)?;
                        if name(&device)? == *wanted {
                            return Ok(Some(device));
                        }
                    }
                    Err(Error::new(E_FAIL, "this input is not connected"))
                }
            }
        }
    }

    /// Changes when another device becomes the default one.
    pub fn device_id(&self) -> Option<String> {
        id(&self.device().ok()??).ok()
    }
}

/// A running capture that delivers 48 kHz stereo.
pub(crate) struct Stream {
    client: IAudioClient,
    capture: IAudioCaptureClient,
}

impl Stream {
    pub fn open(target: &Target) -> Result<Self> {
        let format = WAVEFORMATEX {
            wFormatTag: 3, // WAVE_FORMAT_IEEE_FLOAT
            nChannels: 2,
            nSamplesPerSec: RATE as u32,
            nAvgBytesPerSec: RATE as u32 * 8,
            nBlockAlign: 8,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        // Windows converts whatever the device uses.
        let mut flags =
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        if !matches!(target, Target::Input(_)) {
            flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
        }
        // SAFETY: the format outlives the call, and the interfaces belong to the same client.
        unsafe {
            let client: IAudioClient = match (target, target.device()?) {
                (Target::Process(process), _) => {
                    activate_process(*process, PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE)?
                }
                (Target::System, _) => activate_process(
                    std::process::id(),
                    PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
                )?,
                (_, Some(device)) => device.Activate(CLSCTX_ALL, None)?,
                _ => return Err(Error::empty()),
            };
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, BUFFER, 0, &format, None)?;
            let capture = client.GetService()?;
            client.Start()?;
            Ok(Self { client, capture })
        }
    }

    /// Hands every waiting packet to `sink` with the time of its first sample.
    pub fn read(&self, mut sink: impl FnMut(i64, &[Sample])) -> Result<()> {
        // SAFETY: Windows keeps the buffer valid until ReleaseBuffer, and it holds `frames`
        // samples in the format chosen in `open`.
        unsafe {
            while self.capture.GetNextPacketSize()? > 0 {
                let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0_u32, 0_u32);
                let mut time = 0_u64;
                self.capture.GetBuffer(
                    &mut data,
                    &mut frames,
                    &mut flags,
                    None,
                    Some(&mut time),
                )?;
                let bad = flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32 != 0;
                let time = if time == 0 || bad {
                    now() - i64::from(frames) * 10_000_000 / RATE
                } else {
                    time as i64
                };
                let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
                if silent || data.is_null() {
                    // The buffer's contents are undefined, but the time it covers counts.
                    let mut done = 0;
                    while done < frames {
                        let part = (frames - done).min(SILENCE.len() as u32);
                        let offset = i64::from(done) * 10_000_000 / RATE;
                        sink(time + offset, &SILENCE[..part as usize]);
                        done += part;
                    }
                } else {
                    let samples = std::slice::from_raw_parts(data.cast(), frames as usize);
                    sink(time, samples);
                }
                self.capture.ReleaseBuffer(frames)?;
            }
        }
        Ok(())
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        // SAFETY: stopping is always allowed.
        let _ = unsafe { self.client.Stop() };
    }
}

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Activated(SyncSender<()>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Activated_Impl {
    fn ActivateCompleted(
        &self,
        _operation: Ref<IActivateAudioInterfaceAsyncOperation>,
    ) -> Result<()> {
        let _ = self.0.try_send(());
        Ok(())
    }
}

/// Opens the virtual device that plays one process and its children, or everything else. Microsoft documents it
/// from build 20348; OBS uses it from 19041, and so does this. Older builds return an error.
fn activate_process(process: u32, mode: PROCESS_LOOPBACK_MODE) -> Result<IAudioClient> {
    start_com()?;
    let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: process,
                ProcessLoopbackMode: mode,
            },
        },
    };
    // Never dropped: dropping would make Windows free `params`, which lives on the stack.
    let wrapped = ManuallyDrop::new(PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_BLOB,
                Anonymous: PROPVARIANT_0_0_0 {
                    blob: BLOB {
                        cbSize: size_of_val(&params) as u32,
                        pBlobData: (&raw mut params).cast(),
                    },
                },
                ..Default::default()
            }),
        },
    });
    let (sender, done) = sync_channel(1);
    let handler: IActivateAudioInterfaceCompletionHandler = Activated(sender).into();
    // SAFETY: the parameters outlive the operation, which is waited for below. Windows copies
    // them during the call.
    unsafe {
        let operation = ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&*wrapped),
            &handler,
        )?;
        done.recv_timeout(Duration::from_secs(5))
            .map_err(|_| Error::new(E_FAIL, "Windows didn't answer within 5 seconds"))?;
        let (mut code, mut client) = (HRESULT(0), None::<IUnknown>);
        operation.GetActivateResult(&mut code, &mut client)?;
        code.ok()?;
        client.ok_or_else(Error::empty)?.cast()
    }
}

/// Processes named `exe` whose parent isn't one of them; capturing these includes the others.
pub(crate) fn roots(exe: &str) -> Result<Vec<u32>> {
    let mut found: Vec<(u32, u32)> = Vec::new();
    // SAFETY: the entry has its size set and outlives the calls; the handle is closed once.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)?;
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more {
            let name = entry.szExeFile.split(|c| *c == 0).next().unwrap_or(&[]);
            if String::from_utf16_lossy(name).eq_ignore_ascii_case(exe) {
                found.push((entry.th32ProcessID, entry.th32ParentProcessID));
            }
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
    }
    Ok(found
        .iter()
        .filter(|(_, parent)| !found.iter().any(|(id, _)| id == parent))
        .map(|(id, _)| *id)
        .collect())
}

/// File names of the programs that have a sound session on any output.
pub fn playing_apps() -> Result<Vec<String>> {
    let mut names = Vec::new();
    // SAFETY: plain enumeration; every index is below the count.
    unsafe {
        let devices = enumerator()?.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        let mut ids = Vec::new();
        for d in 0..devices.GetCount()? {
            let sessions = || -> Result<_> {
                let manager: IAudioSessionManager2 = devices.Item(d)?.Activate(CLSCTX_ALL, None)?;
                manager.GetSessionEnumerator()
            };
            // A device that just disappeared doesn't hide the others.
            let Ok(sessions) = sessions() else { continue };
            for i in 0..sessions.GetCount()? {
                let session: IAudioSessionControl2 = sessions.GetSession(i)?.cast()?;
                ids.push(session.GetProcessId().unwrap_or(0));
            }
        }
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)?;
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more {
            let id = entry.th32ProcessID;
            if id != 0 && id != std::process::id() && ids.contains(&id) {
                let name = entry.szExeFile.split(|c| *c == 0).next().unwrap_or(&[]);
                names.push(String::from_utf16_lossy(name));
            }
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
    }
    names.sort_by_key(|n| n.to_lowercase());
    names.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    Ok(names)
}
