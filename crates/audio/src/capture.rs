//! Keeps every audio source running and mixes them.

use crate::{
    device::{Stream, Target, roots},
    lane::{Lane, Sample},
};
use std::{
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const POLL: Duration = Duration::from_millis(5);
/// How often to look for new processes, a new default device or a reconnected one.
const CHECK: Duration = Duration::from_millis(700);

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    /// Everything that plays, except this program.
    System,
    /// A microphone or other input by name; empty means the default one.
    Input(String),
    /// Every process with this executable name, and their children.
    App(String),
}

#[derive(Clone, Debug)]
pub struct Input {
    pub kind: Kind,
    /// 1.0 leaves the volume as it is.
    pub gain: f32,
}

type Lanes = Arc<Mutex<Vec<Arc<Mutex<Lane>>>>>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panicking capture thread leaves audio behind that is still fine to read.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Running {
    gain: f32,
    lanes: Lanes,
}

/// Captures all inputs until it is dropped. Inputs that aren't there yet are picked up later.
pub struct Capture {
    inputs: Vec<Running>,
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl Capture {
    pub fn start(inputs: &[Input]) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let mut threads = Vec::new();
        let inputs = inputs
            .iter()
            .map(|input| {
                let lanes = Lanes::default();
                let (kind, for_thread, stop) = (input.kind.clone(), lanes.clone(), stop.clone());
                threads.push(thread::spawn(move || match kind {
                    Kind::App(exe) => follow_app(&exe, &for_thread, &stop),
                    Kind::System => {
                        let lane = add_lane(&for_thread);
                        let target = match Stream::open(&Target::System) {
                            Ok(_) => Target::System,
                            Err(e) => {
                                tracing::warn!("capturing the output device instead: {e}");
                                Target::Output
                            }
                        };
                        record(&target, &lane, &|| stop.load(Relaxed));
                    }
                    Kind::Input(name) => {
                        let lane = add_lane(&for_thread);
                        record(&Target::Input(&name), &lane, &|| stop.load(Relaxed));
                    }
                }));
                Running {
                    gain: input.gain,
                    lanes,
                }
            })
            .collect();
        Self {
            inputs,
            stop,
            threads,
        }
    }

    /// Writes the audio from timeline position `from` on. A mix without an owner gets every input,
    /// the others only the input they name. Each call has to continue where the last one ended.
    pub fn mix(&self, from: i64, owners: &[Option<usize>], mixes: &mut [Vec<Sample>]) {
        let Some(length) = mixes.first().map(Vec::len) else {
            return;
        };
        for mix in mixes.iter_mut() {
            mix.fill([0.0; 2]);
        }
        let mut own = vec![[0.0; 2]; length];
        for (i, input) in self.inputs.iter().enumerate() {
            own.fill([0.0; 2]);
            for lane in lock(&input.lanes).iter() {
                lock(lane).add_to(from, input.gain, &mut own);
            }
            for (owner, mix) in owners.iter().zip(mixes.iter_mut()) {
                if owner.is_none_or(|o| o == i) {
                    for (target, sample) in mix.iter_mut().zip(&own) {
                        target[0] += sample[0];
                        target[1] += sample[1];
                    }
                }
            }
        }
        // Several loud sources together can exceed full scale.
        for sample in mixes.iter_mut().flatten() {
            sample[0] = sample[0].clamp(-1.0, 1.0);
            sample[1] = sample[1].clamp(-1.0, 1.0);
        }
    }

    /// The loudest sample of each input since the last call, after its volume setting. `None`
    /// means nothing is connected: the program isn't running or the device is missing.
    pub fn peaks(&self) -> Vec<Option<f32>> {
        self.inputs
            .iter()
            .map(|input| {
                let lanes = lock(&input.lanes);
                let loudest = lanes.iter().map(|l| lock(l).take_peak());
                loudest.reduce(f32::max).map(|peak| peak * input.gain)
            })
            .collect()
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

fn add_lane(lanes: &Lanes) -> Arc<Mutex<Lane>> {
    let lane = Arc::new(Mutex::new(Lane::default()));
    lock(lanes).push(lane.clone());
    lane
}

fn wait(length: Duration, done: &dyn Fn() -> bool) {
    let until = Instant::now() + length;
    while Instant::now() < until && !done() {
        thread::sleep(POLL * 4);
    }
}

/// Captures `target` until `done`, and reopens it when the device changes or disappears.
fn record(target: &Target, lane: &Mutex<Lane>, done: &dyn Fn() -> bool) {
    let mut reported = false;
    while !done() {
        let stream = match Stream::open(target) {
            Ok(stream) => stream,
            Err(e) => {
                if !reported {
                    tracing::warn!(?target, "audio source can't be opened, retrying: {e}");
                    reported = true;
                }
                wait(CHECK, done);
                continue;
            }
        };
        tracing::info!(?target, "audio source opened");
        reported = false;
        let opened = target.device_id();
        let mut next = Instant::now() + CHECK;
        while !done() {
            if let Err(e) = stream.read(|time, samples| lock(lane).push(time, samples)) {
                tracing::warn!(?target, "audio source stopped, reopening it: {e}");
                break;
            }
            if Instant::now() >= next {
                next = Instant::now() + CHECK;
                if target.device_id() != opened {
                    tracing::info!(?target, "the audio device changed");
                    break;
                }
            }
            thread::sleep(POLL);
        }
    }
}

struct Process {
    id: u32,
    ended: Arc<AtomicBool>,
    lane: Arc<Mutex<Lane>>,
}

/// Captures every process named `exe`, including ones that start later.
fn follow_app(exe: &str, lanes: &Lanes, stop: &AtomicBool) {
    let mut running: Vec<Process> = Vec::new();
    // Lanes of ended processes, kept until what they played last has been mixed.
    let mut ending: Vec<(Instant, Arc<Mutex<Lane>>)> = Vec::new();
    thread::scope(|scope| {
        while !stop.load(Relaxed) {
            ending.retain(|(when, lane)| {
                let keep = when.elapsed() < CHECK;
                if !keep {
                    lock(lanes).retain(|l| !Arc::ptr_eq(l, lane));
                }
                keep
            });
            match roots(exe) {
                Ok(now) => {
                    running.retain(|process| {
                        let alive = now.contains(&process.id);
                        if !alive {
                            process.ended.store(true, Relaxed);
                            ending.push((Instant::now(), process.lane.clone()));
                        }
                        alive
                    });
                    for id in now {
                        if running.iter().any(|p| p.id == id) {
                            continue;
                        }
                        let (ended, lane) = (Arc::new(AtomicBool::new(false)), add_lane(lanes));
                        let (flag, target) = (ended.clone(), lane.clone());
                        scope.spawn(move || {
                            record(&Target::Process(id), &target, &|| {
                                stop.load(Relaxed) || flag.load(Relaxed)
                            });
                        });
                        running.push(Process { id, ended, lane });
                    }
                }
                Err(e) => tracing::warn!("can't list processes: {e}"),
            }
            wait(CHECK, &|| stop.load(Relaxed));
        }
    });
}
