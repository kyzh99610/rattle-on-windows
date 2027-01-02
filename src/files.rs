//! Files, folders and the numbers that Linux programs know them by.

use crate::calls::{get, put};
use crate::events::{self, Epoll, Object, OUT};
use crate::pipes::{self, End};
use crate::shared::{Pass, Process, Shared, pass, with_anchors};
use crate::{family, locks, net, proc, ptys, rules, signals, system, terminal, tree, watches, win::*};
use std::ffi::{CStr, OsString};
use std::os::windows::{ffi::{OsStrExt, OsStringExt}, fs::MetadataExt};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

pub enum What {
    File(Handle),
    Socket(net::Socket),
    Object(Box<dyn Object>),
    Epoll(Epoll),
}

/// What a number stands for. Several numbers can share it, with one position and one set of flags.
pub struct Description {
    pub what: What,
    /// Whether it reads or writes, `O_APPEND` and `O_NONBLOCK`, as `F_GETFL` tells them.
    status: AtomicU32,
    /// Counts when a socket may have become ready again.
    news: [AtomicU32; 2],
    /// Takes over the reading of a console or a pipe of Windows once somebody waits for it.
    pump: OnceLock<End>,
    /// What is left to tell of a folder that is being listed.
    list: Mutex<Option<Vec<Entry>>>,
    /// Options of a socket that Windows doesn't keep.
    options: AtomicU32,
    /// How many microseconds a socket of this computer waits at most, for reading and for writing. 0 is for ever.
    pub limits: [AtomicU64; 2],
    /// What names this opened file among the owners of locks, and shows that this process has it. Few need that.
    owner: OnceLock<(u64, AtomicIsize)>,
    /// Shows programs that watch files that this one was written to and is still open.
    writer: OnceLock<watches::Writer>,
    /// Whether they watch this one, for a moment.
    is_watched: AtomicU64,
}

pub type Open = Arc<Description>;

const EBADF: i64 = -9;
const EINVAL: i64 = -22;
const ESPIPE: i64 = -29;
const ENOENT: i64 = -2;
const ENOTDIR: i64 = -20;
const EISDIR: i64 = -21;
const EEXIST: i64 = -17;
const NOT_ALLOWED: i64 = -1;
const WRITES_ONLY: u32 = 1;
const APPENDS: u32 = 0o2000;
pub const NONBLOCKING: u32 = 0o4000;
const LARGE: u32 = 0o10_0000;
/// For a number that only stands for a place, and that nothing can be read from or written to.
const PLACE: u32 = 0o1000_0000;
const CLOSES_ON_EXEC: u64 = 0o200_0000;
/// Stands for the current folder where a call takes the number of one.
pub const HERE: u64 = -100i64 as u64;

impl Description {
    pub fn status(&self) -> u32 { self.status.load(SeqCst) }
    pub fn set_status(&self, status: u32) { self.status.store(status, SeqCst); }
    fn pipe(&self) -> Option<&End> { self.object()?.pipe() }
    pub fn object(&self) -> Option<&dyn Object> { match &self.what { What::Object(object) => Some(&**object), _ => None } }

    /// Something was read from a socket (0) or didn't fit into it (1), so its next event is a new one.
    pub fn tell(&self, which: usize) { self.news[which].fetch_add(1, SeqCst); }
    pub fn news(&self) -> [u32; 2] { [0, 1].map(|i| self.news[i].load(SeqCst)) }

    pub fn remember(&self, level: u64, name: u64, is_on: bool) {
        let bit = 1 << ((level * 5 + name) % 32);
        if is_on { self.options.fetch_or(bit, SeqCst) } else { self.options.fetch_and(!bit, SeqCst) };
    }
    pub fn remembers(&self, level: u64, name: u64) -> bool { self.options.load(SeqCst) >> ((level * 5 + name) % 32) & 1 != 0 }

    /// How long it waits if it may do so at all.
    pub fn waits(&self, writes: bool) -> events::Waits {
        let limit = self.limits[writes as usize].load(SeqCst);
        if limit == 0 { return events::Waits::ForEver; }
        std::time::Instant::now().checked_add(std::time::Duration::from_micros(limit)).map_or(events::Waits::ForEver, events::Waits::Until)
    }

    /// What it is ready for and how often that changed, where this process knows.
    pub fn state(&self) -> Option<(u32, [u32; 2])> {
        match &self.what {
            What::Object(object) => Some((object.ready(), object.news())),
            _ => self.pump.get().map(|pump| (pump.ready() | OUT, pump.news())),
        }
    }

    fn owner(&self) -> u64 { self.owner.get_or_init(|| { let owner = locks::new_owner(); (owner, locks::hold(owner).into()) }).0 }

    /// This process doesn't have the opened file any more.
    fn let_locks_go(&self) {
        let Some((owner, handle)) = self.owner.get() else { return };
        let handle = handle.swap(0, SeqCst);
        if handle == 0 { return; }
        unsafe { CloseHandle(handle) };
        locks::forget(|| self.to_lock(), *owner);
    }

    /// Lets programs that watch files know of a change.
    fn has_changed(&self) {
        let What::File(handle) = self.what else { return };
        if !watches::is_watched(handle, &self.is_watched) { return; }
        self.writer.get_or_init(|| watches::Writer::new(handle));
        watches::tell_of_change(handle);
    }

    /// What a lock is on. Programs can lock a pipe or a socket too, if they like.
    fn to_lock(&self) -> locks::File {
        const OTHER: u32 = u32::MAX;
        let of_this = |at: u64| [OTHER - std::process::id(), (at >> 32) as u32, at as u32];
        match &self.what {
            What::File(handle) => identity(*handle).unwrap_or(of_this(*handle as u64)),
            What::Object(object) => match (object.pipe(), object.pair()) {
                (Some(pipe), _) => of_this(pipe.place()),
                (_, Some(pair)) => of_this(pair as *const _ as u64),
                // Linux has only one file for all others.
                _ => [OTHER, 0, 0],
            },
            What::Socket(_) => of_this(self.owner()),
            What::Epoll(_) => [OTHER, 0, 0],
        }
    }

    pub fn pump(&self, starts: bool) -> Option<&End> {
        let What::File(handle) = self.what else { return None };
        const PIPE: u32 = 3;
        if self.pump.get().is_some() { return self.pump.get(); }
        // Programs also read from their output if that is a terminal.
        if is_console(handle) { return Some(self.pump.get_or_init(terminal::keys)); }
        if !starts || unsafe { GetFileType(handle) } != PIPE { return None; }
        Some(self.pump.get_or_init(|| events::pump(handle)))
    }
}

impl Drop for Description {
    fn drop(&mut self) {
        self.let_locks_go();
        match self.what {
            // The pump still reads from it, and closes it in the end.
            What::File(handle) if self.pump.get().is_some() && !is_console(handle) => {}
            What::File(handle) => unsafe { CloseHandle(handle); },
            What::Socket(ref socket) => unsafe { closesocket(socket.handle); },
            _ => {}
        }
        // Only now it's closed.
        self.writer.take();
    }
}

/// Each open number, and whether a new program would lose it.
pub type Table = Vec<Option<(Open, bool)>>;

/// What another process gave to this one.
static RECEIVED: Mutex<Option<Table>> = Mutex::new(None);

static TABLE: LazyLock<Mutex<Table>> = LazyLock::new(|| {
    if let Some(table) = RECEIVED.lock().unwrap().take() { return Mutex::new(table); }
    Mutex::new((0..3).map(|i| Some((new_open(What::File(standard((-10i32 - i) as u32)), 2), false))).collect())
});

/// The input, the output or the one for errors. Windows gives none of them to a program that starts without a console,
/// but Linux programs take it for granted that they have all three.
fn standard(which: u32) -> Handle {
    const INVALID_HANDLE: u32 = 6;
    let handle = unsafe { GetStdHandle(which) };
    if !matches!(handle, 0 | -1) && (unsafe { GetFileType(handle) } != 0 || unsafe { GetLastError() } != INVALID_HANDLE) { return handle; }
    std::fs::OpenOptions::new().read(true).write(true).open("NUL").map_or(handle, |file| std::os::windows::io::IntoRawHandle::into_raw_handle(file) as Handle)
}
pub const MOST_NUMBERS: usize = 1 << 20;

/// The numbers of the program, or of the child that the thread plays.
pub fn table() -> &'static Mutex<Table> { family::acting().map_or(&*TABLE, |child| &child.table) }

/// Closes everything, as another process has taken over.
pub fn let_go() { let all = std::mem::take(&mut *TABLE.lock().unwrap()); drop(all); }

/// Before the process ends, others get what it only keeps for them.
pub fn ends() {
    // A thread that is just being ended may have it.
    let all: Vec<Open> = TABLE.try_lock().map_or(vec![], |table| table.iter().flatten().map(|(open, _)| open.clone()).collect());
    for open in all {
        if let Some(object) = open.object() { object.ends(); }
        open.let_locks_go();
    }
    locks::ends();
}

// What another process gets

/// A process that gets something from this one.
pub struct Receiver { pub handle: Handle, pub process: Process }

/// What each number stands for, in a form that another process understands.
#[derive(Clone)]
pub struct Given { numbers: Vec<Option<(u32, bool)>>, opens: Vec<GivenOpen> }
pass!(Given { numbers, opens });
#[derive(Clone)]
struct GivenOpen { kind: u8, status: u32, options: u32, limits: [u64; 2], owner: u64, news: [u32; 2], pump: Option<u64>, rest: Vec<u8> }
pass!(GivenOpen { kind, status, options, limits, owner, news, pump, rest });

const FILE: u8 = 0;
const SOCKET: u8 = 1;
const EPOLL: u8 = 2;

/// Collects what goes to another process, and each open file only once.
pub struct Giving<'a> { to: &'a Receiver, opens: Vec<Open>, given: Vec<GivenOpen> }

impl Giving<'_> {
    pub fn new(to: &Receiver) -> Giving<'_> { Giving { to, opens: vec![], given: vec![] } }

    /// The same thing under a handle of the other process, or 0.
    pub fn handle(&self, handle: Handle) -> Handle {
        const SAME_RIGHTS: u32 = 2;
        let mut its = 0;
        unsafe { DuplicateHandle(GetCurrentProcess(), handle, self.to.handle, &mut its, 0, 0, SAME_RIGHTS) };
        its
    }

    /// Where it is among those that go over.
    pub fn index(&mut self, open: &Open) -> Result<u32, i64> {
        if let Some(at) = self.opens.iter().position(|o| Arc::ptr_eq(o, open)) { return Ok(at as u32); }
        let at = self.opens.len();
        self.opens.push(open.clone());
        self.given.push(GivenOpen { kind: FILE, status: open.status(), options: open.options.load(SeqCst), limits: open.limits.each_ref().map(|limit| limit.load(SeqCst)), owner: 0, news: open.news(), pump: None, rest: vec![] });
        let (kind, rest) = match &open.what {
            What::File(handle) => { let mut rest = vec![]; (self.handle(*handle) as u64).put(&mut rest); (FILE, rest) }
            What::Socket(socket) => (SOCKET, socket.give(self.to)?),
            What::Epoll(epoll) => (EPOLL, epoll.give(self)?),
            What::Object(object) => object.give(self.to).ok_or(-11i64)?,
        };
        // Each process finds the keyboard by itself.
        let has_keyboard = matches!(open.what, What::File(handle) if is_console(handle));
        let pump = open.pump.get().filter(|pump| !has_keyboard && pump.pipe.give(self.to.process, [1, 0])).map(|pump| pump.pipe.id);
        (self.given[at].kind, self.given[at].rest, self.given[at].pump) = (kind, rest, pump);
        // Either of them may lock it later, and then it's locked for both.
        const DISK: u32 = 1;
        if let What::File(handle) = open.what && unsafe { GetFileType(handle) } == DISK { self.given[at].owner = open.owner(); }
        Ok(at as u32)
    }

    pub fn give(mut self, table: &Table, keeps_all: bool) -> Result<Given, i64> {
        let mut numbers = vec![];
        for entry in table {
            numbers.push(match entry { Some((open, closes)) if keeps_all || !closes => Some((self.index(open)?, *closes)), _ => None });
        }
        Ok(Given { numbers, opens: self.given })
    }
}

/// Takes all that over. Returns what belongs to each place in the list, even if no number stands for it.
pub fn receive(given: Given) -> Vec<Open> {
    let (opens, table) = unpack(&given);
    // The loader's own messages go to the same place as the program's.
    const ERRORS: u32 = -12i32 as u32;
    if let Some(Some((open, _))) = table.get(2) && let What::File(handle) = open.what { unsafe { SetStdHandle(ERRORS, handle) }; }
    *RECEIVED.lock().unwrap() = Some(table);
    opens
}

fn unpack(given: &Given) -> (Vec<Open>, Table) {
    let opens: Vec<Open> = given.opens.iter().map(|one| {
        let what = match one.kind {
            FILE => What::File(u64::take(&mut &one.rest[..]) as Handle),
            SOCKET => net::take_over(&one.rest).map_or(What::File(INVALID), What::Socket),
            EPOLL => What::Epoll(Epoll::default()),
            kind => events::receive(kind, &mut &one.rest[..]).map_or(What::File(INVALID), What::Object),
        };
        let pump = OnceLock::new();
        if let Some(pipe) = one.pump.and_then(Shared::open) { let _ = pump.set(End::new(pipe, false)); }
        Arc::new(Description { what, status: one.status.into(), news: one.news.map(AtomicU32::new), pump, list: Mutex::default(), options: one.options.into(), limits: one.limits.map(AtomicU64::new), owner: if one.owner == 0 { OnceLock::new() } else { (one.owner, locks::hold(one.owner).into()).into() }, writer: OnceLock::new(), is_watched: 0.into() })
    }).collect();
    for (one, open) in given.opens.iter().zip(&opens) { if let What::Epoll(epoll) = &open.what { epoll.receive(&mut &one.rest[..], &opens); } }
    let table: Table = given.numbers.iter().map(|n| n.map(|(at, closes)| (opens[at as usize].clone(), closes))).collect();
    (opens, table)
}

/// Open files on their way to another process. They are in the hands of one already, and go from there to whoever asks.
#[derive(Clone)]
pub struct Parcel { pub id: u64, pub keeper: Process, pub wanted_by: Option<Process>, given: Given, anchors: Vec<u64> }
pass!(Parcel { id, keeper, wanted_by, given, anchors });

impl Parcel {
    pub fn pack(opens: &[Open], keeper: Process) -> Result<Parcel, i64> {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        const MAY_GIVE: u32 = 0x40;
        const GONE: i64 = -111;
        let handle = keeper.open_to(MAY_GIVE).ok_or(GONE)?;
        let to = Receiver { handle, process: keeper };
        let (given, anchors) = with_anchors(handle, || {
            let mut giving = Giving::new(&to);
            let numbers = opens.iter().map(|open| {
                // The other process may not have this window.
                let lent = matches!(open.what, What::File(handle) if is_console(handle)).then(terminal::for_others).flatten();
                let lent = lent.map(|side| new_open(What::Object(Box::new(side)), open.status()));
                Ok(Some((giving.index(lent.as_ref().unwrap_or(open))?, false)))
            }).collect::<Result<_, i64>>()?;
            Ok::<Given, i64>(Given { numbers, opens: giving.given })
        });
        unsafe { CloseHandle(handle) };
        Ok(Parcel { id: (std::process::id() as u64) << 32 | COUNT.fetch_add(1, SeqCst) as u64, keeper, wanted_by: None, given: given?, anchors })
    }

    pub fn is_here(&self) -> bool { self.keeper == Process::own() }
    /// Whether no other process has asked for it.
    pub fn is_free(&self) -> bool { self.wanted_by.is_none_or(|process| process == Process::own()) }

    /// Takes the files. Only the process that keeps them can do that, and only once.
    pub fn open(self) -> Vec<Open> {
        let (_, table) = unpack(&self.given);
        for anchor in self.anchors { unsafe { CloseHandle(anchor as Handle) }; }
        table.into_iter().flatten().map(|(open, _)| open).collect()
    }
}

pub fn handle_of(open: &Open) -> Handle { if let What::File(handle) = open.what { handle } else { 0 } }

/// The file that a name stands for.
pub unsafe fn path_of(folder: u64, name: u64) -> Result<PathBuf, i64> { unsafe { path(folder, name) }.map(|name| as_path(&name)) }
pub fn resolve(name: &str) -> Result<PathBuf, i64> {
    let name = std::ffi::CString::new(name).map_err(|_| ENOENT)?;
    unsafe { path_of(HERE, name.as_ptr() as u64) }
}
/// What the link in `/proc/self/fd` says for a number.
pub fn describe_number(number: u64) -> Option<String> {
    let open = find_any(number)?;
    Some(match open.kind() {
        Kind::File | Kind::Folder => { let What::File(handle) = open.what else { return None }; linux_name(&full_name(handle)?) }
        Kind::Stream if matches!(open.what, What::File(handle) if is_console(handle)) => "/dev/pts/0".into(),
        Kind::Stream if let Some(side) = open.object().and_then(|object| object.terminal()) => side.name(),
        Kind::Stream => format!("{}:[{number}]", if matches!(open.what, What::Socket(_)) { "socket" } else { "pipe" }),
        Kind::Device => "/dev/null".into(),
        _ if open.object().is_some_and(|object| object.watches().is_some()) => "anon_inode:inotify".into(),
        _ if open.object().is_some_and(|object| object.ending().is_some()) => "anon_inode:[pidfd]".into(),
        _ => format!("anon_inode:[{number}]"),
    })
}

/// What `/proc/self/fdinfo` says about a number.
pub fn about_number(number: u64) -> Option<String> {
    let open = find_any(number)?;
    let mut at = 0;
    if let What::File(handle) = open.what && open.kind() == Kind::File { unsafe { SetFilePointerEx(handle, 0, &mut at, 1) }; }
    Some(format!("pos:\t{at}\nflags:\t0{:o}\nmnt_id:\t1\nino:\t{number}\n", open.status()))
}

/// The name of an open file, without its folder.
pub fn name_of(open: &Open) -> String {
    let What::File(handle) = open.what else { return String::new() };
    full_name(handle).map_or(String::new(), |name| tree::decode(name.rsplit('\\').next().unwrap_or_default()))
}
pub fn place_of(number: u64) -> Result<PathBuf, i64> {
    let open = find_any(number).ok_or(EBADF)?;
    let What::File(handle) = open.what else { return Err(-13) };
    full_name(handle).map(PathBuf::from).ok_or(-13)
}

/// Tests run side by side, and here all of them share one table. One that closes a number and expects it to stay free
/// has to keep the others out.
#[cfg(test)]
pub fn alone() -> std::sync::MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    TURN.lock().unwrap_or_else(|failed| failed.into_inner())
}

pub fn new_open(what: What, status: u32) -> Open {
    Arc::new(Description { what, status: status.into(), news: Default::default(), pump: OnceLock::new(), list: Mutex::default(), options: 0.into(), limits: Default::default(), owner: OnceLock::new(), writer: OnceLock::new(), is_watched: 0.into() })
}

/// What the number stands for, even if it's only a place.
fn find_any(number: u64) -> Option<Open> { Some(table().lock().unwrap().get(number as u32 as usize)?.as_ref()?.0.clone()) }

pub fn find(number: u64) -> Option<Open> { find_any(number).filter(|o| o.status() & PLACE == 0) }

/// Whether a number is in use, be it only for a place.
pub fn is_taken(number: u64) -> bool { find_any(number).is_some() }

#[derive(PartialEq, Clone, Copy)]
enum Kind { File, Folder, Device, Stream, Other }

impl Description {
    pub fn reads(&self) -> bool { self.status() & (3 | PLACE) != WRITES_ONLY && self.status() & PLACE == 0 }
    pub fn writes(&self) -> bool { self.status() & 3 != 0 }

    fn kind(&self) -> Kind {
        match &self.what {
            What::File(handle) => match unsafe { GetFileType(*handle) } {
                1 => if is_folder(*handle) { Kind::Folder } else { Kind::File },
                2 if !is_console(*handle) => Kind::Device,
                _ => Kind::Stream,
            },
            What::Object(object) if object.terminal().is_some() => Kind::Stream,
            What::Object(object) if object.mode() >> 12 == 2 => Kind::Device,
            What::Object(object) if object.mode() >> 12 == 4 => Kind::Folder,
            What::Object(object) if matches!(object.mode() >> 12, 1 | 0o14) => Kind::Stream,
            What::Socket(_) => Kind::Stream,
            _ => Kind::Other,
        }
    }

    /// Whether something can be read or written at a place in it.
    fn has_places(&self) -> bool { matches!(self.kind(), Kind::File | Kind::Folder | Kind::Device) }

    /// Whether Linux can move its content without the program seeing it. `/dev/null` can't.
    fn is_sendable(&self) -> bool { !matches!(self.kind(), Kind::Folder | Kind::Other) && !(self.kind() == Kind::Device && matches!(self.what, What::File(_))) }

    /// Whether it can be waited for, as with `epoll`. A file is always ready.
    pub fn is_waited_for(&self) -> bool { !self.has_places() }
}

fn is_folder(handle: Handle) -> bool {
    let mut info = FileInfo::default();
    unsafe { GetFileInformationByHandle(handle, &mut info) != 0 && info.attributes & 0x10 != 0 }
}

fn place(open: Open, from: usize, closes: bool) -> i64 {
    if from >= MOST_NUMBERS { return EINVAL; }
    let mut table = table().lock().unwrap();
    let free = (from..table.len()).find(|&i| table[i].is_none()).unwrap_or(table.len().max(from));
    if free >= table.len() { table.resize_with(free + 1, || None); }
    table[free] = Some((open, closes));
    free as i64
}

/// Gives a number to something that came from another process.
pub fn add_open(open: Open, closes: bool) -> i64 { place(open, 0, closes) }

pub fn add(what: What, status: u32, closes: bool) -> i64 { place(new_open(what, status), 0, closes) }

macro_rules! open { ($number:expr) => { match find($number) { Some(open) => open, None => return EBADF } } }
macro_rules! any { ($number:expr) => { match find_any($number) { Some(open) => open, None => return EBADF } } }
macro_rules! handle { ($open:expr) => { match $open.what { What::File(handle) => handle, _ => return EINVAL } } }

/// Another thread ended the call, as there is a signal. No program sees this.
const INTERRUPTED: i64 = -513;

fn error() -> i64 {
    match unsafe { GetLastError() } {
        2 | 3 | 53 | 123 | 161 | 206 => -2,
        5 | 19 | 32 | 33 => -13,
        1921 => -40,
        6 => EBADF,
        8 | 14 => -12,
        80 | 183 => -17,
        87 | 131 => -22,
        109 | 232 | 233 => -32,
        112 => -28,
        145 => -39,
        267 => -20,
        998 => -14,
        995 => INTERRUPTED,
        // It's mapped into memory.
        1224 => -26,
        _ => -5,
    }
}

fn result(ok: i32) -> i64 { if ok != 0 { 0 } else { error() } }

fn most(size: u64) -> u32 { size.min(0x7fff_f000) as u32 }

pub fn is_console(handle: Handle) -> bool { unsafe { GetConsoleMode(handle, &mut 0) != 0 } }

pub fn read_handle(handle: Handle, to: &mut [u8]) -> i64 {
    let mut done = 0;
    let may_wait = unsafe { GetFileType(handle) } != 1;
    loop {
        if may_wait && signals::interrupts() { return signals::RESTARTS; }
        let Some(_waits) = (if may_wait { signals::waiting_for_windows().map(Some) } else { Some(None) }) else { continue };
        if unsafe { ReadFile(handle, to.as_mut_ptr(), most(to.len() as u64), &mut done, std::ptr::null_mut()) } != 0 { return done as i64; }
        match error() { -32 => return 0, INTERRUPTED => {} error => return error } // The other end of a pipe closed.
    }
}

pub unsafe fn read(number: u64, to: u64, size: u64) -> i64 {
    let open = open!(number);
    if !open.reads() { return EBADF; }
    let to_slice = || unsafe { std::slice::from_raw_parts_mut(if size == 0 { std::ptr::dangling_mut() } else { to as *mut u8 }, size as usize) };
    let waits = open.status() & NONBLOCKING == 0;
    match &open.what {
        What::File(handle) => match open.pump(!waits) {
            Some(pump) if is_console(*handle) => terminal::read(pump, to_slice(), waits),
            Some(pump) => events::read(pump, to_slice(), waits),
            None => match read_handle(*handle, to_slice()) { 0.. if size == 0 && is_folder(*handle) => EISDIR, error if error < 0 && is_folder(*handle) => EISDIR, done => done },
        },
        What::Socket(_) if size == 0 => 0,
        What::Socket(_) => unsafe { net::receive_from(number, to, size, 0, 0, 0) },
        What::Object(object) => events::read(&**object, to_slice(), if waits { open.waits(false) } else { events::Waits::Never }),
        What::Epoll(_) => EINVAL,
    }
}

/// Whether a program hears of it by a signal when nobody reads what it writes there.
pub fn signals_end(number: u64) -> bool {
    find(number).is_some_and(|open| match &open.what {
        What::Socket(socket) => !socket.is_datagram,
        What::Object(object) => object.pair().is_none_or(|pair| pair.kind() == crate::pipes::Kind::Stream),
        _ => true,
    })
}

pub unsafe fn write(number: u64, from: u64, size: u64) -> i64 {
    let open = open!(number);
    if !open.writes() { return EBADF; }
    let status = open.status();
    let handle = match &open.what {
        What::File(handle) => *handle,
        What::Socket(_) => return unsafe { net::send_to(number, from, size, 0, 0, 0) },
        What::Object(object) => {
            let from = if size == 0 { &[] } else { unsafe { std::slice::from_raw_parts(from as *const u8, size as usize) } };
            return events::write(&**object, from, if status & NONBLOCKING == 0 { open.waits(true) } else { events::Waits::Never });
        }
        What::Epoll(_) => return EINVAL,
    };
    let size = match may_write(&open, None, size) { Ok(size) => size, Err(error) => return error };
    let (mut done, mut end) = (0, Overlapped { offset: u64::MAX, ..Default::default() });
    let at = if status & APPENDS != 0 { &mut end as *mut _ } else { std::ptr::null_mut() };
    let may_wait = unsafe { GetFileType(handle) } != 1;
    if may_wait { terminal::settle(); }
    loop {
        if may_wait && signals::interrupts() { return signals::RESTARTS; }
        let Some(_waits) = (if may_wait { signals::waiting_for_windows().map(Some) } else { Some(None) }) else { continue };
        if unsafe { WriteFile(handle, from as *const u8, most(size), &mut done, at) } != 0 {
            if !may_wait && done > 0 { open.has_changed(); }
            return done as i64;
        }
        match error() { INTERRUPTED if done > 0 => return done as i64, INTERRUPTED => {} error => return error }
    }
}

/// Windows moves the file's position even for these, so it is put back.
unsafe fn in_place(number: u64, run: impl FnOnce(Handle) -> i64) -> i64 {
    let open = open!(number);
    let What::File(handle) = open.what else { return ESPIPE };
    let mut before = 0;
    unsafe {
        if GetFileType(handle) != 1 || SetFilePointerEx(handle, 0, &mut before, 1) == 0 { return ESPIPE; }
        let result = run(handle);
        SetFilePointerEx(handle, before, std::ptr::null_mut(), 0);
        result
    }
}

pub unsafe fn read_at(number: u64, to: u64, size: u64, offset: u64) -> i64 {
    let (mut done, mut at) = (0, Overlapped { offset, ..Default::default() });
    if offset > i64::MAX as u64 { return EINVAL; }
    let open = open!(number);
    match open.kind() {
        _ if !open.has_places() => return ESPIPE,
        _ if !open.reads() => return EBADF,
        Kind::Folder => return EISDIR,
        Kind::Device => return unsafe { read(number, to, size) },
        _ => {}
    }
    unsafe {
        in_place(number, |handle| {
            if ReadFile(handle, to as *mut u8, most(size), &mut done, &mut at) != 0 { return done as i64; }
            if GetLastError() == 38 { 0 } else { error() }
        })
    }
}

pub unsafe fn write_at(number: u64, from: u64, size: u64, offset: u64) -> i64 {
    if offset > i64::MAX as u64 { return EINVAL; }
    let open = open!(number);
    match open.kind() {
        _ if !open.has_places() => return ESPIPE,
        _ if !open.writes() => return EBADF,
        Kind::Device => return unsafe { write(number, from, size) },
        _ => {}
    }
    let size = match may_write(&open, Some(offset), size) { Ok(size) => size, Err(error) => return error };
    // As on Linux, a file that appends does so here too.
    let offset = if open.status() & APPENDS != 0 { u64::MAX } else { offset };
    let (mut done, mut at) = (0, Overlapped { offset, ..Default::default() });
    let result = unsafe { in_place(number, |handle| if WriteFile(handle, from as *const u8, most(size), &mut done, &mut at) != 0 { done as i64 } else { error() }) };
    if result > 0 { open.has_changed(); }
    result
}

unsafe fn parts(list: u64, count: u64) -> Result<Vec<[u64; 2]>, i64> {
    if count > 1024 { return Err(EINVAL); }
    let parts: Vec<[u64; 2]> = (0..count).map(|index| unsafe { get(list + 16 * index) }).collect();
    if parts.iter().any(|p| p[1] > i64::MAX as u64) { Err(EINVAL) } else { Ok(parts) }
}

/// Runs something for each part until one isn't done whole.
fn one_by_one(parts: &[[u64; 2]], skips_empty: bool, mut each: impl FnMut(u64, u64, u64) -> i64) -> i64 {
    let mut total = 0;
    for &[at, size] in parts {
        if size == 0 && skips_empty { continue; }
        let done = each(at, size, total as u64);
        if done < 0 { return if total > 0 { total } else { done }; }
        total += done;
        if (done as u64) < size { break; }
    }
    total
}

/// `readv`. All but files take the parts as one, which matters where messages stay apart or where a call waits.
pub unsafe fn read_parts(number: u64, list: u64, count: u64) -> i64 {
    let open = open!(number);
    if !open.reads() { return EBADF; }
    unsafe {
        let parts = match parts(list, count) { Ok(parts) => parts, Err(error) => return error };
        let size: u64 = parts.iter().map(|p| p[1]).sum();
        if size == 0 { return 0; }
        if open.has_places() { return one_by_one(&parts, true, |at, size, _| read(number, at, size)); }
        let mut all = vec![0u8; size.min(1 << 20) as usize];
        let got = read(number, all.as_mut_ptr() as u64, all.len() as u64);
        let mut left = &all[..got.max(0) as usize];
        for [at, size] in parts {
            let (part, rest) = left.split_at(left.len().min(size as usize));
            std::ptr::copy_nonoverlapping(part.as_ptr(), at as *mut u8, part.len());
            left = rest;
        }
        got
    }
}

/// `writev`.
pub unsafe fn write_parts(number: u64, list: u64, count: u64) -> i64 {
    let open = open!(number);
    if !open.writes() { return EBADF; }
    unsafe {
        let parts = match parts(list, count) { Ok(parts) => parts, Err(error) => return error };
        let size: u64 = parts.iter().map(|p| p[1]).sum();
        if size == 0 { return 0; }
        if open.has_places() || open.kind() == Kind::Other || size > 1 << 20 { return one_by_one(&parts, open.kind() != Kind::Other, |at, size, _| write(number, at, size)); }
        let mut all = Vec::with_capacity(size as usize);
        for [at, size] in parts { if size > 0 { all.extend_from_slice(std::slice::from_raw_parts(at as *const u8, size as usize)); } }
        write(number, all.as_ptr() as u64, size)
    }
}

/// `preadv` and `pwritev`.
pub unsafe fn parts_at(number: u64, list: u64, count: u64, offset: u64, run: unsafe fn(u64, u64, u64, u64) -> i64) -> i64 {
    if offset > i64::MAX as u64 { return EINVAL; }
    let _ = open!(number);
    match unsafe { parts(list, count) } { Ok(parts) => one_by_one(&parts, true, |at, size, done| unsafe { run(number, at, size, offset + done) }), Err(error) => error }
}

/// `/c/Users` is `C:\Users`, and `/tmp` is the user's folder for temporary files. Windows paths and relative ones
/// work as they are. A relative one starts at `folder`.
unsafe fn path(folder: u64, at: u64) -> Result<Vec<u16>, i64> { unsafe { checked_path(folder, at, true) } }

/// The same, but a link at the end stands for itself.
unsafe fn own_path(folder: u64, at: u64) -> Result<Vec<u16>, i64> { unsafe { checked_path(folder, at, false) } }

unsafe fn checked_path(folder: u64, at: u64, follows: bool) -> Result<Vec<u16>, i64> {
    unsafe {
        let name = find_path(folder, at, follows)?;
        if ending(at).1 && exists(&name) == Some(false) { return Err(ENOTDIR); }
        Ok(name)
    }
}

/// The same for what may not exist yet, where a slash at the end says nothing.
unsafe fn plain_path(folder: u64, at: u64) -> Result<Vec<u16>, i64> { unsafe { find_path(folder, at, false) } }

/// The name with its first part replaced, if that is one of the links in `/proc/self` to a file or folder. Such a link
/// at the end only counts if that is to be followed.
fn behind_own_link(text: &str, follows: bool) -> std::borrow::Cow<'_, str> {
    let found = || {
        let what = text.strip_prefix("/proc/")?.split_once('/')?.1;
        let size = text.len() - what.len() + if what.starts_with("fd/") { 3 + what[3..].find('/').unwrap_or(what.len() - 3) } else { what.find('/').filter(|_| what.starts_with("cwd/") || what.starts_with("root/"))? };
        let (link, rest) = text.split_at(size);
        if rest.is_empty() && !follows { return None; }
        let to = proc::link(link).filter(|to| to.starts_with('/') && !to.starts_with("/dev/"))?;
        Some(format!("{}{rest}", to.trim_end_matches('/')))
    };
    found().map_or(text.into(), |name| if name.is_empty() { "/".into() } else { name.into() })
}

unsafe fn find_path(folder: u64, at: u64, follows: bool) -> Result<Vec<u16>, i64> {
    if at == 0 { return Err(-14); }
    let text = unsafe { CStr::from_ptr(at as *const _) }.to_str().map_err(|_| ENOENT)?;
    if text.is_empty() { return Err(ENOENT); }
    // C's `realpath` takes `C:/a` for the name of something in the current folder. No such folder can exist.
    let drive = (0..text.len()).rev().find(|&at| matches!(&text.as_bytes()[at..], [b'/', drive, b':'] | [b'/', drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic()));
    let text = drive.map_or(text, |at| &text[at + 1..]);
    let text = &*behind_own_link(text, follows);
    let bytes = text.as_bytes();
    // In a tree, names may have what Windows doesn't allow. Elsewhere, `\` is more likely a part of a Windows path.
    let coded = |place: &str| if tree::has(place) { tree::encode_path(text) } else if tree::root().is_some() { tree::encode_path(&text.replace('\\', "/")) } else { text.to_string() };
    let is_whole = matches!(bytes, [drive, b':', ..] if drive.is_ascii_alphabetic() && (tree::root().is_none() || matches!(bytes.get(2), None | Some(b'/' | b'\\'))));
    let text = match bytes {
        b"/dev/null" => "NUL".to_string(),
        b"/proc/self/exe" => system::program(),
        [b'/', b'/', ..] if tree::root().is_none() => text.to_string(),
        [b'/', ..] => tree::absolute(text),
        [b'\\', ..] if tree::root().is_none() => text.to_string(),
        _ if is_whole => text.to_string(),
        _ if folder as i32 == HERE as i32 => match family::acting().and_then(|child| child.folder.lock().unwrap().clone()) {
            Some(own) => { let own = own.to_string_lossy(); format!("{own}\\{}", coded(&own)) }
            None if tree::root().is_some() => { let own = std::env::current_dir().map_or(String::new(), |d| d.to_string_lossy().into_owned()); format!("{}\\{}", own.trim_end_matches('\\'), coded(&own)) }
            None => text.to_string(),
        },
        _ => {
            let open = find_any(folder).ok_or(EBADF)?;
            let What::File(handle) = open.what else { return Err(ENOTDIR) };
            if open.kind() != Kind::Folder { return Err(ENOTDIR); }
            // A folder that was deleted while it's open has a name like this.
            let full = full_name(handle).filter(|full| !full.contains(r"\$Extend\$Deleted\")).ok_or(ENOENT)?;
            let full = full.strip_prefix(r"\\?\").filter(|f| f.as_bytes().get(1) == Some(&b':')).unwrap_or(&full);
            format!("{}\\{}", full.trim_end_matches('\\'), coded(full))
        }
    };
    let mut text = text.replace('/', "\\");
    while text.len() > 1 && text.ends_with('\\') && !text.ends_with(":\\") { text.pop(); }
    // Windows takes `a\..` for nothing at all, even if there is no `a`. In a tree, `follow` looks at each part.
    if !tree::has(&text) {
        for (at, _) in text.match_indices("\\..").filter(|(at, _)| matches!(text.as_bytes().get(at + 3), None | Some(b'\\'))) {
            let before: Vec<u16> = text[..at].encode_utf16().chain([0]).collect();
            match exists(&before) { Some(true) => {} Some(false) if tree::link_of(&text[..at]).is_some() => {} Some(false) => return Err(ENOTDIR), None if at == 0 => {} None => return Err(missing(&before)) }
        }
    }
    let text = if text == "NUL" { text } else { tree::follow(text, follows || unsafe { ending(at) }.1)? };
    let name: Vec<u16> = text.encode_utf16().chain([0]).collect();
    let length = name.len() + std::env::current_dir().map_or(0, |d| d.as_os_str().len());
    Ok(if length < 240 || text.starts_with("\\\\") || text == "NUL" { name } else { long_path(&name).unwrap_or(name) })
}

/// What a symbolic link says, if this is one, in Linux's form.
fn link_at(name: &[u16]) -> Option<String> {
    let path = as_path(name);
    tree::link_of(&path.to_string_lossy()).or_else(|| std::fs::read_link(&path).ok().map(|target| linux_name(&target.to_string_lossy())))
}

/// The last part of a name as the program wrote it, and whether a slash follows.
unsafe fn ending<'a>(at: u64) -> (&'a [u8], bool) {
    let text = unsafe { CStr::from_ptr(at as *const _) }.to_bytes();
    let end = text.iter().rposition(|&b| b != b'/').map_or(0, |at| at + 1);
    (text[..end].rsplit(|&b| b == b'/').next().unwrap_or(b""), end < text.len())
}

/// Whether a name ends in `.` or `..`, which many calls refuse.
unsafe fn ends_in_dots(at: u64) -> bool { matches!(unsafe { ending(at) }.0, b"." | b"..") }

/// Whether something has this name, and whether it's a folder.
fn exists(name: &[u16]) -> Option<bool> { Some(unsafe { GetFileAttributesW(name.as_ptr()) }).filter(|&a| a != u32::MAX).map(|a| a & 0x10 != 0) }

fn name_error(name: &[u16]) -> i64 { match error() { ENOENT => missing(name), other => other } }

/// Windows only says that a name leads nowhere. Linux tells apart whether a file stands where a folder should, and
/// whether a part of the name is longer than any can be.
fn missing(name: &[u16]) -> i64 {
    let (mut path, mut is_long) = (as_path(name), false);
    loop {
        is_long = match path.file_name() { Some(last) => last.encode_wide().count() > 255, None => is_long };
        if !path.pop() || path.as_os_str().is_empty() { break; }
        if let Ok(found) = path.metadata() { if !found.is_dir() { return ENOTDIR; } break; }
    }
    if is_long { -36 } else { ENOENT }
}

/// What is wrong with the folder that a name is in, if something is.
fn folder_error(name: &[u16]) -> Option<i64> {
    let folder = as_path(name).parent().filter(|p| !p.as_os_str().is_empty())?.to_path_buf();
    let folder: Vec<u16> = folder.into_os_string().encode_wide().chain([0]).collect();
    match exists(&folder) { Some(true) => None, Some(false) => Some(ENOTDIR), None => Some(missing(&folder)) }
}

/// A file that Linux has in `/dev`. None of them can be changed by a program that has no special rights.
unsafe fn is_device(at: u64) -> bool { at != 0 && unsafe { CStr::from_ptr(at as *const _) }.to_str().is_ok_and(|name| proc::device(name).is_some()) }

/// The numbers of all open files.
pub fn numbers() -> Vec<usize> { table().lock().unwrap().iter().enumerate().filter(|(_, entry)| entry.is_some()).map(|(n, _)| n).collect() }

/// A folder that only Linux has.
struct OwnFolder(String);
impl Object for OwnFolder {
    fn folder(&self) -> Option<&str> { Some(&self.0) }
    fn read(&self, _to: &mut [u8]) -> Option<i64> { Some(EISDIR) }
    fn ready(&self) -> u32 { events::IN | events::OUT }
    fn turn(&self) -> &events::Turn { static NEVER: events::Turn = events::Turn::new(); &NEVER }
    fn news(&self) -> [u32; 2] { [0; 2] }
    fn mode(&self) -> u32 { 0o040555 }
}

/// What `stat` says of a file that only Linux has.
unsafe fn describe_own(at: u64, to: u64, follows: bool) -> Option<i64> {
    let name = if at == 0 { return None } else { unsafe { CStr::from_ptr(at as *const _) }.to_str().ok()? };
    unsafe {
        if let Some((mode, place)) = proc::device(name) { describe_device(mode, place, to); return Some(0); }
        let link = proc::link(name);
        if !follows && let Some(link) = link { describe_as(0o120777, 7, link.len() as u64, to); return Some(0); }
        if proc::folder(name).is_some() { describe_as(0o040555, 8, 0, to); return Some(0); }
        // Such a link leads to the open file itself, even if that has no name any more.
        let number = proc::number_in(name)?;
        Some(if find_any(number).is_some() { fstat(number, to) } else { ENOENT })
    }
}

/// What tells devices apart: the number of the file, and what Linux calls the device.
unsafe fn describe_device(mode: u32, [index, device]: [u64; 2], to: u64) {
    const FOLDER_OF_DEVICES: u64 = 5;
    unsafe {
        describe_as(mode, index, 0, to);
        put(to, FOLDER_OF_DEVICES);
        put(to + 40, device);
    }
}

/// The text of a file that only Linux has.
unsafe fn text_of(at: u64) -> Option<Vec<u8>> { if at == 0 { None } else { unsafe { CStr::from_ptr(at as *const _) }.to_str().ok().and_then(proc::text) } }

fn as_path(name: &[u16]) -> PathBuf { OsString::from_wide(&name[..name.len() - 1]).into() }

/// Where an open file or folder is now.
pub fn full_name(handle: Handle) -> Option<String> {
    let mut name = vec![0u16; 32768];
    let length = unsafe { GetFinalPathNameByHandleW(handle, name.as_mut_ptr(), name.len() as u32, 0) } as usize;
    if length == 0 || length >= name.len() { None } else { String::from_utf16(&name[..length]).ok() }
}

/// Windows only takes paths over 260 characters in this form.
fn long_path(name: &[u16]) -> Option<Vec<u16>> {
    let mut full = vec![0; 32768];
    let length = unsafe { GetFullPathNameW(name.as_ptr(), full.len() as u32, full.as_mut_ptr(), std::ptr::null_mut()) } as usize;
    if length == 0 || length >= full.len() { return None; }
    Some("\\\\?\\".encode_utf16().chain(full[..length].iter().copied()).chain([0]).collect())
}

macro_rules! path { ($folder:expr, $at:expr) => { match path($folder, $at) { Ok(path) => path, Err(error) => return error } } }
macro_rules! own_path { ($folder:expr, $at:expr) => { match own_path($folder, $at) { Ok(path) => path, Err(error) => return error } } }
macro_rules! plain_path { ($folder:expr, $at:expr) => { match plain_path($folder, $at) { Ok(path) => path, Err(error) => return error } } }

const OWN_FOLDERS: [&str; 4] = ["/proc", "/dev", "/dev/pts", ""];
/// Which of these is the current folder, counted from 2. 1 is none, and 0 that nobody has looked yet.
static OWN_HERE: AtomicU32 = AtomicU32::new(0);

fn own_folder_here() -> Option<&'static str> {
    tree::root()?;
    let which = |folder: &std::path::Path| { let name = linux_name(&folder.to_string_lossy()); OWN_FOLDERS.iter().position(|own| *own == name.trim_end_matches('/')).map_or(1, |at| at as u32 + 2) };
    let now = match (family::acting(), OWN_HERE.load(SeqCst)) {
        (Some(child), _) if let Some(folder) = &*child.folder.lock().unwrap() => which(folder),
        (_, 0) => { let now = which(&std::env::current_dir().ok()?); OWN_HERE.store(now, SeqCst); now }
        (_, known) => known,
    };
    OWN_FOLDERS.get((now as usize).wrapping_sub(2)).copied()
}

/// The whole name of something in a folder that only Linux has, if the folder is open and the name begins there.
unsafe fn in_own_folder(folder: u64, name: u64) -> Option<std::ffi::CString> {
    if name == 0 || matches!(unsafe { get::<u8>(name) }, b'/' | 0) { return None; }
    let text = unsafe { CStr::from_ptr(name as *const _) }.to_str().ok()?;
    if folder == HERE { return std::ffi::CString::new(format!("{}/{text}", own_folder_here()?)).ok(); }
    let open = find_any(folder)?;
    let place = match open.options.load(SeqCst) { n if n & IS_DEV != 0 => "/dev", n if n & IS_PTS != 0 => "/dev/pts", _ => open.object()?.folder()? };
    std::ffi::CString::new(format!("{place}/{text}")).ok()
}

pub unsafe fn open(folder: u64, name: u64, flags: u64) -> i64 { unsafe { open_new(folder, name, flags, 0o666) } }

/// `open`, with the permissions for the file if this makes a new one.
pub unsafe fn open_new(folder: u64, name: u64, flags: u64, mode: u64) -> i64 {
    const SHARE_ALL: u32 = 7;
    const ALLOW_FOLDERS: u32 = 0x0200_0000;
    const ONLY_FOLDERS: u64 = 0o20_0000;
    const NOT_THROUGH_LINKS: u64 = 0o40_0000;
    const NAMELESS: u64 = 0o2000_0000;
    /// These are for opening only, and nobody asks for them later.
    const PASSING: u64 = 0o1700 | CLOSES_ON_EXEC;
    const ALREADY_EXISTS: u32 = 183;
    let is_place = flags & PLACE as u64 != 0;
    let flags = if is_place { flags & (PLACE as u64 | ONLY_FOLDERS | NOT_THROUGH_LINKS | CLOSES_ON_EXEC) } else { flags };
    let (creates, fresh, empties, wants_folder) = (flags & 0o100 != 0, flags & 0o200 != 0, flags & 0o1000 != 0, flags & ONLY_FOLDERS != 0);
    if flags & NAMELESS != 0 { return -95; }
    if creates && wants_folder { return EINVAL; }
    unsafe {
        let status = (flags & !PASSING) as u32 | LARGE;
        let closes = flags & CLOSES_ON_EXEC != 0;
        if name == 0 { return -14; }
        let whole = in_own_folder(folder, name);
        let name = whole.as_ref().map_or(name, |whole| whole.as_ptr() as u64);
        if let Ok(text) = CStr::from_ptr(name as *const _).to_str() {
            let (own, device) = (proc::text(text), system::device(text));
            if own.is_some() || device.is_some() || is_device(name) {
                if creates && fresh { return EEXIST; }
                if wants_folder { return ENOTDIR; }
                if own.is_some() && flags & 3 != 0 && tree::root().is_none() { return -13; }
            }
            if let Some(text) = own.filter(|_| flags & 3 == 0) { return passing(&text, 0, closes); }
            if let Some(device) = device { return add(What::Object(device), status, closes); }
            const NO_SUCH_DEVICE: i64 = -6;
            if matches!(text, "/dev/ptmx" | "/dev/pts/ptmx") { return ptys::make().map_or(-28, |side| add(What::Object(Box::new(side)), status, closes)); }
            let number = match (text, ptys::own()) {
                ("/dev/tty", ptys::WINDOW_OF_WINDOWS) | ("/dev/pts/0", _) => return terminal::open().map_or(NO_SUCH_DEVICE, |handle| add(What::File(handle), status, closes)),
                ("/dev/tty", ptys::NONE) => return NO_SUCH_DEVICE,
                ("/dev/tty", own) => Some(own - 1),
                _ => ptys::number_in(text),
            };
            if let Some(number) = number {
                const STAYS_WITHOUT: u64 = 0o400;
                let side = match ptys::open(number) { Ok(side) => side, Err(error) => return error };
                // The first terminal that the leader of a session opens is the session's.
                if flags & STAYS_WITHOUT == 0 && ptys::own() == ptys::NONE { side.become_own(); }
                return add(What::Object(Box::new(side)), status, closes);
            }
            if proc::folder(text).is_some() { return if flags & 3 != 0 { EISDIR } else { add(What::Object(Box::new(OwnFolder(text.trim_end_matches('/').into()))), status, closes) }; }
            if let Some(number) = proc::number_in(text) {
                let Some(open) = find_any(number) else { return ENOENT };
                if open.status() & PLACE == 0 || is_place { return place(open, 0, closes); }
                // What only names a place is opened there now.
                let What::File(handle) = open.what else { return -40 };
                let Some(name) = full_name(handle).and_then(|name| std::ffi::CString::new(linux_name(&name)).ok()) else { return ENOENT };
                return open_new(HERE, name.as_ptr() as u64, flags & !NOT_THROUGH_LINKS, mode);
            }
        }
        let is_link_itself = flags & NOT_THROUGH_LINKS != 0 || creates && fresh;
        let (at, name) = (name, if creates { match find_path(folder, name, !is_link_itself) { Ok(path) => path, Err(error) => return error } } else if is_link_itself { own_path!(folder, name) } else { path!(folder, name) });
        if creates && (ending(at).1 || ends_in_dots(at)) { return folder_error(&name).unwrap_or(if fresh && !ending(at).1 { EEXIST } else { EISDIR }); }
        let is_link = is_link_itself && link_at(&name).is_some();
        if is_link && !is_place { return if creates && fresh { EEXIST } else if flags & 0o200000 != 0 { ENOTDIR } else { -40 }; }
        // Linux also empties a file that is only opened for reading.
        const MAY_SEE_MODE: u32 = 8;
        let access = match flags & 3 { _ if is_place => MAY_SEE_MODE | 0x80, 0 if !empties => 0x8000_0000, 1 => 0x4000_0000 | MAY_SEE_MODE, _ => 0xc000_0000 };
        // A file that should have been a folder is refused below, and mustn't be emptied before.
        let how = match (creates, fresh, empties) { _ if is_device(at) || wants_folder => 3, (true, true, _) => 1, (true, _, true) => 2, (true, ..) => 4, (_, _, true) => 5, _ => 3 };
        SetLastError(0);
        let handle = CreateFileW(name.as_ptr(), access, SHARE_ALL, std::ptr::null(), how, if is_link { ITSELF } else { ALLOW_FOLDERS }, 0);
        let is_new = creates && GetLastError() != ALREADY_EXISTS;
        if handle == INVALID {
            if let Some(Special { kind, id, .. }) = special(&name) {
                const NOBODY_CAN: i64 = -6;
                if creates && fresh { return EEXIST; }
                if wants_folder { return ENOTDIR; }
                if kind != NAMED_PIPE { return NOBODY_CAN; }
                let (reads, writes) = (flags & 3 != 1, flags & 3 != 0);
                return match pipes::open_named(id, reads, writes, status & NONBLOCKING == 0) {
                    Ok((Some(reader), Some(writer))) => add(What::Object(Box::new(pipes::BothEnds(reader, writer))), status, closes),
                    Ok((one, other)) => one.or(other).map_or(EINVAL, |end| add(What::Object(Box::new(end)), status, closes)),
                    Err(error) => error,
                };
            }
            let error = name_error(&name);
            let is_written = creates || flags & 3 != 0 || empties;
            return if !(creates && fresh) && is_written && exists(&name) == Some(true) { EISDIR } else { error };
        }
        if wants_folder || creates || empties || flags & 3 != 0 {
            let is_folder = is_folder(handle);
            if is_folder && flags & 3 != 0 || is_folder && (creates || empties) || !is_folder && wants_folder {
                CloseHandle(handle);
                return if is_folder { EISDIR } else { ENOTDIR };
            }
        }
        let mode = new_mode(mode);
        if is_new && mode != 0o644 { tree::set_mode(handle, 0o100000, mode); }
        if is_new && let Some(maker) = system::maker() { tree::set_owner_of(&name, maker, false); }
        let open = new_open(What::File(handle), status);
        match CStr::from_ptr(at as *const _).to_bytes() { b"/dev" | b"/dev/" => open.options.store(IS_DEV, SeqCst), b"/dev/pts" | b"/dev/pts/" => open.options.store(IS_PTS, SeqCst), _ => {} }
        add_open(open, closes)
    }
}

/// The permissions of something new.
fn new_mode(wanted: u64) -> u32 { wanted as u32 & 0o7777 & !crate::calls::UMASK.load(SeqCst) }

/// Shells look for a program in each folder of `PATH`, and only Windows says `.exe`.
fn program_of_windows(name: &[u16]) -> Option<PathBuf> {
    static FOLDERS: LazyLock<Vec<PathBuf>> = LazyLock::new(|| std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).filter(|p| p.is_absolute()).collect());
    // Whoever asks still needs to know why the name itself led nowhere.
    let why = unsafe { GetLastError() };
    let name = as_path(name);
    let is_in_path = name.extension().is_none() && name.parent().is_some_and(|folder| FOLDERS.iter().any(|f| f.as_os_str().eq_ignore_ascii_case(folder)));
    let found = is_in_path.then(|| ["exe", "cmd", "bat", "com"].iter().map(|ending| name.with_extension(ending)).find(|p| p.is_file())).flatten();
    unsafe { SetLastError(why) };
    found
}

/// Whether Windows can run a file with this name. Shells only start what has the permission for it.
fn is_for_windows(name: &[u16]) -> bool { as_path(name).extension().is_some_and(|ending| ["exe", "cmd", "bat", "com"].iter().any(|e| ending.eq_ignore_ascii_case(e))) }

/// What WSL puts on a file that stands for a pipe with a name, or for a socket. Windows refuses to open such a file in
/// the usual way.
const NAMED_PIPE: u32 = 0x8000_0024;
const NAMED_SOCKET: u32 = 0x8000_0023;
pub const ITSELF: u32 = 0x0220_0000;

/// A file that stands for something else, with a number for it that is the same in all processes.
struct Special { kind: u32, id: u64, mode: u32 }

/// What kept a file from being opened, if it's one of those.
fn special(name: &[u16]) -> Option<Special> {
    const CANT_ACCESS: u32 = 1920;
    const MAY_SEE_MODE: u32 = 0x88;
    if unsafe { GetLastError() } != CANT_ACCESS { return None; }
    unsafe {
        let handle = CreateFileW(name.as_ptr(), MAY_SEE_MODE, 7, std::ptr::null(), 3, ITSELF, 0);
        let (mut tag, mut info) = ([0u32; 2], FileInfo::default());
        const ATTRIBUTES_AND_TAG: i32 = 9;
        let is_known = GetFileInformationByHandleEx(handle, ATTRIBUTES_AND_TAG, tag.as_mut_ptr().cast(), 8) != 0 && GetFileInformationByHandle(handle, &mut info) != 0;
        let (type_bits, usual) = match tag[1] { NAMED_PIPE => (0o010000, 0o644), NAMED_SOCKET => (0o140000, 0o755), _ => (0, 0) };
        let mode = type_bits | tree::about(handle).0.unwrap_or(usual);
        CloseHandle(handle);
        SetLastError(CANT_ACCESS);
        // The numbers of processes, which other names start with, are smaller.
        let id = 1 << 63 | ((info.volume as u64) << 48 ^ (info.index_high as u64) << 32 ^ info.index_low as u64) & !(1 << 63);
        (is_known && type_bits != 0).then_some(Special { kind: tag[1], id, mode })
    }
}

/// `mknod`, for files, for pipes with a name, and for sockets. Devices need special rights.
pub unsafe fn make_node(folder: u64, name: u64, mode: u64) -> i64 {
    match mode >> 12 & 15 {
        0 | 8 => { let number = unsafe { open(folder, name, 0o301) }; if number < 0 { number } else { close(number as u64); 0 } }
        1 => unsafe { make_special(folder, name, NAMED_PIPE, mode) },
        12 => unsafe { make_special(folder, name, NAMED_SOCKET, mode) },
        _ => -1,
    }
}

unsafe fn make_special(folder: u64, name: u64, kind: u32, mode: u64) -> i64 {
    const SET_REPARSE_POINT: u32 = 0x9_00a4;
    unsafe {
        let (at, name) = (name, plain_path!(folder, name));
        if ending(at).1 { return if exists(&name).is_some() { EEXIST } else { ENOENT }; }
        let handle = CreateFileW(name.as_ptr(), 0x4001_0000, 7, std::ptr::null(), 1, ITSELF, 0);
        if handle == INVALID { return name_error(&name); }
        tree::set_mode(handle, if kind == NAMED_PIPE { 0o010000 } else { 0o140000 }, new_mode(mode));
        let result = result(DeviceIoControl(handle, SET_REPARSE_POINT, [kind, 0].as_ptr().cast(), 8, std::ptr::null_mut(), 0, &mut 0, std::ptr::null_mut()));
        CloseHandle(handle);
        if result < 0 { DeleteFileW(name.as_ptr()); } else if let Some(maker) = system::maker() { tree::set_owner_of(&name, maker, true); }
        result
    }
}

/// Makes the file that stands for a socket. Returns the number that `find_socket` finds it by.
pub fn make_socket(name: &[u8]) -> Result<u64, i64> {
    const ANYBODY: u64 = 0o140777;
    let text = std::ffi::CString::new(name).map_err(|_| EINVAL)?;
    match unsafe { make_node(HERE, text.as_ptr() as u64, ANYBODY) } { 0 => find_socket(name), error => Err(error) }
}

pub fn find_socket(name: &[u8]) -> Result<u64, i64> {
    const NOBODY_LISTENS: i64 = -111;
    let text = std::ffi::CString::new(name).map_err(|_| EINVAL)?;
    unsafe {
        let name = path(HERE, text.as_ptr() as u64)?;
        let handle = CreateFileW(name.as_ptr(), 0x80, 7, std::ptr::null(), 3, 0x0200_0000, 0);
        if handle != INVALID { CloseHandle(handle); return Err(NOBODY_LISTENS); }
        match special(&name) { Some(found) if found.kind == NAMED_SOCKET => Ok(found.id), Some(_) => Err(NOBODY_LISTENS), None => Err(name_error(&name)) }
    }
}

/// For a file that Linux has in memory only. It counts no names for it.
const HAS_NO_NAME: u32 = 1 << 31;
/// The folders of devices, where names may stand for what isn't there.
const IS_DEV: u32 = 1 << 29;
const IS_PTS: u32 = 1 << 30;

/// Opens a file with this text that is gone once it's closed.
pub fn passing(text: &[u8], status: u32, closes: bool) -> i64 {
    let handle = match file_with(text) { Ok(handle) => handle, Err(error) => return error };
    let number = add(What::File(handle), status | LARGE, closes);
    if let Some(open) = find(number as u64) { open.options.store(HAS_NO_NAME, SeqCst); }
    number
}

/// The same for somebody else than the program.
pub fn with_text(text: &[u8]) -> Option<Open> { file_with(text).ok().map(|handle| new_open(What::File(handle), LARGE)) }

fn file_with(text: &[u8]) -> Result<Handle, i64> {
    let folder: Vec<u16> = std::env::temp_dir().into_os_string().encode_wide().chain([0]).collect();
    let mut name = [0u16; 300];
    unsafe {
        if GetTempFileNameW(folder.as_ptr(), [b'r' as u16, b'w' as u16, 0].as_ptr(), 0, name.as_mut_ptr()) == 0 { return Err(error()); }
        // For a short time only, and deleted on closing.
        let handle = CreateFileW(name.as_ptr(), 0xc000_0000, 7, std::ptr::null(), 2, 0x0400_0100, 0);
        if handle == INVALID { return Err(error()); }
        let (mut done, mut now) = (0, 0);
        if WriteFile(handle, text.as_ptr(), text.len() as u32, &mut done, std::ptr::null_mut()) == 0 || SetFilePointerEx(handle, 0, &mut now, 0) == 0 {
            CloseHandle(handle);
            return Err(-5);
        }
        Ok(handle)
    }
}

pub fn close(number: u64) -> i64 { release(number, true) }

/// Closes a number. If only a call here used it, the process keeps its locks on the file.
fn release(number: u64, unlocks: bool) -> i64 {
    let taken = table().lock().unwrap().get_mut(number as u32 as usize).and_then(Option::take);
    let Some((open, _)) = taken else { return EBADF };
    if unlocks { unlock(&open); }
    let others = Arc::strong_count(&open) > 1;
    drop(open);
    // A thread that waits for it may hold it for the moment, and lets it go once it wakes.
    if others { events::changed(); }
    leave_window();
    0
}

/// A program that belongs to no terminal stays when somebody closes the window that it was started in. Windows would
/// end it together with all others there.
pub fn leave_window() {
    static IS_GONE: AtomicBool = AtomicBool::new(false);
    if ptys::own() == ptys::WINDOW_OF_WINDOWS || family::acting().is_some() || IS_GONE.load(SeqCst) { return; }
    if TABLE.lock().unwrap().iter().flatten().any(|(open, _)| matches!(open.what, What::File(handle) if is_console(handle))) { return; }
    IS_GONE.store(true, SeqCst);
    unsafe { FreeConsole() };
}

/// Ends the process's locks on a file that it closes one number of.
fn unlock(open: &Open) { if family::acting().is_none() { locks::forget(|| open.to_lock(), 0); } }

/// `dup`, `dup2` and `dup3`.
pub fn copy_to(number: u64, to: u64, closes: bool) -> i64 {
    if to as u32 as usize >= MOST_NUMBERS { return EBADF; }
    let open = any!(number);
    if number as u32 == to as u32 { return to as i64; }
    let mut table = table().lock().unwrap();
    let to = to as u32 as usize;
    if to >= table.len() { table.resize_with(to + 1, || None); }
    let before = table[to].replace((open, closes));
    drop(table);
    if let Some((before, _)) = &before { unlock(before); }
    drop(before);
    events::changed();
    leave_window();
    to as i64
}

pub fn copy_from(number: u64, from: u64, closes: bool) -> i64 { place(any!(number), from as u32 as usize, closes) }

pub fn close_range(first: u64, last: u64, flags: u64) -> i64 {
    const ONLY_ON_EXEC: u64 = 4;
    if first as u32 > last as u32 || flags & !(ONLY_ON_EXEC | 2) != 0 { return EINVAL; }
    let mut table = table().lock().unwrap();
    let end = table.len().min(last as u32 as usize + 1);
    let range = (first as u32 as usize).min(end)..end;
    if flags & ONLY_ON_EXEC != 0 {
        for entry in table[range].iter_mut().flatten() { entry.1 = true; }
        return 0;
    }
    let closed: Vec<_> = table[range].iter_mut().map(Option::take).collect();
    drop(table);
    closed.iter().flatten().for_each(|entry| unlock(&entry.0));
    drop(closed);
    events::changed();
    0
}

pub unsafe fn seek(number: u64, offset: i64, origin: u32) -> i64 {
    let open = open!(number);
    if origin > 4 { return EINVAL; }
    let handle = match &open.what {
        What::File(handle) => *handle,
        // A pipe and a socket have no position, and the position of the others never moves.
        What::Object(object) => return if matches!(object.mode() >> 12, 1 | 0o14) { ESPIPE } else { 0 },
        What::Socket(_) => return ESPIPE,
        What::Epoll(_) => return 0,
    };
    if offset == 0 && origin == 0 { *open.list.lock().unwrap() = None; }
    let mut now = 0;
    unsafe {
        // Where the next data and the next hole are. Linux lets a system say that a file has no holes.
        if let 3 | 4 = origin && GetFileType(handle) == 1 {
            let mut size = 0;
            if GetFileSizeEx(handle, &mut size) == 0 { return error(); }
            if !(0..size).contains(&offset) { return -6; }
            return seek(number, if origin == 3 { offset } else { size }, 0);
        }
        // `/dev/null` always says 0.
        if GetFileType(handle) != 1 { return if GetFileType(handle) == 2 && !is_console(handle) { 0 } else { ESPIPE }; }
        if origin == 2 && offset > 0 && open.kind() == Kind::Folder { return EINVAL; }
        if SetFilePointerEx(handle, offset, &mut now, origin) != 0 { now } else { error() }
    }
}

pub unsafe fn fstat(number: u64, to: u64) -> i64 {
    let open = any!(number);
    let mode = match &open.what {
        What::File(handle) => unsafe {
            // Only what names a place can be a link itself.
            let link = if open.status() & PLACE == 0 { None } else { full_name(*handle).and_then(|name| link_at(&name.encode_utf16().chain([0]).collect::<Vec<_>>())) };
            let result = describe(*handle, to, link, 0o644);
            if open.options.load(SeqCst) & HAS_NO_NAME != 0 && result == 0 { put(to + 16, 0u64); }
            return result;
        },
        What::Socket(_) => 0o140777,
        What::Object(object) if let Some(side) = object.terminal() => { unsafe { describe_device(object.mode(), side.place(), to) }; return 0; }
        What::Object(object) => object.mode(),
        What::Epoll(_) => 0o600,
    };
    unsafe { describe_as(mode, Arc::as_ptr(&open) as u64 >> 4, 0, to) };
    0
}

unsafe fn describe_as(mode: u32, index: u64, size: u64, to: u64) {
    unsafe {
        put(to, [0u8; 144]);
        put(to + 8, index);
        put(to + 16, 1u64);
        put(to + 24, mode);
        put(to + 28, system::owner());
        put(to + 48, size);
        put(to + 56, 4096u64);
        // As if all of these were as old as the program.
        let time = <[u64; 2]>::from(rules::seconds_and_nanoseconds(Process::own().started.saturating_sub(116_444_736_000_000_000)));
        for at in [72, 88, 104] { put(to + at, time); }
    }
}

/// `stat` and `lstat`, which doesn't follow a symbolic link.
pub unsafe fn stat(folder: u64, name: u64, to: u64, follows: bool) -> i64 {
    unsafe {
        let whole = in_own_folder(folder, name);
        let name = whole.as_ref().map_or(name, |whole| whole.as_ptr() as u64);
        if let Some(result) = describe_own(name, to, follows) { return result; }
        if let Some(text) = text_of(name) { describe_as(0o100444, 6, text.len() as u64, to); return 0; }
        let follows = follows || ending(name).1;
        let name = if follows { path!(folder, name) } else { own_path!(folder, name) };
        let link = if follows { None } else { link_at(&name) };
        const MAY_SEE_ALL: u32 = 0x88;
        let open = |rights| CreateFileW(name.as_ptr(), rights, 7, std::ptr::null(), 3, if link.is_some() { ITSELF } else { 0x0200_0000 }, 0);
        let handle = match open(MAY_SEE_ALL) { INVALID if GetLastError() == 5 => open(0), handle => handle };
        if handle == INVALID {
            if let Some(program) = program_of_windows(&name) {
                let program: Vec<u16> = program.as_os_str().encode_wide().chain([0]).collect();
                let handle = CreateFileW(program.as_ptr(), 0, 7, std::ptr::null(), 3, 0x0200_0000, 0);
                let result = describe(handle, to, None, 0o755);
                CloseHandle(handle);
                return result;
            }
            let Some(Special { mode, .. }) = special(&name) else { return name_error(&name) };
            let handle = CreateFileW(name.as_ptr(), MAY_SEE_ALL, 7, std::ptr::null(), 3, ITSELF, 0);
            let result = describe(handle, to, None, mode);
            CloseHandle(handle);
            put(to + 24, mode);
            return result;
        }
        let result = describe(handle, to, link, if is_for_windows(&name) { 0o755 } else { 0o644 });
        CloseHandle(handle);
        result
    }
}

/// `fstatat`, where an empty name with the right flag means the open file itself.
pub unsafe fn stat_at(folder: u64, name: u64, to: u64, flags: u64) -> i64 {
    unsafe { if flags & 0x1000 != 0 && (name == 0 || get::<u8>(name) == 0) { fstat(folder, to) } else { stat(folder, name, to, flags & 0x100 == 0) } }
}

/// `usual` are the permissions of a file that nobody gave any.
unsafe fn describe(handle: Handle, to: u64, link: Option<String>, usual: u32) -> i64 {
    unsafe {
        put(to, [0u8; 144]);
        put(to + 28, system::owner());
        put(to + 56, 4096u64);
        let kind = GetFileType(handle);
        if kind == 2 && let Some((mode, place)) = proc::device(if is_console(handle) { "/dev/pts/0" } else { "/dev/null" }) { describe_device(mode, place, to); return 0; }
        if kind != 1 {
            put(to + 16, 1u64);
            put(to + 24, 0o010666u32);
            return 0;
        }
        let mut info = FileInfo::default();
        if GetFileInformationByHandle(handle, &mut info) == 0 { return error(); }
        let size = link.as_ref().map_or((info.size_high as u64) << 32 | info.size_low as u64, |l| l.len() as u64);
        put(to, info.volume as u64);
        put(to + 8, (info.index_high as u64) << 32 | info.index_low as u64);
        put(to + 16, info.links as u64);
        let writable = if info.attributes & 1 != 0 { !0o222 } else { !0 };
        let kind = if info.attributes & 0x10 != 0 { 0o040000 } else { 0o100000 };
        let (mode, owner) = tree::about(handle);
        if tree::root().is_some() { put(to + 28, [0, 1].map(|n| owner[n].unwrap_or(system::owner()[n]))); }
        put(to + 24, if link.is_some() { 0o120777 } else { kind | mode.unwrap_or(if info.attributes & 0x10 != 0 { 0o755 } else { usual }) & writable });
        put(to + 48, size);
        put(to + 64, size.div_ceil(512));
        for (at, [low, high]) in [(72, info.accessed), (88, info.written), (104, info.written)] {
            let ticks = ((high as u64) << 32 | low as u64).saturating_sub(116_444_736_000_000_000);
            put(to + at, <[u64; 2]>::from(rules::seconds_and_nanoseconds(ticks)));
        }
        0
    }
}

/// Linux's newer `stat`. An empty name with the right flag means the open file itself.
const BASIC: u32 = 0x7ff;
const HAS_MOUNT: u32 = 0x1000;
const IS_MOUNTED_THERE: u64 = 0x2000;

/// Whether `stat` has described the root of the Linux system.
unsafe fn is_root(about: u64) -> bool {
    static ROOT: LazyLock<Option<[u64; 2]>> = LazyLock::new(|| {
        tree::root()?;
        let mut all = [0u64; 18];
        (unsafe { stat(HERE, c"/".as_ptr() as u64, all.as_mut_ptr() as u64, true) } == 0).then_some([all[0], all[1]])
    });
    *ROOT == Some(unsafe { get(about) })
}

pub unsafe fn statx(folder: u64, name: u64, flags: u64, to: u64) -> i64 {
    unsafe {
        let mut old = [0u8; 144];
        let at = old.as_mut_ptr() as u64;
        let result = stat_at(folder, name, at, flags);
        if result < 0 { return result; }
        put(to, [0u8; 256]);
        put(to, BASIC | HAS_MOUNT);
        put(to + 4, 4096u32);
        put(to + 16, get::<u64>(at + 16) as u32);
        put(to + 20, get::<[u32; 2]>(at + 28));
        put(to + 28, get::<u32>(at + 24) as u16);
        put(to + 32, get::<u64>(at + 8));
        put(to + 40, get::<u64>(at + 48));
        put(to + 48, get::<u64>(at + 64));
        for (new, old) in [(64, 72), (80, 88), (96, 104), (112, 88)] {
            let [seconds, nanoseconds] = get::<[u64; 2]>(at + old);
            put(to + new, seconds);
            put(to + new + 8, nanoseconds as u32);
        }
        let device = get::<u64>(at + 40) as u32;
        put(to + 128, [device >> 8 & 0xfff, device & 0xff]);
        put(to + 140, get::<u64>(at) as u32);
        // Each disk is mounted once, and only at its root.
        put(to + 144, get::<u64>(at) + 1);
        put(to + 56, IS_MOUNTED_THERE);
        if is_root(at) { put(to + 8, IS_MOUNTED_THERE); }
        0
    }
}

struct Entry { name: String, kind: u8, index: u64 }

const DEVICE: u8 = 2;
const LINK: u8 = 10;

fn list_own(folder: &str) -> Option<Vec<Entry>> {
    let inside = proc::folder(folder)?.into_iter().enumerate().rev().map(|(n, (name, kind))| Entry { name, kind, index: n as u64 + 2 });
    Some(inside.chain(["..", "."].map(|n| Entry { name: n.into(), kind: 4, index: 1 })).collect())
}

fn list(handle: Handle) -> Option<Vec<Entry>> {
    let mut entries: Vec<Entry> = [".", ".."].map(|n| Entry { name: n.into(), kind: 4, index: 1 }).into();
    let folder = full_name(handle)?;
    let more = match tree::root().and_then(|_| tree::name_of(&folder)).as_deref() {
        Some("/dev") => proc::DEVICES.iter().map(|d| (d.0.to_string(), DEVICE)).chain(["fd", "stdin", "stdout", "stderr"].map(|name| (name.into(), LINK))).collect(),
        Some("/dev/pts") => ptys::all().iter().map(u64::to_string).chain(["ptmx".into()]).map(|name| (name, DEVICE)).collect(),
        _ => vec![],
    };
    entries.extend(more.into_iter().enumerate().map(|(index, (name, kind))| Entry { name, kind, index: 1 << 40 | index as u64 }));
    for (index, entry) in std::fs::read_dir(folder).ok()?.enumerate() {
        let entry = entry.ok()?;
        const STANDS_FOR_SOMETHING: u32 = 0x400;
        // For what Linux doesn't know here, programs look at the file itself.
        let is_special = entry.metadata().is_ok_and(|m| m.file_attributes() & STANDS_FOR_SOMETHING != 0);
        let kind = entry.file_type().map_or(0, |t| if t.is_symlink() { 10 } else if is_special { 0 } else if t.is_dir() { 4 } else { 8 });
        entries.push(Entry { name: tree::decode(&entry.file_name().into_string().ok()?), kind, index: index as u64 + 2 });
    }
    entries.reverse();
    Some(entries)
}

pub unsafe fn read_folder(number: u64, to: u64, size: u64) -> i64 {
    let open = open!(number);
    if open.kind() != Kind::Folder { return ENOTDIR; }
    let mut left = open.list.lock().unwrap();
    if left.is_none() { *left = match open.what { What::File(handle) => list(handle), _ => open.object().and_then(|object| object.folder()).and_then(list_own) }; }
    let Some(left) = left.as_mut() else { return -20 };
    let mut used = 0;
    while let Some(entry) = left.last() {
        let length = (19 + entry.name.len() as u64 + 1).next_multiple_of(8);
        if used + length > size { return if used == 0 { -22 } else { used as i64 }; }
        let at = to + used;
        unsafe {
            put(at, [entry.index, entry.index]);
            put(at + 16, length as u16);
            put(at + 18, entry.kind);
            std::ptr::write_bytes((at + 19) as *mut u8, 0, length as usize - 19);
            std::ptr::copy_nonoverlapping(entry.name.as_ptr(), (at + 19) as *mut u8, entry.name.len());
        }
        used += length;
        left.pop();
    }
    used as i64
}

pub unsafe fn read_link(folder: u64, name: u64, to: u64, size: u64) -> i64 {
    unsafe {
        let whole = in_own_folder(folder, name);
        let name = whole.as_ref().map_or(name, |whole| whole.as_ptr() as u64);
        let special = if name == 0 { None } else { CStr::from_ptr(name as *const _).to_str().ok().and_then(proc::link) };
        // Without a name, the number is that of a link itself.
        let is_open = name != 0 && get::<u8>(name) == 0 && folder as u32 != HERE as u32;
        let target = match special {
            Some(text) => text,
            None if is_open => {
                let open = any!(folder);
                match full_name(handle!(open)).filter(|_| open.status() & PLACE != 0).and_then(|name| link_at(&name.encode_utf16().chain([0]).collect::<Vec<_>>())) { Some(target) => target, None => return ENOENT }
            }
            None => {
                let (at, name) = (name, own_path!(folder, name));
                if exists(&name).is_none() { return name_error(&name); }
                if ending(at).1 { return EINVAL; }
                match link_at(&name) { Some(target) => target, None => return EINVAL }
            }
        };
        let size = target.len().min(size as usize);
        std::ptr::copy_nonoverlapping(target.as_ptr(), to as *mut u8, size);
        size as i64
    }
}

/// `C:\Users` as `/c/Users`, and a relative path with `/`.
pub fn linux_name(name: &str) -> String {
    if let Some(name) = tree::name_of(name) { return name; }
    let text = name.trim_start_matches(r"\\?\").replace('\\', "/");
    if text.as_bytes().get(1) == Some(&b':') { format!("/{}{}", text[..1].to_lowercase(), &text[2..]) } else { text }
}

pub unsafe fn control(number: u64, command: u64, value: u64) -> i64 {
    let open = any!(number);
    match command {
        4.. if command != 1030 && open.status() & PLACE != 0 => EBADF,
        0 | 1030 => copy_from(number, value, command != 0),
        1 => table().lock().unwrap().get(number as u32 as usize).and_then(Option::as_ref).map_or(EBADF, |e| e.1 as i64),
        2 => { if let Some(Some(entry)) = table().lock().unwrap().get_mut(number as u32 as usize) { entry.1 = value & 1 != 0; } 0 }
        3 => open.status() as i64,
        4 => {
            const PACKETS: u32 = 0o4_0000;
            let may_change = APPENDS | NONBLOCKING | if open.pipe().is_some() { PACKETS } else { 0 };
            open.status.store(open.status() & !may_change | value as u32 & may_change, SeqCst);
            if let Some(pipe) = open.pipe().filter(|_| open.writes()) { pipe.keep_packets(value as u32 & PACKETS != 0); }
            let wanted = (value as u32 & NONBLOCKING != 0) as u32;
            if let What::Socket(_) = open.what { unsafe { net::set_blocking(number, &wanted as *const u32 as u64) } } else { 0 }
        }
        5..=7 | 36..=38 => unsafe { lock_part(&open, command, value) },
        1033 => match seals(&open) {
            _ if !open.writes() => NOT_ALLOWED,
            None => EINVAL,
            Some(_) if value >= 0x40 => EINVAL,
            Some((old, _)) if old & seal::SEAL != 0 => NOT_ALLOWED,
            Some(_) if value as u32 & seal::WRITE != 0 && crate::memory::may_be_written(&open) => -16,
            Some((old, _)) => if set_seals(&open, old | value as u32) { 0 } else { error() },
        },
        1034 => seals(&open).map_or(EINVAL, |found| found.0 as i64),
        1031 | 1032 => match open.object().and_then(|o| o.pipe()) { Some(pipe) if command == 1031 => pipe.set_capacity(value as u32), Some(pipe) => pipe.capacity(), None => EBADF },
        _ => EINVAL,
    }
}

/// The console's size as a `struct winsize`.
pub unsafe fn device_control(number: u64, request: u64, to: u64) -> i64 {
    const UNSENT: u64 = 0x5411;
    const UNREAD: u64 = 0x541b;
    const SET_NONBLOCKING: u64 = 0x5421;
    let open = open!(number);
    unsafe {
        match (request, &open.what) {
            (_, What::File(handle)) if is_console(*handle) && let Some(result) = terminal::control(request, to) => result,
            (_, What::Object(object)) if object.draws() => crate::graphics::control(request, to),
            (_, What::Object(object)) if request != SET_NONBLOCKING && let Some(side) = object.terminal() => side.control(request, to),
            (SET_NONBLOCKING, _) => control(number, 4, (open.status() & !NONBLOCKING | if get::<u32>(to) != 0 { NONBLOCKING } else { 0 }) as u64),
            (UNREAD, What::Socket(_)) => net::unread(number, to),
            (UNSENT, What::Socket(socket)) => { put(to, socket.unsent()); 0 }
            (UNREAD, What::Object(object)) if let Some(all) = object.watches() => watches::tell_size(all, to),
            (UNREAD, What::Object(object)) => match object.pipe().map(End::waiting).or(object.pair().map(|p| p.waiting())).or(object.local().and_then(|l| l.waiting())) { Some(size) => { put(to, size as u32); 0 } None => -25 },
            (_, What::Epoll(_)) => EINVAL,
            (UNREAD, What::File(_)) if matches!(open.kind(), Kind::Folder | Kind::Device) => -25,
            (UNREAD, What::File(handle)) => {
                let (mut now, mut size) = (0, 0);
                if let Some(pump) = open.pump(true) { put(to, pump.waiting() as u32); return 0; }
                if SetFilePointerEx(*handle, 0, &mut now, 1) == 0 || GetFileSizeEx(*handle, &mut size) == 0 { return -25; }
                put(to, (size - now) as i32);
                0
            }
            _ => -25,
        }
    }
}

pub unsafe fn sync(number: u64) -> i64 {
    let open = open!(number);
    let handle = handle!(open);
    if !matches!(open.kind(), Kind::File | Kind::Folder) { return EINVAL; }
    // Only what was written can be on its way to the disk, and Windows refuses this for a file that is only read.
    if open.writes() { result(unsafe { FlushFileBuffers(handle) }) } else { 0 }
}

pub unsafe fn truncate(number: u64, size: u64) -> i64 {
    if size > i64::MAX as u64 { return EINVAL; }
    let open = open!(number);
    if open.kind() != Kind::File || !open.writes() { return EINVAL; }
    if seals(&open).is_some_and(|(seals, now)| size < now && seals & seal::SHRINK != 0 || size > now && seals & seal::GROW != 0) { return NOT_ALLOWED; }
    match unsafe { in_place(number, |handle| result((SetFilePointerEx(handle, size as i64, std::ptr::null_mut(), 0) != 0 && SetEndOfFile(handle) != 0) as i32)) } {
        ESPIPE => EINVAL,
        other => { if other == 0 { open.has_changed(); } other }
    }
}

/// Runs something on a file that is open only for that time.
unsafe fn with_file(folder: u64, name: u64, flags: u64, run: impl FnOnce(u64) -> i64) -> i64 {
    let number = unsafe { open(folder, name, flags) };
    if number < 0 { return number; }
    let result = run(number as u64);
    release(number as u64, false);
    result
}

pub unsafe fn truncate_path(name: u64, size: u64) -> i64 {
    unsafe { if size > i64::MAX as u64 || is_device(name) { EINVAL } else { with_file(HERE, name, 1, |number| truncate(number, size)) } }
}

/// Makes room so that a file is at least this long. Windows gives the disk space as it is written.
pub unsafe fn allocate(number: u64, mode: u64, offset: u64, size: u64) -> i64 {
    const KEEPS_SIZE: u64 = 1;
    let open = open!(number);
    if offset > i64::MAX as u64 || size == 0 || size > i64::MAX as u64 - offset { return EINVAL; }
    if mode & !KEEPS_SIZE != 0 { return -95; }
    if !open.writes() { return EBADF; }
    let What::File(handle) = open.what else { return if open.pipe().is_some() { ESPIPE } else { -19 } };
    if open.kind() != Kind::File { return -19; }
    let mut now = 0;
    if unsafe { GetFileSizeEx(handle, &mut now) } == 0 { return error(); }
    if mode & KEEPS_SIZE != 0 || now as u64 >= offset + size { 0 } else { unsafe { truncate(number, offset + size) } }
}

pub unsafe fn current_folder(to: u64, size: u64) -> i64 {
    let own = family::acting().and_then(|child| child.folder.lock().unwrap().clone());
    let Some(folder) = own.or_else(|| std::env::current_dir().ok()) else { return -2 };
    let mut text = linux_name(&folder.to_string_lossy());
    text.push('\0');
    if text.len() as u64 > size { return -34; }
    unsafe { std::ptr::copy_nonoverlapping(text.as_ptr(), to as *mut u8, text.len()) };
    text.len() as i64
}

fn outcome(result: std::io::Result<()>) -> i64 {
    match result { Ok(()) => 0, Err(e) => { unsafe { SetLastError(e.raw_os_error().unwrap_or(0) as u32) }; error() } }
}

/// A child that shares its parent's memory has a folder of its own all the same.
fn enter(folder: PathBuf) -> i64 {
    let Some(child) = family::acting() else { OWN_HERE.store(0, SeqCst); let result = outcome(std::env::set_current_dir(folder)); OWN_HERE.store(0, SeqCst); return result };
    *child.folder.lock().unwrap() = std::path::absolute(folder).ok();
    0
}

pub unsafe fn enter_folder(name: u64) -> i64 {
    unsafe {
        let name = path!(HERE, name);
        match exists(&name) { None => name_error(&name), Some(false) => ENOTDIR, Some(true) => enter(as_path(&name)) }
    }
}

pub fn enter_open_folder(number: u64) -> i64 {
    let open = any!(number);
    let What::File(handle) = open.what else { return -20 };
    match full_name(handle).map(PathBuf::from) {
        Some(name) if name.is_dir() => enter(name.to_string_lossy().trim_start_matches(r"\\?\").into()),
        _ => -20,
    }
}

pub unsafe fn make_folder(folder: u64, name: u64, mode: u64) -> i64 {
    unsafe {
        let path = plain_path!(folder, name);
        if is_device(name) { return EEXIST; }
        if ends_in_dots(name) { return folder_error(&path).unwrap_or(EEXIST); }
        if CreateDirectoryW(path.as_ptr(), std::ptr::null()) == 0 { return name_error(&path); }
        let mode = new_mode(mode);
        if mode != 0o755 { tree::set_mode_of(&path, 0o040000, mode, false); }
        if let Some(maker) = system::maker() { tree::set_owner_of(&path, maker, false); }
        0
    }
}

pub unsafe fn remove(folder: u64, name: u64, is_folder: bool) -> i64 {
    unsafe {
        let (at, name) = (name, plain_path!(folder, name));
        if is_device(at) { return -13; }
        let ((last, slash), attributes) = (ending(at), GetFileAttributesW(name.as_ptr()));
        if attributes == u32::MAX { return name_error(&name); }
        match last { b"." if is_folder => return EINVAL, b".." if is_folder => return -39, b"." | b".." => return EISDIR, _ => {} }
        let is_link = attributes & 0x400 != 0 && link_at(&name).is_some();
        if is_folder {
            if attributes & 0x10 == 0 || is_link { return ENOTDIR; }
            return result(RemoveDirectoryW(name.as_ptr()));
        }
        if attributes & 0x10 != 0 { return if is_link { result(RemoveDirectoryW(name.as_ptr())) } else { EISDIR }; }
        if slash { return ENOTDIR; }
        if attributes & 1 != 0 { SetFileAttributesW(name.as_ptr(), attributes & !1); } // Linux deletes read-only files too.
        result(DeleteFileW(name.as_ptr()))
    }
}

/// A full name in the one form that can be compared.
fn comparable(name: &[u16]) -> String { std::path::absolute(as_path(name)).map_or(String::new(), |p| p.to_string_lossy().to_lowercase()) }

pub unsafe fn rename(from_folder: u64, from: u64, to_folder: u64, to: u64, flags: u64) -> i64 {
    const KEEPS: u64 = 1;
    const SWAPS: u64 = 2;
    const BUSY: i64 = -16;
    if flags & !(KEEPS | SWAPS) != 0 || flags == KEEPS | SWAPS { return EINVAL; }
    unsafe {
        let old = plain_path!(from_folder, from);
        if !is_device(from) && let Some(error) = folder_error(&old) { return error; }
        let new = plain_path!(to_folder, to);
        if !is_device(to) && let Some(error) = folder_error(&new) { return error; }
        match [is_device(from), is_device(to)] { [false, false] => {} [true, true] => return if flags & KEEPS != 0 { EEXIST } else if CStr::from_ptr(from as *const _) == CStr::from_ptr(to as *const _) { 0 } else { -13 }, _ => return -18 }
        if ends_in_dots(from) { return BUSY; }
        if ends_in_dots(to) { return if flags & KEEPS != 0 { EEXIST } else { BUSY }; }
        let Some(moves_folder) = exists(&old) else { return missing(&old) };
        let there = exists(&new);
        if there.is_none() && missing(&new) != ENOENT { return missing(&new); }
        if flags & KEEPS != 0 && there.is_some() { return EEXIST; }
        // Windows can't swap two names at once, and a file system may say so.
        if flags & SWAPS != 0 { return if there.is_some() { EINVAL } else { ENOENT }; }
        if !moves_folder && (ending(from).1 || ending(to).1) { return ENOTDIR; }
        let (a, b) = (comparable(&old), comparable(&new));
        if moves_folder && b.strip_prefix(&a).is_some_and(|rest| rest.starts_with('\\')) { return EINVAL; }
        if a.strip_prefix(&b).is_some_and(|rest| rest.starts_with('\\')) { return -39; }
        match (moves_folder, there) {
            (true, Some(false)) => return ENOTDIR,
            (false, Some(true)) => return EISDIR,
            (true, Some(true)) if a != b && RemoveDirectoryW(new.as_ptr()) == 0 => return error(),
            // Two names of one file stay as they are.
            (false, Some(false)) if a != b && is_same_file(&old, &new) => return 0,
            _ => {}
        }
        if flags & KEEPS != 0 { return result(MoveFileExW(old.as_ptr(), new.as_ptr(), 0)); }
        // As on Linux, this replaces a file that somebody still reads.
        outcome(std::fs::rename(as_path(&old), as_path(&new)))
    }
}

/// What `inotify` is to watch: its full name, which file it is, and whether it's a folder. Nothing tells of changes in what only
/// Linux has.
pub unsafe fn to_watch(name: u64, follows: bool, wants_folder: bool) -> Result<(String, Option<watches::File>, bool), i64> {
    const ONLY_SEES: u32 = 0x80;
    const ALLOW_FOLDERS: u32 = 0x0200_0000;
    unsafe {
        if name == 0 { return Err(-14); }
        let whole = in_own_folder(HERE, name);
        let name = whole.as_ref().map_or(name, |whole| whole.as_ptr() as u64);
        if let Ok(text) = CStr::from_ptr(name as *const _).to_str() {
            let is_folder = proc::folder(text).is_some();
            if is_folder || is_device(name) || proc::text(text).is_some() { return if wants_folder && !is_folder { Err(ENOTDIR) } else { Ok((text.into(), None, is_folder)) }; }
        }
        let path = if follows { path(HERE, name)? } else { own_path(HERE, name)? };
        let open = |how| CreateFileW(path.as_ptr(), ONLY_SEES, 7, std::ptr::null(), 3, how, 0);
        let handle = match if follows { open(ALLOW_FOLDERS) } else { INVALID } { INVALID => open(ITSELF), handle => handle };
        if handle == INVALID { return Err(name_error(&path)); }
        let mut info = FileInfo::default();
        GetFileInformationByHandle(handle, &mut info);
        let (place, is_folder) = (full_name(handle), info.attributes & 0x10 != 0 && (follows || link_at(&path).is_none()));
        CloseHandle(handle);
        if wants_folder && !is_folder { return Err(ENOTDIR); }
        Ok((place.ok_or(ENOENT)?, Some((info.volume, info.number())), is_folder))
    }
}

/// Which file this is, whatever its names are.
fn identity(handle: Handle) -> Option<[u32; 3]> {
    let mut info = FileInfo::default();
    if unsafe { GetFileInformationByHandle(handle, &mut info) } == 0 { None } else { Some([info.volume, info.index_high, info.index_low]) }
}

fn is_same_file(a: &[u16], b: &[u16]) -> bool {
    let [a, b] = [a, b].map(|name| unsafe {
        let handle = CreateFileW(name.as_ptr(), 0, 7, std::ptr::null(), 3, 0x0200_0000, 0);
        if handle == INVALID { return None; }
        let found = identity(handle);
        CloseHandle(handle);
        found
    });
    a.is_some() && a == b
}

/// A second name for a file.
pub unsafe fn link(from_folder: u64, from: u64, to_folder: u64, to: u64) -> i64 {
    unsafe {
        let old = own_path!(from_folder, from);
        let old_kind = if is_device(from) { Some(false) } else { exists(&old) };
        if old_kind.is_none() { return name_error(&old); }
        let new = plain_path!(to_folder, to);
        if is_device(to) { return EEXIST; }
        if let Some(error) = folder_error(&new) { return error; }
        if ends_in_dots(to) || exists(&new).is_some() { return EEXIST; }
        if ending(to).1 || missing(&new) != ENOENT { return missing(&new); }
        if is_device(from) { return -18; }
        if old_kind == Some(true) { return -1; }
        outcome(std::fs::hard_link(as_path(&old), as_path(&new)))
    }
}

/// Windows allows its own links only to administrators, or to everyone once its developer mode is on. Without that, and
/// in a tree, this makes one of Linux's. Programs of Windows can't use those.
pub unsafe fn symbolic_link(target: u64, folder: u64, name: u64) -> i64 {
    const WITHOUT_RIGHTS: u32 = 2;
    unsafe {
        let Ok(text) = CStr::from_ptr(target as *const _).to_str() else { return ENOENT };
        if text.is_empty() { return ENOENT; }
        let (at, name) = (name, plain_path!(folder, name));
        if let Some(error) = folder_error(&name) { return error; }
        if exists(&name).is_some() || ends_in_dots(at) { return EEXIST; }
        let place = as_path(&name);
        if !tree::has(&place.to_string_lossy()) {
            // A relative target counts from the link's folder, and stays as it is.
            let target = if text.starts_with('/') { path!(HERE, target) } else { text.replace('/', "\\").encode_utf16().chain([0]).collect() };
            let is_folder = place.parent().is_some_and(|p| p.join(as_path(&target)).is_dir());
            if CreateSymbolicLinkW(name.as_ptr(), target.as_ptr(), WITHOUT_RIGHTS | is_folder as u32) as u8 != 0 { return 0; }
            const NO_RIGHT: u32 = 1314;
            if GetLastError() != NO_RIGHT { return error(); }
        }
        match tree::make_link(text, &place.to_string_lossy()) { Ok(()) => 0, Err(why) => { SetLastError(why); error() } }
    }
}

/// Whether a file exists, and for a program that wants to write, whether it isn't read-only. Everybody is root here, who
/// can only run what somebody may run. Files that come from Windows don't say, and then the answer is yes.
pub unsafe fn access(folder: u64, name: u64, mode: u64) -> i64 {
    const WRITES: u64 = 2;
    const RUNS: u64 = 1;
    const MAY_SEE_ALL: u32 = 0x88;
    if mode & !7 != 0 { return EINVAL; }
    unsafe {
        let whole = in_own_folder(folder, name);
        let name = whole.as_ref().map_or(name, |whole| whole.as_ptr() as u64);
        if name != 0 && CStr::from_ptr(name as *const _).to_str().is_ok_and(|name| proc::link(name).is_some() || proc::folder(name).is_some()) { return if mode & 2 != 0 { -13 } else { 0 }; }
        if is_device(name) { return if mode & 1 != 0 { -13 } else { 0 }; }
        if text_of(name).is_some() { return if mode & 3 != 0 { -13 } else { 0 }; }
        let name = path!(folder, name);
        let attributes = GetFileAttributesW(name.as_ptr());
        if attributes == u32::MAX { return if mode & WRITES == 0 && program_of_windows(&name).is_some() { 0 } else { name_error(&name) }; }
        if mode & WRITES != 0 && attributes & 0x11 == 1 { return -13; }
        if mode & RUNS != 0 && attributes & 0x10 == 0 {
            let handle = CreateFileW(name.as_ptr(), MAY_SEE_ALL, 7, std::ptr::null(), 3, 0, 0);
            let given = if handle == INVALID { None } else { tree::about(handle).0 };
            CloseHandle(handle);
            let may_run = given.map_or_else(|| is_for_windows(&name) || !tree::has(&as_path(&name).to_string_lossy()), |mode| mode & 0o111 != 0);
            if !may_run { return -13; }
        }
        0
    }
}

/// Of Linux's permissions, Windows has one that fits here: whether a file can be written to. The others are only kept.
unsafe fn set_writable(name: &[u16], mode: u64) -> i64 {
    watches::with_news(name, || unsafe {
        let attributes = GetFileAttributesW(name.as_ptr());
        if attributes == u32::MAX { return name_error(name); }
        let is_folder = attributes & 0x10 != 0;
        tree::set_mode_of(name, if is_folder { 0o040000 } else { 0o100000 }, mode as u32, attributes & 0x400 != 0);
        // Whoever is root on Linux may write to every file, and in a tree the program is.
        if is_folder || tree::root().is_some() { return 0; }
        result(SetFileAttributesW(name.as_ptr(), if mode & 0o200 != 0 { attributes & !1 } else { attributes | 1 }))
    })
}

fn keep_owner(name: &[u16], owner: [u32; 2], is_special: bool) -> i64 { watches::with_news(name, || { tree::set_owner_of(name, owner, is_special); 0 }) }

/// Where one of Windows' own links leads, as Windows only follows it where a file is opened.
fn behind(name: Vec<u16>) -> Vec<u16> {
    unsafe {
        let attributes = GetFileAttributesW(name.as_ptr());
        if attributes == u32::MAX || attributes & 0x400 == 0 { return name; }
        let handle = CreateFileW(name.as_ptr(), 0, 7, std::ptr::null(), 3, 0x0200_0000, 0);
        if handle == INVALID { return name; }
        let found = full_name(handle);
        CloseHandle(handle);
        found.map_or(name, |found| found.encode_utf16().chain([0]).collect())
    }
}

pub unsafe fn set_mode(folder: u64, name: u64, mode: u64) -> i64 { unsafe { set_writable(&behind(path!(folder, name)), mode) } }

pub unsafe fn set_owner(folder: u64, name: u64, follows: bool, owner: [u32; 2]) -> i64 {
    unsafe {
        let name = if follows { path!(folder, name) } else { own_path!(folder, name) };
        let name = if follows { behind(name) } else { name };
        keep_owner(&name, owner, GetFileAttributesW(name.as_ptr()) & 0x400 != 0)
    }
}

pub unsafe fn set_open_owner(number: u64, owner: [u32; 2]) -> i64 {
    let open = any!(number);
    let What::File(handle) = open.what else { return 0 };
    full_name(handle).map_or(0, |name| keep_owner(&name.encode_utf16().chain([0]).collect::<Vec<_>>(), owner, false))
}

pub unsafe fn set_open_mode(number: u64, mode: u64, may_be_place: bool) -> i64 {
    let open = any!(number);
    if !may_be_place && open.status() & PLACE != 0 { return EBADF; }
    let What::File(handle) = open.what else { return 0 };
    match full_name(handle) { Some(name) => unsafe { set_writable(&name.encode_utf16().chain([0]).collect::<Vec<_>>(), mode) }, None => 0 }
}

/// Sets when a file was last read and written. `times` has the seconds and nanoseconds of both.
pub unsafe fn set_times(folder: u64, name: u64, times: Option<[[i64; 2]; 2]>, follows: bool) -> i64 {
    const NOW: i64 = (1 << 30) - 1;
    const AS_IT_IS: i64 = (1 << 30) - 2;
    let mut now = 0u64;
    unsafe { GetSystemTimePreciseAsFileTime(&mut now) };
    let ticks = times.unwrap_or([[0, NOW]; 2]).map(|[seconds, nanoseconds]| match nanoseconds {
        NOW => Some(now),
        AS_IT_IS => None,
        _ => Some((seconds * 10_000_000 + nanoseconds / 100 + 116_444_736_000_000_000) as u64),
    });
    if times.is_some_and(|t| t.iter().any(|t| !matches!(t[1], 0..1_000_000_000 | NOW | AS_IT_IS))) { return EINVAL; }
    let at = |t: &Option<u64>| t.as_ref().map_or(std::ptr::null(), |t| t as *const u64);
    unsafe {
        if name == 0 {
            let open = open!(folder);
            let Some(full) = full_name(handle!(open)) else { return EINVAL };
            let full: Vec<u16> = full.encode_utf16().chain([0]).collect();
            return set_times_of(&full, at(&ticks[0]), at(&ticks[1]), ITSELF);
        }
        if is_device(name) { return -1; }
        if follows { set_times_of(&path!(folder, name), at(&ticks[0]), at(&ticks[1]), 0x0200_0000) } else { set_times_of(&own_path!(folder, name), at(&ticks[0]), at(&ticks[1]), ITSELF) }
    }
}

unsafe fn set_times_of(name: &[u16], read: *const u64, written: *const u64, how: u32) -> i64 {
    const SET_ATTRIBUTES: u32 = 0x100;
    // Linux takes the time of reading alone for a reading.
    let tells = |run: &dyn Fn() -> i64| if written.is_null() { run() } else { watches::with_news(name, run) };
    tells(&|| unsafe {
        let handle = CreateFileW(name.as_ptr(), SET_ATTRIBUTES, 7, std::ptr::null(), 3, how, 0);
        if handle == INVALID { return name_error(name); }
        let done = result(SetFileTime(handle, std::ptr::null(), read, written));
        CloseHandle(handle);
        done
    })
}

/// What Linux calls the kind of disk that only it has. Programs ask for it to be sure that `/proc` is the true one.
fn kind_of_own_disk(name: &str) -> Option<u64> {
    let is_in = |folder: &str| name.strip_prefix(folder).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
    if is_in("/proc") { Some(0x9fa0) } else if is_in("/sys") { Some(0x6265_6572) } else { None }
}

unsafe fn describe_own_disk(kind: u64, to: u64) -> i64 {
    unsafe {
        put(to, [0u64; 15]);
        put(to, [kind, 4096]);
        put(to + 64, [255u64, 4096]);
    }
    0
}

/// How big the disk is and how much of it is free.
unsafe fn disk(name: &[u16], to: u64) -> i64 {
    const NTFS: u64 = 0x5346_544e;
    let (mut mine, mut total, mut free) = (0u64, 0u64, 0u64);
    unsafe {
        let attributes = GetFileAttributesW(name.as_ptr());
        if attributes == u32::MAX { return name_error(name); }
        let folder = if attributes & 0x10 != 0 { as_path(name) } else { as_path(name).parent().map_or(".".into(), |p| if p.as_os_str().is_empty() { ".".into() } else { p.into() }) };
        let folder: Vec<u16> = folder.into_os_string().encode_wide().chain([0]).collect();
        if GetDiskFreeSpaceExW(folder.as_ptr(), &mut mine, &mut total, &mut free) == 0 { return error(); }
        put(to, [0u64; 15]);
        put(to, [NTFS, 4096, total / 4096, free / 4096, mine / 4096]);
        put(to + 64, [255u64, 4096]);
    }
    0
}

pub unsafe fn disk_of_path(name: u64, to: u64) -> i64 {
    unsafe {
        let whole = if name == 0 { None } else { in_own_folder(HERE, name) };
        let name = whole.as_ref().map_or(name, |whole| whole.as_ptr() as u64);
        if name != 0 && let Ok(text) = CStr::from_ptr(name as *const _).to_str() && let Some(kind) = kind_of_own_disk(text) && (text == "/sys" || proc::folder(text).is_some() || proc::text(text).is_some()) { return describe_own_disk(kind, to); }
        disk(&path!(HERE, name), to)
    }
}

pub unsafe fn disk_of_open(number: u64, to: u64) -> i64 {
    let open = any!(number);
    if let Some(kind) = open.object().and_then(|object| object.folder()).and_then(kind_of_own_disk) { return unsafe { describe_own_disk(kind, to) }; }
    match full_name(handle!(open)) { Some(name) => unsafe { disk(&name.encode_utf16().chain([0]).collect::<Vec<_>>(), to) }, None => EINVAL }
}

/// `flock`.
pub fn lock(number: u64, how: u64) -> i64 {
    const SHARED: u64 = 1;
    const EXCLUSIVE: u64 = 2;
    const AT_ONCE: u64 = 4;
    const UNLOCK: u64 = 8;
    let writes = match how & !AT_ONCE { SHARED => Some(false), EXCLUSIVE => Some(true), UNLOCK => None, _ => return EINVAL };
    let open = open!(number);
    locks::whole(open.to_lock(), open.owner(), writes, how & AT_ONCE == 0)
}

/// `fcntl` for a part of a file, for the process or for an opened file.
unsafe fn lock_part(open: &Open, command: u64, at: u64) -> i64 {
    const FIRST_OF_FILE: u64 = 36;
    let (mut place, mut size) = (0, 0);
    if let What::File(handle) = open.what && open.kind() == Kind::File { unsafe { SetFilePointerEx(handle, 0, &mut place, 1); GetFileSizeEx(handle, &mut size); } }
    unsafe { locks::part(open.to_lock(), if command >= FIRST_OF_FILE { open.owner() } else { 0 }, command, at, (place, size), [open.reads(), open.writes()]) }
}

/// A file for `mmap`, and its size.
pub fn for_mapping(number: u64, writes: bool) -> Result<(Open, i64), i64> {
    let open = find(number).ok_or(EBADF)?;
    if !open.reads() || writes && !open.writes() { return Err(-13); }
    let What::File(handle) = open.what else { return Err(-19) };
    if open.kind() != Kind::File { return Err(-19); }
    if writes && is_sealed(&open, seal::WRITE | seal::WRITE_LATER) { return Err(NOT_ALLOWED); }
    let mut size = 0;
    unsafe { GetFileSizeEx(handle, &mut size) };
    Ok((open, size))
}

/// `copy_file_range`.
pub unsafe fn copy_range(from: u64, from_at: u64, to: u64, to_at: u64, size: u64, flags: u64) -> i64 {
    if flags != 0 { return EINVAL; }
    let (source, target) = (open!(from), open!(to));
    let kinds = [source.kind(), target.kind()];
    if kinds.contains(&Kind::Folder) { return EISDIR; }
    if kinds != [Kind::File; 2] { return EINVAL; }
    if !source.reads() || !target.writes() || target.status() & APPENDS != 0 { return EBADF; }
    let (What::File(a), What::File(b)) = (&source.what, &target.what) else { return EINVAL };
    unsafe {
        let start = |number: u64, at: u64| if at != 0 { get::<u64>(at) as i64 } else { seek(number, 0, 1) };
        let (at, to_start, mut end) = (start(from, from_at), start(to, to_at), 0);
        if at < 0 || to_start < 0 { return EINVAL; }
        if GetFileSizeEx(*a, &mut end) == 0 { return error(); }
        let size = size.min((end - at).max(0) as u64);
        let has_name = |open: &Open| open.options.load(SeqCst) & HAS_NO_NAME == 0;
        if has_name(&source) != has_name(&target) { return -18; }
        if size > 0 && identity(*a) == identity(*b) && to_start + size as i64 > at && to_start < at + size as i64 { return EINVAL; }
        copy(from, from_at, to, to_at, size)
    }
}

/// `sendfile`. Linux only sends what has a place to read from, unless it goes into a pipe.
pub unsafe fn send_file(to: u64, from: u64, from_at: u64, size: u64) -> i64 {
    let source = open!(from);
    if !source.reads() { return EBADF; }
    if from_at != 0 && !source.has_places() { return ESPIPE; }
    if from_at != 0 && unsafe { get::<u64>(from_at) } > i64::MAX as u64 { return EINVAL; }
    let target = open!(to);
    if !target.writes() { return EBADF; }
    if let Some(pipe) = target.pipe() { return unsafe { into_pipe(from, from_at, pipe, size, target.status() & NONBLOCKING == 0) }; }
    if target.status() & APPENDS != 0 || source.kind() == Kind::Stream { return EINVAL; }
    if size == 0 { return 0; }
    if !source.is_sendable() { return EINVAL; }
    unsafe { copy(from, from_at, to, 0, size) }
}

/// Puts some of a file or a socket into a pipe, at most what fits at once.
unsafe fn into_pipe(from: u64, from_at: u64, pipe: &End, size: u64, waits: bool) -> i64 {
    let source = open!(from);
    let pages = match pipe.free_pages(waits) { Ok(pages) => pages, Err(error) => return error };
    if size == 0 { return 0; }
    if source.pipe().is_some() || !source.is_sendable() { return EINVAL; }
    let mut buffer = vec![0u8; size.min(pages as u64 * 4096) as usize];
    let at = buffer.as_mut_ptr() as u64;
    unsafe {
        let is_file = source.kind() == Kind::File;
        let start = if from_at != 0 { get::<u64>(from_at) } else if is_file { seek(from, 0, 1).max(0) as u64 } else { 0 };
        let got = if from_at != 0 { read_at(from, at, buffer.len() as u64, start) } else { read(from, at, buffer.len() as u64) };
        if got <= 0 { return got; }
        let moved = pipe.put_pages(&buffer[..got as usize], if is_file { start } else { 0 }) as u64;
        if from_at != 0 { put(from_at, start + moved); } else if is_file { seek(from, (start + moved) as i64, 0); }
        moved as i64
    }
}

/// Copies from one open file to another, starting at the places in memory if there are some.
unsafe fn copy(from: u64, from_at: u64, to: u64, to_at: u64, size: u64) -> i64 {
    let (source, target) = (open!(from), open!(to));
    let waits = source.status() & NONBLOCKING == 0;
    let mut buffer = vec![0u8; size.min(1 << 18) as usize];
    let (at, mut done) = (buffer.as_mut_ptr() as u64, 0u64);
    unsafe {
        while done < size {
            let part = (size - done).min(buffer.len() as u64);
            let mut position = if from_at != 0 { get::<u64>(from_at) } else { 0 };
            let pipe = source.pipe();
            let got = match pipe {
                // What doesn't fit at the other end has to stay in the pipe.
                Some(pipe) => look(pipe, &mut buffer[..part as usize], waits && done == 0),
                None if from_at != 0 => read_at(from, at, part, position),
                None => { position = seek(from, 0, 1).max(0) as u64; read(from, at, part) }
            };
            if got <= 0 { return if done > 0 { done as i64 } else { got }; }
            if target.kind() == Kind::Other {
                if pipe.is_none() && from_at == 0 { seek(from, position as i64, 0); }
                return EINVAL;
            }
            let sent = if to_at != 0 { write_at(to, at, got as u64, get(to_at)) } else { write(to, at, got as u64) };
            // `/dev/full` can't be reached this way.
            let sent = if sent == -28 && target.kind() == Kind::Device { EINVAL } else { sent };
            let moved = sent.max(0) as u64;
            if let Some(pipe) = pipe { pipe.skip(moved as usize); }
            else if from_at != 0 { put(from_at, position + moved); }
            else if sent < got { seek(from, (position + moved) as i64, 0); }
            if to_at != 0 { put(to_at, get::<u64>(to_at) + moved); }
            if sent < 0 { return if done > 0 { done as i64 } else { sent }; }
            done += moved;
            if sent < got { break; }
        }
    }
    done as i64
}

/// Reads from a pipe without taking anything out.
fn look(pipe: &End, to: &mut [u8], waits: bool) -> i64 {
    loop {
        let seen = pipe.turn().now();
        if let Some(result) = pipe.take(to, false) { return result; }
        if !waits { return events::AGAIN; }
        if signals::interrupts() { return signals::RESTARTS; }
        pipe.turn().wait(seen, None);
    }
}

pub unsafe fn splice(from: u64, from_at: u64, to: u64, to_at: u64, size: u64, flags: u64) -> i64 {
    const AT_ONCE: u64 = 2;
    if size == 0 { return 0; }
    if flags & !15 != 0 { return EINVAL; }
    let (source, target) = (open!(from), open!(to));
    if !source.reads() || !target.writes() { return EBADF; }
    let waits = |open: &Open| flags & AT_ONCE == 0 && open.status() & NONBLOCKING == 0;
    unsafe {
        match (source.pipe(), target.pipe()) {
            (None, None) => EINVAL,
            (Some(_), _) if from_at != 0 => ESPIPE,
            (_, Some(_)) if to_at != 0 => ESPIPE,
            (Some(a), Some(b)) => pipes::between(a, b, size as usize, waits(&source) && waits(&target), true),
            (None, Some(pipe)) => if from_at != 0 && !source.has_places() { EINVAL } else { into_pipe(from, from_at, pipe, size, waits(&target)) },
            (Some(pipe), None) => {
                if to_at != 0 && !target.has_places() || target.status() & APPENDS != 0 || target.kind() == Kind::Other { return EINVAL; }
                if !waits(&source) && pipe.ready() == 0 { return events::AGAIN; }
                copy(from, 0, to, to_at, size)
            }
        }
    }
}

/// A file that only this program has, and that is gone once it's closed.
pub unsafe fn memory_file(flags: u64) -> i64 {
    const MAY_SEAL: u64 = 2;
    const NEVER_RUNS: u64 = 8;
    if flags & !0x1f != 0 { return EINVAL; }
    let number = passing(b"", 2, flags & 1 != 0);
    if let Some(open) = find(number as u64) { set_seals(&open, if flags & NEVER_RUNS != 0 { seal::RUN } else if flags & MAY_SEAL != 0 { 0 } else { seal::SEAL }); }
    number
}

/// What a program can promise about a file in memory, so that others may rely on it: that it never changes again in
/// one of these ways.
mod seal {
    pub const SEAL: u32 = 1;
    pub const SHRINK: u32 = 2;
    pub const GROW: u32 = 4;
    pub const WRITE: u32 = 8;
    /// The same, but for what was mapped before.
    pub const WRITE_LATER: u32 = 0x10;
    pub const RUN: u32 = 0x20;
}

/// Nobody asks when such a file was made. So that time holds its seals, as all processes see it there.
const SEALS: u32 = 0x5ea1_0000;

fn set_seals(open: &Open, seals: u32) -> bool {
    let What::File(handle) = open.what else { return false };
    unsafe { SetFileTime(handle, &((SEALS | seals) as u64), std::ptr::null(), std::ptr::null()) != 0 }
}

/// The seals of a file in memory, and how long it is.
fn seals(open: &Open) -> Option<(u32, u64)> {
    let What::File(handle) = open.what else { return None };
    if open.options.load(SeqCst) & HAS_NO_NAME == 0 { return None; }
    let mut info = FileInfo::default();
    unsafe { GetFileInformationByHandle(handle, &mut info) };
    (info.created[1] == 0 && info.created[0] & !0xff == SEALS).then_some((info.created[0] & 0xff, (info.size_high as u64) << 32 | info.size_low as u64))
}

/// Whether two opened files are the same one.
pub fn is_same(one: &Open, other: &Open) -> bool {
    let about = |open: &Open| {
        let (What::File(handle), mut info) = (&open.what, FileInfo::default()) else { return None };
        (unsafe { GetFileInformationByHandle(*handle, &mut info) } != 0).then_some((info.volume, info.number()))
    };
    Arc::ptr_eq(one, other) || about(one).is_some_and(|one| about(other) == Some(one))
}

/// Whether what a file is sealed against rules this out.
fn is_sealed(open: &Open, against: u32) -> bool { seals(open).is_some_and(|(seals, _)| seals & against != 0) }

/// How much of this may be written at a place, or at the file's own if that is None.
fn may_write(open: &Open, at: Option<u64>, size: u64) -> Result<u64, i64> {
    let Some((seals, end)) = seals(open).filter(|found| found.0 & !(seal::SEAL | seal::SHRINK | seal::RUN) != 0 && size > 0) else { return Ok(size) };
    if seals & (seal::WRITE | seal::WRITE_LATER) != 0 { return Err(NOT_ALLOWED); }
    let (What::File(handle), mut now) = (&open.what, 0) else { return Ok(size) };
    unsafe { SetFilePointerEx(*handle, 0, &mut now, 1) };
    let at = if open.status() & APPENDS != 0 { end } else { at.unwrap_or(now as u64) };
    if at >= end { Err(NOT_ALLOWED) } else { Ok(size.min(end - at)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe fn open_here(name: &str, flags: u64) -> i64 { unsafe { open(HERE, std::ffi::CString::new(name).unwrap().as_ptr() as u64, flags) } }
    unsafe fn call(name: &str, run: impl FnOnce(u64) -> i64) -> i64 { run(std::ffi::CString::new(name).unwrap().as_ptr() as u64) }

    #[test]
    fn numbers_share_a_file_as_on_linux() {
        let _alone = alone();
        unsafe {
            let a = passing(b"hello world", 2, true) as u64;
            let b = copy_from(a, 40, false) as u64;
            assert_eq!((b, control(a, 1, 0), control(b, 1, 0)), (40, 1, 0));
            let mut text = [0u8; 6];
            assert_eq!(read(a, text.as_mut_ptr() as u64, 6), 6);
            assert_eq!((seek(b, 0, 1), close(a), close(a)), (6, 0, EBADF));
            assert_eq!(control(b, 4, APPENDS as u64), 0);
            assert_eq!((write(b, b"!".as_ptr() as u64, 1), seek(b, 0, 2)), (1, 12));
            assert_eq!((copy_to(b, 41, false), close_range(40, 41, 0), seek(41, 0, 1)), (41, 0, EBADF));
            let (from, to) = (passing(b"0123456789", 0, false) as u64, passing(b"", 2, false) as u64);
            let mut start = 4u64;
            assert_eq!((copy(from, &raw mut start as u64, to, 0, 3), start), (3, 7));
            assert_eq!((copy(from, 0, to, 0, 99), seek(to, 0, 1)), (10, 13));
            let pipe = passing(b"", 2, false) as u64;
            assert_eq!((lock(pipe, 2), lock(pipe, 1 | 4), lock(pipe, 8)), (0, 0, 0));
            for number in [from, to, pipe] { close(number); }
        }
    }

    #[test]
    fn paths_work_from_a_folder_and_through_links() {
        let _alone = alone();
        let folder = std::env::temp_dir().join(format!("rattle-win-paths-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("inner")).unwrap();
        std::fs::write(folder.join("inner/a.txt"), "text").unwrap();
        let name = linux_name(&folder.to_string_lossy());
        unsafe {
            let at = open_here(&name, 0o20_0000) as u64;
            let file = call("inner/a.txt", |n| open(at, n, 0));
            assert!(file > 0, "{file}");
            assert_eq!(close(file as u64), 0);
            assert_eq!(call("inner", |n| open(at, n, 1)), -21);
            assert_eq!(call("inner/a.txt", |n| open(at, n, 0o20_0000)), -20);
            assert_eq!(call("inner/a.txt", |from| call("b.txt", |to| link(at, from, at, to))), 0);
            assert_eq!(call("b.txt", |n| set_mode(at, n, 0o444)), 0);
            assert_eq!((call("b.txt", |n| access(at, n, 2)), call("b.txt", |n| access(at, n, 4)), call("c", |n| access(at, n, 0))), (-13, 0, -2));
            assert_eq!(call("b.txt", |n| set_times(at, n, Some([[1_000_000_000, 500], [1_000_000_001, 0]]), true)), 0);
            let mut info = [0u64; 18];
            assert_eq!(call("b.txt", |n| stat(at, n, info.as_mut_ptr() as u64, true)), 0);
            assert_eq!((info[2], info[3] as u32, info[6], info[9], info[11]), (2, 0o100444, 4, 1_000_000_000, 1_000_000_001));
            assert_eq!((call("b.txt", |n| remove(at, n, true)), call("b.txt", |n| remove(at, n, false))), (-20, 0));
            let linked = call("inner", |target| call("way", |n| symbolic_link(target, at, n)));
            if linked == 0 {
                let mut text = [0u8; 9];
                assert_eq!((call("way", |n| read_link(at, n, text.as_mut_ptr() as u64, 9)), &text[..5]), (5, &b"inner"[..]));
                assert!(call("way/a.txt", |n| access(at, n, 4)) == 0 && call("way", |n| stat(at, n, info.as_mut_ptr() as u64, false)) == 0);
                assert_eq!((info[3] as u32, call("way", |n| remove(at, n, false))), (0o120777, 0));
            } else { assert_eq!(linked, -1); }
            close(at);
        }
        std::fs::remove_dir_all(folder).unwrap();
    }
}
