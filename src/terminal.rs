//! The terminal: what programs ask of it, what they set, and how they read the keyboard.
//!
//! A shell, an editor and all that they start share one console. Only one of them may take a key, so nobody reads ahead:
//! a thread takes keys only once a program waits for some. What a program sets stays so for all others on that console.

use crate::calls::{get, put};
use crate::events::{self, Object};
use crate::pipes::{self, End};
use crate::shared::{Process, Shared, State, pass};
use crate::{family, signals, win::*};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const NO_TERMINAL: i64 = -25;

/// Linux's `termios`, and who the keyboard belongs to.
pub struct Terminal { flags: [u32; 4], letters: [u8; 19], group: u32, session: u32 }
pass!(Terminal { flags, letters, group, session });
impl State for Terminal { const MOST: usize = 512; fn closed(&mut self, _side: usize) {} }

const INPUT: usize = 0;
const OUTPUT: usize = 1;
const LOCAL: usize = 3;
const RETURN_IS_NEW_LINE: u32 = 0o400;
const IGNORES_RETURN: u32 = 0o200;
const SIGNALS: u32 = 1;
const LINES: u32 = 2;
const ECHO: u32 = 8;
const PROCESSES: u32 = 1;
const ADDS_RETURN: u32 = 4;
/// Places in `letters`.
const END_OF_FILE: usize = 4;
const LEAST_TIME: usize = 5;
const LEAST_COUNT: usize = 6;

fn console(name: &str) -> Option<Handle> {
    let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
    let handle = unsafe { CreateFileW(name.as_ptr(), 0xc000_0000, 3, std::ptr::null(), 3, 0, 0) };
    (handle != INVALID).then_some(handle)
}

/// For the thread that reads, and for settings. None, if this process has no console.
fn keyboard() -> Option<Handle> { static IT: OnceLock<Option<Handle>> = OnceLock::new(); *IT.get_or_init(|| console("CONIN$")) }
fn screen() -> Option<Handle> { static IT: OnceLock<Option<Handle>> = OnceLock::new(); *IT.get_or_init(|| console("CONOUT$")) }

/// What `/dev/tty` stands for.
pub fn open() -> Option<Handle> { console("CONOUT$") }

fn state() -> &'static Arc<Shared<Terminal>> {
    static IT: OnceLock<Arc<Shared<Terminal>>> = OnceLock::new();
    IT.get_or_init(|| {
        // What a Linux terminal starts with.
        const LETTERS: [u8; 19] = [3, 28, 127, 21, 4, 0, 1, 0, 17, 19, 26, 0, 18, 15, 23, 22, 0, 0, 0];
        let fresh = || Terminal { flags: [0x4500, 5, 0xbf, 0x8a3b], letters: LETTERS, group: 0, session: 0 };
        // All programs in one window share it.
        let window = match unsafe { GetConsoleWindow() } { 0 => Process::own().id as u64 | 1 << 40, window => window as u64 };
        Shared::join(3 << 62 | window, fresh(), [1, 0], |_| {}).unwrap_or_else(|| Shared::new(fresh(), [1, 0]))
    })
}

pub fn window_size() -> Option<[u16; 4]> {
    let mut info = [0u16; 11];
    let ok = unsafe { GetConsoleScreenBufferInfo(screen()?, info.as_mut_ptr()) != 0 };
    let [left, top, right, bottom] = [5, 6, 7, 8].map(|i| info[i]);
    ok.then(|| [bottom.wrapping_sub(top) + 1, right.wrapping_sub(left) + 1, 0, 0])
}

/// Lets programs use colours and move the cursor, which Windows only allows on request.
pub fn prepare() { if let Some(screen) = screen() { let mut mode = 0; unsafe { if GetConsoleMode(screen, &mut mode) != 0 { SetConsoleMode(screen, mode | VIRTUAL_TERMINAL | 1); } } } }

const VIRTUAL_TERMINAL: u32 = 4;

/// Makes Windows' console behave as the program asked.
fn apply(flags: [u32; 4]) {
    const PROCESSED: u32 = 1;
    const WHOLE_LINES: u32 = 2;
    const ECHOES: u32 = 4;
    const MOUSE_AND_WINDOW: u32 = 0x18;
    const SENDS_SEQUENCES: u32 = 0x200;
    const NO_RETURN: u32 = 8;
    let has = |which: usize, bit: u32, mode: u32| if flags[which] & bit != 0 { mode } else { 0 };
    unsafe {
        let mut mode = 0;
        if let Some(keyboard) = keyboard() && GetConsoleMode(keyboard, &mut mode) != 0 {
            let lines = has(LOCAL, LINES, WHOLE_LINES);
            let echo = if lines != 0 { has(LOCAL, ECHO, ECHOES) } else { 0 };
            let keeps = mode & !(PROCESSED | WHOLE_LINES | ECHOES | SENDS_SEQUENCES | MOUSE_AND_WINDOW);
            SetConsoleMode(keyboard, keeps | has(LOCAL, SIGNALS, PROCESSED) | lines | echo | if lines == 0 { SENDS_SEQUENCES } else { 0 });
        }
        if let Some(screen) = screen() && GetConsoleMode(screen, &mut mode) != 0 {
            let adds = flags[OUTPUT] & (PROCESSES | ADDS_RETURN) == PROCESSES | ADDS_RETURN;
            SetConsoleMode(screen, mode & !NO_RETURN | VIRTUAL_TERMINAL | PROCESSED | if adds { 0 } else { NO_RETURN });
        }
    }
}

/// The `ioctl`s of a terminal. None, if it's another one.
pub unsafe fn control(request: u64, to: u64) -> Option<i64> {
    const TELL: u64 = 0x5401;
    const SET: u64 = 0x5402;
    const SET_AND_FORGET_KEYS: u64 = 0x5404;
    const OWN: u64 = 0x540e;
    const TELL_GROUP: u64 = 0x540f;
    const SET_GROUP: u64 = 0x5410;
    const TELL_SIZE: u64 = 0x5413;
    const SET_SIZE: u64 = 0x5414;
    const LET_GO: u64 = 0x5422;
    const TELL_SESSION: u64 = 0x5429;
    const FORGET: u64 = 0x540b;
    const SEND: [u64; 3] = [0x5409, 0x540a, 0x5425];
    // The same with any speed, which newer C libraries ask for.
    const TELL_ALL: u64 = 0x802c_542a;
    const SET_ALL: u64 = 0x402c_542b;
    const SET_ALL_AND_FORGET_KEYS: u64 = 0x402c_542d;
    const SPEED: u32 = 38_400;
    unsafe {
        Some(match request {
            TELL | TELL_ALL => {
                let state = state().lock();
                put(to, state.flags);
                put(to + 16, 0u8);
                put(to + 17, state.letters);
                if request == TELL_ALL { put(to + 36, [SPEED; 2]); }
                0
            }
            SET..=SET_AND_FORGET_KEYS | SET_ALL..=SET_ALL_AND_FORGET_KEYS => {
                let (flags, letters) = (get::<[u32; 4]>(to), get::<[u8; 19]>(to + 17));
                let mut state = state().lock();
                (state.flags, state.letters) = (flags, letters);
                drop(state);
                apply(flags);
                if matches!(request, SET_AND_FORGET_KEYS | SET_ALL_AND_FORGET_KEYS) { forget_keys(); }
                0
            }
            FORGET => { if to != 1 { forget_keys(); } 0 }
            TELL_GROUP => {
                let state = state().lock();
                let (group, session) = (state.group, state.session);
                drop(state);
                put(to, if group != 0 && session as i64 == family::session_of(0) { group } else { family::group_of(0) as u32 });
                0
            }
            SET_GROUP => {
                let group = get::<u32>(to);
                if !family::takes_terminal(group) { set_group(group, family::session_of(0) as u32); }
                0
            }
            TELL_SESSION => { put(to, family::session_of(0) as u32); 0 }
            TELL_SIZE => match window_size() { Some(size) => { put(to, size); 0 } None => NO_TERMINAL },
            OWN | LET_GO | SET_SIZE => 0,
            _ if SEND.contains(&request) => 0,
            _ => return None,
        })
    }
}

/// The keyboard is for this group of that session from now on.
pub fn set_group(group: u32, session: u32) {
    let mut state = state().lock();
    (state.group, state.session) = (group, session);
}

fn forget_keys() {
    if let Some(keyboard) = keyboard() { unsafe { FlushConsoleInputBuffer(keyboard) }; }
    if let Some(keys) = KEYS.get() { keys.forget(); }
}

/// Whether Ctrl+C is for other programs, as a shell gave the keyboard to them.
pub fn is_for_others() -> bool {
    if keyboard().is_none() { return false; }
    let (group, session) = { let state = state().lock(); (state.group, state.session) };
    group != 0 && session as i64 == family::session_of(0) && group as i64 != family::group_of(0)
}

// Reading

static KEYS: OnceLock<End> = OnceLock::new();

/// What the keyboard sends, for everything in this process that stands for the terminal.
pub fn keys() -> End {
    let own = KEYS.get_or_init(|| {
        let (reader, writer) = pipes::pipe(false);
        reader.only_on_demand();
        std::thread::spawn(move || while let Some(keyboard) = keyboard() && writer.is_wanted() {
            let Some(text) = next(keyboard) else { break };
            if text.is_empty() { writer.put_end(); } else if events::write(&writer, &text, true) < 0 { break; }
        });
        reader
    });
    own.another()
}

/// Reads for a program. How long it waits for the first key depends on the settings.
pub fn read(keys: &End, to: &mut [u8], waits: bool) -> i64 {
    let (flags, letters) = { let state = state().lock(); (state.flags, state.letters) };
    if flags[LOCAL] & LINES != 0 || letters[LEAST_COUNT] != 0 || !waits { return events::read(keys, to, waits); }
    let end = Instant::now() + Duration::from_millis(100 * letters[LEAST_TIME] as u64);
    loop {
        let seen = keys.turn().now();
        if let Some(result) = keys.read(to) { return result; }
        if end <= Instant::now() { return 0; }
        if signals::interrupts() { return signals::RESTARTS; }
        keys.turn().wait(seen, Some(end));
    }
}

/// What comes next from the keyboard, as Linux would give it. Nothing at all means the end, and None an error.
fn next(keyboard: Handle) -> Option<Vec<u8>> {
    /// Half of a letter that Windows needs two numbers for.
    static HALF: Mutex<Option<u16>> = Mutex::new(None);
    const KEY: u16 = 1;
    const CONTROL_Z: u16 = 26;
    loop {
        let (mut events, mut count) = ([[0u16; 10]; 64], 0);
        unsafe { if PeekConsoleInputW(keyboard, events.as_mut_ptr().cast(), 64, &mut count) == 0 { return None; } }
        let (flags, letters) = { let state = state().lock(); (state.flags, state.letters) };
        let has_lines = flags[LOCAL] & LINES != 0;
        // Shift, Ctrl, Alt and the like alone are no input.
        let is_input = |e: &[u16; 10]| e[0] == KEY && e[2] != 0 && (e[7] != 0 || has_lines && !matches!(e[5], 16..=20 | 91..=93 | 144 | 145));
        if !events[..count as usize].iter().any(is_input) {
            unsafe { if count > 0 { ReadConsoleInputW(keyboard, events.as_mut_ptr().cast(), count, &mut count); } else { WaitForSingleObject(keyboard, u32::MAX); } }
            continue;
        }
        let (mut text, mut size) = ([0u16; 4096], 0);
        // Windows has no letter that ends a file, but can stop at one.
        let stops = ReadControl { size: size_of::<ReadControl>() as u32, before: 0, wakes: if letters[END_OF_FILE] < 32 { 1 << letters[END_OF_FILE] } else { 0 }, keys: 0 };
        let ok = unsafe { ReadConsoleW(keyboard, text.as_mut_ptr(), text.len() as u32, &mut size, if has_lines { (&raw const stops).cast() } else { std::ptr::null() }) } != 0;
        if !ok && unsafe { GetLastError() } != 995 { return None; }
        // Ctrl+C ends this too, and the program hears of it as a signal.
        if size == 0 { continue; }
        let mut text = text[..size as usize].to_vec();
        if has_lines {
            if let Some(end) = text.iter().position(|&c| c == letters[END_OF_FILE] as u16 && c != 0) { text.truncate(end); }
            if text.first() == Some(&CONTROL_Z) { text.clear(); }
            return Some(String::from_utf16_lossy(&text).replace("\r\n", "\n").into_bytes());
        }
        let mut half = HALF.lock().unwrap();
        if let Some(first) = half.take() { text.insert(0, first); }
        if text.last().is_some_and(|c| (0xd800..0xdc00).contains(c)) { *half = text.pop(); }
        let mut text = String::from_utf16_lossy(&text).into_bytes();
        if flags[INPUT] & IGNORES_RETURN != 0 { text.retain(|&c| c != b'\r'); }
        if flags[INPUT] & RETURN_IS_NEW_LINE != 0 { for c in &mut text { if *c == b'\r' { *c = b'\n'; } } }
        if !text.is_empty() { return Some(text); }
    }
}
