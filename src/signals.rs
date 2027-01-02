//! Signals: who gets one, when, and how the program's own handler runs.
//!
//! Windows has nothing like them, so all of it happens here. A signal for a thread that runs the program's code stops
//! that thread, keeps its registers and sends it to `deliver`. One that waits in a system call is woken, and the call
//! ends early or starts again, as on Linux. One that is busy in our own code looks before it goes back.
//!
//! A handler gets the same frame on the stack as on Linux, with all registers in it. Programs read and change that.

use crate::calls::{get, put};
use crate::context::{self, Context};
use crate::events::{self, EINVAL, IN, Object, Turn, when};
use crate::shared::pass;
use crate::{family, files, image, system, terminal, win::*};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, Mutex, Once};
use std::time::{Duration, Instant};

pub const HANGUP: u32 = 1;
pub const INTERRUPT: u32 = 2;
const ILLEGAL: u32 = 4;
const TRAP: u32 = 5;
const BUS: u32 = 7;
const ARITHMETIC: u32 = 8;
pub const KILL: u32 = 9;
const SEGMENT: u32 = 11;
const PIPE: u32 = 13;
pub const ALARM: u32 = 14;
pub const TERMINATE: u32 = 15;
pub const CHILD: u32 = 17;
const CONTINUE: u32 = 18;
const STOP: u32 = 19;
pub const SUSPEND: u32 = 20;
const URGENT_DATA: u32 = 23;
const WINDOW: u32 = 28;
/// What nobody wants to hear of unless they ask.
const QUIET: u64 = bit(CHILD) | bit(CONTINUE) | bit(URGENT_DATA) | bit(WINDOW);
const NEVER_BLOCKED: u64 = bit(KILL) | bit(STOP);
/// These halt a program until it's told to go on.
const HALTS: u64 = bit(STOP) | bit(SUSPEND) | bit(21) | bit(22);

/// A call was interrupted.
pub const EINTR: i64 = -4;
/// It was interrupted before it did anything, so it starts again if the handler was installed with `SA_RESTART`.
pub const RESTARTS: i64 = -512;

pub const fn bit(signal: u32) -> u64 { 1 << (signal - 1) }

fn bits(mut set: u64) -> impl Iterator<Item = u32> {
    std::iter::from_fn(move || {
        let lowest = (set != 0).then(|| set.trailing_zeros() + 1)?;
        set &= set - 1;
        Some(lowest)
    })
}

/// Where a signal comes from, as Linux numbers it.
#[derive(Clone, Copy)]
pub enum Sender { Kernel = 0x80, Process = 0, OtherProcess = 1, Thread = -6 }

/// A signal and what Linux tells about it. `more` is what starts at byte 16 of a `siginfo_t`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Info { pub signal: u32, pub code: i32, pub more: [u64; 4] }
pass!(Info { signal, code, more });

impl Info {
    pub fn new(signal: u32, sender: Sender) -> Info {
        let own = family::number() as u64 | (system::ids(false)[0] as u64) << 32;
        let (code, by) = match sender { Sender::Kernel => (0x80, 0), Sender::OtherProcess => (0, 0), own_one => (own_one as i32, own) };
        Info { signal, code, more: [by, 0, 0, 0] }
    }

    /// What a program gives to `sigqueue`.
    pub unsafe fn read(signal: u32, from: u64) -> Info { unsafe { Info { signal, code: get(from + 8), more: get(from + 16) } } }

    pub unsafe fn write(&self, to: u64) {
        unsafe {
            put(to, [0u8; 128]);
            put(to, [self.signal as i32, 0, self.code]);
            put(to + 16, self.more);
        }
    }

    /// The same as a `signalfd` tells it.
    fn to_read(self) -> [u8; 128] {
        let (mut text, [by, value, ..]) = ([0u8; 128], self.more);
        let mut set = |at: usize, word: u32| text[at..at + 4].copy_from_slice(&word.to_le_bytes());
        for (at, word) in [(0, self.signal), (8, self.code as u32), (12, by as u32), (16, (by >> 32) as u32)] { set(at, word); }
        if self.signal == CHILD { set(40, value as u32); } else {
            set(44, value as u32);
            text[48..56].copy_from_slice(&value.to_le_bytes());
        }
        text
    }
}

/// Signals that wait for their turn. Of the old kinds only the first counts, and of those from 32 on each one.
pub struct Queue { set: AtomicU64, list: Mutex<Vec<Info>> }

impl Queue {
    const fn new() -> Queue { Queue { set: AtomicU64::new(0), list: Mutex::new(Vec::new()) } }

    fn add(&self, info: Info) {
        let mut list = self.list.lock().unwrap();
        if info.signal < 32 && list.iter().any(|i| i.signal == info.signal) { return; }
        list.push(info);
        self.set.fetch_or(bit(info.signal), SeqCst);
    }

    fn take(&self, wanted: u64) -> Option<Info> {
        if self.set.load(SeqCst) & wanted == 0 { return None; }
        let mut list = self.list.lock().unwrap();
        let lowest = list.iter().map(|i| i.signal).filter(|&s| bit(s) & wanted != 0).min()?;
        let at = list.iter().position(|i| i.signal == lowest)?;
        let info = list.remove(at);
        if !list.iter().any(|i| i.signal == lowest) { self.set.fetch_and(!bit(lowest), SeqCst); }
        Some(info)
    }

    fn forget(&self, signals: u64) {
        let mut list = self.list.lock().unwrap();
        list.retain(|i| bit(i.signal) & signals == 0);
        self.set.fetch_and(!signals, SeqCst);
    }
}

/// A thread of the program.
pub struct Thread {
    /// Linux's number for it.
    pub number: u32,
    id: u32,
    pub handle: Handle,
    context: u64,
    mask: AtomicU64,
    queue: Queue,
    /// What it waits for, so that it can be woken: nothing (0), an event, a read or write of Windows, or an address.
    waits: AtomicU64,
}

impl Drop for Thread { fn drop(&mut self) { unsafe { CloseHandle(self.handle) }; } }

impl Thread {
    pub fn mask(&self) -> u64 { self.mask.load(SeqCst) }
    fn attention(&self) -> &AtomicU32 { unsafe { &(*(self.context as *const Context)).attention } }

    /// From now on the thread hears of signals that it let wait so far.
    pub fn set_mask(&self, mask: u64) {
        self.mask.store(mask & !NEVER_BLOCKED, SeqCst);
        if (self.queue.set.load(SeqCst) | PROCESS.set.load(SeqCst)) & !mask != 0 { self.attention().store(1, SeqCst); }
    }
}

/// Signals for the whole process that no thread has taken yet.
static PROCESS: Queue = Queue::new();
/// The program's threads. The first one is the one that it started with, as long as that lives.
static THREADS: Mutex<Vec<Arc<Thread>>> = Mutex::new(Vec::new());
static IGNORED: AtomicU64 = AtomicU64::new(0);
static HANDLED: AtomicU64 = AtomicU64::new(0);
static ARRIVED: AtomicU32 = AtomicU32::new(0);
static ARRIVAL: Turn = Turn::new();

/// The calling thread, if it's one of the program's.
pub fn me() -> Option<&'static Thread> {
    let context = unsafe { TlsGetValue(context::tls_index()) }.cast::<Context>();
    // It lives at least as long as the thread that asks.
    if context.is_null() { None } else { unsafe { ((*context).thread as *const Thread).as_ref() } }
}

/// Takes a new thread in. `context` stays valid until `leave`.
pub fn join(number: u32, id: u32, handle: Handle, mask: u64, context: *mut Context) {
    let thread = Arc::new(Thread { number, id, handle, context: context as u64, mask: mask.into(), queue: Queue::new(), waits: 0.into() });
    unsafe { (*context).thread = Arc::as_ptr(&thread) as u64 };
    let mut all = THREADS.lock().unwrap();
    all.push(thread.clone());
    // One that came before the program had its first thread still waits for somebody to take it.
    if PROCESS.set.load(SeqCst) & !thread.mask() != 0 { thread.attention().store(1, SeqCst); }
}

pub fn leave(thread: u64) {
    let mut all = THREADS.lock().unwrap();
    let gone = all.iter().position(|t| Arc::as_ptr(t) as u64 == thread).map(|at| all.remove(at));
    drop(all);
    // Another thread may have been about to take a signal when this one was chosen for it.
    if let Some(gone) = gone { while let Some(info) = gone.queue.take(!0) { if info.code != Sender::Thread as i32 { post(info, None); } } }
}

pub fn is_thread(number: u32) -> bool { THREADS.lock().unwrap().iter().any(|t| t.number == number) }

/// Ends the process. Windows first ends all other threads, and if one of them had just stopped this one to tell it of a
/// signal, nobody would let it go on. So none may begin with that any more.
pub fn exit(status: u32) -> ! {
    files::ends();
    family::ends(status << 8);
    terminal::ends();
    for _ in 0..1000 {
        match THREADS.try_lock() {
            Err(std::sync::TryLockError::WouldBlock) => unsafe { Sleep(1) },
            held => { std::mem::forget(held); break; }
        }
    }
    unsafe { ExitProcess(status) }
}

/// Ends the process as this signal does.
pub fn end(signal: u32) -> ! { files::ends(); family::ends(signal); exit(128 + signal) }

/// Sends a signal to a thread of this process, or to whichever of them lets it through.
pub fn post(info: Info, to: Option<u32>) -> i64 {
    let this = bit(info.signal);
    if info.signal == KILL { end(KILL); }
    if family::forward(info).is_some() { return 0; }
    if this & HALTS != 0 { forget(bit(CONTINUE)); }
    if info.signal == CONTINUE { forget(HALTS); go_on(); }
    let threads = THREADS.lock().unwrap();
    let target = match to { Some(number) => match threads.iter().find(|t| t.number == number) { None => return -3, found => found }, None => None };
    let hears = |t: &&Arc<Thread>| t.mask() & this == 0;
    let queue = target.map_or(&PROCESS, |t| &t.queue);
    let Some(chosen) = target.or_else(|| threads.iter().find(hears)).filter(hears) else {
        queue.add(info);
        ARRIVED.fetch_add(1, SeqCst);
        drop(threads);
        ARRIVAL.next();
        return 0;
    };
    let handled = HANDLED.load(SeqCst);
    if (IGNORED.load(SeqCst) | QUIET & !handled) & this != 0 { return 0; }
    if handled & this == 0 {
        drop(threads);
        if this & HALTS == 0 { end(info.signal); }
        halt(info.signal);
        return 0;
    }
    queue.add(info);
    unsafe { nudge(chosen) };
    0
}

/// No thread has these any more.
fn forget(signals: u64) {
    PROCESS.forget(signals);
    for thread in THREADS.lock().unwrap().iter() { thread.queue.forget(signals); }
}

/// Which signal halted the program, or 0.
static HALTED: AtomicU32 = AtomicU32::new(0);

/// Stops all threads, each at the next place where it looks for signals.
fn halt(signal: u32) {
    // Without a shell that could let it go on, only one of these signals counts.
    if signal != STOP && family::is_orphan() { return; }
    HALTED.store(signal, SeqCst);
    for thread in THREADS.lock().unwrap().iter() { unsafe { nudge(thread) }; }
    family::tell_halted(signal);
}

pub fn is_halted() -> bool { HALTED.load(SeqCst) != 0 }

fn go_on() {
    if HALTED.swap(0, SeqCst) == 0 { return; }
    unsafe { WakeByAddressAll(HALTED.as_ptr()) };
    family::tell_halted(family::GOES_ON);
}

fn rest() {
    loop {
        let signal = HALTED.load(SeqCst);
        if signal == 0 { return; }
        unsafe { WaitOnAddress(HALTED.as_ptr(), &signal, 4, u32::MAX) };
    }
}

/// Whether the calling thread would never hear of that signal.
pub fn is_deaf_to(signal: u32) -> bool { is_ignored(signal) || me().is_some_and(|t| t.mask() & bit(signal) != 0) }

const IO: u64 = 2;

/// What each thread does right now, one in a line.
pub fn what_threads_do() -> String {
    let number = unsafe { GetCurrentThreadId() };
    THREADS.lock().unwrap().iter().filter(|t| t.id != number).map(|t| format!("  {} {}\n", t.id, unsafe { context::what_it_does(t.handle, t.context as *const Context) })).collect()
}

/// Makes a thread look for its signals now. The list of threads is locked, so that it can't go away meanwhile.
unsafe fn nudge(thread: &Thread) {
    unsafe {
        thread.attention().store(1, SeqCst);
        if thread.id == GetCurrentThreadId() { return; }
        context::interrupt(thread.handle, thread.context as *mut Context);
        // It may be about to wait, and then only the next try reaches it.
        for turn in 0.. {
            match thread.waits.load(SeqCst) {
                0 => return,
                IO => { CancelSynchronousIo(thread.handle); }
                event if event & 1 != 0 => { SetEvent((event >> 1) as Handle); return; }
                address => WakeByAddressAll(address as *const u32),
            }
            if thread.attention().load(SeqCst) == 0 { return; }
            if turn < 50 { SwitchToThread(); } else { Sleep(1); }
        }
    }
}

/// While it lives, a signal can end what the thread waits for.
pub struct Waiting(Option<&'static Thread>);

impl Drop for Waiting { fn drop(&mut self) { if let Some(thread) = self.0 { thread.waits.store(0, SeqCst); } } }

/// None means that there may be a signal already, so that the thread shouldn't wait.
fn waiting(what: u64) -> Option<Waiting> {
    let Some(thread) = me() else { return Some(Waiting(None)) };
    thread.waits.store(what, SeqCst);
    let guard = Waiting(Some(thread));
    if thread.attention().load(SeqCst) == 0 { Some(guard) } else { None }
}
pub fn waiting_at(address: *const u32) -> Option<Waiting> { waiting(address as u64) }
pub fn waiting_for(event: Handle) -> Option<Waiting> { waiting((event as u64) << 1 | 1) }
pub fn waiting_for_windows() -> Option<Waiting> { waiting(IO) }

/// Whether the calling thread has to run a handler now, and so has to end its call. That signal is then its own.
pub fn interrupts() -> bool {
    let Some(thread) = me() else { return false };
    if STOPPED.load(SeqCst) { thread.attention().store(1, SeqCst); return true; }
    rest();
    if thread.attention().swap(0, SeqCst) == 0 { return false; }
    let found = claim(thread);
    if found { thread.attention().store(1, SeqCst); }
    found
}

/// Whether the program has any handler, so that a call may have to end early.
pub fn may_interrupt() -> bool { HANDLED.load(SeqCst) != 0 }

fn claim(thread: &Thread) -> bool {
    loop {
        let seen = (thread.queue.set.load(SeqCst) | PROCESS.set.load(SeqCst)) & !thread.mask();
        if seen == 0 { return false; }
        let this = seen & seen.wrapping_neg();
        let handled = HANDLED.load(SeqCst);
        if (IGNORED.load(SeqCst) | QUIET & !handled) & this != 0 {
            thread.queue.forget(this);
            PROCESS.forget(this);
            continue;
        }
        if handled & this == 0 {
            let signal = this.trailing_zeros() + 1;
            if this & HALTS == 0 { end(signal); }
            thread.queue.forget(this);
            PROCESS.forget(this);
            halt(signal);
            rest();
            continue;
        }
        if thread.queue.set.load(SeqCst) & this == 0 {
            let Some(info) = PROCESS.take(this) else { continue };
            thread.queue.add(info);
        }
        return true;
    }
}

static STOPPED: AtomicBool = AtomicBool::new(false);

/// No other thread of the program goes on, as another program runs in its place.
pub fn stop_others() {
    STOPPED.store(true, SeqCst);
    for thread in THREADS.lock().unwrap().iter() { unsafe { nudge(thread) }; }
}

pub fn is_ignored(signal: u32) -> bool { IGNORED.load(SeqCst) & bit(signal) != 0 }

/// Whether it does nothing to a program that doesn't ask for it.
pub fn is_quiet(signal: u32) -> bool { (QUIET | HALTS) & bit(signal) != 0 }

/// Whether the program wants to hear when those halt or go on that it started.
pub fn hears_of_halts() -> bool {
    const NOT_WHEN_HALTED: u64 = 1;
    ACTIONS.lock().unwrap()[CHILD as usize].flags & NOT_WHEN_HALTED == 0
}

/// Whether the program never wants to hear how those ended that it started.
pub fn forgets_children() -> bool {
    const NO_WAITING: u64 = 2;
    is_ignored(CHILD) || ACTIONS.lock().unwrap()[CHILD as usize].flags & NO_WAITING != 0
}

// What the program asks for

#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct Action { handler: u64, flags: u64, restorer: u64, mask: u64 }
pass!(Action { handler, flags, restorer, mask });
pub type Actions = [Action; 65];

pub fn actions() -> Actions { *ACTIONS.lock().unwrap() }

/// What a program hands on to one that it starts.
pub struct Given { actions: Actions, mask: u64 }
pass!(Given { actions, mask });

/// Another program doesn't have the handlers of this one. A copy does.
pub fn give(is_another: bool) -> Given {
    let (mut actions, mask) = match family::acting() {
        Some(child) => (*child.actions.lock().unwrap(), child.mask.load(SeqCst)),
        None => (actions(), me().map_or(0, Thread::mask)),
    };
    if is_another { for action in &mut actions { if action.handler > 1 { *action = Action::default(); } } }
    Given { actions, mask }
}

/// Returns the mask for the first thread.
pub fn receive(given: Given) -> u64 {
    for (signal, &action) in given.actions.iter().enumerate() { if action.handler != 0 || action.flags != 0 { change_action(signal as u32, action); } }
    given.mask
}

static ACTIONS: Mutex<[Action; 65]> = Mutex::new([Action { handler: 0, flags: 0, restorer: 0, mask: 0 }; 65]);

fn change_action(signal: u32, action: Action) {
    let this = bit(signal);
    ACTIONS.lock().unwrap()[signal as usize] = action;
    let (ignored, handled) = (action.handler == 1, action.handler > 1);
    if ignored { IGNORED.fetch_or(this, SeqCst); } else { IGNORED.fetch_and(!this, SeqCst); }
    if handled { HANDLED.fetch_or(this, SeqCst); } else { HANDLED.fetch_and(!this, SeqCst); }
    // What already waits is ignored too.
    if ignored || !handled && QUIET & this != 0 {
        PROCESS.forget(this);
        for thread in THREADS.lock().unwrap().iter() { thread.queue.forget(this); }
    }
    if handled { listen_to_others(this); }
}

pub unsafe fn set_action(signal: u64, new: u64, old: u64, size: u64) -> i64 {
    if size != 8 || !(1..=64).contains(&signal) || new != 0 && matches!(signal as u32, KILL | STOP) { return EINVAL; }
    let change = (new != 0).then(|| { let action = unsafe { get::<Action>(new) }; Action { mask: action.mask & !NEVER_BLOCKED, ..action } });
    let before = if let Some(child) = family::acting() {
        let mut own = child.actions.lock().unwrap();
        let before = own[signal as usize];
        if let Some(action) = change { own[signal as usize] = action; }
        before
    } else {
        let before = ACTIONS.lock().unwrap()[signal as usize];
        if let Some(action) = change { change_action(signal as u32, action); }
        before
    };
    if old != 0 { unsafe { put(old, before) }; }
    0
}

/// Changes a thread's mask as `rt_sigprocmask` does.
pub unsafe fn set_mask(how: u64, from: u64, old: u64, size: u64) -> i64 {
    if size != 8 { return EINVAL; }
    let Some(thread) = me() else { return EINVAL };
    let child = family::acting();
    let before = child.map_or_else(|| thread.mask(), |child| child.mask.load(SeqCst));
    if from != 0 {
        let set = unsafe { get::<u64>(from) };
        let mask = match how { 0 => before | set, 1 => before & !set, 2 => set, _ => return EINVAL };
        match child { Some(child) => child.mask.store(mask & !NEVER_BLOCKED, SeqCst), None => thread.set_mask(mask) }
    }
    if old != 0 { unsafe { put(old, before) }; }
    0
}

/// Runs a call that waits with another mask, and only that long. If a handler interrupts it, that one still runs with
/// the other mask, and the old one comes back when it returns.
pub unsafe fn with_mask(c: &mut Context, mask: u64, size: u64, run: impl FnOnce() -> i64) -> i64 {
    if mask == 0 { return run(); }
    if size != 8 { return EINVAL; }
    let Some(thread) = me() else { return EINVAL };
    let before = thread.mask();
    thread.set_mask(unsafe { get(mask) });
    let result = run();
    if result == EINTR { c.old_mask = Some(before); } else { thread.set_mask(before); }
    result
}

/// `pause`, and the rest of `sigsuspend`.
pub fn pause() -> i64 {
    static NEVER: Turn = Turn::new();
    while !interrupts() { NEVER.wait(NEVER.now(), None); }
    EINTR
}

/// `sigaltstack`: where handlers run that ask for a stack of their own.
pub unsafe fn set_stack(c: &mut Context, new: u64, old: u64) -> i64 {
    const ON_IT: u32 = 1;
    const NONE: u32 = 2;
    const LEAVES: u32 = 1 << 31;
    let before = c.handler_stack;
    unsafe {
        if new != 0 {
            let (at, flags, size) = (get::<u64>(new), get::<u32>(new + 8), get::<u64>(new + 16));
            if c.is_on_handler_stack() { return -1; }
            match flags & !LEAVES { NONE => c.handler_stack = [0; 2], 0 | ON_IT if size < 2048 => return -12, 0 | ON_IT => c.handler_stack = [at, size], _ => return EINVAL }
        }
        if old != 0 {
            let flags = if before[1] == 0 { NONE } else if (1..=before[1]).contains(&c.rsp.wrapping_sub(before[0])) { ON_IT } else { 0 };
            put(old, [before[0], flags as u64, before[1]]);
        }
    }
    0
}

/// The program sends a signal to itself or to one of its threads.
pub fn raise(signal: u64, sender: Sender, to: Option<u32>) -> i64 {
    match signal as u32 {
        0 => if to.is_none_or(is_thread) { 0 } else { -3 },
        65.. => EINVAL,
        signal => post(Info::new(signal, sender), to),
    }
}

/// `sigqueue` and `pthread_sigqueue`.
pub unsafe fn raise_with(signal: u64, info: u64, to: Option<u32>) -> i64 {
    match signal as u32 { 0 => 0, 65.. => EINVAL, signal => post(unsafe { Info::read(signal, info) }, to) }
}

/// The calling thread wrote to somebody who doesn't read any more. That ends most programs.
pub fn pipe_broke() { if let Some(thread) = me() { post(Info::new(PIPE, Sender::Process), Some(thread.number)); } }

/// What waits because it's blocked, for `rt_sigpending`.
pub fn pending() -> u64 { me().map_or(0, |t| (t.queue.set.load(SeqCst) | PROCESS.set.load(SeqCst)) & t.mask()) }

fn take(wanted: u64) -> Option<Info> { me().and_then(|t| t.queue.take(wanted)).or_else(|| PROCESS.take(wanted)) }

/// Takes one of these signals as soon as there is one, and returns its number.
pub unsafe fn wait_for(set: u64, info: u64, end: Option<Instant>) -> i64 {
    let wanted = unsafe { get::<u64>(set) };
    loop {
        let seen = ARRIVAL.now();
        if let Some(found) = take(wanted) {
            if info != 0 { unsafe { found.write(info) }; }
            return found.signal as i64;
        }
        if end.is_some_and(|e| e <= Instant::now()) { return events::AGAIN; }
        if interrupts() { return EINTR; }
        ARRIVAL.wait(seen, end);
    }
}

// Running a handler

const FRAME: u64 = 8 + 304 + 128 + 56;
const INFO_IN_FRAME: u64 = 8 + 304;
const OWN_PART: u64 = INFO_IN_FRAME + 128;
/// Parts of a `ucontext_t`.
const REGISTERS: u64 = 40;
const MASK: u64 = 296;
const MARK: u64 = 0x5261_7474_6c65_5369;

/// A fault in the program's own code, and what the processor says about it.
#[derive(Clone, Copy)]
pub struct Fault { pub info: Info, pub trap: u64, pub error: u64, pub address: u64 }

/// What Linux makes of a fault that Windows tells about. `address` is what the program wanted to use.
pub fn fault(code: u32, rip: u64, how: u64, address: u64) -> Option<Fault> {
    const FROM_KERNEL: i32 = 0x80;
    let (signal, kind, at, trap) = match code {
        // For an address that no memory can have, Windows gives this one and Linux none.
        0xc000_0005 if address == u64::MAX => (SEGMENT, FROM_KERNEL, 0, 13),
        0xc000_0005 => (SEGMENT, if memory_is_there(address) { 2 } else { 1 }, address, 14),
        0xc000_0096 => (SEGMENT, FROM_KERNEL, 0, 13),
        0xc000_0006 => (BUS, 2, address, 14),
        0x8000_0002 => (BUS, 1, 0, 17),
        0xc000_001d => (ILLEGAL, 2, rip, 6),
        0x8000_0003 => (TRAP, FROM_KERNEL, 0, 3),
        0x8000_0004 => (TRAP, 2, rip, 1),
        0xc000_0094 | 0xc000_0095 => (ARITHMETIC, 1, rip, 0),
        0xc000_008d => (ARITHMETIC, 5, rip, 19),
        0xc000_008e => (ARITHMETIC, 3, rip, 19),
        0xc000_008f => (ARITHMETIC, 6, rip, 19),
        0xc000_0090 => (ARITHMETIC, 7, rip, 19),
        0xc000_0091 => (ARITHMETIC, 4, rip, 19),
        0xc000_0093 => (ARITHMETIC, 5, rip, 19),
        _ => return None,
    };
    let error = if trap == 14 { 4 | match how { 1 => 2, 8 => 16, _ => 0 } | (kind == 2) as u64 } else { 0 };
    Some(Fault { info: Info { signal, code: kind, more: [at, 0, 0, 0] }, trap, error, address: if trap == 14 { at } else { 0 } })
}

fn memory_is_there(at: u64) -> bool {
    const COMMITTED: u32 = 0x1000;
    let mut info = MemoryInfo::default();
    unsafe { VirtualQuery(at as *const _, &mut info, size_of::<MemoryInfo>()) != 0 && info.state == COMMITTED }
}

/// Whether the thread has a handler for a signal that it doesn't block.
pub fn hears(signal: u32) -> bool { me().is_some_and(|t| t.mask() & bit(signal) == 0) && HANDLED.load(SeqCst) & bit(signal) != 0 }

#[unsafe(no_mangle)]
unsafe extern "C" fn rw_deliver(context: *mut Context) { unsafe { deliver(&mut *context, None) }; }

/// Lets the thread run the handlers for all signals that it has. If a system call was interrupted, `call` is its
/// number. Returns whether there was any.
pub unsafe fn deliver(c: &mut Context, mut call: Option<u64>) -> bool {
    let Some(thread) = me() else { return false };
    while STOPPED.load(SeqCst) { unsafe { Sleep(u32::MAX) }; }
    rest();
    let mut any = false;
    c.attention.store(0, SeqCst);
    if let Some(fault) = c.fault.take() {
        unsafe { enter(c, thread, &fault.info, Some(&fault), None) };
        any = true;
    }
    while claim(thread) {
        let Some(info) = thread.queue.take(!thread.mask()) else { continue };
        any |= unsafe { enter(c, thread, &info, None, call.take()) };
    }
    if let Some(mask) = c.old_mask.take() { thread.set_mask(mask); }
    any
}

/// Puts a frame for a handler on the program's stack, and makes the thread go on in the handler.
unsafe fn enter(c: &mut Context, thread: &Thread, info: &Info, fault: Option<&Fault>, call: Option<u64>) -> bool {
    const RESTARTS: u64 = 0x1000_0000;
    const ON_OWN_STACK: u64 = 0x0800_0000;
    const NOT_BLOCKED: u64 = 0x4000_0000;
    const ONCE: u64 = 0x8000_0000;
    let action = {
        let mut all = ACTIONS.lock().unwrap();
        let action = all[info.signal as usize];
        if action.handler > 1 && action.flags & ONCE != 0 {
            all[info.signal as usize].handler = 0;
            HANDLED.fetch_and(!bit(info.signal), SeqCst);
        }
        action
    };
    match action.handler { 0 if (QUIET | HALTS) & bit(info.signal) != 0 => return false, 0 => end(info.signal), 1 => return false, _ => {} }

    let (rip, mut shown) = (c.rip, image::shown(c.rip));
    let mut again = 0;
    if let Some(call) = call {
        if action.flags & RESTARTS != 0 { (c.rax, shown, again) = (call, image::shown_call(c.rip), call + 1); } else { c.rax = EINTR as u64; }
    }
    let [low, size] = c.handler_stack;
    let is_on_it = c.is_on_handler_stack();
    // Code may keep data in the 128 bytes below its stack.
    let top = if action.flags & ON_OWN_STACK != 0 && size != 0 && !is_on_it { low + size } else { c.rsp - 128 };
    let (vectors, vectors_size) = c.vectors();
    let kept = (top - vectors_size as u64) & !63;
    let frame = ((kept - FRAME) & !15) - 8;
    let about = frame + 8;
    unsafe {
        std::ptr::copy_nonoverlapping(vectors, kept as *mut u8, vectors_size);
        put(frame, action.restorer);
        put(about, [7u64, 0, low, if size == 0 { 2 } else { is_on_it as u64 }, size]);
        put(about + REGISTERS, [
            c.r8, c.r9, c.r10, c.r11, c.r12, c.r13, c.r14, c.r15, c.rdi, c.rsi, c.rbp, c.rbx, c.rdx, c.rax, c.rcx, c.rsp, shown, c.flags,
            0x33 | 0x2b << 48, fault.map_or(0, |f| f.error), fault.map_or(0, |f| f.trap), 0, fault.map_or(0, |f| f.address), kept,
        ]);
        put(about + REGISTERS + 192, [0u64; 8]);
        put(about + MASK, c.old_mask.take().unwrap_or(thread.mask()));
        info.write(frame + INFO_IN_FRAME);
        let [spare, second_spare] = context::spare();
        put(frame + OWN_PART, [MARK, rip, shown, again, spare, second_spare, frame]);
        // A handler starts with the settings for numbers that a program starts with.
        std::ptr::write_bytes(vectors.add(512), 0, 64);
        vectors.add(24).cast::<u32>().write(0x1f80);
    }
    const DIRECTION_AND_STEPS: u64 = 0x1_0500;
    (c.rsp, c.rip, c.rax, c.flags) = (frame, action.handler, 0, c.flags & !DIRECTION_AND_STEPS);
    (c.rdi, c.rsi, c.rdx) = (info.signal as u64, frame + INFO_IN_FRAME, about);
    thread.mask.store((thread.mask() | action.mask | if action.flags & NOT_BLOCKED != 0 { 0 } else { bit(info.signal) }) & !NEVER_BLOCKED, SeqCst);
    true
}

/// `rt_sigreturn`: the handler is done, and the thread goes on where it was. Returns whether that is in a system call
/// that has to start again.
pub unsafe fn leave_handler(c: &mut Context) -> bool {
    const CHANGEABLE: u64 = 0x5_0dd5;
    let about = c.rsp;
    unsafe {
        let all = get::<[u64; 24]>(about + REGISTERS);
        [c.r8, c.r9, c.r10, c.r11, c.r12, c.r13, c.r14, c.r15, c.rdi, c.rsi, c.rbp, c.rbx, c.rdx, c.rax, c.rcx, c.rsp, c.rip] = *all.first_chunk().unwrap();
        c.flags = c.flags & !CHANGEABLE | all[17] & CHANGEABLE;
        let (vectors, size) = c.vectors();
        if all[23] != 0 { std::ptr::copy_nonoverlapping(all[23] as *const u8, vectors, size); }
        // The processor refuses some values, and that would happen in our own code.
        vectors.add(24).cast::<u32>().write(get::<u32>(vectors as u64 + 24) & 0xffff);
        vectors.add(512).cast::<u64>().write(get::<u64>(vectors as u64 + 512) & c.vector_mask());
        std::ptr::write_bytes(vectors.add(520), 0, 56);
        let [at, flags, size] = get::<[u64; 3]>(about + 16);
        if !c.is_on_handler_stack() { c.handler_stack = if flags & 2 != 0 { [0; 2] } else { [at, size] }; }
        if let Some(thread) = me() { thread.set_mask(get(about + MASK)); }
        let [mark, rip, shown, again, spare, second_spare, frame] = get::<[u64; 7]>(about - 8 + OWN_PART);
        if mark != MARK || frame != about - 8 { return false; }
        context::set_spare([spare, second_spare]);
        // A handler can send the thread somewhere else, and then the call is over.
        if c.rip != shown { return false; }
        c.rip = rip;
        again != 0
    }
}

// Signals from outside

unsafe extern "system" fn on_console(what: u32) -> i32 {
    // Whether something else happens than that the process ends.
    let hears = |signal: u32| (HANDLED.load(SeqCst) | IGNORED.load(SeqCst)) & bit(signal) != 0 || THREADS.lock().unwrap().iter().all(|t| t.mask() & bit(signal) != 0);
    match what {
        // The program in its place hears of it by itself.
        0 | 1 if family::is_replaced() || terminal::is_for_others() => {}
        _ if family::is_replaced() => unsafe { Sleep(u32::MAX) },
        0 | 1 => { post(Info::new(INTERRUPT, Sender::Kernel), None); }
        _ => {
            // Closing the window, logging off or shutting down. Windows ends the process once this returns, or after
            // a few seconds, which the program can use.
            post(Info::new(if what == 2 && (hears(HANGUP) || !hears(TERMINATE)) { HANGUP } else { TERMINATE }, Sender::Kernel), None);
            unsafe { Sleep(u32::MAX) };
        }
    }
    1
}

pub fn listen_to_console() { unsafe { SetConsoleCtrlHandler(Some(on_console), 1) }; }

/// Windows has no signals between programs, so each one that a program waits for gets an event with this name.
pub fn event_name(process: u32, signal: u32) -> Vec<u16> { format!("Local\\rattle-win-{process}-{signal}\0").encode_utf16().collect() }

/// Sends a signal to a program that this one knows nothing of.
pub fn send_outside(to: u32, signal: u32) -> i64 {
    const MAY_SET: u32 = 2;
    const MAY_LOOK: u32 = 0x1000;
    unsafe {
        let event = if signal == 0 { 0 } else { OpenEventW(MAY_SET, 0, event_name(to, signal).as_ptr()) };
        if event != 0 { SetEvent(event); CloseHandle(event); return 0; }
        let process = OpenProcess(MAY_LOOK, 0, to);
        if process == 0 { return -3; }
        CloseHandle(process);
        if signal == 0 { 0 } else { -1 }
    }
}

/// Lets `rattle-win kill` reach this program with these signals.
pub fn listen_to_others(signals: u64) {
    static HEARD: AtomicU64 = AtomicU64::new(0);
    unsafe extern "system" fn arrives(signal: *mut c_void, _timed_out: u8) { post(Info::new(signal as usize as u32, Sender::OtherProcess), None); }
    let new = signals & !HEARD.fetch_or(signals, SeqCst);
    for signal in bits(new).filter(|&s| s < 32 && s != WINDOW) {
        unsafe {
            let (event, mut wait) = (CreateEventW(std::ptr::null(), 0, 0, event_name(family::number(), signal).as_ptr()), 0);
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
            let mut before = terminal::window_size();
            loop {
                std::thread::sleep(Duration::from_millis(200));
                let now = terminal::window_size();
                if let Some(size) = now && now != before { terminal::tell_size(size); }
                if now.is_some() && now != before { post(Info::new(WINDOW, Sender::Kernel), None); }
                before = now;
            }
        });
    });
}

/// Reads the signals in its mask as they come, for `signalfd`.
pub struct Signals(AtomicU64);

impl Signals {
    pub fn new(mask: u64) -> Signals {
        listen_to_others(mask);
        Signals(AtomicU64::new(mask & !NEVER_BLOCKED))
    }

    pub fn change(&self, mask: u64) {
        listen_to_others(mask);
        self.0.store(mask & !NEVER_BLOCKED, SeqCst);
        ARRIVAL.next();
    }
}

impl Object for Signals {
    fn read(&self, to: &mut [u8]) -> Option<i64> {
        if to.len() < 128 { return Some(EINVAL); }
        let mut done = 0i64;
        for one in to.chunks_exact_mut(128) {
            let Some(info) = take(self.0.load(SeqCst)) else { break };
            one.copy_from_slice(&info.to_read());
            done += 128;
        }
        (done > 0).then_some(done)
    }

    fn ready(&self) -> u32 { when((me().map_or(0, |t| t.queue.set.load(SeqCst)) | PROCESS.set.load(SeqCst)) & self.0.load(SeqCst) != 0, IN) }
    fn turn(&self) -> &Turn { &ARRIVAL }
    fn news(&self) -> [u32; 2] { [ARRIVED.load(SeqCst), 0] }
    fn signals(&self) -> Option<&Signals> { Some(self) }
    fn give(&self, _to: &files::Receiver) -> Option<(u8, Vec<u8>)> { Some((events::SIGNALS, self.0.load(SeqCst).to_le_bytes().to_vec())) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn of_the_old_signals_only_the_first_counts() {
        let queue = Queue::new();
        let with = |signal, value| Info { signal, code: 0, more: [0, value, 0, 0] };
        for info in [with(TERMINATE, 1), with(40, 2), with(INTERRUPT, 3), with(INTERRUPT, 4), with(40, 5)] { queue.add(info); }
        assert_eq!(queue.take(bit(HANGUP)), None);
        assert_eq!([(); 5].map(|()| queue.take(!0).map(|i| (i.signal, i.more[1]))), [Some((2, 3)), Some((15, 1)), Some((40, 2)), Some((40, 5)), None]);
        assert_eq!(queue.set.load(SeqCst), 0);
        queue.add(with(TERMINATE, 1));
        queue.add(with(40, 1));
        queue.forget(bit(40));
        assert_eq!(queue.set.load(SeqCst), bit(TERMINATE));
    }

    #[test]
    fn faults_get_the_signals_that_linux_has_for_them() {
        let of = |code, how, at| fault(code, 0x1234, how, at).map(|f| (f.info.signal, f.info.code, f.info.more[0], f.trap, f.error));
        assert_eq!(of(0xc000_0005, 1, 0x10), Some((11, 1, 0x10, 14, 6)));
        assert_eq!(of(0xc000_0005, 0, u64::MAX), Some((11, 0x80, 0, 13, 0)));
        assert_eq!(of(0xc000_0094, 0, 0), Some((8, 1, 0x1234, 0, 0)));
        assert_eq!(of(0xe06d_7363, 0, 0), None);
    }
}
