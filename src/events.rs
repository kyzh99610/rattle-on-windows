//! Pipes, counters, timers and signals that a program reads like files, and waiting for several things at once.
//!
//! No other process ever shares these, so they live in this one and follow Linux's rules exactly. Sockets belong to
//! Windows, which tells through its own driver for them what each is ready for.

use crate::calls::{get, put};
use crate::files::{self, Description, Open, What};
use crate::pipes::{self, End, Kind, Paired};
use crate::win::*;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex, Once, OnceLock, Weak};
use std::time::{Duration, Instant};

pub const IN: u32 = 1;
pub const PRI: u32 = 2;
pub const OUT: u32 = 4;
pub const ERR: u32 = 8;
pub const HUP: u32 = 0x10;
const INVALID_NUMBER: u32 = 0x20;
pub const RDHUP: u32 = 0x2000;
/// Other names of the same: `POLLRDNORM` and `POLLWRNORM`.
const READ_NORMAL: u32 = 0x40;
const WRITE_NORMAL: u32 = 0x100;

pub const AGAIN: i64 = -11;
pub const EBADF: i64 = -9;
pub const EINVAL: i64 = -22;
pub const EPIPE: i64 = -32;
const NONBLOCKING: u32 = 0o4000;
/// Counts the changes of something, so that a thread can wait for the next one without missing it.
#[derive(Default)]
pub struct Turn(AtomicU32);

impl Turn {
    pub const fn new() -> Turn { Turn(AtomicU32::new(0)) }
    pub fn now(&self) -> u32 { self.0.load(SeqCst) }

    pub fn next(&self) {
        self.0.fetch_add(1, SeqCst);
        unsafe { WakeByAddressAll(self.0.as_ptr()) };
        changed();
    }

    /// Returns at the latest when this isn't at `seen` any more, or when it's `due`.
    pub fn wait(&self, seen: u32, due: Option<Instant>) {
        let Some(due) = due else { unsafe { WaitOnAddress(self.0.as_ptr(), &seen, 4, u32::MAX) }; return };
        TOOLS.with(|tools| {
            let _listening = Listening::new(tools.wake);
            if self.now() != seen { return; }
            tools.set_clock(due);
            unsafe { WaitForMultipleObjects(2, [tools.wake, tools.clock].as_ptr(), 0, u32::MAX) };
        });
    }
}

pub fn when(is_so: bool, bits: u32) -> u32 { if is_so { bits } else { 0 } }

/// Something in this process that a number can stand for.
pub trait Object: Send + Sync {
    /// Reads if it can at once.
    fn read(&self, _to: &mut [u8]) -> Option<i64> { Some(EINVAL) }
    /// Writes what it can at once.
    fn write(&self, _from: &[u8]) -> Option<i64> { Some(EINVAL) }
    fn ready(&self) -> u32;
    fn turn(&self) -> &Turn;
    /// When it gets ready by itself.
    fn due(&self) -> Option<Instant> { None }
    /// Counts what has arrived to read, and what has become free to write.
    fn news(&self) -> [u32; 2];
    /// Linux's `st_mode`.
    fn mode(&self) -> u32 { 0o600 }
    fn pipe(&self) -> Option<&End> { None }
    fn pair(&self) -> Option<&Paired> { None }
    /// Whether nothing will ever come, so that waiting has no point.
    fn is_over(&self) -> bool { false }
    fn timer(&self) -> Option<&Timer> { None }
    fn signals(&self) -> Option<&AtomicU64> { None }
    fn shut_down(&self, _how: u64) -> i64 { -88 }
}

/// Both are for blocking and nonblocking use.
pub fn read(object: &dyn Object, to: &mut [u8], waits: bool) -> i64 {
    loop {
        let seen = object.turn().now();
        if let Some(result) = object.read(to) { return result; }
        if !waits { return AGAIN; }
        if object.is_over() { return 0; }
        object.turn().wait(seen, object.due());
    }
}

pub fn write(object: &dyn Object, from: &[u8], waits: bool) -> i64 {
    let mut done = 0;
    loop {
        let seen = object.turn().now();
        match object.write(&from[done..]) {
            Some(n) if n < 0 => return if done > 0 { done as i64 } else { n },
            Some(n) => done += n as usize,
            None => {}
        }
        if done == from.len() { return done as i64; }
        if !waits { return if done > 0 { done as i64 } else { AGAIN }; }
        object.turn().wait(seen, None);
    }
}

// Counters

pub struct Counter { value: Mutex<(u64, [u32; 2])>, takes_one: bool, turn: Turn }

impl Object for Counter {
    fn read(&self, to: &mut [u8]) -> Option<i64> {
        if to.len() < 8 { return Some(EINVAL); }
        let mut state = self.value.lock().unwrap();
        if state.0 == 0 { return None; }
        let taken = if self.takes_one { 1 } else { state.0 };
        state.0 -= taken;
        state.1[1] += 1;
        drop(state);
        to[..8].copy_from_slice(&taken.to_le_bytes());
        self.turn.next();
        Some(8)
    }

    fn write(&self, from: &[u8]) -> Option<i64> {
        let Some(added) = <[u8; 8]>::try_from(from).ok().map(u64::from_le_bytes).filter(|&n| n != u64::MAX) else { return Some(EINVAL) };
        let mut state = self.value.lock().unwrap();
        if added > u64::MAX - 1 - state.0 { return None; }
        state.0 += added;
        state.1[0] += 1;
        drop(state);
        self.turn.next();
        Some(8)
    }

    fn ready(&self) -> u32 {
        let value = self.value.lock().unwrap().0;
        when(value > 0, IN) | when(value < u64::MAX - 1, OUT)
    }

    fn turn(&self) -> &Turn { &self.turn }
    fn news(&self) -> [u32; 2] { self.value.lock().unwrap().1 }
}

// Timers

#[derive(Clone, Copy, Default)]
struct Plan { next: Option<Instant>, every: Duration, news: u32 }

pub struct Timer { plan: Mutex<Plan>, is_wall_clock: bool, turn: Turn }

impl Plan {
    /// How often it has run out since it was last read, and when it will next.
    fn passed(&self) -> (u64, Option<Instant>) {
        let (Some(next), now) = (self.next, Instant::now()) else { return (0, None) };
        if now < next { return (0, self.next); }
        if self.every.is_zero() { return (1, None); }
        let more = ((now - next).as_nanos() / self.every.as_nanos()) as u64;
        (1 + more, Some(next + Duration::from_nanos((self.every.as_nanos() * (more as u128 + 1)) as u64)))
    }
}

impl Object for Timer {
    fn read(&self, to: &mut [u8]) -> Option<i64> {
        if to.len() < 8 { return Some(EINVAL); }
        let mut plan = self.plan.lock().unwrap();
        let (count, next) = plan.passed();
        if count == 0 { return None; }
        plan.next = next;
        plan.news = plan.news.wrapping_add(1);
        to[..8].copy_from_slice(&count.to_le_bytes());
        Some(8)
    }

    fn ready(&self) -> u32 { when(self.plan.lock().unwrap().passed().0 > 0, IN) }
    fn turn(&self) -> &Turn { &self.turn }
    fn due(&self) -> Option<Instant> { let (count, next) = self.plan.lock().unwrap().passed(); if count == 0 { next } else { None } }

    fn news(&self) -> [u32; 2] {
        let plan = self.plan.lock().unwrap();
        [plan.news.wrapping_add((plan.passed().0 > 0) as u32), 0]
    }

    fn timer(&self) -> Option<&Timer> { Some(self) }
}

fn span([seconds, nanoseconds]: [u64; 2]) -> Option<Duration> {
    (seconds < 1 << 40 && nanoseconds < 1_000_000_000).then(|| Duration::new(seconds, nanoseconds as u32))
}

/// Both clocks that a timer can follow, as Linux tells them.
fn clock(is_wall: bool) -> Duration {
    let mut now = [0u64; 2];
    unsafe { crate::calls::clock(!is_wall as u64, now.as_mut_ptr() as u64) };
    span(now).unwrap_or_default()
}

impl Timer {
    unsafe fn tell(&self, to: u64) {
        let plan = *self.plan.lock().unwrap();
        let left = plan.passed().1.map_or(Duration::ZERO, |next| next.saturating_duration_since(Instant::now()).max(Duration::from_nanos(1)));
        let words = |d: Duration| [d.as_secs(), d.subsec_nanos() as u64];
        if to != 0 { unsafe { put(to, [words(plan.every), words(left)]) }; }
    }

    unsafe fn set(&self, flags: u64, from: u64, old: u64) -> i64 {
        const ABSOLUTE: u64 = 1;
        if flags & !3 != 0 { return EINVAL; }
        let [every, first] = unsafe { get::<[[u64; 2]; 2]>(from) }.map(span);
        let (Some(every), Some(first)) = (every, first) else { return EINVAL };
        unsafe { self.tell(old) };
        let wait = if flags & ABSOLUTE != 0 { first.saturating_sub(clock(self.is_wall_clock)) } else { first };
        let mut plan = self.plan.lock().unwrap();
        plan.next = if first.is_zero() { None } else { Instant::now().checked_add(wait) };
        plan.every = every;
        plan.news = plan.news.wrapping_add(1);
        drop(plan);
        self.turn.next();
        0
    }
}

// Signals

pub const HANGUP: u32 = 1;
pub const INTERRUPT: u32 = 2;
const PIPE: u32 = 13;
pub const TERMINATE: u32 = 15;
const CHILD: u32 = 17;
const CONTINUE: u32 = 18;
const URGENT_DATA: u32 = 23;
const WINDOW: u32 = 28;
/// What nobody wants to hear of unless they ask.
const QUIET: u64 = bit(CHILD) | bit(CONTINUE) | bit(URGENT_DATA) | bit(WINDOW);

static PENDING: AtomicU64 = AtomicU64::new(0);
/// Who sent each signal that waits: the kind of sender, and its process.
static SENDERS: [AtomicU64; 64] = [const { AtomicU64::new(0) }; 64];
static IGNORED: AtomicU64 = AtomicU64::new(0);
static ARRIVED: AtomicU32 = AtomicU32::new(0);
static SIGNAL_TURN: Turn = Turn(AtomicU32::new(0));
/// How many threads let each signal through.
static OPEN_THREADS: [AtomicU32; 64] = [const { AtomicU32::new(0) }; 64];

const fn bit(signal: u32) -> u64 { 1 << (signal - 1) }

fn bits(mut set: u64) -> impl Iterator<Item = u32> {
    std::iter::from_fn(move || {
        let lowest = (set != 0).then(|| set.trailing_zeros() + 1)?;
        set &= set - 1;
        Some(lowest)
    })
}

/// A thread's signal mask changes from `old` to `new`. A thread that starts or ends counts as one that blocks all.
pub fn mask_changes(old: u64, new: u64) {
    for signal in bits(old & !new) { OPEN_THREADS[signal as usize - 1].fetch_add(1, SeqCst); }
    for signal in bits(new & !old) { OPEN_THREADS[signal as usize - 1].fetch_sub(1, SeqCst); }
    // One that came while it was blocked now does what it does by default.
    let open = PENDING.load(SeqCst) & !new;
    let fatal = open & !IGNORED.load(SeqCst) & !QUIET;
    if fatal != 0 { unsafe { ExitProcess(128 + fatal.trailing_zeros() + 1) } }
    if open != 0 { PENDING.fetch_and(!open, SeqCst); }
}

/// Changes a thread's mask as `rt_sigprocmask` does.
pub unsafe fn set_mask(mask: &mut u64, how: u64, from: u64, old: u64, size: u64) -> i64 {
    if size != 8 { return EINVAL; }
    let before = *mask;
    if from != 0 {
        let set = unsafe { get::<u64>(from) };
        // Nothing blocks SIGKILL and SIGSTOP.
        let new = match how { 0 => before | set, 1 => before & !set, 2 => set, _ => return EINVAL } & !(bit(9) | bit(19));
        *mask = new;
        mask_changes(before, new);
    }
    if old != 0 { unsafe { put(old, before) }; }
    0
}

/// What the program wants to do on a signal. Ignoring it works. No signal ever interrupts a program here, so a
/// function that it gives is remembered, but never runs.
pub unsafe fn set_action(signal: u64, new: u64, old: u64) -> i64 {
    static ACTIONS: Mutex<[[u64; 4]; 65]> = Mutex::new([[0; 4]; 65]);
    const IGNORE: u64 = 1;
    if !(1..=64).contains(&signal) || new != 0 && matches!(signal, 9 | 19) { return EINVAL; }
    let action = &mut ACTIONS.lock().unwrap()[signal as usize];
    let before = *action;
    if new != 0 {
        *action = unsafe { get(new) };
        // What already waits is ignored too.
        if action[0] == IGNORE { IGNORED.fetch_or(bit(signal as u32), SeqCst); PENDING.fetch_and(!bit(signal as u32), SeqCst); } else { IGNORED.fetch_and(!bit(signal as u32), SeqCst); }
    }
    if old != 0 { unsafe { put(old, before) }; }
    0
}

/// Where a signal comes from, as Linux numbers it.
#[derive(Clone, Copy)]
pub enum Sender { Kernel = 0x80, Process = 0, OtherProcess = 1, Thread = -6 }

fn arrive(signal: u32, sender: Sender) {
    let (code, process) = match sender { Sender::OtherProcess => (0, 0), own => (own as i32 as u32, std::process::id()) };
    let process = if code == Sender::Kernel as u32 { 0 } else { process };
    // Only the first of several counts.
    if PENDING.load(SeqCst) & bit(signal) == 0 { SENDERS[signal as usize - 1].store(code as u64 | (process as u64) << 32, SeqCst); }
    PENDING.fetch_or(bit(signal), SeqCst);
    ARRIVED.fetch_add(1, SeqCst);
    SIGNAL_TURN.next();
}

/// A signal for the whole process. It waits if every thread blocks it. False means that it does what it does by default.
fn send(signal: u32, sender: Sender) -> bool {
    if OPEN_THREADS[signal as usize - 1].load(SeqCst) != 0 { return (IGNORED.load(SeqCst) | QUIET) & bit(signal) != 0; }
    arrive(signal, sender);
    true
}

/// The program sends itself a signal. To a thread it's the same, as far as that thread's own mask tells.
pub fn raise(signal: u64, sender: Sender) -> i64 {
    match signal as u32 { 0 => 0, 65.. => EINVAL, signal => { if !send(signal, sender) { unsafe { ExitProcess(128 + signal) } } 0 } }
}

/// A thread with this mask wrote to somebody who doesn't read any more. That ends most programs.
pub fn pipe_broke(mask: u64) {
    if mask & bit(PIPE) != 0 {
        arrive(PIPE, Sender::Process);
    } else if IGNORED.load(SeqCst) & bit(PIPE) == 0 {
        unsafe { ExitProcess(128 + PIPE) }
    }
}

/// What waits to be read, for `rt_sigpending`.
pub fn pending(mask: u64) -> u64 { PENDING.load(SeqCst) & mask }

/// Takes one of these signals as soon as there is one, and returns its number.
pub unsafe fn wait_for_signal(set: u64, info: u64, end: Option<Instant>) -> i64 {
    let signals = Signals(AtomicU64::new(unsafe { get(set) }));
    let mut text = [0u8; 128];
    loop {
        let seen = SIGNAL_TURN.now();
        if signals.read(&mut text).is_some() { break; }
        if end.is_some_and(|e| e <= Instant::now()) { return AGAIN; }
        SIGNAL_TURN.wait(seen, end);
    }
    let signal = text[0] as i64;
    let word = |place: usize| u32::from_le_bytes(text[4 * place..][..4].try_into().unwrap());
    if info != 0 { unsafe { put(info, [0u8; 128]); put(info, [signal as u32, 0, word(2), 0, word(3), word(4)]) }; }
    signal
}

unsafe extern "system" fn on_console(what: u32) -> i32 {
    match what {
        0 | 1 => send(INTERRUPT, Sender::Kernel) as i32,
        _ => {
            // Closing the window, logging off or shutting down. Windows ends the process once this returns, or after
            // a few seconds, which the program can use.
            let hears = |signal: u32| OPEN_THREADS[signal as usize - 1].load(SeqCst) == 0;
            if send(if what == 2 && hears(HANGUP) { HANGUP } else { TERMINATE }, Sender::Kernel) { unsafe { Sleep(u32::MAX) }; }
            0
        }
    }
}

pub fn listen_to_console() { unsafe { SetConsoleCtrlHandler(Some(on_console), 1) }; }

/// Windows has no signals between programs, so each one that a program waits for gets an event with this name.
pub fn event_name(process: u32, signal: u32) -> Vec<u16> { format!("Local\\rattle-win-{process}-{signal}\0").encode_utf16().collect() }

/// Lets `rattle-win kill` reach this program with these signals.
fn listen_to_others(signals: u64) {
    static HEARD: AtomicU64 = AtomicU64::new(0);
    unsafe extern "system" fn arrives(signal: *mut c_void, _timed_out: u8) { send(signal as usize as u32, Sender::OtherProcess); }
    let new = signals & !HEARD.fetch_or(signals, SeqCst);
    for signal in bits(new).filter(|&s| s < 32 && s != WINDOW) {
        unsafe {
            let (event, mut wait) = (CreateEventW(std::ptr::null(), 0, 0, event_name(std::process::id(), signal).as_ptr()), 0);
            if event != 0 { RegisterWaitForSingleObject(&mut wait, event, arrives, signal as usize as *mut c_void, u32::MAX, 0); }
        }
    }
    if new & bit(WINDOW) != 0 { watch_window(); }
}

/// Windows tells of a new size only to whoever reads the keyboard, so this looks from time to time.
fn watch_window() {
    static START: Once = Once::new();
    START.call_once(|| {
        std::thread::spawn(|| {
            let mut before = files::window_size();
            loop {
                std::thread::sleep(Duration::from_millis(200));
                let now = files::window_size();
                if now.is_some() && now != before { send(WINDOW, Sender::Kernel); }
                before = now;
            }
        });
    });
}

/// Reads the signals in its mask as they come.
pub struct Signals(AtomicU64);

impl Object for Signals {
    fn read(&self, to: &mut [u8]) -> Option<i64> {
        if to.len() < 128 { return Some(EINVAL); }
        let mut done = 0i64;
        for one in to.chunks_exact_mut(128) {
            let wanted = self.0.load(SeqCst);
            let Ok(before) = PENDING.try_update(SeqCst, SeqCst, |p| (p & wanted != 0).then(|| p & !(1 << (p & wanted).trailing_zeros()))) else { break };
            one.fill(0);
            let place = (before & wanted).trailing_zeros();
            let (code, process) = { let sender = SENDERS[place as usize].load(SeqCst); (sender as u32, (sender >> 32) as u32) };
            let user = if process == 0 { 0 } else { crate::system::USER };
            for (word, value) in one.chunks_exact_mut(4).zip([place + 1, 0, code, process, user as u32]) { word.copy_from_slice(&value.to_le_bytes()); }
            done += 128;
        }
        (done > 0).then_some(done)
    }

    fn ready(&self) -> u32 { when(PENDING.load(SeqCst) & self.0.load(SeqCst) != 0, IN) }
    fn turn(&self) -> &Turn { &SIGNAL_TURN }
    fn news(&self) -> [u32; 2] { [ARRIVED.load(SeqCst), 0] }
    fn signals(&self) -> Option<&AtomicU64> { Some(&self.0) }
}

// Waiting for several things

static WAITING: Mutex<Vec<Handle>> = Mutex::new(Vec::new());
static WAITING_COUNT: AtomicUsize = AtomicUsize::new(0);

/// Wakes each thread that waits for several things, as one of them may have changed.
pub fn changed() {
    if WAITING_COUNT.load(SeqCst) == 0 { return; }
    for &event in WAITING.lock().unwrap().iter() { unsafe { SetEvent(event) }; }
}

/// What a thread needs to wait.
struct Tools { wake: Handle, sockets: Handle, clock: Handle }

impl Tools {
    fn new() -> Tools {
        const HIGH_RESOLUTION: u32 = 2;
        const ALL: u32 = 0x1f_0003;
        unsafe {
            let event = || CreateEventW(std::ptr::null(), 0, 0, std::ptr::null());
            Tools { wake: event(), sockets: event(), clock: CreateWaitableTimerExW(std::ptr::null(), std::ptr::null(), HIGH_RESOLUTION, ALL) }
        }
    }

    fn set_clock(&self, end: Instant) {
        let left = end.saturating_duration_since(Instant::now()).as_nanos().div_ceil(100).min(i64::MAX as u128) as i64;
        unsafe { SetWaitableTimer(self.clock, &-left.max(1), 0, std::ptr::null(), std::ptr::null(), 0) };
    }
}

impl Drop for Tools { fn drop(&mut self) { for h in [self.wake, self.sockets, self.clock] { unsafe { CloseHandle(h) }; } } }

thread_local! { static TOOLS: Tools = Tools::new(); }

/// Windows' own `Sleep` is often off by a whole clock tick, which is 16 ms.
pub fn sleep_until(end: Instant) {
    TOOLS.with(|tools| while Instant::now() < end {
        tools.set_clock(end);
        unsafe { WaitForSingleObject(tools.clock, u32::MAX) };
    });
}

/// While it lives, its thread hears of every change.
struct Listening(Handle);

impl Listening {
    fn new(event: Handle) -> Listening {
        WAITING.lock().unwrap().push(event);
        WAITING_COUNT.fetch_add(1, SeqCst);
        Listening(event)
    }
}

impl Drop for Listening {
    fn drop(&mut self) {
        let mut all = WAITING.lock().unwrap();
        if let Some(at) = all.iter().position(|&e| e == self.0) { all.swap_remove(at); }
        WAITING_COUNT.fetch_sub(1, SeqCst);
    }
}

const RECEIVE: u32 = 1;
const URGENT: u32 = 2;
const SEND: u32 = 4;
const DISCONNECT: u32 = 8;
const ABORT: u32 = 0x10;
const LOCAL_CLOSE: u32 = 0x20;
const ACCEPT: u32 = 0x80;
const CONNECT_FAILED: u32 = 0x100;

/// What to ask Windows' driver for sockets for, and what its answer means.
fn to_driver(wanted: u32) -> u32 {
    LOCAL_CLOSE | ABORT | CONNECT_FAILED
        | when(wanted & (IN | READ_NORMAL) != 0, RECEIVE | ACCEPT)
        | when(wanted & (IN | READ_NORMAL | RDHUP) != 0, DISCONNECT)
        | when(wanted & PRI != 0, URGENT)
        | when(wanted & (OUT | WRITE_NORMAL) != 0, SEND)
}

fn from_driver(seen: u32) -> u32 {
    when(seen & (RECEIVE | ACCEPT) != 0, IN | READ_NORMAL)
        | when(seen & URGENT != 0, PRI)
        | when(seen & SEND != 0, OUT | WRITE_NORMAL)
        | when(seen & DISCONNECT != 0, IN | READ_NORMAL | RDHUP)
        | when(seen & (ABORT | CONNECT_FAILED | LOCAL_CLOSE) != 0, IN | READ_NORMAL | OUT | WRITE_NORMAL | ERR | HUP | RDHUP)
}

fn driver() -> Handle {
    static DRIVER: OnceLock<Handle> = OnceLock::new();
    *DRIVER.get_or_init(|| {
        let name: Vec<u16> = "\\Device\\Afd\\rattle-win".encode_utf16().collect();
        let size = name.len() as u16 * 2;
        let text = UnicodeString { length: size, room: size, text: name.as_ptr() };
        let about = ObjectAttributes { length: size_of::<ObjectAttributes>() as u32, root: 0, name: &text, attributes: 0, security: [0; 2] };
        let (mut handle, mut status) = (0, [0usize; 2]);
        const SYNCHRONIZE: u32 = 0x10_0000;
        let code = unsafe { NtCreateFile(&mut handle, SYNCHRONIZE, &about, &mut status, std::ptr::null(), 0, 3, 1, 0, std::ptr::null(), 0) };
        if code < 0 { INVALID } else { handle }
    })
}

/// One question to the driver about several sockets. It may be answered later.
struct Question { text: Vec<u64>, status: [usize; 2], is_open: bool, fails: bool }

impl Question {
    /// Boxed, as Windows writes the answer into it.
    fn ask(sockets: &[(usize, u32)], waits: bool, event: Handle) -> Box<Question> {
        let mut text = vec![if waits { i64::MAX as u64 } else { 0 }, sockets.len() as u64];
        for &(socket, wanted) in sockets { text.extend([socket as u64, to_driver(wanted) as u64]); }
        let mut question = Box::new(Question { text, status: [0; 2], is_open: false, fails: false });
        const POLL: u32 = 0x1_2024;
        const PENDING: i32 = 0x103;
        let (at, size) = (question.text.as_mut_ptr(), question.text.len() as u32 * 8);
        let code = unsafe { NtDeviceIoControlFile(driver(), event, 0, 0, &mut question.status, POLL, at.cast(), size, at.cast(), size) };
        question.is_open = code == PENDING;
        question.fails = code < 0;
        question
    }

    /// The sockets that are ready, and for what.
    fn answer(mut self: Box<Self>, event: Handle) -> Vec<(usize, u32)> {
        if self.is_open {
            unsafe {
                // It may have been answered just now, and then this changes nothing.
                NtCancelIoFileEx(driver(), &mut self.status, &mut [0; 2]);
                WaitForSingleObject(event, u32::MAX);
            }
            if std::hint::black_box(&self.status)[0] as i32 != 0 { return vec![]; }
        }
        let count = (self.text[1] as u32 as usize).min(self.text.len() / 2 - 1);
        (0..count).map(|i| (self.text[2 + 2 * i] as usize, if self.fails { ERR } else { from_driver(self.text[3 + 2 * i] as u32) })).collect()
    }
}

/// A file or what stands for one, and what it should be ready for.
pub type Wish = (Open, u32);

/// What one of them is ready for now. Sockets go on the list instead, with the place of who asks.
fn look_at(wish: &Wish, place: usize, sockets: &mut Vec<(usize, u32, usize)>, due: &mut Option<Instant>, depth: u32) -> u32 {
    match &wish.0.what {
        What::Socket(socket) => {
            let (seen, asks_windows) = socket.ready_by_itself();
            if asks_windows { sockets.push((socket.base, wish.1 | when(socket.stops_writing(), ENDS), place)); }
            seen & (wish.1 | ERR | HUP)
        }
        What::Object(object) => {
            if let Some(time) = object.due() { *due = Some(due.map_or(time, |d| d.min(time))); }
            object.ready()
        }
        What::File(_) => match wish.0.pump(wish.1 & (IN | READ_NORMAL) != 0) { Some(pump) => pump.ready() | OUT, None => IN | OUT },
        What::Epoll(epoll) if depth < 5 => {
            let (mut inner, from) = (vec![], sockets.len());
            epoll.wishes(&mut inner);
            let is_ready = inner.iter().any(|(_, wish)| look_at(wish, place, sockets, due, depth + 1) & (wish.1 | ERR | HUP) != 0);
            // A socket in there makes the whole epoll ready to read.
            for socket in &mut sockets[from..] { socket.2 = place | INNER; }
            when(is_ready, IN)
        }
        What::Epoll(_) => 0,
    }
}

const INNER: usize = 1 << 63;

/// For a socket that hangs up as soon as the other side is done too.
const ENDS: u32 = RDHUP | 1 << 29;

/// Waits until one of these is ready, something else changes, or the time is up. It says what each is ready for.
fn look(wishes: &[Wish], end: Option<Instant>, tools: &Tools) -> Vec<u32> {
    let (mut sockets, mut due) = (vec![], end);
    let mut ready: Vec<u32> = wishes.iter().enumerate().map(|(place, wish)| {
        let seen = look_at(wish, place, &mut sockets, &mut due, 0);
        let all = seen | when(seen & IN != 0, READ_NORMAL) | when(seen & OUT != 0, WRITE_NORMAL);
        all & (wish.1 | ERR | HUP)
    }).collect();
    let waits = ready.iter().all(|&r| r == 0) && due.is_none_or(|d| d > Instant::now());
    let mut handles = vec![tools.wake];
    if waits && let Some(due) = due {
        tools.set_clock(due);
        handles.push(tools.clock);
    }
    let question = (!sockets.is_empty()).then(|| Question::ask(&sockets.iter().map(|s| (s.0, s.1)).collect::<Vec<_>>(), waits, tools.sockets));
    if question.as_ref().is_some_and(|q| q.is_open) { handles.push(tools.sockets); }
    if waits && question.as_ref().is_none_or(|q| q.is_open) {
        let first = unsafe { WaitForMultipleObjects(handles.len() as u32, handles.as_ptr(), 0, u32::MAX) };
        // This event resets itself, so the answer below must not wait for it again.
        if handles.get(first as usize) == Some(&tools.sockets) { unsafe { SetEvent(tools.sockets) }; }
    }
    for (base, seen) in question.map_or(vec![], |q| q.answer(tools.sockets)) {
        for &(_, wanted, place) in sockets.iter().filter(|s| s.0 == base) {
            let seen = seen | when(wanted & ENDS != 0 && seen & RDHUP != 0, HUP);
            if place & INNER == 0 { ready[place] |= seen & (wishes[place].1 | ERR | HUP); }
            else if seen & (wanted | ERR | HUP) != 0 { ready[place & !INNER] |= (IN | READ_NORMAL) & wishes[place & !INNER].1; }
        }
    }
    ready
}

/// Waits until this is ready, or until something else changes.
pub fn wait_for(open: &Open, wanted: u32) { TOOLS.with(|tools| { let _listening = Listening::new(tools.wake); look(&[(open.clone(), wanted)], None, tools); }) }

/// Whether this is ready now.
pub fn is_ready(open: &Open, wanted: u32) -> bool {
    TOOLS.with(|tools| look(&[(open.clone(), wanted)], Some(Instant::now()), tools)[0] != 0)
}

/// Looks again and again until `take` finds something in what is ready, or until the time is up.
fn wait<T>(end: Option<Instant>, mut wishes: impl FnMut() -> Vec<Wish>, mut take: impl FnMut(&[u32]) -> Option<T>) -> Option<T> {
    TOOLS.with(|tools| {
        let _listening = Listening::new(tools.wake);
        loop {
            let is_last = end.is_some_and(|e| e <= Instant::now());
            if let Some(found) = take(&look(&wishes(), end, tools)) { return Some(found); }
            if is_last { return None; }
        }
    })
}

/// The moment after so many milliseconds. Less than none means never.
pub fn after(ms: i64) -> Option<Instant> { if ms < 0 { None } else { Instant::now().checked_add(Duration::from_millis(ms as u64)) } }

/// The moment after a Linux `timespec`, if there is one.
pub unsafe fn after_span(at: u64) -> Result<Option<Instant>, i64> {
    if at == 0 { return Ok(None); }
    Ok(Instant::now().checked_add(span(unsafe { get(at) }).ok_or(EINVAL)?))
}

pub unsafe fn poll(list: u64, count: u64, end: Option<Instant>) -> i64 {
    if count > 1 << 20 { return EINVAL; }
    let all: Vec<(u64, i32, u32)> = (0..count).map(|i| unsafe { (list + 8 * i, get(list + 8 * i), get::<u16>(list + 8 * i + 4) as u32) }).collect();
    let open: Vec<_> = all.iter().map(|&(_, number, wanted)| if number < 0 { None } else { files::find(number as u64).map(|open| (open, wanted)) }).collect();
    let bad = all.iter().zip(&open).filter(|(a, o)| a.1 >= 0 && o.is_none()).count();
    let wishes: Vec<Wish> = open.iter().flatten().cloned().collect();
    let end = if bad > 0 { Some(Instant::now()) } else { end };
    let ready = wait(end, || wishes.clone(), |ready| ready.iter().any(|&r| r != 0).then(|| ready.to_vec())).unwrap_or(vec![0; wishes.len()]);
    let (mut ready, mut total) = (ready.into_iter(), 0);
    for ((at, number, _), open) in all.into_iter().zip(&open) {
        let seen = if open.is_some() { ready.next().unwrap_or(0) } else if number >= 0 { INVALID_NUMBER } else { 0 };
        unsafe { put(at + 6, seen as u16) };
        total += (seen != 0) as i64;
    }
    total
}

pub unsafe fn select(count: u64, sets: [u64; 3], end: Option<Instant>) -> i64 {
    const WANTED: [u32; 3] = [IN | HUP | ERR, OUT | ERR, PRI];
    if (count as i32) < 0 { return EINVAL; }
    let count = count.min(1024);
    // A number that only stands for a place counts as ready for everything.
    let (mut places, mut found) = (vec![], vec![]);
    for number in 0..count {
        let asked: Vec<usize> = (0..3).filter(|&k| sets[k] != 0 && unsafe { get::<u64>(sets[k] + number / 64 * 8) } >> (number % 64) & 1 != 0).collect();
        if asked.is_empty() { continue; }
        match files::find(number) {
            Some(open) => places.push((number, asked.iter().fold(0, |w, &k| w | 1 << k), (open, asked.iter().fold(0, |w, &k| w | WANTED[k])))),
            None if files::is_taken(number) => found.extend(asked.iter().map(|&k| (number, k))),
            None => return EBADF,
        }
    }
    let hits = |ready: &[u32]| -> Vec<(u64, usize)> {
        places.iter().zip(ready).flat_map(|((number, asked, _), r)| (0..3).filter(move |&k| asked >> k & 1 != 0 && r & WANTED[k] != 0).map(move |k| (*number, k))).collect()
    };
    let end = if found.is_empty() { end } else { Some(Instant::now()) };
    found.extend(wait(end, || places.iter().map(|p| p.2.clone()).collect(), |ready| Some(hits(ready)).filter(|h| !h.is_empty())).unwrap_or_default());
    for set in sets.into_iter().filter(|&s| s != 0) { for word in 0..count.div_ceil(64) { unsafe { put(set + 8 * word, 0u64) }; } }
    for &(number, k) in &found { unsafe { let at = sets[k] + number / 64 * 8; put(at, get::<u64>(at) | 1 << (number % 64)) }; }
    found.len() as i64
}

// epoll

const EDGE: u32 = 1 << 31;
const ONCE: u32 = 1 << 30;

struct Interest {
    open: Weak<Description>,
    events: u32,
    data: u64,
    is_off: bool,
    /// Whether there may be something that the program hasn't heard of. Only `EDGE` changes this.
    is_due: bool,
    /// What it heard of, how often that had changed by then, and whether it had ended.
    told: u32,
    news: [u32; 2],
    ends: u32,
}

type Key = (u32, usize);

#[derive(Default)]
pub struct Epoll { list: Mutex<(BTreeMap<Key, Interest>, Option<Key>)> }

impl Epoll {
    fn wishes(&self, to: &mut Vec<(Key, Wish)>) {
        let mut list = self.list.lock().unwrap();
        // A file that is closed everywhere leaves the list by itself.
        list.0.retain(|_, one| one.open.strong_count() > 0);
        for (key, one) in &mut list.0 {
            let Some(open) = one.open.upgrade().filter(|_| !one.is_off) else { continue };
            let mut wanted = one.events & 0xffff | ERR | HUP;
            if one.events & EDGE != 0 {
                const READS: u32 = IN | READ_NORMAL | PRI | RDHUP;
                const WRITES: u32 = OUT | WRITE_NORMAL;
                let (state, news) = open.state().map_or((None, open.news()), |(ready, news)| (Some(ready), news));
                let moved = [(0, READS), (1, WRITES)].into_iter().filter(|&(i, _)| news[i] != one.news[i]).fold(0, |all, (_, bits)| all | bits);
                one.news = news;
                if let Some(ready) = state {
                    let ends = ready & (ERR | HUP | RDHUP);
                    one.is_due |= moved & one.events != 0 || ends & !one.ends != 0;
                    one.ends = ends;
                    if !one.is_due {
                        // A timer still has to wake the thread that waits for it.
                        if open.object().is_some_and(|o| o.due().is_some()) { to.push((*key, (open, 0))); }
                        continue;
                    }
                } else {
                    // Windows can't tell of new events only, so one that was told comes again after the next read or write.
                    one.told &= !moved;
                    if one.told & (ERR | HUP) != 0 { continue; }
                    wanted &= !one.told;
                }
            }
            to.push((*key, (open, wanted)));
        }
    }

    /// Whether waiting for this one would wait for `other` too.
    fn reaches(&self, other: &Epoll, depth: u32) -> bool {
        let inner: Vec<Open> = self.list.lock().unwrap().0.values().filter_map(|one| one.open.upgrade()).collect();
        depth > 4 || inner.iter().any(|open| matches!(&open.what, What::Epoll(next) if std::ptr::eq(next, other) || next.reaches(other, depth + 1)))
    }

    fn control(&self, operation: u64, number: u64, at: u64) -> i64 {
        let Some(open) = files::find(number) else { return EBADF };
        match &open.what {
            What::Epoll(other) if std::ptr::eq(other, self) => return EINVAL,
            What::Epoll(other) if operation == 1 && other.reaches(self, 0) => return -40,
            _ => {}
        }
        let key = (number as u32, Arc::as_ptr(&open) as usize);
        let mut list = self.list.lock().unwrap();
        let has = list.0.get(&key).is_some_and(|one| one.open.strong_count() > 0);
        match operation {
            1 if has => return -17,
            2 | 3 if !has => return -2,
            2 => { list.0.remove(&key); }
            1 | 3 => {
                let (events, data) = unsafe { (get::<u32>(at), get::<u64>(at + 4)) };
                let news = open.state().map_or_else(|| open.news(), |s| s.1);
                list.0.insert(key, Interest { open: Arc::downgrade(&open), events, data, is_off: false, is_due: true, told: 0, news, ends: 0 });
            }
            _ => return EINVAL,
        }
        drop(list);
        changed();
        0
    }

    fn wait(&self, most: usize, end: Option<Instant>) -> Vec<(u32, u64)> {
        let mut keys = vec![];
        let keys = std::cell::RefCell::new(&mut keys);
        wait(end, || {
            let mut all = vec![];
            self.wishes(&mut all);
            let (k, wishes) = all.into_iter().unzip();
            **keys.borrow_mut() = k;
            wishes
        }, |ready| {
            let mut list = self.list.lock().unwrap();
            let mut hits: Vec<(Key, u32)> = keys.borrow().iter().copied().zip(ready.iter().copied()).filter(|h| h.1 != 0).collect();
            // It goes on behind the last one that it told of, so that busy files can't hide others.
            if let Some(last) = list.1 { let at = hits.partition_point(|h| h.0 <= last); hits.rotate_left(at); }
            hits.truncate(most);
            let mut found = vec![];
            for (key, seen) in hits {
                // Another thread may have changed or taken it meanwhile.
                let Some(one) = list.0.get_mut(&key).filter(|one| !one.is_off && one.is_due) else { continue };
                let seen = seen & (one.events | ERR | HUP) & !one.told;
                if seen == 0 { continue; }
                if one.events & EDGE != 0 {
                    let is_known = one.open.upgrade().is_some_and(|open| open.state().is_some());
                    if is_known { one.is_due = false; } else { one.told |= seen; }
                }
                if one.events & ONCE != 0 { one.is_off = true; }
                found.push((seen, one.data));
                list.1 = Some(key);
            }
            (!found.is_empty()).then_some(found)
        }).unwrap_or_default()
    }
}

pub unsafe fn epoll_control(epoll: u64, operation: u64, number: u64, at: u64) -> i64 {
    const REMOVES: u64 = 2;
    let Some(open) = files::find(epoll) else { return EBADF };
    if operation != REMOVES && at == 0 { return -14; }
    match files::find(number) { None => return EBADF, Some(other) if !other.is_waited_for() => return -1, _ => {} }
    match &open.what { What::Epoll(epoll) => epoll.control(operation, number, at), _ => EINVAL }
}

pub unsafe fn epoll_wait(epoll: u64, to: u64, most: u64, end: Option<Instant>) -> i64 {
    let Some(open) = files::find(epoll) else { return EBADF };
    let What::Epoll(epoll) = &open.what else { return EINVAL };
    if most as i32 <= 0 { return EINVAL; }
    let found = epoll.wait(most as u32 as usize, end);
    for (i, &(events, data)) in found.iter().enumerate() { unsafe { put(to + 12 * i as u64, events); put(to + 12 * i as u64 + 4, data) }; }
    found.len() as i64
}

// Making them

const CLOSES_ON_EXEC: u64 = 0o200_0000;

fn add(object: impl Object + 'static, mode: u32, flags: u64) -> i64 {
    files::add(What::Object(Box::new(object)), mode | flags as u32 & NONBLOCKING, flags & CLOSES_ON_EXEC != 0)
}

pub unsafe fn make_pipe(to: u64, flags: u64) -> i64 {
    const DIRECT: u64 = 0o4_0000;
    if flags & !(CLOSES_ON_EXEC | NONBLOCKING as u64 | DIRECT) != 0 { return EINVAL; }
    let ((reader, writer), direct) = (pipes::pipe(flags & DIRECT != 0), (flags & DIRECT) as u32);
    unsafe { put(to, [add(reader, 0, flags) as i32, add(writer, 1 | direct, flags) as i32]) };
    0
}

pub unsafe fn make_pair(family: u64, kind: u64, to: u64) -> i64 {
    if family != 1 { return -95; }
    let sort = match kind & 15 { 1 => Kind::Stream, 2 | 3 => Kind::Datagram, 5 => Kind::Sequence, _ => return -94 };
    let (a, b) = pipes::pair(sort);
    unsafe { put(to, [add(a, 2, kind) as i32, add(b, 2, kind) as i32]) };
    0
}

pub fn make_counter(value: u64, flags: u64) -> i64 {
    if flags & !(CLOSES_ON_EXEC | NONBLOCKING as u64 | 1) != 0 { return EINVAL; }
    add(Counter { value: Mutex::new((value as u32 as u64, [0; 2])), takes_one: flags & 1 != 0, turn: Turn::default() }, 2, flags)
}

pub fn make_timer(clock: u64, flags: u64) -> i64 {
    if !matches!(clock, 0 | 1 | 7) || flags & !(CLOSES_ON_EXEC | NONBLOCKING as u64) != 0 { return EINVAL; }
    add(Timer { plan: Mutex::default(), is_wall_clock: clock == 0, turn: Turn::default() }, 2, flags)
}

pub unsafe fn set_timer(number: u64, flags: u64, from: u64, old: u64) -> i64 {
    match files::find(number) { Some(open) => open.object().and_then(|o| o.timer()).map_or(EINVAL, |t| unsafe { t.set(flags, from, old) }), None => EBADF }
}

pub unsafe fn tell_timer(number: u64, to: u64) -> i64 {
    match files::find(number) { Some(open) => open.object().and_then(|o| o.timer()).map_or(EINVAL, |t| { unsafe { t.tell(to) }; 0 }), None => EBADF }
}

pub unsafe fn make_signals(number: u64, mask: u64, size: u64, flags: u64) -> i64 {
    if size != 8 || flags & !(CLOSES_ON_EXEC | NONBLOCKING as u64) != 0 { return EINVAL; }
    let mask = unsafe { get::<u64>(mask) } & !(bit(9) | bit(19));
    listen_to_others(mask);
    if number as i32 == -1 { return add(Signals(AtomicU64::new(mask)), 2, flags); }
    match files::find(number) {
        Some(open) => open.object().and_then(|o| o.signals()).map_or(EINVAL, |old| { old.store(mask, SeqCst); SIGNAL_TURN.next(); number as i64 }),
        None => EBADF,
    }
}

pub fn make_epoll(flags: u64) -> i64 {
    if flags & !CLOSES_ON_EXEC != 0 { return EINVAL; }
    files::add(What::Epoll(Epoll::default()), 2, flags != 0)
}

/// `tee`, which leaves it in the first pipe.
pub fn copy_between(from: u64, to: u64, size: u64, flags: u64) -> i64 {
    if flags & !15 != 0 { return EINVAL; }
    if size == 0 { return 0; }
    let (Some(from), Some(to)) = (files::find(from), files::find(to)) else { return EBADF };
    if !from.reads() || !to.writes() { return EBADF; }
    let (Some(source), Some(target)) = (from.object().and_then(|o| o.pipe()), to.object().and_then(|o| o.pipe())) else { return EINVAL };
    pipes::between(source, target, size as usize, flags & 2 == 0 && (from.status() | to.status()) & NONBLOCKING == 0, false)
}

/// Reads from a console or a pipe of Windows into one of ours, as only ours can say whether there is something to read.
pub fn pump(handle: Handle) -> End { pipes::pump(move |to| files::read_handle(handle, to), move || unsafe { CloseHandle(handle); }) }

#[cfg(test)]
mod tests {
    use super::*;

    fn numbers(run: impl FnOnce(u64) -> i64) -> [u64; 2] {
        let mut both = [0i32; 2];
        assert_eq!(run(both.as_mut_ptr() as u64), 0);
        both.map(|n| n as u64)
    }
    fn write(number: u64, text: &[u8]) -> i64 { unsafe { files::write(number, text.as_ptr() as u64, text.len() as u64) } }
    fn read(number: u64, size: usize) -> Result<Vec<u8>, i64> {
        let mut to = vec![0; size];
        let done = unsafe { files::read(number, to.as_mut_ptr() as u64, size as u64) };
        if done < 0 { Err(done) } else { to.truncate(done as usize); Ok(to) }
    }
    fn close(number: u64) { assert_eq!(files::close(number), 0); }
    fn poll_one(number: u64, wanted: u32, ms: i64) -> u32 {
        let mut entry = [number as u32, wanted];
        unsafe { poll(entry.as_mut_ptr() as u64, 1, after(ms)) };
        entry[1] >> 16
    }
    fn watch(epoll: u64, operation: u64, number: u64, events: u32) -> i64 {
        let mut event = [0u8; 12];
        event[..4].copy_from_slice(&events.to_le_bytes());
        event[4..].copy_from_slice(&number.to_le_bytes());
        unsafe { epoll_control(epoll, operation, number, event.as_ptr() as u64) }
    }
    fn next(epoll: u64, ms: i64) -> Vec<(u32, u64)> {
        let mut to = [0u8; 12 * 8];
        let count = unsafe { epoll_wait(epoll, to.as_mut_ptr() as u64, 8, after(ms)) };
        (0..count as usize).map(|i| (u32::from_le_bytes(to[12 * i..][..4].try_into().unwrap()), u64::from_le_bytes(to[12 * i + 4..][..8].try_into().unwrap()))).collect()
    }

    #[test]
    fn a_pipe_waits_and_ends_as_on_linux() {
        let _alone = files::alone();
        let [reader, writer] = numbers(|to| unsafe { make_pipe(to, 0) });
        assert_eq!(write(writer, b"hello"), 5);
        assert_eq!(read(reader, 3).unwrap(), b"hel");
        assert_eq!(poll_one(reader, IN | OUT, 0), IN);
        assert_eq!(poll_one(writer, IN | OUT, 0), OUT);
        let big = vec![7u8; 200_000];
        let sender = std::thread::spawn(move || { let sent = write(writer, &big); close(writer); sent });
        let mut all = read(reader, 2).unwrap();
        loop { let more = read(reader, 9999).unwrap(); if more.is_empty() { break; } all.extend(more); }
        assert_eq!((sender.join().unwrap(), all.len()), (200_000, 200_002));
        assert_eq!(poll_one(reader, IN, -1), HUP);
        close(reader);
        let [reader, writer] = numbers(|to| unsafe { make_pipe(to, NONBLOCKING as u64) });
        assert_eq!(read(reader, 1), Err(AGAIN));
        assert_eq!(write(writer, &[0; 70_000]), 65_536);
        assert_eq!((write(writer, b"x"), poll_one(writer, OUT, 0)), (AGAIN, 0));
        close(reader);
        assert_eq!((write(writer, b"x"), poll_one(writer, 0, 0)), (EPIPE, ERR));
        close(writer);
    }

    #[test]
    fn messages_stay_apart() {
        let _alone = files::alone();
        let [a, b] = numbers(|to| unsafe { make_pair(1, 5, to) });
        assert_eq!((write(a, b"one"), write(a, b"second"), write(b, b"back")), (3, 6, 4));
        assert_eq!((read(b, 99).unwrap(), read(b, 3).unwrap(), read(a, 99).unwrap()), (b"one".to_vec(), b"sec".to_vec(), b"back".to_vec()));
        assert_eq!(poll_one(b, IN | OUT, 0), OUT);
        close(a);
        assert_eq!((read(b, 9).unwrap(), poll_one(b, IN, 0)), (vec![], IN | HUP));
        close(b);
    }

    #[test]
    fn counters_and_timers_count() {
        let _alone = files::alone();
        let counter = make_counter(3, 0) as u64;
        assert_eq!((write(counter, &4u64.to_le_bytes()), read(counter, 8).unwrap()), (8, 7u64.to_le_bytes().to_vec()));
        assert_eq!(poll_one(counter, IN | OUT, 0), OUT);
        let timer = make_timer(1, 0) as u64;
        let began = Instant::now();
        let plan: [[u64; 2]; 2] = [[0, 10_000_000], [0, 20_000_000]];
        assert_eq!(unsafe { set_timer(timer, 0, plan.as_ptr() as u64, 0) }, 0);
        assert_eq!(poll_one(timer, IN, 0), 0);
        assert_eq!(read(timer, 8).unwrap(), 1u64.to_le_bytes());
        assert!((20..60).contains(&began.elapsed().as_millis()), "{:?}", began.elapsed());
        sleep_until(began + Duration::from_millis(55));
        assert!(read(timer, 8).unwrap()[0] >= 3);
        close(counter);
        close(timer);
    }

    #[test]
    fn epoll_tells_each_event_as_it_was_asked() {
        let _alone = files::alone();
        let epoll = make_epoll(0) as u64;
        let [level, level_in] = numbers(|to| unsafe { make_pipe(to, 0) });
        let [edge, edge_in] = numbers(|to| unsafe { make_pipe(to, 0) });
        let [once, once_in] = numbers(|to| unsafe { make_pipe(to, 0) });
        for (number, events) in [(level, IN), (edge, IN | EDGE), (once, IN | ONCE)] { assert_eq!(watch(epoll, 1, number, events), 0); }
        assert_eq!((watch(epoll, 1, level, IN), watch(epoll, 2, level_in, 0), watch(epoll, 1, epoll, IN)), (-17, -2, EINVAL));
        assert_eq!(next(epoll, 0), []);
        for number in [level_in, edge_in, once_in] { write(number, b"ab"); }
        let sorted = |ms| { let mut all: Vec<u64> = next(epoll, ms).iter().map(|e| { assert_eq!(e.0, IN); e.1 }).collect(); all.sort(); all };
        assert_eq!(sorted(0), [level, edge, once]);
        assert_eq!(sorted(0), [level]);
        write(edge_in, b"c");
        assert_eq!(sorted(0), [level, edge]);
        assert_eq!(watch(epoll, 3, once, IN | ONCE), 0);
        assert_eq!(sorted(0), [level, once]);
        read(level, 9).unwrap();
        // Another thread wakes it.
        let waker = std::thread::spawn(move || { std::thread::sleep(Duration::from_millis(30)); write(level_in, b"d"); });
        assert_eq!(sorted(-1), [level]);
        waker.join().unwrap();
        close(level);
        assert_eq!(next(epoll, 10), []);
        for number in [level_in, edge, edge_in, once, once_in, epoll] { close(number); }
    }

    #[test]
    fn sockets_and_pipes_wait_together() {
        let _alone = files::alone();
        use crate::net;
        let address = |port: u16| { let mut a = [0u8; 16]; a[0] = 2; a[2..4].copy_from_slice(&port.to_be_bytes()); a[4..8].copy_from_slice(&[127, 0, 0, 1]); a };
        unsafe {
            let (a, b) = (net::socket(2, 2, 0) as u64, net::socket(2, 2, 0) as u64);
            assert_eq!(net::bind(a, address(0).as_ptr() as u64, 16), 0);
            let (mut own, mut size) = ([0u8; 16], 16u32);
            assert_eq!(net::name(a, own.as_mut_ptr() as u64, &mut size as *mut u32 as u64, getsockname), 0);
            let [reader, writer] = numbers(|to| make_pipe(to, 0));
            let epoll = make_epoll(0) as u64;
            assert_eq!((watch(epoll, 1, a, IN), watch(epoll, 1, reader, IN), watch(epoll, 1, b, OUT | EDGE)), (0, 0, 0));
            assert_eq!(next(epoll, 1000), [(OUT, b)]);
            assert_eq!(next(epoll, 20), []);
            let own_at = own.as_ptr() as u64;
            let sender = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(30));
                net::send_to(b, b"hi".as_ptr() as u64, 2, 0, own_at, 16);
            });
            assert_eq!(next(epoll, 2000), [(IN, a)]);
            sender.join().unwrap();
            assert_eq!(poll_one(a, IN | OUT, 0), IN | OUT);
            assert_eq!(read(a, 9).unwrap(), b"hi");
            assert_eq!(next(epoll, 0), []);
            write(writer, b"x");
            assert_eq!(next(epoll, 2000), [(IN, reader)]);
            // One epoll in another.
            let outer = make_epoll(0) as u64;
            assert_eq!(watch(outer, 1, epoll, IN), 0);
            assert_eq!(next(outer, 1000), [(IN, epoll)]);
            read(reader, 9).unwrap();
            assert_eq!(next(outer, 10), []);
            net::send_to(b, b"yo".as_ptr() as u64, 2, 0, own_at, 16);
            assert_eq!(next(outer, 2000), [(IN, epoll)]);
            for number in [a, b, reader, writer, epoll, outer] { close(number); }
        }
    }

    #[test]
    fn a_blocked_signal_waits_until_it_is_read() {
        let _alone = files::alone();
        let (mut mask, set) = (!0u64, bit(INTERRUPT) | bit(TERMINATE));
        let all = make_signals_for(set);
        // This thread lets them through, and then Windows decides.
        let none = 0u64;
        assert_eq!(unsafe { set_mask(&mut mask, 2, &none as *const u64 as u64, 0, 8) }, 0);
        assert!(!send(INTERRUPT, Sender::Process));
        assert_eq!(unsafe { set_mask(&mut mask, 0, &set as *const u64 as u64, 0, 8) }, 0);
        assert_eq!(poll_one(all, IN, 0), 0);
        assert!(send(TERMINATE, Sender::Process) && send(INTERRUPT, Sender::Process) && send(INTERRUPT, Sender::Process));
        assert_eq!(poll_one(all, IN, -1), IN);
        assert_eq!((read(all, 128).unwrap()[0], read(all, 1000).unwrap()[0]), (2, 15));
        assert_eq!(poll_one(all, IN, 0), 0);
        mask_changes(mask, !0);
        close(all);
    }
    fn make_signals_for(set: u64) -> u64 { unsafe { make_signals(u32::MAX as u64, &set as *const u64 as u64, 8, 0) as u64 } }
}
