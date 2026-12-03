//! Capturing again after the first capture thread has ended must work. It used to crash.

use glaze_capture::{Capture, Gpu, Method, Options, Source, monitors};
use std::{thread, time::Duration};

#[test]
fn capture_can_start_again_on_a_new_thread() {
    if monitors().unwrap().is_empty() {
        eprintln!("SKIPPED: no monitor is attached to the desktop");
        return;
    }
    for round in 0..5 {
        let frames = thread::spawn(|| {
            let monitor = &monitors().unwrap()[0];
            let gpu = Gpu::for_monitor(monitor).unwrap();
            let options = Options {
                fps: 60,
                cursor: true,
                method: Method::Wgc,
            };
            let source = Source::Monitor(monitor.clone());
            let mut capture = Capture::start(&gpu, &source, options).unwrap();
            (0..10)
                .filter(|_| capture.next(Duration::from_millis(100)).unwrap().is_some())
                .count()
        })
        .join()
        .unwrap();
        assert!(frames > 0, "no frame in round {round}");
    }
}
