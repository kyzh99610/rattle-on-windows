//! Programs that only know X11, which Linux showed windows with before Wayland. Xwayland understands them and draws
//! into windows of Wayland, and `xwayland-satellite` takes care of Xwayland. Both are programs of the Linux system. They
//! start when somebody needs them, and end when nobody does any more.

use crate::files;
use crate::{bundle, tree, win::*};
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::{Once, atomic::{AtomicBool, Ordering::SeqCst}};
use std::time::{Duration, Instant};

const SOCKET: &[u8] = b"/tmp/.X11-unix/X0";
pub const DISPLAY: &str = ":0";
const HELPER: &str = "/usr/bin/xwayland-satellite";
/// Tells the bridge in that process to end it in time.
pub const VARIABLE: &str = "RATTLE_WIN_SERVES_X11";

pub fn is_at(name: &[u8]) -> bool { name == SOCKET }

/// Everybody who uses it has an event of this name open.
fn sign() -> Vec<u16> {
    let hash = tree::root().unwrap_or_default().to_lowercase().bytes().fold(0xcbf2_9ce4_8422_2325u64, |hash, byte| (hash ^ byte as u64).wrapping_mul(0x100_0000_01b3));
    super::wide(&format!("Local\\rattle-win-x11-{hash:x}"))
}

/// This process uses it from now on until it ends.
pub fn use_it() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| { unsafe { CreateEventW(std::ptr::null(), 1, 0, sign().as_ptr()) }; });
}

/// Starts it. Returns whether that has a point.
pub fn start() -> bool {
    if tree::root().is_none() || bundle::own().is_some() { return false; }
    if !files::resolve(HELPER).is_ok_and(|path| path.is_file()) {
        static ONCE: Once = Once::new();
        const ERRORS: u32 = -12i32 as u32;
        ONCE.call_once(|| if files::is_console(unsafe { GetStdHandle(ERRORS) }) { eprintln!("rattle-win: this program needs X11 to show windows. Install the package xwayland-satellite for that, such as with `apk add xwayland-satellite`."); });
        return false;
    }
    use_it();
    const NO_WINDOW: u32 = 0x0800_0000;
    let Ok(own) = std::env::current_exe() else { return false };
    let mut command = Command::new(own);
    command.args(["in", tree::root().unwrap_or_default(), HELPER, DISPLAY]).env(VARIABLE, "1").env_remove(tree::VARIABLE).env_remove("RATTLE_WIN_TRACE").creation_flags(NO_WINDOW);
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().is_ok()
}

/// Waits until somebody listens there.
pub fn wait<T>(mut find: impl FnMut() -> Option<T>) -> Option<T> {
    const LONGEST: Duration = Duration::from_secs(15);
    let start = Instant::now();
    while start.elapsed() < LONGEST {
        if let Some(found) = find() { return Some(found); }
        std::thread::sleep(Duration::from_millis(10));
    }
    None
}

static SERVES: AtomicBool = AtomicBool::new(false);
/// Whether the windows here are those of X11 programs.
pub fn serves() -> bool { SERVES.load(SeqCst) }

/// In the process of the helper: ends it a while after the last one who used it.
pub fn keep() {
    if std::env::var_os(VARIABLE).is_none() { return; }
    SERVES.store(true, SeqCst);
    // Programs that it starts are others.
    unsafe { std::env::remove_var(VARIABLE) };
    std::thread::spawn(|| {
        const PAUSE: Duration = Duration::from_secs(1);
        const PATIENCE: u32 = 10;
        let mut alone = 0;
        while alone < PATIENCE {
            std::thread::sleep(PAUSE);
            const ONLY_LOOKS: u32 = 0x10_0000;
            let found = unsafe { OpenEventW(ONLY_LOOKS, 0, sign().as_ptr()) };
            if found != 0 { unsafe { CloseHandle(found) }; alone = 0; } else { alone += 1; }
        }
        unsafe { TerminateProcess(GetCurrentProcess(), 0) };
    });
}
