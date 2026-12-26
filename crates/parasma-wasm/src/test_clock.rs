//! The clock of the tests that hold a step to a bound of time.

/// The processor time this thread has taken, in seconds, which other programs
/// do not add to as they do to a clock's.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn processor_seconds() -> f64 {
    use std::ffi::{c_int, c_long};
    #[repr(C)]
    struct Timespec {
        seconds: c_long,
        nanoseconds: c_long,
    }
    extern "C" {
        fn clock_gettime(clock: c_int, time: *mut Timespec) -> c_int;
    }
    // CLOCK_THREAD_CPUTIME_ID in the <time.h> of each.
    let clock = if cfg!(target_os = "macos") { 16 } else { 3 };
    let mut time = Timespec {
        seconds: 0,
        nanoseconds: 0,
    };
    // SAFETY: `time` is the C library's `struct timespec`, whose two fields are a
    // `long` each on these systems, and it outlives the call.
    let failed = unsafe { clock_gettime(clock, &mut time) };
    assert_eq!(failed, 0, "no such clock");
    time.seconds as f64 + time.nanoseconds as f64 / 1e9
}

/// Declared: elsewhere it is the time of a clock.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) fn processor_seconds() -> f64 {
    let now = std::time::SystemTime::now();
    let since = now.duration_since(std::time::UNIX_EPOCH);
    since.unwrap_or_default().as_secs_f64()
}
