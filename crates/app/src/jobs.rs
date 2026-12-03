//! The queue for blurring, exporting and trimming. One job runs at a time.

use crate::engine;
use glaze_blur::{Config, Job as Render, Tools, render};
use glaze_export::{Export, export};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    thread,
    time::Duration,
};

#[derive(Clone)]
pub enum Kind {
    Blur(Config),
    Tiktok {
        blur: Option<Config>,
        step: u32,
        patch: bool,
    },
    /// Start and end in seconds. Exact cuts encode again; fast ones start on a keyframe.
    Trim {
        from: f64,
        to: f64,
        exact: bool,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Waiting,
    Running { done: f64, fps: f64 },
    Done(Vec<String>),
    Failed(String),
}

#[derive(Clone)]
pub struct Job {
    pub id: u64,
    pub input: PathBuf,
    pub output: PathBuf,
    pub kind: Kind,
    pub state: State,
    stop: Arc<AtomicBool>,
}

#[derive(Clone)]
pub struct Queue {
    jobs: Arc<Mutex<Vec<Job>>>,
    pub paused: Arc<AtomicBool>,
    pub tools: Option<Tools>,
}

/// FFmpeg's programs, next to the app or in the source folder.
fn find_tools() -> Option<Tools> {
    let exe = std::env::current_exe().ok()?;
    let beside = exe.parent()?.to_path_buf();
    let source = exe
        .ancestors()
        .map(|a| a.join("third_party/ffmpeg/ffmpeg-9.1-full_build-shared/bin"));
    std::iter::once(beside).chain(source).find_map(|folder| {
        let tools = Tools {
            ffmpeg: folder.join("ffmpeg.exe"),
            ffprobe: folder.join("ffprobe.exe"),
        };
        (tools.ffmpeg.is_file() && tools.ffprobe.is_file()).then_some(tools)
    })
}

pub fn free_name(input: &Path, suffix: &str, extension: &str) -> PathBuf {
    let stem = input.file_stem().unwrap_or_default().to_string_lossy();
    (1..)
        .map(|n| {
            let number = if n == 1 {
                String::new()
            } else {
                format!(" {n}")
            };
            input.with_file_name(format!("{stem}{suffix}{number}.{extension}"))
        })
        .find(|p| !p.exists() && !p.with_extension("part").exists())
        .unwrap_or_else(|| input.with_extension("new"))
}

impl Queue {
    pub fn start() -> Self {
        let queue = Self {
            jobs: Arc::default(),
            paused: Arc::default(),
            tools: find_tools(),
        };
        let worker = queue.clone();
        thread::spawn(move || {
            loop {
                worker.run_next();
                thread::sleep(Duration::from_millis(200));
            }
        });
        queue
    }

    fn lock(&self) -> MutexGuard<'_, Vec<Job>> {
        self.jobs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn list(&self) -> Vec<Job> {
        self.lock().clone()
    }

    pub fn active(&self) -> bool {
        self.lock()
            .iter()
            .any(|j| matches!(j.state, State::Running { .. } | State::Waiting))
    }

    pub fn add(&self, input: &Path, output: PathBuf, kind: Kind) {
        let mut jobs = self.lock();
        let id = jobs.iter().map(|j| j.id).max().unwrap_or(0) + 1;
        jobs.push(Job {
            id,
            input: input.into(),
            output,
            kind,
            state: State::Waiting,
            stop: Arc::default(),
        });
    }

    /// Cancels a running job, or takes any other out of the list.
    pub fn remove(&self, id: u64) {
        self.lock().retain(|j| {
            let running = matches!(j.state, State::Running { .. });
            if j.id == id && running {
                j.stop.store(true, Relaxed);
            }
            j.id != id || running
        });
    }

    pub fn retry(&self, id: u64) {
        if let Some(job) = self.lock().iter_mut().find(|j| j.id == id) {
            job.state = State::Waiting;
            job.stop = Arc::default();
        }
    }

    pub fn move_up(&self, id: u64) {
        let mut jobs = self.lock();
        if let Some(i) = jobs.iter().position(|j| j.id == id)
            && i > 0
        {
            jobs.swap(i, i - 1);
        }
    }

    fn set(&self, id: u64, state: State) {
        if let Some(job) = self.lock().iter_mut().find(|j| j.id == id) {
            job.state = state;
        }
    }

    fn run_next(&self) {
        if self.paused.load(Relaxed) {
            return;
        }
        let Some(job) = self
            .lock()
            .iter()
            .find(|j| j.state == State::Waiting)
            .cloned()
        else {
            return;
        };
        let Some(tools) = &self.tools else {
            self.set(
                job.id,
                State::Failed("ffmpeg.exe is missing next to Glaze.".into()),
            );
            return;
        };
        self.set(
            job.id,
            State::Running {
                done: 0.0,
                fps: 0.0,
            },
        );
        let report = |p: glaze_blur::Progress| {
            let (done, fps) = (p.done, p.fps);
            self.set(job.id, State::Running { done, fps });
        };
        let result = match &job.kind {
            Kind::Blur(config) => {
                let work = Render {
                    input: &job.input,
                    output: &job.output,
                    config,
                    encode: None,
                    size: None,
                    first_audio_only: false,
                };
                render(tools, &work, &job.stop, report)
            }
            Kind::Tiktok { blur, step, patch } => {
                let work = Export {
                    input: &job.input,
                    output: &job.output,
                    blur: blur.as_ref(),
                    step: *step,
                    patch: *patch,
                };
                export(tools, &work, &job.stop, report)
            }
            Kind::Trim { from, to, exact } => trim(tools, &job, *from, *to, *exact),
        };
        let name = job
            .output
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        match result {
            Ok(notes) => {
                engine::say(format!("{name} is ready"), false);
                engine::status().files += 1;
                self.set(job.id, State::Done(notes));
            }
            Err(e) => {
                engine::say(format!("{name}: {e}"), e != "Cancelled.");
                self.set(job.id, State::Failed(e));
            }
        }
    }
}

fn trim(tools: &Tools, job: &Job, from: f64, to: f64, exact: bool) -> Result<Vec<String>, String> {
    let partial = job.output.with_extension("part");
    let mut command = tools.command(false);
    command
        .args(["-v", "error", "-y", "-ss", &from.to_string(), "-i"])
        .arg(&job.input)
        .args(["-t", &(to - from).to_string(), "-map", "0"]);
    if exact {
        command.args([
            "-c:v", "libx264", "-preset", "fast", "-crf", "16", "-c:a", "aac",
        ]);
        command.args(["-b:a", "320k"]);
    } else {
        command.args(["-c", "copy", "-avoid_negative_ts", "make_zero"]);
    }
    let mkv = job.output.extension().is_some_and(|e| e == "mkv");
    let out = command
        .args(["-f", if mkv { "matroska" } else { "mp4" }])
        .arg(&partial)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("FFmpeg can't be started: {e}"))?;
    if !out.status.success() {
        let _ = std::fs::remove_file(&partial);
        return Err(String::from_utf8_lossy(&out.stderr).trim().into());
    }
    std::fs::rename(&partial, &job.output).map_err(|e| e.to_string())?;
    Ok(Vec::new())
}
