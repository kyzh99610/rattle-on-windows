//! Runs programs with windows where nobody sees them, looks at what they draw, and uses their mouse and their keys. It's
//! for testing. What to do comes as lines from standard input:
//!
//! ```text
//! run COMMAND              starts a program
//! wait MILLISECONDS
//! until TEXT [SECONDS]     waits for a window whose title has this in it
//! list                     says which windows there are, the newest first
//! use NUMBER               the window of that list that all of the following is about, which is otherwise the newest
//! shot FILE                writes a picture of the window, as BMP, and says how many colours it has
//! focus                    gives it the keyboard
//! move X Y, down [BUTTON], up [BUTTON], click X Y [BUTTON], wheel STEPS
//! key NUMBER..., type TEXT, press NUMBER... (together), say TEXT (without keys), drop FILE
//! size WIDTH HEIGHT, close, post MESSAGE W L
//! ended [SECONDS]          waits for all programs to end, and says with what
//! copy TEXT, clipboard     fills the clipboard, and says what is in it
//! ```
//!
//! With `--apart`, they have a clipboard of their own, but Windows doesn't draw them. With `--seen`, they are on the
//! user's desktop after all, which shows what they really look like.

#![allow(non_snake_case)]
use std::ffi::c_void;
use std::io::BufRead;
use std::ptr::{null, null_mut};

type H = isize;
#[repr(C)] #[derive(Default, Clone, Copy, Debug)] struct Edges { left: i32, top: i32, right: i32, bottom: i32 }
#[repr(C)] struct Startup { size: u32, a: *const u16, desktop: *const u16, title: *const u16, rest: [u32; 8], flags: u32, more: [u16; 2], b: *const u8, input: H, output: H, error: H }
#[repr(C)] #[derive(Default)] struct Started { process: H, thread: H, ids: [u32; 2] }
#[repr(C)] struct Info { size: u32, w: i32, h: i32, planes: u16, bits: u16, compression: u32, rest: [u32; 5] }

#[link(name = "user32")]
unsafe extern "system" {
    fn CreateDesktopW(name: *const u16, a: *const u16, b: *const c_void, flags: u32, access: u32, c: *const c_void) -> H;
    fn SetThreadDesktop(d: H) -> i32;
    fn GetThreadDesktop(thread: u32) -> H;
    fn CreateWindowStationW(name: *const u16, flags: u32, access: u32, a: *const c_void) -> H;
    fn SetProcessWindowStation(station: H) -> i32;
    fn GetUserObjectInformationW(of: H, what: i32, to: *mut c_void, size: u32, needed: *mut u32) -> i32;
    fn OpenClipboard(w: H) -> i32;
    fn CloseClipboard() -> i32;
    fn EmptyClipboard() -> i32;
    fn GetClipboardData(format: u32) -> H;
    fn SetClipboardData(format: u32, data: H) -> H;
    fn EnumClipboardFormats(after: u32) -> u32;
    fn EnumDesktopWindows(d: H, run: unsafe extern "system" fn(H, *mut c_void) -> i32, with: *mut c_void) -> i32;
    fn GetWindowTextW(w: H, to: *mut u16, room: i32) -> i32;
    fn GetClassNameW(w: H, to: *mut u16, room: i32) -> i32;
    fn GetWindowRect(w: H, to: *mut Edges) -> i32;
    fn GetClientRect(w: H, to: *mut Edges) -> i32;
    fn ClientToScreen(w: H, at: *mut [i32; 2]) -> i32;
    fn GetWindowLongPtrW(w: H, which: i32) -> isize;
    fn PrintWindow(w: H, dc: H, flags: u32) -> i32;
    fn PostMessageW(w: H, what: u32, a: usize, b: isize) -> i32;
    fn SetWindowPos(w: H, after: H, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> i32;
    fn GetDC(w: H) -> H;
    fn SetForegroundWindow(w: H) -> i32;
    fn GetWindowThreadProcessId(w: H, process: *mut u32) -> u32;
    fn GetGUIThreadInfo(thread: u32, to: *mut Focus) -> i32;
    fn MapVirtualKeyW(code: u32, how: u32) -> u32;
    fn VkKeyScanW(c: u16) -> i16;
    fn SetThreadDpiAwarenessContext(how: isize) -> isize;
}
#[link(name = "dwmapi")]
unsafe extern "system" { fn DwmGetWindowAttribute(w: H, which: u32, to: *mut Edges, size: u32) -> i32; }

#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateCompatibleDC(dc: H) -> H;
    fn CreateDIBSection(dc: H, info: *const Info, usage: u32, bits: *mut *mut u8, section: H, offset: u32) -> H;
    fn SelectObject(dc: H, what: H) -> H;
    fn DeleteDC(dc: H) -> i32;
    fn DeleteObject(what: H) -> i32;
}
#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateProcessW(name: *const u16, line: *mut u16, a: *const c_void, b: *const c_void, inherits: i32, flags: u32, env: *const c_void, folder: *const u16, startup: *const Startup, to: *mut Started) -> i32;
    fn GetStdHandle(which: u32) -> H;
    fn GetCurrentThreadId() -> u32;
    fn GlobalAlloc(flags: u32, size: usize) -> H;
    fn GlobalLock(h: H) -> *mut u16;
    fn GlobalUnlock(h: H) -> i32;
    fn WaitForSingleObject(h: H, ms: u32) -> u32;
    fn TerminateProcess(h: H, code: u32) -> i32;
    fn CreateJobObjectW(a: *const c_void, name: *const u16) -> H;
    fn AssignProcessToJobObject(job: H, process: H) -> i32;
    fn TerminateJobObject(job: H, code: u32) -> i32;
    fn SetInformationJobObject(job: H, what: i32, from: *const c_void, size: u32) -> i32;
    fn GetExitCodeProcess(h: H, code: *mut u32) -> i32;
}

fn wide(text: &str) -> Vec<u16> { text.encode_utf16().chain([0]).collect() }
unsafe extern "system" fn note(w: H, all: *mut c_void) -> i32 { unsafe { if GetWindowLongPtrW(w, -16) & 0x1000_0000 != 0 { (*all.cast::<Vec<H>>()).push(w) } }; 1 }
fn text_of(w: H, get: unsafe extern "system" fn(H, *mut u16, i32) -> i32) -> String { let mut to = [0; 300]; let n = unsafe { get(w, to.as_mut_ptr(), 300) }; String::from_utf16_lossy(&to[..n as usize]) }

#[repr(C)]
struct Focus { size: u32, flags: u32, windows: [H; 6], caret: Edges }
/// Whether a window has the keyboard, as far as its own thread knows.
fn has_focus(w: H) -> bool {
    let mut focus = Focus { size: size_of::<Focus>() as u32, flags: 0, windows: [0; 6], caret: Edges::default() };
    unsafe { GetGUIThreadInfo(GetWindowThreadProcessId(w, null_mut()), &mut focus) != 0 && focus.windows[1] == w }
}

struct Stage { desktop: H, name: Vec<u16>, job: H, started: Vec<Started>, window: H, at: (i32, i32), held: usize }

impl Stage {
    fn windows(&self) -> Vec<H> {
        let mut all = Vec::<H>::new();
        unsafe { EnumDesktopWindows(self.desktop, note, (&raw mut all).cast()) };
        all.retain(|&w| text_of(w, GetClassNameW).starts_with("rattle-win"));
        all
    }
    fn window(&mut self) -> H { let all = self.windows(); if !all.contains(&self.window) { self.window = all.first().copied().unwrap_or(0); } self.window }

    fn run(&mut self, line: &str) {
        let of = |which: i32| unsafe { GetStdHandle(which as u32) };
        let startup = Startup { size: size_of::<Startup>() as u32, a: null(), desktop: self.name.as_ptr(), title: null(), rest: [0; 8], flags: 0x100, more: [0; 2], b: null(), input: 0, output: of(-11), error: of(-12) };
        let mut started = Started::default();
        const NO_CONSOLE: u32 = 0x0800_0000;
        if unsafe { CreateProcessW(null(), wide(line).as_mut_ptr(), null(), null(), 1, NO_CONSOLE, null(), null(), &startup, &mut started) } == 0 { eprintln!("can't run {line}: {}", std::io::Error::last_os_error()); std::process::exit(1); }
        unsafe { AssignProcessToJobObject(self.job, started.process) };
        self.started.push(started);
    }

    fn shot(&mut self, file: &str) {
        let (w, mut r) = (self.window(), Edges::default());
        unsafe { GetWindowRect(w, &mut r) };
        let (wide, high) = ((r.right - r.left).max(1), (r.bottom - r.top).max(1));
        let info = Info { size: 40, w: wide, h: -high, planes: 1, bits: 32, compression: 0, rest: [0; 5] };
        let mut bits = null_mut();
        unsafe {
            let dc = CreateCompatibleDC(GetDC(0));
            let bitmap = CreateDIBSection(dc, &info, 0, &mut bits, 0, 0);
            let old = SelectObject(dc, bitmap);
            // What is drawn with its own alpha only comes along if Windows is asked for everything.
            let is_layer = GetWindowLongPtrW(w, -20) & 0x8_0000 != 0;
            let done = PrintWindow(w, dc, if is_layer || std::env::args().any(|a| a == "--seen") { 2 } else { 0 });
            let dots = std::slice::from_raw_parts(bits, (wide * high * 4) as usize);
            // Around a window of the user's desktop is an edge that nobody sees.
            let (mut seen, edges) = (Edges::default(), 9);
            if DwmGetWindowAttribute(w, edges, &mut seen, 16) < 0 || seen.right <= seen.left { seen = Edges { left: r.left, top: r.top, right: r.left + wide, bottom: r.top + high }; }
            let (from, to) = ([seen.left - r.left, seen.top - r.top].map(|n| n.max(0) as usize), [(seen.right - r.left).min(wide), (seen.bottom - r.top).min(high)].map(|n| n as usize));
            let mut bytes = b"BM".to_vec();
            for n in [(54 + (to[0] - from[0]) * (to[1] - from[1]) * 4) as u32, 0, 54, 40, (to[0] - from[0]) as u32, (from[1] as i32 - to[1] as i32) as u32, 1 | 32 << 16, 0, 0, 0, 0, 0, 0] { bytes.extend(n.to_le_bytes()); }
            for line in dots.chunks_exact(wide as usize * 4).take(to[1]).skip(from[1]) { bytes.extend(&line[from[0] * 4..to[0] * 4]); }
            std::fs::write(file, bytes).unwrap();
            // Only what the program draws counts, without the frame around it.
            let (mut inner, mut at) = (Edges::default(), [0i32; 2]);
            GetClientRect(w, &mut inner); ClientToScreen(w, &mut at);
            let (left, top) = ((at[0] - r.left).max(0) as usize, (at[1] - r.top).max(0) as usize);
            let line = |y: usize| dots.chunks_exact(4).skip(y * wide as usize + left).take(inner.right as usize);
            let colours: std::collections::BTreeSet<&[u8]> = (top..(top + inner.bottom as usize).min(high as usize)).flat_map(line).map(|dot| &dot[..3]).collect();
            println!("shot {file} {wide}x{high} with {} colours{}", colours.len(), if done == 0 { " FAILED" } else { "" });
            SelectObject(dc, old); DeleteObject(bitmap); DeleteDC(dc);
        }
    }

    fn post(&mut self, what: u32, a: usize, b: isize) { let w = self.window(); if unsafe { PostMessageW(w, what, a, b) } == 0 { println!("there is no window for message {what:#x}"); } }
    fn mouse(&mut self, what: u32, more: usize) { let at = (self.at.1 as isize) << 16 | self.at.0 as u16 as isize; self.post(what, self.held | more, at); }
    fn button(&mut self, button: usize, is_down: bool) {
        let (what, bit) = [(0x201, 1), (0x204, 2), (0x207, 16)][button];
        if is_down { self.held |= bit } else { self.held &= !bit }
        self.mouse(what + !is_down as u32, 0);
        pause(30);
    }
    fn key(&mut self, scan: u32, is_down: bool) {
        // Above 0xe000 are those with a second number.
        let (number, extended) = (scan & 0xff, scan >= 0xe000);
        let key = unsafe { MapVirtualKeyW(if extended { 0xe000 | number } else { number }, 3) } as usize;
        let l = 1 | number << 16 | (extended as u32) << 24 | if is_down { 0 } else { 0xc000_0000 };
        self.post(0x100 + !is_down as u32, key, l as isize);
        pause(8);
    }
}

fn pause(ms: u64) { std::thread::sleep(std::time::Duration::from_millis(ms)) }

fn main() {
    let mut name = format!("stage{}", std::process::id());
    unsafe { SetThreadDpiAwarenessContext(-4) };
    // All desktops of a station have one clipboard, so that it takes another station to leave the user's alone.
    if std::env::args().any(|a| a == "--apart") {
        let mut of_station = [0u16; 100];
        let station = unsafe {
            let station = CreateWindowStationW(null(), 0, 0x1000_037f, null());
            assert!(station != 0 && SetProcessWindowStation(station) != 0, "no station: {}", std::io::Error::last_os_error());
            GetUserObjectInformationW(station, 2, of_station.as_mut_ptr().cast(), 200, null_mut());
            String::from_utf16_lossy(of_station.split(|&c| c == 0).next().unwrap())
        };
        name = format!("{station}\\{name}");
    }
    let own = wide(name.rsplit('\\').next().unwrap());
    let is_seen = std::env::args().any(|a| a == "--seen");
    let name = wide(if is_seen { "winsta0\\default" } else { &name });
    let desktop = unsafe { if is_seen { GetThreadDesktop(GetCurrentThreadId()) } else { CreateDesktopW(own.as_ptr(), null(), null(), 0, 0x1000_01ff, null()) } };
    assert!(desktop != 0 && (is_seen || unsafe { SetThreadDesktop(desktop) } != 0), "no desktop: {}", std::io::Error::last_os_error());
    // Whatever happens to this program, nothing that it started stays behind.
    const LIMITS: i32 = 9;
    const ENDS_WITH_US: u64 = 0x2000;
    let (job, mut limits) = (unsafe { CreateJobObjectW(null(), null()) }, [0u64; 18]);
    limits[2] = ENDS_WITH_US;
    unsafe { SetInformationJobObject(job, LIMITS, limits.as_ptr().cast(), size_of_val(&limits) as u32) };
    let mut stage = Stage { desktop, name, job, started: vec![], window: 0, at: (0, 0), held: 0 };
    for line in std::io::stdin().lock().lines() {
        let line = line.unwrap();
        let (what, rest) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
        let n: Vec<i64> = rest.split(' ').filter_map(|w| match w.strip_prefix("0x") { Some(hex) => i64::from_str_radix(hex, 16).ok(), None => w.parse().ok() }).collect();
        let of = |i: usize| n.get(i).copied().unwrap_or(0);
        match what {
            "" | "#" => {}
            "run" => stage.run(rest),
            "wait" => pause(of(0) as u64),
            "until" => {
                let (title, seconds) = rest.rsplit_once(' ').and_then(|(t, s)| Some((t, s.parse::<u32>().ok()?))).unwrap_or((rest, 10));
                let found = (0..seconds * 50).find_map(|_| { pause(20); stage.windows().into_iter().find(|&w| text_of(w, GetWindowTextW).contains(title)) });
                match found { Some(w) => { stage.window = w; println!("found {:?}", text_of(w, GetWindowTextW)); } None => println!("no window has the title {title:?}") }
            }
            "list" => for (n, w) in stage.windows().into_iter().enumerate() {
                let (mut all, mut inside) = (Edges::default(), Edges::default());
                unsafe { GetWindowRect(w, &mut all); GetClientRect(w, &mut inside) };
                println!("{n}{} {:?} at {},{} {}x{} inside {}x{} style {:#x} {:#x}", if has_focus(w) { "*" } else { ":" }, text_of(w, GetWindowTextW), all.left, all.top, all.right - all.left, all.bottom - all.top, inside.right, inside.bottom, unsafe { GetWindowLongPtrW(w, -16) } as u32, unsafe { GetWindowLongPtrW(w, -20) });
            },
            "use" => stage.window = stage.windows().get(of(0) as usize).copied().unwrap_or(0),
            "focus" => { unsafe { SetForegroundWindow(stage.window) }; pause(50); }
            "shot" => stage.shot(rest),
            "move" => { stage.at = (of(0) as i32, of(1) as i32); stage.mouse(0x200, 0); pause(20); }
            "down" | "up" => stage.button(of(0) as usize, what == "down"),
            "click" => { stage.at = (of(0) as i32, of(1) as i32); stage.mouse(0x200, 0); pause(20); stage.button(of(2) as usize, true); stage.button(of(2) as usize, false); }
            "wheel" => stage.mouse(0x20a, ((of(0) * 120) as u32 as usize) << 16),
            "key" => for scan in n { stage.key(scan as u32, true); stage.key(scan as u32, false); },
            "press" => {
                let keys = || (0..rest.split_whitespace().count()).map(|n| of(n) as u32);
                keys().for_each(|key| stage.key(key, true));
                keys().rev().for_each(|key| stage.key(key, false));
            }
            "type" => for c in rest.encode_utf16() {
                let code = unsafe { VkKeyScanW(c) };
                let scan = unsafe { MapVirtualKeyW(code as u32 & 0xff, 0) };
                if code >> 8 & 1 != 0 { stage.key(0x2a, true); }
                stage.key(scan, true); stage.key(scan, false);
                if code >> 8 & 1 != 0 { stage.key(0x2a, false); }
            },
            "size" => { let w = stage.window(); unsafe { SetWindowPos(w, 0, 0, 0, of(0) as i32, of(1) as i32, 0x16) }; }
            "close" => stage.post(0x10, 0, 0),
            "say" => for unit in rest.encode_utf16() { unsafe { PostMessageW(stage.window, 0x102, unit as usize, 1) }; },
            "drop" => unsafe {
                // Where the list of names starts, where the mouse is, and that the names are in UTF-16.
                let head = [20u32, stage.at.0 as u32, stage.at.1 as u32, 0, 1];
                let words: Vec<u16> = head.iter().flat_map(|n| [*n as u16, (*n >> 16) as u16]).chain(wide(rest)).chain([0]).collect();
                const MOVEABLE: u32 = 2;
                let memory = GlobalAlloc(MOVEABLE, words.len() * 2);
                std::ptr::copy_nonoverlapping(words.as_ptr(), GlobalLock(memory), words.len());
                GlobalUnlock(memory);
                PostMessageW(stage.window, 0x233, memory as usize, 0);
            },
            "copy" | "clipboard" => unsafe {
                if OpenClipboard(0) == 0 { println!("the clipboard is busy"); continue; }
                if what == "copy" {
                    EmptyClipboard();
                    let text = wide(rest);
                    let handle = GlobalAlloc(2, text.len() * 2);
                    std::ptr::copy_nonoverlapping(text.as_ptr(), GlobalLock(handle), text.len());
                    GlobalUnlock(handle);
                    SetClipboardData(13, handle);
                } else {
                    let (mut formats, mut format) = (vec![], 0);
                    while { format = EnumClipboardFormats(format); format != 0 } { formats.push(format); }
                    let at = GlobalLock(GetClipboardData(13));
                    let text = if at.is_null() { String::new() } else { String::from_utf16_lossy(&(0..).map(|n| *at.add(n)).take_while(|&c| c != 0).collect::<Vec<_>>()) };
                    println!("clipboard has {text:?} in {formats:x?}");
                }
                CloseClipboard();
            },
            "post" => stage.post(of(0) as u32, of(1) as usize, of(2) as isize),
            "ended" => for one in &stage.started {
                let (mut code, began) = (0, std::time::Instant::now());
                let is_over = unsafe { WaitForSingleObject(one.process, 1000 * if of(0) > 0 { of(0) as u32 } else { 2 }) } == 0;
                unsafe { GetExitCodeProcess(one.process, &mut code) };
                println!("{}", if is_over { format!("ended with {code} after {} ms", began.elapsed().as_millis()) } else { "still runs".into() });
            },
            other => println!("what is {other}?"),
        }
    }
    unsafe { TerminateJobObject(stage.job, 1); for one in &stage.started { TerminateProcess(one.process, 1); } }
}
