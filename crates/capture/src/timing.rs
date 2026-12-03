use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE},
        System::{
            Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
            Threading::*,
        },
    },
    core::Result,
};

/// QPC time in 100 ns units, the clock WGC uses for `SystemRelativeTime`.
pub fn now_100ns() -> i64 {
    let mut count = 0;
    // SAFETY: the pointer is valid; this call cannot fail on supported Windows versions.
    let _ = unsafe { QueryPerformanceCounter(&mut count) };
    ticks_to_100ns(count)
}

pub(crate) fn ticks_to_100ns(ticks: i64) -> i64 {
    let mut freq = 0;
    // SAFETY: the pointer is valid; this call cannot fail on supported Windows versions.
    let _ = unsafe { QueryPerformanceFrequency(&mut freq) };
    (i128::from(ticks) * 10_000_000 / i128::from(freq.max(1))) as i64
}

/// High-resolution waitable timer.
pub struct Deadline(HANDLE);

// SAFETY: a kernel handle can be used from any thread.
unsafe impl Send for Deadline {}

impl Deadline {
    pub fn new() -> Result<Self> {
        // SAFETY: no pointers are passed; the handle is closed in Drop.
        unsafe {
            CreateWaitableTimerExW(
                None,
                None,
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )
            .map(Self)
        }
    }

    /// Sleeps until `when` on the `now_100ns` clock; returns at once if it has passed.
    pub fn wait_until(&self, when: i64) -> Result<()> {
        let remaining = when - now_100ns();
        if remaining > 0 {
            // SAFETY: the handle is open; a negative due time is relative, in 100 ns units.
            unsafe {
                SetWaitableTimer(self.0, &-remaining, 0, None, None, false)?;
                WaitForSingleObject(self.0, INFINITE);
            }
        }
        Ok(())
    }
}

impl Drop for Deadline {
    fn drop(&mut self) {
        // SAFETY: the handle is owned by self and closed once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deadline_is_not_early() {
        let timer = Deadline::new().unwrap();
        let when = now_100ns() + 50_000;
        timer.wait_until(when).unwrap();
        assert!(now_100ns() >= when - 1_000);
    }
}
