//! Starting other programs, and what a program and those that it started know of each other.
//!
//! Each program runs in a process of Windows of its own. A Linux program gets a new `rattle-win`, which hears from the
//! one that starts it what it has: its open files, the signals that it ignores and so on.
//!
//! `vfork` and what C libraries make of it (`posix_spawn`, `system`, `popen`) need no copy of the memory, as the parent
//! waits. So the same thread plays the child until that starts a program or ends, with open files of its own.
//!
//! A real `fork` copies the whole memory into a new process, at the same addresses.
//!
//! On Linux, a program that starts another one in its place keeps its number. Windows can't do that, so the old process
//! stays until the new one has ended, and ends in the same way.

use crate::calls::{get, put};
use crate::context::{self, Context};
use crate::events::{self, EINVAL, Object, Turn};
use crate::files::{self, Giving, Open, Receiver, Table, What};
use crate::shared::{self, Pass, Process, Shared, State, pass};
use crate::signals::{self, Info, Sender};
use crate::{display, image, memory, ptys, segments, sound, system, tree, win::*};
use std::ffi::{CStr, OsStr};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{FromRawHandle, IntoRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const ENOENT: i64 = -2;
const ESRCH: i64 = -3;
const EAGAIN: i64 = -11;
const ECHILD: i64 = -10;
const EPERM: i64 = -1;

/// Linux's number for this process, if that isn't the one of Windows.
static NUMBER: AtomicU32 = AtomicU32::new(0);
pub fn number() -> u32 { match NUMBER.load(SeqCst) { 0 => std::process::id(), number => number } }

/// A child that is only played so far has no number yet. Until then it goes by this one, which no process has.
const PLAYED: u32 = 1 << 30;
/// What the program hears if it asks for its own number.
pub fn own_number() -> u32 { if acting().is_some() { number() | PLAYED } else { number() } }
/// What a program calls itself, or another process.
fn is_own(which: u32) -> bool { which == own_number() }

/// What others can see of a program: who runs it, who started it, how it ended, and the signals that they sent to it.
pub struct Seat { process: Process, parent: u32, parent_process: Process, group: u32, session: u32, terminal: u64, title: Vec<u8>, status: Option<u32>, halted: u32, mail: Vec<Info> }
pass!(Seat { process, parent, parent_process, group, session, terminal, title, status, halted, mail });
impl State for Seat { const MOST: usize = 1 << 14; fn closed(&mut self, _side: usize) {} }

fn seat_of(number: u32) -> u64 { (number as u64) << 32 | u32::MAX as u64 }

static SEAT: OnceLock<Arc<Shared<Seat>>> = OnceLock::new();

/// What others see of the line that a program was started with.
fn title(mut line: Vec<u8>) -> Vec<u8> { line.truncate(1 << 11); line }

/// This program's own. Most never need one.
fn seat() -> &'static Arc<Shared<Seat>> {
    SEAT.get_or_init(|| {
        let none = Process { id: 1, started: 0 };
        let seat = Shared::with_id(seat_of(number()), Seat { process: Process::own(), parent: 1, parent_process: none, group: number(), session: number(), terminal: ptys::own(), title: title(image::born_with(0)), status: None, halted: 0, mail: vec![] }, [1, 0]);
        seat.publish();
        seat
    })
}

/// One that this program started. Another program of Windows has no seat.
struct Child {
    number: u32,
    process: Process,
    handle: Handle,
    seat: Option<Arc<Shared<Seat>>>,
    group: u32,
    killed: Option<u32>,
    status: Option<u32>,
    /// Whether the signal about its end was sent.
    is_told: bool,
    /// The signal that halted it, as far as this one knows, and what `wait` still has to say of that.
    halted: u32,
    news: Option<u32>,
}

impl Drop for Child { fn drop(&mut self) { if self.handle != 0 { unsafe { CloseHandle(self.handle) }; } } }

static CHILDREN: Mutex<Vec<Child>> = Mutex::new(Vec::new());
static CHANGED: Turn = Turn::new();

/// The children of the program, or of the child that the thread plays.
fn children() -> &'static Mutex<Vec<Child>> { acting().map_or(&CHILDREN, |child| &child.children) }

/// Finds out which of them have ended since the last time.
fn update(children: &mut Vec<Child>, gone: &[Process]) -> Vec<(u32, u32)> {
    let mut ended = vec![];
    for child in children.iter_mut().filter(|c| c.status.is_none()) {
        let said = child.seat.as_ref().and_then(|seat| seat.lock().status);
        let is_over = || gone.contains(&child.process) || child.handle != 0 && unsafe { WaitForSingleObject(child.handle, 0) } == 0;
        child.status = said.or_else(|| is_over().then(|| child.killed.unwrap_or_else(|| status_of(child.handle))));
        if let Some(status) = child.status { ended.push((child.number, status)); }
    }
    ended
}

fn add_child(number: u32, from: Receiver, seat: Option<Arc<Shared<Seat>>>, group: u32) {
    shared::watch(from.process);
    shared::listen();
    children().lock().unwrap().push(Child { number, process: from.process, handle: from.handle, seat, group, killed: None, status: None, is_told: false, halted: 0, news: None });
    // It may have ended before it was in the list.
    look(&[]);
}

/// What Linux would say of a process that ended like this.
fn status_of(handle: Handle) -> u32 {
    let mut code = 0;
    unsafe { GetExitCodeProcess(handle, &mut code) };
    match code {
        0xc000_013a => 2,
        0xc000_0005 | 0xc000_00fd => 11,
        0xc000_0094 => 8,
        0xc000_001d => 4,
        0xc000_0000.. => 6,
        code => (code & 0xff) << 8,
    }
}

/// In the place of a signal that halted a program: it goes on again.
pub const GOES_ON: u32 = u32::MAX;

/// Finds out which of them halted or went on.
fn update_halted(children: &mut [Child]) -> Vec<Info> {
    let mut news = vec![];
    for child in children.iter_mut().filter(|c| c.status.is_none()) {
        let Some(now) = child.seat.as_ref().map(|seat| seat.lock().halted).filter(|&now| now != child.halted) else { continue };
        child.halted = now;
        const WENT_ON: u32 = 0xffff;
        child.news = Some(if now == GOES_ON { WENT_ON } else { now << 8 | 0x7f });
        news.push(about_halt(child.number, now));
    }
    news
}

fn about_halt(number: u32, now: u32) -> Info {
    const HALTED: i32 = 5;
    const WENT_ON: i32 = 6;
    let (code, value) = if now == GOES_ON { (WENT_ON, 18) } else { (HALTED, now) };
    Info { signal: signals::CHILD, code, more: [number as u64 | (system::ids(false)[0] as u64) << 32, value as u64, 0, 0] }
}

/// A signal halted this program, or it goes on.
pub fn tell_halted(now: u32) { if let Some(seat) = SEAT.get() { seat.lock().halted = now; } }

/// This program belongs to another terminal now.
pub fn tell_terminal(terminal: u64) { if let Some(seat) = SEAT.get() { seat.lock().terminal = terminal; } }

/// What `/proc` says of another program.
#[derive(Clone)]
pub struct Other { pub number: u32, pub parent: u32, pub group: u32, pub session: u32, pub terminal: u64, pub halted: bool, pub process: Process, pub title: Vec<u8> }

/// The same for one that has never needed a seat, or this one.
fn alone(number: u32) -> Option<Other> {
    const LINE: u32 = 60;
    if number == self::number() && SEAT.get().is_none() {
        return Some(Other { number, parent: 1, group: number, session: number, terminal: ptys::own(), halted: false, process: Process::own(), title: image::born_with(0) });
    }
    unsafe {
        let handle = OpenProcess(0x1000, 0, number);
        if handle == 0 { return None; }
        let (mut line, mut size) = (vec![0u64; 1 << 13], 0);
        let found = NtQueryInformationProcess(handle, LINE, line.as_mut_ptr().cast(), 1 << 16, &mut size);
        let process = Process::of(handle, number);
        CloseHandle(handle);
        if found < 0 { return None; }
        // A length in bytes, and where the text is.
        let (bytes, text) = (line[0] as u16 as usize, line[1] as *const u16);
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(text, bytes / 2));
        let rest = match text.strip_prefix('"') { Some(text) => text.split_once('"').map_or("", |t| t.1), None => text.split_once(' ').map_or("", |t| t.1) }.trim();
        let rest = ["alpine ", "ubuntu "].iter().find_map(|name| rest.strip_prefix(name)).unwrap_or(rest);
        let title = rest.split([' ', '"']).filter(|part| !part.is_empty()).flat_map(|part| part.bytes().chain([0])).collect();
        Some(Other { number, parent: 1, group: number, session: number, terminal: ptys::NONE, halted: false, process, title })
    }
}

fn in_seat(number: u32) -> Option<Other> {
    let seat = if number == self::number() { SEAT.get().cloned() } else { Shared::<Seat>::open(seat_of(number)) }?;
    let its = seat.lock();
    if its.status.is_some() || its.process != Process::own() && !its.process.is_alive() { return None; }
    Some(Other { number, parent: its.parent, group: its.group, session: its.session, terminal: its.terminal, halted: its.halted != 0 && its.halted != GOES_ON, process: its.process, title: its.title.clone() })
}

/// All programs that run here now.
pub fn others() -> Vec<Other> {
    const PROCESSES: u32 = 2;
    let own = std::env::current_exe().ok().and_then(|exe| Some(exe.file_name()?.to_string_lossy().to_lowercase())).unwrap_or_default();
    let mut numbers = vec![];
    unsafe {
        let all = CreateToolhelp32Snapshot(PROCESSES, 0);
        let mut entry: ProcessEntry = std::mem::zeroed();
        entry.size = size_of::<ProcessEntry>() as u32;
        let mut goes_on = Process32FirstW(all, &mut entry);
        while goes_on != 0 {
            let name = String::from_utf16_lossy(&entry.name[..entry.name.iter().position(|&c| c == 0).unwrap_or(0)]);
            if name.to_lowercase() == own { numbers.push(entry.id); }
            goes_on = Process32NextW(all, &mut entry);
        }
        CloseHandle(all);
    }
    let mut all: Vec<Other> = numbers.iter().filter_map(|&number| in_seat(number)).collect();
    // One that runs in another's place goes by the other's number.
    let has_seat = |number: u32| all.iter().any(|other| other.process.id == number || other.number == number);
    let rest: Vec<Other> = numbers.iter().filter(|&&number| !has_seat(number)).filter_map(|&number| alone(number)).collect();
    all.extend(rest);
    all.sort_by_key(|other| other.number);
    all
}

pub fn other(number: u32) -> Option<Other> { in_seat(number).or_else(|| others().into_iter().find(|other| other.number == number)) }

/// Whether nobody in this session could let this program's group go on, as no shell has started it.
pub fn is_orphan() -> bool {
    let Some(seat) = SEAT.get() else { return true };
    let (group, session, mut parent) = { let own = seat.lock(); (own.group, own.session, own.parent) };
    for _ in 0..1000 {
        if parent <= 1 { return true; }
        match ask(parent, |its| (its.group, its.session, its.parent)) {
            Some((_, its, _)) if its != session => return true,
            Some((its, ..)) if its != group => return false,
            Some((.., next)) => parent = next,
            None => return true,
        }
    }
    true
}

/// Something happened to other processes, or they changed what this one shares with them.
pub fn look(gone: &[Process]) {
    let ended = {
        let mut children = CHILDREN.lock().unwrap();
        let halted = update_halted(&mut children);
        if !halted.is_empty() {
            drop(children);
            CHANGED.next();
            if signals::hears_of_halts() { for info in halted { signals::post(info, None); } }
            children = CHILDREN.lock().unwrap();
        }
        let ended = update(&mut children, gone);
        if !ended.is_empty() && signals::forgets_children() { children.retain(|c| c.status.is_none()); }
        ended
    };
    for (number, status) in ended { tell(&CHILDREN, number, status); }
    let Some(seat) = SEAT.get() else { return };
    let mail = {
        let mut own = seat.lock();
        if gone.contains(&own.parent_process) {
            own.parent = 1;
            // Nobody else would let it go on.
            if signals::is_halted() { for signal in [signals::HANGUP, 18] { own.mail.push(Info::new(signal, Sender::Kernel)); } }
        }
        // The program that runs in this one's place reads its own.
        if own.process == Process::own() && !REPLACES.load(SeqCst) && !own.mail.is_empty() { std::mem::take(&mut own.mail) } else { vec![] }
    };
    for info in mail { signals::post(info, None); }
}

/// Sends the signal about the end of a child. Only then may `wait` tell of it, as on Linux the signal never comes later.
fn tell(children: &Mutex<Vec<Child>>, number: u32, status: u32) {
    signals::post(about_end(number, status), None);
    if let Some(child) = children.lock().unwrap().iter_mut().find(|c| c.number == number) { child.is_told = true; }
    CHANGED.next();
}

/// What comes with `SIGCHLD`.
fn about_end(number: u32, status: u32) -> Info {
    const ENDED: i32 = 1;
    const KILLED: i32 = 2;
    let (code, value) = if status & 0x7f == 0 { (ENDED, status >> 8) } else { (KILLED, status & 0x7f) };
    Info { signal: signals::CHILD, code, more: [number as u64 | (system::ids(false)[0] as u64) << 32, value as u64, 0, 0] }
}

/// This program ends now, in this way.
pub fn ends(status: u32) {
    segments::let_go();
    ptys::ends();
    let Some(seat) = SEAT.get() else { return };
    let mut own = seat.lock();
    if own.status.is_none() { own.status = Some(status); }
    // The process that has just taken this one's place ends along with it. Without that, it could be anybody's who got
    // the same number later.
    if REPLACES.load(SeqCst) && own.process != Process::own() && let Some(process) = own.process.open() { unsafe { TerminateProcess(process, 1); CloseHandle(process); } }
}

// What the program asks for

/// Returns the number, the status and the time that it took of one that has ended and that the program wants to hear of.
/// `also` says whether that is so for those that halted (2) or went on (8), too.
fn next_ended(wants: impl Fn(&Child) -> bool, waits: bool, keeps: bool, also: u64) -> Result<Option<(u32, u32, [u64; 2])>, i64> {
    const WENT_ON: u32 = 0xffff;
    let has_ended = |c: &Child| also & ENDED != 0 && c.status.is_some();
    let has_news = |c: &Child| c.status.is_none() && c.news.is_some_and(|news| also & if news == WENT_ON { 8 } else { 2 } != 0);
    loop {
        let seen = CHANGED.now();
        // One that has just ended, whose signal is on its way. That takes no time, so even who doesn't wait gets it.
        let is_coming;
        {
            let mut children = children().lock().unwrap();
            if acting().is_some() { update(&mut children, &[]); }
            is_coming = acting().is_none() && children.iter().any(|c| wants(c) && has_ended(c) && !c.is_told);
            if acting().is_some() { update_halted(&mut children); }
            if let Some(at) = children.iter().position(|c| wants(c) && (has_ended(c) && (c.is_told || acting().is_some()) || has_news(c))) {
                let child = &mut children[at];
                if child.status.is_none() {
                    let news = if keeps { child.news } else { child.news.take() };
                    return Ok(Some((child.number, news.unwrap_or(0), [0; 2])));
                }
                let (mut other, mut kernel, mut user) = ([0u64; 2], 0, 0);
                let [created, ended] = &mut other;
                unsafe { GetProcessTimes(child.handle, created, ended, &mut kernel, &mut user) };
                let found = (child.number, child.status.unwrap_or(0), [user, kernel]);
                if !keeps { children.remove(at); }
                return Ok(Some(found));
            }
            if !children.iter().any(&wants) { return Err(ECHILD); }
        }
        if !waits && !is_coming { return Ok(None); }
        if signals::interrupts() && !is_coming { return Err(signals::RESTARTS); }
        // Nobody else looks after the children of a child.
        CHANGED.wait(seen, acting().map(|_| Instant::now() + Duration::from_millis(5)));
    }
}

/// `WEXITED`.
const ENDED: u64 = 4;

unsafe fn give_usage(time: [u64; 2], to: u64) {
    if to == 0 { return; }
    unsafe { put(to, [0u64; 18]); put(to, time.map(|t| [t / 10_000_000, t % 10_000_000 / 10])); }
}

fn is_in(child: &Child, group: u32) -> bool { child.seat.as_ref().map_or(child.group, |s| s.lock().group) == group }

/// `wait4`.
pub unsafe fn wait(which: i32, to: u64, options: u64, usage: u64) -> i64 {
    const AT_ONCE: u64 = 1;
    if options & !0xe000_000b != 0 { return EINVAL; }
    let group = match which { 0 => own_group(), i32::MIN..=-2 => which.unsigned_abs(), _ => 0 };
    let wants = |c: &Child| match which { -1 => true, 1.. => c.number == which as u32, _ => is_in(c, group) };
    match next_ended(wants, options & AT_ONCE == 0, false, options & 10 | ENDED) {
        Ok(Some((number, status, time))) => unsafe {
            if to != 0 { put(to, status); }
            give_usage(time, usage);
            number as i64
        },
        Ok(None) => 0,
        Err(error) => error,
    }
}

/// `waitid`.
pub unsafe fn wait_for(kind: u64, which: u64, to: u64, options: u64, usage: u64) -> i64 {
    const AT_ONCE: u64 = 1;
    const KEEPS: u64 = 0x0100_0000;
    const BY_ENDING: u64 = 3;
    if kind > BY_ENDING || options & 14 == 0 { return EINVAL; }
    let (kind, which, waits) = if kind == BY_ENDING { match ending(which) { Ok((which, waits)) => (1, which, waits), Err(error) => return error } } else { (kind, which as u32, true) };
    let group = if which == 0 { own_group() } else { which };
    let wants = |c: &Child| match kind { 0 => true, 1 => c.number == which, _ => is_in(c, group) };
    match next_ended(wants, options & AT_ONCE == 0 && waits, options & KEEPS != 0, options & 14) {
        Ok(None) if !waits && options & AT_ONCE == 0 => EAGAIN,
        Ok(found) => unsafe {
            if to != 0 { match found { Some((number, 0xffff, _)) => about_halt(number, GOES_ON).write(to), Some((number, status, _)) if status & 0xff == 0x7f => about_halt(number, status >> 8).write(to), Some((number, status, _)) => about_end(number, status).write(to), None => put(to, [0u8; 128]) } }
            if let Some((.., time)) = found { give_usage(time, usage); }
            0
        },
        Err(error) => error,
    }
}

// A number for an open file that stands for a program

/// What `pidfd_open` gives. It's ready to read once that program has ended.
pub struct Ending { number: u32, process: Process }

impl Ending {
    fn is_over(&self) -> bool {
        // One's own child has only ended once `wait` may tell of it.
        if let Some(child) = CHILDREN.lock().unwrap().iter().find(|c| c.number == self.number) { return child.status.is_some() && child.is_told; }
        self.process != Process::own() && !self.process.is_alive()
    }

    pub fn receive(from: &mut &[u8]) -> Ending {
        let (number, process) = Pass::take(from);
        Ending { number, process }
    }
}

impl Object for Ending {
    fn ready(&self) -> u32 { events::when(self.is_over(), events::IN) }
    fn turn(&self) -> &Turn { &CHANGED }
    /// Nobody tells when the child of another program ends.
    fn due(&self) -> Option<Instant> {
        const PAUSE: Duration = Duration::from_millis(20);
        let is_child = CHILDREN.lock().unwrap().iter().any(|c| c.number == self.number);
        (!is_child && self.process != Process::own()).then(|| Instant::now() + PAUSE)
    }
    fn news(&self) -> [u32; 2] { [self.is_over() as u32, 0] }
    fn ending(&self) -> Option<&Ending> { Some(self) }
    fn give(&self, _to: &Receiver) -> Option<(u8, Vec<u8>)> {
        let mut bytes = vec![];
        (self.number, self.process).put(&mut bytes);
        Some((events::ENDING, bytes))
    }
}

pub fn open_ending(which: i32, flags: u64) -> i64 {
    const NONBLOCKING: u64 = 0o4000;
    const ONE_THREAD: u64 = 0o200;
    if which <= 0 || flags & !(NONBLOCKING | ONE_THREAD) != 0 { return EINVAL; }
    let number = which as u32;
    let child = CHILDREN.lock().unwrap().iter().find(|c| c.number == number).map(|c| c.process);
    let Some(process) = child.or_else(|| (number == self::number()).then(Process::own)).or_else(|| other(number).map(|its| its.process)) else { return ESRCH };
    files::add_open(files::new_open(What::Object(Box::new(Ending { number, process })), 2 | (flags & NONBLOCKING) as u32), true)
}

/// The program that such a number stands for.
fn ending(number: u64) -> Result<(u32, bool), i64> {
    let open = files::find(number).ok_or(events::EBADF)?;
    let which = open.object().and_then(|object| object.ending()).map(|ending| ending.number).ok_or(events::EBADF)?;
    Ok((which, open.status() & 0o4000 == 0))
}

/// `pidfd_send_signal`.
pub fn kill_by(number: u64, signal: u64, flags: u64) -> i64 {
    if flags & !7 != 0 { return EINVAL; }
    ending(number).map_or_else(|error| error, |(which, _)| kill(which as i32, signal))
}

fn own_group() -> u32 { SEAT.get().map_or(number(), |seat| seat.lock().group) }

pub fn parent() -> i64 { if acting().is_some() { number() as i64 } else { SEAT.get().map_or(1, |seat| seat.lock().parent as i64) } }

/// What another program says of itself, if this finds it.
fn ask<T>(which: u32, run: impl Fn(&mut Seat) -> T) -> Option<T> {
    if which == 0 || which == number() { return Some(run(&mut seat().lock())); }
    let known = children().lock().unwrap().iter().find(|c| c.number == which).and_then(|c| c.seat.clone());
    Some(run(&mut known.or_else(|| Shared::open(seat_of(which)))?.lock()))
}

pub fn group_of(which: u64) -> i64 {
    if which == 0 && SEAT.get().is_none() { return number() as i64; }
    ask(which as u32, |seat| seat.group as i64).unwrap_or(ESRCH)
}

pub fn session_of(which: u64) -> i64 {
    if which == 0 && SEAT.get().is_none() { return number() as i64; }
    ask(which as u32, |seat| seat.session as i64).unwrap_or(ESRCH)
}

pub fn set_group(which: u64, group: u64) -> i64 {
    let (which, group) = (which as u32, group as u32);
    if (group as i32) < 0 { return EINVAL; }
    if let Some(child) = acting().filter(|_| which == 0 || is_own(which)) { child.group.store(if is_own(group) { 0 } else { group }, SeqCst); return 0; }
    let which = if which == 0 { number() } else { which };
    ask(which, |seat| { seat.group = if group == 0 { which } else { group }; 0 }).unwrap_or(ESRCH)
}

pub fn start_session() -> i64 {
    if let Some(child) = acting() { child.group.store(0, SeqCst); child.has_session.store(1, SeqCst); child.terminal.store(ptys::NONE, SeqCst); return own_number() as i64; }
    let mut own = seat().lock();
    if own.group == number() { return EPERM; }
    (own.group, own.session) = (number(), number());
    drop(own);
    ptys::enter(ptys::NONE);
    files::leave_window();
    number() as i64
}

/// `kill`.
pub fn kill(to: i32, signal: u64) -> i64 {
    if signal > 64 { return EINVAL; }
    if to == number() as i32 || is_own(to as u32) { return signals::raise(signal, Sender::Process, None); }
    if to == -1 { return EPERM; }
    let info = Info::new(signal as u32, Sender::Process);
    if to > 0 { return send(to as u32, info); }
    let (own, group) = (own_group(), to.unsigned_abs());
    let group = if group == 0 { own } else { group };
    let members: Vec<u32> = children().lock().unwrap().iter().filter(|c| is_in(c, group)).map(|c| c.number).collect();
    let mut result = if members.is_empty() { ESRCH } else { 0 };
    for number in members { send(number, info); }
    if group == own { result = signals::raise(signal, Sender::Process, None); }
    result
}

/// Sends a signal to another program.
pub fn send(to: u32, info: Info) -> i64 {
    const MOST_MAIL: usize = 200;
    let seat = {
        let mut children = children().lock().unwrap();
        match children.iter_mut().find(|c| c.number == to) {
            Some(child) if child.status.is_some() || info.signal == 0 => return 0,
            Some(child) => match &child.seat {
                Some(seat) => Some(seat.clone()),
                // Windows can only end it.
                None if signals::is_quiet(info.signal) => return 0,
                None => { child.killed = Some(info.signal); unsafe { TerminateProcess(child.handle, 128 + info.signal) }; return 0; }
            },
            None => Shared::<Seat>::open(seat_of(to)),
        }
    };
    let Some(seat) = seat else { return signals::send_outside(to, info.signal) };
    let mut its = seat.lock();
    if info.signal == 0 || its.status.is_some() { return if its.status.is_some() { ESRCH } else { 0 }; }
    if info.signal == signals::KILL {
        its.status = Some(signals::KILL);
        // Nobody hears of it before Windows has closed what it had open, as locks and pipes depend on that.
        const LONGEST: u32 = 1000;
        if let Some(process) = its.process.open() { unsafe { TerminateProcess(process, 128 + signals::KILL); WaitForSingleObject(process, LONGEST); CloseHandle(process); } }
    } else if its.mail.len() < MOST_MAIL { its.mail.push(info); }
    0
}

// A child that shares the parent's memory

/// What the thread that plays a child has for itself, and the registers that it gets back as the parent.
pub struct Newborn {
    /// The child that the thread already played, if that one divides in turn.
    outer: Option<Box<Newborn>>,
    children: Mutex<Vec<Child>>,
    pub table: Mutex<Table>,
    pub folder: Mutex<Option<PathBuf>>,
    pub actions: Mutex<signals::Actions>,
    pub mask: std::sync::atomic::AtomicU64,
    group: AtomicU32,
    has_session: AtomicU32,
    /// Whether the keyboard is for the child's group once it has one.
    takes_terminal: AtomicU32,
    /// The terminal that the child belongs to, if that isn't the parent's.
    terminal: AtomicU64,
    parent: context::Given,
    parent_mask: u64,
    number_to: u64,
}

/// The child that the calling thread plays at the moment.
pub fn acting() -> Option<&'static Newborn> { context::current().and_then(|c| unsafe { (*c).newborn.as_deref() }) }

const SAME_GROUP: u32 = u32::MAX;
const SAME_TERMINAL: u64 = u64::MAX - 1;

impl Newborn {
    pub fn terminal(&self) -> Option<u64> { Some(self.terminal.load(SeqCst)).filter(|&t| t != SAME_TERMINAL) }
    /// Whether it began a session of its own.
    pub fn leads(&self) -> bool { self.has_session.load(SeqCst) != 0 }
    pub fn take_terminal(&self, terminal: u64) {
        self.terminal.store(terminal, SeqCst);
        self.takes_terminal.store((terminal != ptys::NONE) as u32, SeqCst);
    }
}

/// Whether the group that gets the terminal is the one of a child that has no number yet. It gets the terminal later.
pub fn takes_terminal(group: u32) -> bool {
    let Some(child) = acting().filter(|_| is_own(group)) else { return false };
    child.takes_terminal.store(1, SeqCst);
    true
}

/// `fork`, `vfork`, and `clone` for all but threads.
pub unsafe fn divide(c: &mut Context, flags: u64, stack: u64, parent_to: u64, child_to: u64, pointer: u64) -> i64 {
    const SAME_MEMORY: u64 = 0x100;
    const SETS_POINTER: u64 = 0x8_0000;
    const TELLS_PARENT: u64 = 0x10_0000;
    let parent_to = if flags & TELLS_PARENT != 0 { parent_to } else { 0 };
    if flags & SAME_MEMORY == 0 { return unsafe { fork(c, flags, stack, parent_to, child_to, pointer) }; }
    let Some(thread) = signals::me() else { return EAGAIN };
    let (table, outer) = (files::table().lock().unwrap().clone(), c.newborn.take());
    let newborn = Newborn {
        folder: Mutex::new(outer.as_ref().and_then(|child| child.folder.lock().unwrap().clone())),
        actions: Mutex::new(outer.as_ref().map_or_else(signals::actions, |child| *child.actions.lock().unwrap())),
        mask: outer.as_ref().map_or(thread.mask(), |child| child.mask.load(SeqCst)).into(),
        outer, children: Mutex::default(), table: Mutex::new(table),
        group: SAME_GROUP.into(), has_session: 0.into(), takes_terminal: 0.into(), terminal: SAME_TERMINAL.into(), parent: c.give(), parent_mask: thread.mask(), number_to: parent_to,
    };
    // The child's handlers would be the parent's, so nothing comes through until it's the parent again.
    thread.set_mask(!0);
    c.newborn = Some(Box::new(newborn));
    if stack != 0 { c.rsp = stack; }
    if flags & SETS_POINTER != 0 { c.set_pointer(pointer); }
    0
}

/// The thread is the parent again, which hears the number of its child.
fn become_parent(c: &mut Context, number: u32) -> i64 {
    let Some(mut newborn) = c.newborn.take() else { return 0 };
    c.newborn = newborn.outer.take();
    c.restore(&newborn.parent);
    if newborn.number_to != 0 { unsafe { put(newborn.number_to, number) }; }
    if let Some(thread) = signals::me() { thread.set_mask(newborn.parent_mask); }
    // Its files may have been the last ones of their kind.
    drop(newborn);
    events::changed();
    number as i64
}

/// The child ends without having started a program. Returns what the parent hears.
pub fn child_ends(c: &mut Context, code: u32) -> i64 {
    // Windows never has such numbers.
    static NUMBERS: AtomicU32 = AtomicU32::new(1_000_001);
    let (number, status) = (NUMBERS.fetch_add(4, SeqCst), (code & 0xff) << 8);
    let result = become_parent(c, number);
    if !signals::forgets_children() {
        children().lock().unwrap().push(Child { number, process: Process { id: number, started: 0 }, handle: 0, seat: None, group: own_group(), killed: None, status: Some(status), is_told: false, halted: 0, news: None });
    }
    tell(children(), number, status);
    result
}

// What goes to a new process

/// Everything that a new `rattle-win` has to know. It either goes on with a copy of this program, or runs another one.
struct Birth {
    number: u32,
    has_seat: bool,
    files: files::Given,
    signals: signals::Given,
    umask: u32,
    ids: [[u32; 3]; 2],
    terminal: u64,
    copy: Option<Copied>,
    program: Option<Program>,
}
pass!(Birth { number, has_seat, files, signals, umask, ids, terminal, copy, program });

struct Copied { parent: u64, context: context::Given, memory: memory::Given, segments: Vec<([u64; 2], u32)>, image: image::Given, program: String, number_to: u64 }
pass!(Copied { parent, context, memory, segments, image, program, number_to });

struct Program { path: String, args: Vec<Vec<u8>>, env: Vec<Vec<u8>> }
pass!(Program { path, args, env });

const BIRTH: &str = "RATTLE_WIN_BIRTH";

fn wide(text: impl AsRef<OsStr>) -> Vec<u16> { text.as_ref().encode_wide().chain([0]).collect() }

/// Windows opens a new window for a program of this kind if this one has none.
fn window(is_ours: bool) -> u32 {
    const NO_WINDOW: u32 = 0x0800_0000;
    const NONE_AT_ALL: u32 = 8;
    if unsafe { GetConsoleCP() } != 0 { 0 } else if is_ours { NONE_AT_ALL } else { NO_WINDOW }
}

/// Starts this loader again, and waits until the new process has all that it needs from this one.
fn start(title: &str, folder: Option<&Path>, describe: impl FnOnce(&Receiver) -> Result<Birth, i64>) -> Result<Receiver, i64> {
    const SUSPENDED: u32 = 4;
    const WIDE_VARIABLES: u32 = 0x400;
    let exe = std::env::current_exe().map_err(|_| ENOENT)?;
    let mut line = wide(format!("\"{}\" \"{}\"", exe.display(), title.replace('"', "'")));
    let mut variables: Vec<u16> = wide(format!("{BIRTH}=1"));
    for (name, value) in std::env::vars_os() { variables.extend(name.encode_wide().chain([b'=' as u16]).chain(value.encode_wide()).chain([0])); }
    variables.push(0);
    let folder = folder.map(wide);
    let (how, mut made) = (StartupInfo { size: size_of::<StartupInfo>() as u32, ..Default::default() }, ProcessInfo::default());
    let is_made = unsafe {
        CreateProcessW(wide(&exe).as_ptr(), line.as_mut_ptr(), std::ptr::null(), std::ptr::null(), 0, SUSPENDED | WIDE_VARIABLES | window(true), variables.as_ptr(), folder.as_ref().map_or(std::ptr::null(), |f| f.as_ptr()), &how, &mut made)
    };
    if is_made == 0 { return Err(EAGAIN); }
    let to = Receiver { handle: made.process, process: Process::of(made.process, made.id) };
    let result = describe(&to).and_then(|birth| unsafe {
        let mut text = vec![];
        birth.put(&mut text);
        let section = CreateFileMappingW(INVALID, std::ptr::null(), PAGE_READWRITE, (text.len() as u64 + 8 >> 32) as u32, text.len() as u32 + 8, shared::name(&format!("birth-{}", made.id)).as_ptr());
        let memory = MapViewOfFile(section, 2, 0, 0, 0).cast::<u8>();
        let ready = CreateEventW(std::ptr::null(), 1, 0, shared::name(&format!("ready-{}", made.id)).as_ptr());
        if memory.is_null() || ready == 0 { return Err(-12); }
        memory.cast::<u64>().write(text.len() as u64);
        std::ptr::copy_nonoverlapping(text.as_ptr(), memory.add(8), text.len());
        ResumeThread(made.thread);
        let first = WaitForMultipleObjects(2, [ready, made.process].as_ptr(), 0, u32::MAX);
        UnmapViewOfFile(memory.cast());
        CloseHandle(section);
        CloseHandle(ready);
        if first == 0 { Ok(()) } else { Err(if status_of(made.process) >> 8 == CANT_LOAD { -8 } else { EAGAIN }) }
    });
    unsafe {
        CloseHandle(made.thread);
        if let Err(error) = result { TerminateProcess(made.process, 1); CloseHandle(made.process); return Err(error); }
    }
    Ok(to)
}

const CANT_LOAD: u32 = 126;

/// Goes on with what another process gave to this one, if it was started for that.
pub fn born() {
    if std::env::var_os(BIRTH).is_none() { return; }
    unsafe { std::env::remove_var(BIRTH) };
    tree::start();
    let id = std::process::id();
    let text = unsafe {
        let section = CreateFileMappingW(INVALID, std::ptr::null(), PAGE_READWRITE, 0, 8, shared::name(&format!("birth-{id}")).as_ptr());
        let memory = MapViewOfFile(section, 4, 0, 0, 0).cast::<u8>();
        if memory.is_null() { std::process::exit(CANT_LOAD as i32); }
        let text = std::slice::from_raw_parts(memory.add(8), memory.cast::<u64>().read() as usize).to_vec();
        UnmapViewOfFile(memory.cast());
        CloseHandle(section);
        text
    };
    // Without that, nobody started this one for it.
    if text.is_empty() { std::process::exit(CANT_LOAD as i32); }
    let Birth { number, has_seat, files, signals, umask, ids, terminal, copy, program } = Pass::take(&mut &text[..]);
    drop(text);
    NUMBER.store(number, SeqCst);
    crate::calls::UMASK.store(umask, SeqCst);
    system::set_ids(ids);
    crate::prepare();
    // Linux programs that run each other expect that nothing of this fails, and the parent says so if it does.
    let fails = |what: &str| -> ! { eprintln!("rattle-win: {what}"); unsafe { ExitProcess(CANT_LOAD) } };
    if let Some(copy) = &copy && !context::claim(&copy.context) { fails("Windows put the loader at another address, so this process can't be a copy"); }
    let opens = files::receive(files);
    if has_seat && let Some(seat) = Shared::<Seat>::open(seat_of(self::number())) {
        let is_over = {
            let mut own = seat.lock();
            if own.status.is_none() { own.process = Process::own(); }
            own.status.is_some()
        };
        // A signal ended the program while this process was still on its way to take its place.
        if is_over { unsafe { ExitProcess(0) }; }
        let _ = SEAT.set(seat);
        // Until now nobody here could read what others had sent already.
        look(&[]);
    }
    ptys::enter(terminal);
    files::leave_window();
    crate::terminal::listen();
    let mask = signals::receive(signals);
    let (context, ready) = unsafe { (
        match (copy, program) {
            (Some(copy), _) => {
                let _ = system::PROGRAM.set(copy.program.into());
                if !memory::receive(copy.memory, &opens, copy.parent as Handle) || !image::receive(copy.image, copy.parent as Handle) { fails("the addresses of this process's memory are taken"); }
                segments::receive(copy.segments);
                CloseHandle(copy.parent as Handle);
                if copy.number_to != 0 { put(copy.number_to, self::number()); }
                Context::receive(&copy.context)
            }
            (_, Some(Program { path, args, env })) => {
                let _ = system::PROGRAM.set(path.clone().into());
                let loaded = std::fs::read(&path).map_err(|e| e.to_string()).and_then(|file| image::load(&file));
                let stack = loaded.and_then(|image| Ok((image.start, image::make_stack(&image, &args, &env, *crate::STACK_BYTES)?)));
                match stack { Ok((entry, stack)) => Context::new(entry, stack), Err(problem) => fails(&format!("{path}: {problem}")) }
            }
            _ => fails("there is nothing to run"),
        },
        CreateEventW(std::ptr::null(), 1, 0, shared::name(&format!("ready-{id}")).as_ptr()),
    ) };
    drop(opens);
    unsafe { SetEvent(ready); CloseHandle(ready); }
    context.start(mask)
}

/// A process that is a copy of this one, in which only the calling thread goes on.
unsafe fn fork(c: &mut Context, flags: u64, stack: u64, parent_to: u64, child_to: u64, pointer: u64) -> i64 {
    const SETS_POINTER: u64 = 0x8_0000;
    const CLEARS_AT_END: u64 = 0x20_0000;
    const TELLS_CHILD: u64 = 0x100_0000;
    const MAY_READ: u32 = 0x10_0000 | 0x400 | 0x10 | 8;
    let mut registers = c.give();
    registers.become_child(stack, (flags & SETS_POINTER != 0).then_some(pointer), if flags & CLEARS_AT_END != 0 { child_to } else { 0 });
    let (own, table, held) = (seat(), files::table().lock().unwrap().clone(), memory::hold());
    let (parent_group, parent_session) = { let own = own.lock(); (own.group, own.session) };
    let mut its_seat = None;
    let folder = acting().and_then(|child| child.folder.lock().unwrap().clone());
    let started = start(&system::program(), folder.as_deref(), |to| {
        let mut giving = Giving::new(to);
        let memory = memory::give(&held, &mut giving)?;
        let mut parent = 0;
        unsafe { DuplicateHandle(GetCurrentProcess(), GetCurrentProcess(), to.handle, &mut parent, MAY_READ, 0, 0) };
        let copy = Copied { parent: parent as u64, context: registers, memory, segments: segments::give(), image: image::give(c.rsp), program: system::program(), number_to: if flags & TELLS_CHILD != 0 { child_to } else { 0 } };
        its_seat = Some(new_seat(to, parent_group, parent_session, true, image::born_with(0)));
        Ok(Birth { number: 0, has_seat: true, files: giving.give(&table, true)?, signals: signals::give(false), umask: crate::calls::UMASK.load(SeqCst), ids: [false, true].map(system::ids), terminal: ptys::own(), copy: Some(copy), program: None })
    });
    drop(held);
    match started {
        Ok(to) => {
            let number = to.process.id;
            if parent_to != 0 { unsafe { put(parent_to, number) }; }
            add_child(number, to, its_seat, parent_group);
            number as i64
        }
        Err(error) => error,
    }
}

fn new_seat(to: &Receiver, group: u32, session: u32, is_copy: bool, line: Vec<u8>) -> Arc<Shared<Seat>> {
    // It may want to send something to this one.
    seat();
    let id = to.process.id;
    // A child that the thread plays soon ends or becomes another process, and leaves its own children behind.
    let (parent, parent_process) = if acting().is_some_and(|child| is_copy || child.outer.is_some()) { (1, Process { id: 1, started: 0 }) } else { (number(), Process::own()) };
    let seat = Seat { process: to.process, parent, parent_process, group: if group == 0 { id } else { group }, session: if session == 0 { id } else { session }, terminal: ptys::own(), title: title(line), status: None, halted: 0, mail: vec![] };
    let seat = Shared::with_id(seat_of(id), seat, [1, 0]);
    seat.give(to.process, [1, 0]);
    seat
}

// Running another program

enum Target { Linux(PathBuf, Vec<Vec<u8>>), Windows(PathBuf, Vec<String>), Shell(String) }

unsafe fn strings(mut at: u64) -> Vec<Vec<u8>> {
    let mut all = vec![];
    while at != 0 && let text = unsafe { get::<u64>(at) } && text != 0 {
        all.push(unsafe { CStr::from_ptr(text as *const _) }.to_bytes().to_vec());
        at += 8;
    }
    all
}

/// What Windows adds to the names of programs.
const ENDINGS: [&str; 5] = ["", ".exe", ".com", ".cmd", ".bat"];

fn with_ending(path: &Path) -> Option<PathBuf> {
    ENDINGS.iter().map(|ending| { let mut name = path.as_os_str().to_owned(); name.push(ending); PathBuf::from(name) }).find(|p| p.is_file())
}

/// Looks where Windows would.
fn in_path(name: &str) -> Option<PathBuf> {
    if name.is_empty() || name.contains(['/', '\\']) { return None; }
    std::env::split_paths(&std::env::var_os("PATH")?).filter(|p| p.is_absolute()).find_map(|folder| with_ending(&folder.join(name)))
}

/// Windows' variables as Linux programs expect them. A `PATH` there has `:` between its folders, so none can have that
/// in its name.
pub fn variables() -> Vec<Vec<u8>> {
    let all: Vec<(String, String)> = std::env::vars_os().filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?))).filter(|(k, _)| !k.starts_with('=')).collect();
    let of = |name: &str| std::env::var(name).ok();
    let mut text: Vec<String> = all.iter().map(|(name, value)| if name.eq_ignore_ascii_case("PATH") { format!("PATH={}{}", if tree::root().is_some() { format!("{OWN_PATH}:") } else { String::new() }, linux_path(value)) } else { format!("{name}={value}") }).collect();
    if tree::root().is_some() {
        // A Linux system has a home and users of its own.
        let own = ["HOME=/root", "USER=root", "LOGNAME=root", "LANG=C.UTF-8", "SHELL=/bin/sh"];
        text.retain(|one| !own.iter().any(|o| one.split('=').next() == o.split('=').next()) && !one.starts_with(tree::VARIABLE) && !one.starts_with("PWD=") && !one.starts_with("OLDPWD="));
        text.extend(own.map(String::from));
        if of("TERM").is_none() { text.push("TERM=xterm-256color".into()); }
        if of("WAYLAND_DISPLAY").is_none() && of("XDG_RUNTIME_DIR").is_none() && display::is_possible() { text.extend([format!("XDG_RUNTIME_DIR={}", display::FOLDER), format!("WAYLAND_DISPLAY={}", display::SOCKET)]); }
        if of("PULSE_SERVER").is_none() { text.push(format!("PULSE_SERVER={}", sound::address())); }
        if of("DISPLAY").is_none() { text.push(format!("DISPLAY={}", display::older::DISPLAY)); }
        // Mesa has a driver for the cards, and only takes it by itself if it finds no other.
        if of("GALLIUM_DRIVER").is_none() && tree::root().is_some_and(crate::graphics::is_connected) { text.push("GALLIUM_DRIVER=d3d12".into()); }
        return text.into_iter().map(String::into_bytes).collect();
    }
    for (name, value) in [("HOME", of("USERPROFILE").map(|home| files::linux_name(&home))), ("USER", of("USERNAME")), ("TERM", Some("xterm-256color".into()))] {
        if of(name).is_none() && let Some(value) = value { text.push(format!("{name}={value}")); }
    }
    if of("WAYLAND_DISPLAY").is_none() { text.push(format!("WAYLAND_DISPLAY={}/{}", display::FOLDER, display::SOCKET)); }
    text.into_iter().map(String::into_bytes).collect()
}

fn linux_path(path: &str) -> String { path.split(';').filter(|p| !p.is_empty()).map(files::linux_name).collect::<Vec<_>>().join(":") }

fn windows_path(path: &str) -> String {
    let folder = |p: &str| files::resolve(p).ok().map(|p| p.to_string_lossy().into_owned());
    path.split(':').filter(|p| !p.is_empty()).filter_map(folder).collect::<Vec<_>>().join(";")
}

/// Finds a program of a Linux system by its name, as a shell in there would.
pub fn locate(args: &[String]) -> Result<(PathBuf, Vec<Vec<u8>>), String> {
    let name = &args[0];
    let paths = if name.contains('/') { vec![name.clone()] } else { OWN_PATH.split(':').map(|folder| format!("{folder}/{name}")).collect() };
    let found = paths.iter().find(|path| files::resolve(path).is_ok_and(|p| p.is_file())).ok_or_else(|| format!("there is no program {name} in this Linux system"))?;
    match find(found, files::resolve(found), args.iter().map(|a| a.clone().into_bytes()).collect(), 0) {
        Ok(Target::Linux(path, args)) => Ok((path, args)),
        _ => Err(format!("{name} isn't a Linux program")),
    }
}

/// Where the programs of a Linux system are.
const OWN_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// Finds the program behind a name, and how to run it.
fn find(name: &str, path: Result<PathBuf, i64>, args: Vec<Vec<u8>>, depth: u32) -> Result<Target, i64> {
    const SHELLS: [&str; 6] = ["/bin/sh", "/usr/bin/sh", "/bin/bash", "/usr/bin/bash", "/bin/dash", "/usr/bin/env"];
    let last = name.rsplit('/').next().unwrap_or(name);
    // In a Linux system every name means just what it says. Elsewhere, Windows' programs stand in for those of Linux.
    let is_in_tree = tree::root().is_some();
    let is_own = is_in_tree && path.as_ref().is_ok_and(|p| p.is_file());
    if !is_in_tree && SHELLS.contains(&name) && !name.ends_with("env") && args.len() > 2 && args[1] == b"-c" {
        let text = if args[2] == b"--" { args.get(3) } else { args.get(2) };
        return Ok(Target::Shell(text.map_or(String::new(), |t| String::from_utf8_lossy(t).into_owned())));
    }
    if !is_in_tree && name.ends_with("/env") && SHELLS.contains(&name) && args.len() > 1 {
        let (program, args) = (String::from_utf8_lossy(&args[1]).into_owned(), args[1..].to_vec());
        return find(&program, in_path(&program).ok_or(ENOENT), args, depth);
    }
    let found = path.ok().and_then(|p| if p.is_dir() || is_own { Some(p) } else if tree::has(&p.to_string_lossy()) { None } else { with_ending(&p) });
    let is_lost = || tree::root().is_none() && name.rsplit_once('/').is_some_and(|(folder, _)| ["/bin", "/sbin", "/usr/bin", "/usr/sbin", "/usr/local/bin"].contains(&folder));
    let (found, called) = match found {
        Some(found) => (found, name.to_string()),
        None if is_lost() => { let found = in_path(last).ok_or(ENOENT)?; let called = found.to_string_lossy().into_owned(); (found, called) }
        None => return Err(ENOENT),
    };
    if found.is_dir() { return Err(-13); }
    let found = std::path::absolute(&found).unwrap_or(found);
    let mut start = [0u8; 256];
    let size = std::fs::File::open(&found).and_then(|mut file| std::io::Read::read(&mut file, &mut start)).map_err(|_| -13i64)?;
    let text = |args: &[Vec<u8>]| args.iter().skip(1).map(|a| String::from_utf8_lossy(a).into_owned()).collect();
    match &start[..size] {
        [0x7f, b'E', b'L', b'F', ..] => Ok(Target::Linux(found, args)),
        [b'M', b'Z', ..] => Ok(Target::Windows(found, text(&args))),
        _ if found.extension().is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat")) => Ok(Target::Windows(found, text(&args))),
        [b'#', b'!', rest @ ..] if depth < 4 => {
            let line = String::from_utf8_lossy(rest.split(|&b| b == b'\n').next().unwrap_or(rest)).trim().to_string();
            let (interpreter, option) = line.split_once([' ', '\t']).map_or((line.as_str(), ""), |(a, b)| (a, b.trim()));
            let mut all = vec![interpreter.as_bytes().to_vec()];
            if !option.is_empty() { all.push(option.as_bytes().to_vec()); }
            all.push(called.into_bytes());
            all.extend(args.into_iter().skip(1));
            find(interpreter, files::resolve(interpreter), all, depth + 1)
        }
        _ => Err(-8),
    }
}

/// `execve`. It returns only if that fails, or to the parent of the child that the thread plays.
pub unsafe fn execute(c: &mut Context, folder: u64, name: u64, args: u64, env: u64, is_open: bool) -> i64 {
    if name == 0 { return -14; }
    let (text, args, env) = unsafe { (CStr::from_ptr(name as *const _).to_string_lossy().into_owned(), strings(args), strings(env)) };
    let path = if is_open && text.is_empty() { files::place_of(folder) } else { unsafe { files::path_of(folder, name) } };
    let target = match find(&text, path, args, 0) { Ok(target) => target, Err(error) => return error };
    let (table, acting) = (files::table().lock().unwrap().clone(), c.newborn.as_deref());
    let folder = acting.and_then(|child| child.folder.lock().unwrap().clone());
    let (path, args) = match target {
        Target::Linux(path, args) => (path, args),
        windows => return run_on_windows(c, windows, &env, &table, folder.as_deref()),
    };
    // Who takes this one's place keeps its number and its seat.
    let group = acting.map_or(0, |child| match child.group.load(SeqCst) { SAME_GROUP => own_group(), group => group });
    let session = acting.map_or(0, |child| if child.has_session.load(SeqCst) != 0 { 0 } else { SEAT.get().map_or(number(), |s| s.lock().session) });
    let (number, mut its_seat) = if acting.is_some() { (0, None) } else { (number(), Some(seat().clone())) };
    let terminal = ptys::own();
    if acting.is_none() { REPLACES.store(true, SeqCst); }
    let started = start(&text, folder.as_deref(), |to| {
        let giving = Giving::new(to);
        if acting.is_some_and(|child| child.takes_terminal.load(SeqCst) != 0) { ptys::set_group(terminal, to.process.id, if session == 0 { to.process.id } else { session }); }
        let line = args.iter().flat_map(|arg| arg.iter().copied().chain([0])).collect();
        match &its_seat { None => its_seat = Some(new_seat(to, group, session, false, line)), Some(seat) => { seat.lock().title = title(line); seat.give(to.process, [1, 0]); } }
        let program = Program { path: path.to_string_lossy().into_owned(), args, env };
        Ok(Birth { number, has_seat: true, files: giving.give(&table, false)?, signals: signals::give(true), umask: crate::calls::UMASK.load(SeqCst), ids: [false, true].map(system::ids), terminal, copy: None, program: Some(program) })
    });
    drop(table);
    match started {
        Err(error) => {
            // What came meanwhile is for this one after all.
            if c.newborn.is_none() { REPLACES.store(false, SeqCst); look(&[]); }
            error
        }
        Ok(to) if c.newborn.is_some() => {
            let (number, result) = (to.process.id, become_parent(c, to.process.id));
            add_child(number, to, its_seat, group);
            result
        }
        Ok(to) => stand_in(to.handle, vec![], true),
    }
}

/// Whether a process is on its way to take this one's place. Signals wait in the mail for it then.
static REPLACES: AtomicBool = AtomicBool::new(false);

/// The process that runs in this one's place, and whether it's another `rattle-win`. That one hears of all signals.
static IN_PLACE: OnceLock<(Handle, bool)> = OnceLock::new();

/// What happens to a signal for a program that another one runs in the place of. None, if there is no such one.
pub fn forward(info: Info) -> Option<()> {
    let Some(&(process, is_ours)) = IN_PLACE.get() else { return REPLACES.load(SeqCst).then(|| { send(number(), info); }) };
    if is_ours { send(number(), info); } else if !signals::is_ignored(info.signal) && !signals::is_quiet(info.signal) {
        ends(info.signal);
        unsafe { TerminateProcess(process, 128 + info.signal) };
    }
    Some(())
}

pub fn is_replaced() -> bool { IN_PLACE.get().is_some() }

/// Waits for the program that runs in this one's place, and ends like it.
fn stand_in(process: Handle, pumps: Vec<std::thread::JoinHandle<()>>, is_ours: bool) -> ! {
    let _ = IN_PLACE.set((process, is_ours));
    signals::stop_others();
    files::let_go();
    segments::let_go();
    ptys::let_go();
    unsafe { WaitForSingleObject(process, u32::MAX) };
    ends(status_of(process));
    // What it wrote still has to get to whoever reads it.
    for pump in pumps { let _ = pump.join(); }
    let mut code = 0;
    unsafe { GetExitCodeProcess(process, &mut code); ExitProcess(code) }
}

/// One of the first three numbers in a form that a Windows program can use. What only programs here understand goes
/// through a pipe of Windows, and a thread carries it over.
fn for_windows(table: &Table, number: usize, pumps: &mut Vec<(Open, Handle, bool)>) -> Stdio {
    const SAME_RIGHTS: u32 = 2;
    let Some(Some((open, _))) = table.get(number) else { return Stdio::null() };
    let direct = match &open.what { What::File(handle) if files::is_console(*handle) || open.pump(false).is_none() => *handle, What::Socket(socket) => socket.handle as Handle, _ => 0 };
    let (mut ours, mut its) = (0, 0);
    unsafe {
        if direct != 0 {
            DuplicateHandle(GetCurrentProcess(), direct, GetCurrentProcess(), &mut its, 0, 0, SAME_RIGHTS);
        } else if number == 0 {
            CreatePipe(&mut its, &mut ours, std::ptr::null(), 0);
            pumps.push((open.clone(), ours, true));
        } else {
            CreatePipe(&mut ours, &mut its, std::ptr::null(), 0);
            pumps.push((open.clone(), ours, false));
        }
        if its == 0 { Stdio::null() } else { Stdio::from(OwnedHandle::from_raw_handle(its as _)) }
    }
}

/// Carries what comes out of something here to a program of Windows, until one of them ends.
fn carry_in(open: &Open, to: Handle, process: Handle) {
    let Some(object) = open.object().or(open.pump(false).map(|p| p as &dyn Object)) else { return };
    let mut buffer = vec![0u8; 1 << 14];
    loop {
        let (seen, mut done) = (object.turn().now(), 0);
        match object.read(&mut buffer) {
            Some(size) if size > 0 => if unsafe { WriteFile(to, buffer.as_ptr(), size as u32, &mut done, std::ptr::null_mut()) } == 0 { break; },
            Some(_) => break,
            None if object.is_over() || unsafe { WaitForSingleObject(process, 0) } == 0 => break,
            None => object.turn().wait(seen, Some(Instant::now() + Duration::from_millis(50))),
        }
    }
}

fn carry_out(from: Handle, open: &Open) {
    let Some(object) = open.object() else { return };
    let mut buffer = vec![0u8; 1 << 14];
    loop {
        let mut size = 0;
        if unsafe { ReadFile(from, buffer.as_mut_ptr(), buffer.len() as u32, &mut size, std::ptr::null_mut()) } == 0 { break; }
        if events::write(object, &buffer[..size as usize], true) < 0 { break; }
    }
}

fn run_on_windows(c: &mut Context, target: Target, env: &[Vec<u8>], table: &Table, folder: Option<&Path>) -> i64 {
    let mut command = match target {
        Target::Windows(path, args) => { let mut command = std::process::Command::new(path); command.args(args); command }
        Target::Shell(text) => { let mut command = std::process::Command::new("cmd.exe"); command.raw_arg(format!("/d /s /c \"{text}\"")); command }
        Target::Linux(..) => return -8,
    };
    command.env_clear();
    for name in ["SystemRoot", "SystemDrive", "TEMP", "TMP"] { if let Some(value) = std::env::var_os(name) { command.env(name, value); } }
    for one in env { if let Some((name, value)) = String::from_utf8_lossy(one).split_once('=') && !name.is_empty() { command.env(name, if name == "PATH" { windows_path(value) } else { value.to_string() }); } }
    if let Some(folder) = folder { command.current_dir(folder); }
    let mut pumps = vec![];
    command.stdin(for_windows(table, 0, &mut pumps)).stdout(for_windows(table, 1, &mut pumps)).stderr(for_windows(table, 2, &mut pumps)).creation_flags(window(false));
    let child = command.spawn();
    drop(command);
    let child = match child {
        Ok(child) => child,
        Err(error) => {
            for (_, handle, _) in pumps { unsafe { CloseHandle(handle) }; }
            return match error.raw_os_error() { Some(2 | 3) => ENOENT, Some(193 | 216) => -8, _ => -13 };
        }
    };
    let (id, handle) = (child.id(), std::os::windows::io::AsRawHandle::as_raw_handle(&child) as Handle);
    let mut own = 0;
    unsafe { DuplicateHandle(GetCurrentProcess(), handle, GetCurrentProcess(), &mut own, 0, 0, 2) };
    let pumps: Vec<_> = pumps.into_iter().map(|(open, pipe, is_in)| std::thread::spawn(move || {
        if is_in { carry_in(&open, pipe, own) } else { carry_out(pipe, &open) }
        unsafe { CloseHandle(pipe) };
    })).collect();
    if let Some(newborn) = c.newborn.as_deref() {
        let group = match newborn.group.load(SeqCst) { SAME_GROUP => own_group(), 0 => id, group => group };
        let result = become_parent(c, id);
        add_child(id, Receiver { handle: own, process: Process::of(own, id) }, None, group);
        return result;
    }
    // If somebody ends this process, the program in its place has to end too. Those that it started may go on.
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        let mut limits = [0u64; 18];
        const ENDS_WITH_IT: u32 = 0x2000;
        const OTHERS_STAY: u32 = 0x1000;
        *limits.as_mut_ptr().cast::<u32>().add(4) = ENDS_WITH_IT | OTHERS_STAY;
        SetInformationJobObject(job, 9, limits.as_ptr().cast(), size_of_val(&limits) as u32);
        AssignProcessToJobObject(job, own);
    }
    let _ = child.stdin.map(IntoRawHandle::into_raw_handle);
    stand_in(own, pumps, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_are_found_as_windows_and_as_linux_would() {
        let of = |name: &str, args: &[&str]| find(name, Ok(PathBuf::from(name)), args.iter().map(|a| a.as_bytes().to_vec()).collect(), 0);
        assert!(matches!(of("/bin/sh", &["sh", "-c", "echo 1"]), Ok(Target::Shell(text)) if text == "echo 1"));
        let path = linux_path(&std::env::var("PATH").unwrap());
        let windows = path.split(':').find(|p| p.to_lowercase().ends_with("/system32")).unwrap();
        for name in [format!("{windows}/cmd"), format!("{windows}/cmd.exe")] {
            assert!(matches!(find(&name, files::resolve(&name), vec![b"cmd".to_vec(), b"/c".to_vec()], 0), Ok(Target::Windows(path, args)) if path.ends_with("cmd.exe") && args == ["/c"]));
        }
        assert_eq!(windows_path("/c/Windows:/c/a b"), "c:\\Windows;c:\\a b");
        assert!(matches!(of("/usr/bin/env", &["env", "cmd", "/c"]), Ok(Target::Windows(_, args)) if args == ["/c"]));
        assert!(matches!(of("/nowhere/cmd", &["cmd"]), Err(ENOENT)));
        assert!(matches!(of("C:/Windows", &["x"]), Err(-13)));
    }
}
