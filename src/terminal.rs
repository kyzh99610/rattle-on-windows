//! The terminal: what programs ask of it, what they set, and how they read the keyboard.
//!
//! A shell, an editor and all that they start share one console. Only one of them may take a key, so nobody reads ahead:
//! a thread takes keys only once a program waits for some. What a program sets stays so for all others on that console.

use crate::calls::{get, put};
use crate::events::{self, Object};
use crate::pipes::{self, End, Source};
use crate::ptys::{self, Side};
use crate::shared::{self, Process, Shared, State, pass};
use crate::signals::{self, Info, Sender};
use crate::{family, win::*};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const NO_TERMINAL: i64 = -25;

/// Linux's `termios`, and who the keyboard belongs to.
/// `suspends` counts how often somebody typed Ctrl+Z. Each program in front then halts itself.
pub struct Terminal { flags: [u32; 4], letters: [u8; 19], group: u32, session: u32, suspends: u32 }
pass!(Terminal { flags, letters, group, session, suspends });
impl State for Terminal {
    const MOST: usize = 512;
    fn closed(&mut self, _side: usize) {}
    fn changed(_: &Shared<Terminal>) {
        look_for_suspends();
        // Many shells let what they start take the keyboard by itself.
        if is_behind() { watch_for_suspends(); }
    }
}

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
const SUSPENDS_LETTER: usize = 10;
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

pub fn is_there() -> bool { screen().is_some() }
/// What `/dev/tty` stands for.
pub fn open() -> Option<Handle> { console("CONOUT$") }

/// Tells this window from others.
fn window() -> u64 { match unsafe { GetConsoleWindow() } { 0 => Process::own().id as u64 | 1 << 40, window => window as u64 } }

fn state() -> &'static Arc<Shared<Terminal>> {
    static IT: OnceLock<Arc<Shared<Terminal>>> = OnceLock::new();
    IT.get_or_init(|| {
        // What a Linux terminal starts with.
        const LETTERS: [u8; 19] = [3, 28, 127, 21, 4, 0, 1, 0, 17, 19, 26, 0, 18, 15, 23, 22, 0, 0, 0];
        let fresh = || Terminal { flags: [0x4500, 5, 0xbf, 0x8a3b], letters: LETTERS, group: 0, session: 0, suspends: 0 };
        // All programs in one window share it.
        Shared::join(3 << 62 | window(), fresh(), [1, 0], |_| {}).unwrap_or_else(|| Shared::new(fresh(), [1, 0]))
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

const TELL: u64 = 0x5401;
const SET: u64 = 0x5402;
const SET_AND_FORGET_KEYS: u64 = 0x5404;
// The same with any speed, which newer C libraries ask for.
const TELL_ALL: u64 = 0x802c_542a;
const SET_ALL: u64 = 0x402c_542b;
const SET_ALL_AND_FORGET_KEYS: u64 = 0x402c_542d;

/// Whether that `ioctl` asks for the settings of a terminal.
pub fn tells(request: u64) -> bool { matches!(request, TELL | TELL_ALL) }
/// Whether it changes them, and then, whether it also forgets what was typed.
pub fn sets(request: u64) -> Option<bool> {
    let changes = matches!(request, SET..=SET_AND_FORGET_KEYS | SET_ALL..=SET_ALL_AND_FORGET_KEYS);
    changes.then_some(matches!(request, SET_AND_FORGET_KEYS | SET_ALL_AND_FORGET_KEYS))
}

pub unsafe fn tell_settings(request: u64, to: u64, flags: [u32; 4], letters: [u8; 19]) {
    const SPEED: u32 = 38_400;
    unsafe {
        put(to, flags);
        put(to + 16, 0u8);
        put(to + 17, letters);
        if request == TELL_ALL { put(to + 36, [SPEED; 2]); }
    }
}

pub unsafe fn get_settings(from: u64) -> ([u32; 4], [u8; 19]) { unsafe { (get(from), get(from + 17)) } }

/// The `ioctl`s of a terminal. None, if it's another one.
pub unsafe fn control(request: u64, to: u64) -> Option<i64> {
    const OWN: u64 = 0x540e;
    const TELL_GROUP: u64 = 0x540f;
    const SET_GROUP: u64 = 0x5410;
    const TELL_SIZE: u64 = 0x5413;
    const SET_SIZE: u64 = 0x5414;
    const LET_GO: u64 = 0x5422;
    const TELL_SESSION: u64 = 0x5429;
    const FORGET: u64 = 0x540b;
    const SEND: [u64; 3] = [0x5409, 0x540a, 0x5425];
    unsafe {
        // Another program uses this window too, and its settings are for both.
        if (tells(request) || sets(request).is_some()) && let Some(relay) = relay() { return Some(relay.control(request, to)); }
        Some(match request {
            _ if tells(request) => {
                let (flags, letters) = { let state = state().lock(); (state.flags, state.letters) };
                tell_settings(request, to, flags, letters);
                0
            }
            _ if let Some(forgets) = sets(request) => {
                let (flags, letters) = get_settings(to);
                let mut state = state().lock();
                (state.flags, state.letters) = (flags, letters);
                drop(state);
                apply(flags);
                if forgets { forget_keys(); }
                0
            }
            TELL_GROUP | SET_GROUP | TELL_SESSION if ptys::own() != ptys::WINDOW_OF_WINDOWS => NO_TERMINAL,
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
            OWN => { if ptys::own() == ptys::NONE && family::acting().is_none() { ptys::enter(ptys::WINDOW_OF_WINDOWS); } 0 }
            LET_GO => { if family::acting().is_none() { ptys::enter(ptys::NONE); } 0 }
            SET_SIZE => 0,
            _ if SEND.contains(&request) => 0,
            _ => return None,
        })
    }
}

pub fn group() -> i64 { if is_there() { match state().lock().group { 0 => family::group_of(0), group => group as i64 } } else { -1 } }

/// The keyboard is for this group of that session from now on.
pub fn set_group(group: u32, session: u32) {
    let mut state = state().lock();
    (state.group, state.session) = (group, session);
    drop(state);
    self::state().turn.next();
    if is_for_others() { watch_for_suspends(); }
}

// Ctrl+Z

static SUSPENDS: AtomicU32 = AtomicU32::new(0);

/// Hears of Ctrl+Z from now on, as this program may be in front one day.
pub fn listen() {
    if ptys::own() != ptys::WINDOW_OF_WINDOWS || keyboard().is_none() { return; }
    SUSPENDS.store(state().lock().suspends, SeqCst);
}

fn look_for_suspends() {
    if ptys::own() != ptys::WINDOW_OF_WINDOWS { return; }
    let (now, group) = { let state = state().lock(); (state.suspends, state.group) };
    if SUSPENDS.swap(now, SeqCst) == now || group as i64 != family::group_of(0) { return; }
    signals::post(Info::new(signals::SUSPEND, Sender::Kernel), None);
}

/// Somebody typed Ctrl+Z.
fn suspend() {
    const SHOWN: &[u8] = b"^Z\r\n";
    let (shows, mut done) = (state().lock().flags[LOCAL] & ECHO != 0, 0);
    if shows && let Some(screen) = screen() { unsafe { WriteFile(screen, SHOWN.as_ptr(), SHOWN.len() as u32, &mut done, std::ptr::null_mut()) }; }
    state().lock().suspends += 1;
    look_for_suspends();
}

/// Looks for Ctrl+Z while other programs are in front, as those may not read from the keyboard at all.
fn watch_for_suspends() {
    static IS_RUNNING: AtomicBool = AtomicBool::new(false);
    if keyboard().is_none() || IS_RUNNING.swap(true, SeqCst) { return; }
    std::thread::spawn(|| {
        while is_for_others() {
            std::thread::sleep(Duration::from_millis(50));
            let (mut events, mut count) = ([[0u16; 10]; 64], 0);
            let Some(keyboard) = keyboard() else { break };
            let (flags, letter) = { let state = state().lock(); (state.flags, state.letters[SUSPENDS_LETTER]) };
            if flags[LOCAL] & SIGNALS == 0 || letter == 0 || relay().is_some() { continue; }
            let Some(_alone) = Alone::new(0) else { continue };
            if unsafe { PeekConsoleInputW(keyboard, events.as_mut_ptr().cast(), 64, &mut count) } == 0 { break; }
            const KEY: u16 = 1;
            let Some(at) = events[..count as usize].iter().position(|e| e[0] == KEY && e[2] != 0 && e[7] == letter as u16) else { continue };
            unsafe { ReadConsoleInputW(keyboard, events.as_mut_ptr().cast(), at as u32 + 1, &mut count) };
            suspend();
        }
        IS_RUNNING.store(false, SeqCst);
    });
}

fn forget_keys() {
    if let Some(keyboard) = keyboard() { unsafe { FlushConsoleInputBuffer(keyboard) }; }
    if let Some(keys) = KEYS.get() { keys.forget(); }
}

/// Whether Ctrl+C is for other programs, as a shell gave the keyboard to them.
pub fn is_for_others() -> bool { keyboard().is_some() && (ptys::own() != ptys::WINDOW_OF_WINDOWS || is_behind()) }

/// Whether this program belongs to the window and another group is in front.
fn is_behind() -> bool {
    if ptys::own() != ptys::WINDOW_OF_WINDOWS { return false; }
    let (group, session) = { let state = state().lock(); (state.group, state.session) };
    group != 0 && session as i64 == family::session_of(0) && group as i64 != family::group_of(0)
}

// Reading

/// What was typed belongs to the window, and not to the program that looked at it first. So all programs in the window
/// share this pipe.
static KEYS: OnceLock<End> = OnceLock::new();
static SOURCE: Source = Source::new(look);
static INTO: OnceLock<End> = OnceLock::new();

/// Only one thread in all programs of the window reads from it at a time.
struct Alone(Handle);

impl Alone {
    fn new(ms: u32) -> Option<Alone> {
        static IT: OnceLock<Handle> = OnceLock::new();
        let turn = *IT.get_or_init(|| unsafe { CreateMutexW(std::ptr::null(), 0, shared::name(&format!("keys-{:x}", window())).as_ptr()) });
        const IS_MINE: [u32; 2] = [0, 0x80];
        IS_MINE.contains(&unsafe { WaitForSingleObject(turn, ms) }).then_some(Alone(turn))
    }
}

impl Drop for Alone { fn drop(&mut self) { unsafe { ReleaseMutex(self.0) }; } }

/// What the keyboard sends, for everything in this process that stands for the terminal.
pub fn keys() -> End {
    let own = KEYS.get_or_init(|| {
        let (reader, writer) = End::from_source(7 << 61 | window(), &SOURCE).unwrap_or_else(|| pipes::pipe(false));
        let _ = INTO.set(writer);
        let pipe = reader.another();
        std::thread::spawn(move || while let Some(keyboard) = keyboard() {
            SOURCE.wait(&pipe);
            let seen = state().turn.now();
            // While another group is in front, the keyboard isn't for this program.
            if is_behind() { state().turn.wait(seen, None); continue; }
            if relay().is_some() || !pipe.has_room(MOST_PAGES) { std::thread::sleep(Duration::from_millis(20)); continue; }
            unsafe { WaitForSingleObject(keyboard, u32::MAX) };
            if is_behind() || relay().is_some() { continue; }
            if !take_keys(keyboard, true) { break; }
        });
        reader
    });
    own.another()
}

/// Puts what was typed already into the pipe, without waiting for more.
fn look() { if let Some(keyboard) = keyboard() && !is_behind() && relay().is_none() { take_keys(keyboard, false); } }

/// So much can come at once.
const MOST_PAGES: usize = 4;

fn take_keys(keyboard: Handle, waits: bool) -> bool {
    let (Some(into), Some(_alone)) = (INTO.get(), Alone::new(if waits { u32::MAX } else { 0 })) else { return true };
    if into.waiting() > 0 || !into.has_room(MOST_PAGES) { return true; }
    match next(keyboard, false, waits) {
        Next::Nothing => true,
        Next::Error => false,
        Next::End => { into.put_end(); true }
        Next::Text(text) => events::write(into, &text, true) >= 0,
    }
}

/// Reads for a program. How long it waits for the first key depends on the settings.
pub fn read(keys: &End, to: &mut [u8], waits: bool) -> i64 {
    if is_behind() {
        if signals::is_deaf_to(ptys::WANTS_TO_READ) { return -5; }
        family::kill(0, ptys::WANTS_TO_READ as u64);
        return signals::RESTARTS;
    }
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

enum Next { Nothing, Error, End, Text(Vec<u8>) }

/// What comes next from the keyboard, as Linux would give it, or `as_is`. Nothing, if there is nothing now, or if somebody
/// still types the line and this doesn't wait.
fn next(keyboard: Handle, as_is: bool, waits: bool) -> Next {
    /// Half of a letter that Windows needs two numbers for.
    static HALF: Mutex<Option<u16>> = Mutex::new(None);
    const KEY: u16 = 1;
    const CONTROL_Z: u16 = 26;
    loop {
        let (mut events, mut count) = ([[0u16; 10]; 256], 0);
        unsafe { if PeekConsoleInputW(keyboard, events.as_mut_ptr().cast(), 256, &mut count) == 0 { return Next::Error; } }
        let (flags, letters) = { let state = state().lock(); (state.flags, state.letters) };
        let has_lines = !as_is && flags[LOCAL] & LINES != 0;
        let suspends = if !as_is && flags[LOCAL] & SIGNALS != 0 { letters[SUSPENDS_LETTER] } else { 0 };
        // Shift, Ctrl, Alt and the like alone are no input.
        let is_input = |e: &&[u16; 10]| e[0] == KEY && e[2] != 0 && (e[7] != 0 || has_lines && !matches!(e[5], 16..=20 | 91..=93 | 144 | 145));
        let typed = || events[..count as usize].iter().filter(is_input);
        if typed().next().is_none() {
            if count == 0 { return Next::Nothing; }
            unsafe { ReadConsoleInputW(keyboard, events.as_mut_ptr().cast(), count, &mut count) };
            continue;
        }
        let ends = [b'\r', letters[END_OF_FILE], suspends];
        if has_lines && !waits && !typed().any(|e| e[7] != 0 && ends.iter().any(|&c| c as u16 == e[7])) { return Next::Nothing; }
        // What comes after Enter may be for a program that wants whole lines, and then Windows has to know that.
        let until_enter = typed().scan(false, |is_over, e| if *is_over { None } else { *is_over = e[7] == b'\r' as u16; Some(e[2] as usize) }).sum();
        let (mut text, mut size) = ([0u16; 4096], 0);
        let most = if has_lines || as_is { text.len() } else { text.len().min(until_enter) };
        // Windows has no letter that ends a file, but can stop at one.
        let stops = ReadControl { size: size_of::<ReadControl>() as u32, before: 0, wakes: [letters[END_OF_FILE], suspends].iter().filter(|&&c| c > 0 && c < 32).map(|&c| 1 << c).sum(), keys: 0 };
        let ok = unsafe { ReadConsoleW(keyboard, text.as_mut_ptr(), most as u32, &mut size, if has_lines { (&raw const stops).cast() } else { std::ptr::null() }) } != 0;
        if !ok && unsafe { GetLastError() } != 995 { return Next::Error; }
        // Ctrl+C ends this too, and the program hears of it as a signal.
        if size == 0 { continue; }
        let mut text = text[..size as usize].to_vec();
        if suspends != 0 && let Some(at) = text.iter().position(|&c| c == suspends as u16) {
            suspend();
            text.drain(..=at);
            if text.is_empty() { continue; }
        }
        if has_lines {
            if let Some(end) = text.iter().position(|&c| c == letters[END_OF_FILE] as u16 && c != 0) { text.truncate(end); }
            if text.first() == Some(&CONTROL_Z) { text.clear(); }
            return if text.is_empty() { Next::End } else { Next::Text(String::from_utf16_lossy(&text).replace("\r\n", "\n").into_bytes()) };
        }
        let mut half = HALF.lock().unwrap();
        if let Some(first) = half.take() { text.insert(0, first); }
        if text.last().is_some_and(|c| (0xd800..0xdc00).contains(c)) { *half = text.pop(); }
        let mut text = String::from_utf16_lossy(&text).into_bytes();
        if as_is { return Next::Text(text); }
        if flags[INPUT] & IGNORES_RETURN != 0 { text.retain(|&c| c != b'\r'); }
        if flags[INPUT] & RETURN_IS_NEW_LINE != 0 { for c in &mut text { if *c == b'\r' { *c = b'\n'; } } }
        if !text.is_empty() { return Next::Text(text); }
    }
}

// Other windows' programs

/// What shows the terminal that stands for this window in other processes.
static RELAY: Mutex<Option<Arc<Side>>> = Mutex::new(None);
static IS_SHOWING: AtomicBool = AtomicBool::new(false);

fn relay() -> Option<Arc<Side>> { RELAY.lock().unwrap().clone().filter(|relay| relay.is_used()) }

/// This window for a process that doesn't have it, as `tmux` gives it to its server. Windows lets each process use only
/// one, so this is another terminal, and two threads carry over what is typed and what is shown.
pub fn for_others() -> Option<Side> {
    let mut relay = RELAY.lock().unwrap();
    if let Some(known) = &*relay && known.is_used() { return known.other().ok(); }
    let (keyboard, screen, shows) = (keyboard()?, screen()?, Arc::new(ptys::make()?));
    let (flags, letters) = { let state = state().lock(); (state.flags, state.letters) };
    shows.unlock(flags, letters);
    if let Some(size) = window_size() { shows.resize(size); }
    let side = shows.other().ok()?;
    *relay = Some(shows.clone());
    drop(relay);
    let over = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
    let types = shows.clone();
    std::thread::spawn(move || while unsafe { WaitForMultipleObjects(2, [over, keyboard].as_ptr(), 0, u32::MAX) } != 0 {
        let next = { let _alone = Alone::new(u32::MAX); next(keyboard, true, true) };
        match next { Next::Text(text) if events::write(&*types, &text, true) >= 0 => {} Next::Nothing => {} _ => break }
    });
    std::thread::spawn(move || {
        let (mut text, mut done) = (vec![0u8; 1 << 14], 0);
        loop {
            IS_SHOWING.store(false, SeqCst);
            let size = events::read(&*shows, &mut text, true);
            if size <= 0 { break; }
            IS_SHOWING.store(true, SeqCst);
            unsafe { WriteFile(screen, text.as_ptr(), size as u32, &mut done, std::ptr::null_mut()) };
        }
        unsafe { SetEvent(over) };
        let (flags, letters) = shows.settings();
        { let mut state = state().lock(); (state.flags, state.letters) = (flags, letters); }
        apply(flags);
        let mut relay = RELAY.lock().unwrap();
        if relay.as_ref().is_some_and(|known| Arc::ptr_eq(known, &shows)) { *relay = None; }
    });
    let mut mode = 0;
    unsafe {
        const SENDS_SEQUENCES: u32 = 0x200;
        const NO_RETURN: u32 = 8;
        SetConsoleMode(keyboard, SENDS_SEQUENCES);
        if GetConsoleMode(screen, &mut mode) != 0 { SetConsoleMode(screen, mode | VIRTUAL_TERMINAL | 1 | NO_RETURN); }
    }
    Some(side)
}

/// Waits until this window shows all that other processes wrote there.
pub fn settle() {
    let Some(shows) = RELAY.lock().unwrap().clone() else { return };
    for _ in 0..200 {
        if !shows.has_output() && !IS_SHOWING.load(SeqCst) { return; }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The window has another size now.
pub fn tell_size(size: [u16; 4]) { if let Some(relay) = relay() { relay.resize(size); } }

/// This program ends, and the next one in this window starts with its settings.
pub fn ends() {
    let Some(shows) = RELAY.lock().unwrap().clone() else { return };
    settle();
    apply(shows.settings().0);
}
