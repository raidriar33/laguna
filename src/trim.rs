//! Hands memory back that only starting up needed.
//!
//! Nearly everything Laguna's process holds belongs to the graphics driver,
//! which builds its tables and compiles shaders as a window opens and hardly
//! looks at them again. Windows keeps those pages in RAM until it runs short;
//! this asks it to take them now. A page that is wanted after all comes back
//! by itself, so nothing is lost by asking.

use std::time::Duration;

/// A window has opened: its covers are loaded and the driver has settled.
pub const AFTER_OPENING: Duration = Duration::from_secs(12);
/// The window closed to the tray.
pub const AFTER_CLOSING: Duration = Duration::from_secs(3);
/// Someone went to another window, and did not come straight back.
pub const AFTER_LEAVING: Duration = Duration::from_secs(30);

/// Gives the memory back once `wait` has passed.
#[cfg(all(windows, not(test)))]
pub fn after(wait: Duration) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};

    /// How many wait already: enough for every reason at once, and a bound on
    /// the threads of someone who keeps switching windows.
    const MOST: usize = 3;
    static WAITING: AtomicUsize = AtomicUsize::new(0);
    if WAITING.fetch_add(1, Ordering::Relaxed) >= MOST {
        WAITING.fetch_sub(1, Ordering::Relaxed);
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("trim".into())
        .stack_size(64 * 1024)
        .spawn(move || {
            std::thread::sleep(wait);
            WAITING.fetch_sub(1, Ordering::Relaxed);
            // SAFETY: a plain call on this process; the two values ask for
            // the trim and set no limit.
            unsafe { SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX) };
        });
    if let Err(error) = spawned {
        WAITING.fetch_sub(1, Ordering::Relaxed);
        log::debug!("Memory is not handed back: {error}");
    }
}

/// Elsewhere the system's allocator and driver are left to themselves.
#[cfg(any(not(windows), test))]
pub fn after(_wait: Duration) {}
