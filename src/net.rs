//! Sockets. Windows and Linux agree on most of this, but not on numbers.

use crate::calls::{get, put};
use crate::shared::Pass;
use crate::events::{self, Waits};
use crate::{local, signals};
use crate::local::Local;
use crate::pipes::{Kind, Who};
use crate::files::{self, NONBLOCKING, Open, What};
use crate::win::*;
use std::sync::{Mutex, Once, atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering::SeqCst}};

const NONE: usize = usize::MAX;
const LAST_ERROR: i32 = 0x1007;
const PEEK_AND_WAIT_ALL: u32 = 2;

fn error() -> i64 { -linux_error(unsafe { WSAGetLastError() }) }

fn linux_error(code: i32) -> i64 {
    match code {
        0 => 0, 10004 => 4, 10013 => 13, 10014 => 14, 10022 => 22, 10024 => 24, 10035 => 11, 10036 => 115, 10037 => 114,
        10038 => 88, 10039 => 89, 10040 => 90, 10042 => 92, 10043 => 93, 10045 => 95, 10047 => 97, 10048 => 98, 10049 => 99,
        10050 => 100, 10051 => 101, 10053 => 103, 10054 => 104, 10055 => 105, 10056 => 106, 10057 => 107, 10058 => 32,
        10060 => 110, 10061 => 111, 10065 => 113, _ => 5,
    }
}

/// How far a socket has come. Windows refuses many questions about one that isn't connected, and Linux answers them.
#[derive(Clone, Copy, PartialEq)]
#[repr(u8)]
pub enum Phase { New, Bound, Connecting, Connected, Listening }

pub struct Socket {
    pub handle: usize,
    /// Windows can put layers on a socket, and only this one can wait together with others.
    pub base: usize,
    pub is_datagram: bool,
    phase: AtomicU8,
    /// A connection was made, and no `connect` has said so yet.
    has_news: AtomicBool,
    /// The connection broke, and the program knows. Linux says it once, and Windows every time.
    is_over: AtomicBool,
    /// Nobody was there to get a datagram. Linux keeps one such error, and Windows puts each of them in the queue.
    is_refused: AtomicBool,
    /// 1 for a socket that the program doesn't want to read any more, 2 for one that it doesn't want to write.
    shut: AtomicU8,
    sent: AtomicU64,
}

impl Socket {
    /// What another process needs to use it too.
    pub fn give(&self, to: &files::Receiver) -> Result<Vec<u8>, i64> {
        let mut info = vec![0u8; PROTOCOL_INFO];
        if unsafe { WSADuplicateSocketW(self.handle, to.process.id, info.as_mut_ptr()) } != 0 { return Err(error()); }
        let mut all = vec![];
        info.put(&mut all);
        [self.is_datagram, self.has_news.load(SeqCst), self.is_over.load(SeqCst), self.is_refused.load(SeqCst)].put(&mut all);
        [self.phase() as u8, self.shut.load(SeqCst)].put(&mut all);
        self.sent.load(SeqCst).put(&mut all);
        Ok(all)
    }

    fn enter(&self, phase: Phase) {
        self.phase.store(phase as u8, SeqCst);
        events::changed();
    }

    fn phase(&self) -> Phase {
        use Phase::*;
        let phase = [New, Bound, Connecting, Connected, Listening][self.phase.load(SeqCst) as usize];
        if phase != Connecting || !self.has_connected() { return phase; }
        self.has_news.store(true, SeqCst);
        self.phase.store(Connected as u8, SeqCst);
        Connected
    }

    /// Why there is no connection, if it's over. It's said once.
    fn failure(&self) -> Option<i64> {
        let (mut code, mut size) = (0, 4);
        unsafe { getsockopt(self.handle, 0xffff, LAST_ERROR, (&raw mut code).cast(), &mut size) };
        if code != 0 { self.is_over.store(true, SeqCst); }
        (code != 0).then(|| -linux_error(code))
    }

    fn is_closed(&self) -> bool {
        const CLOSED: u32 = 0;
        const KEPT_FOR_A_WHILE: u32 = 10;
        details(self.handle).is_ok_and(|found| matches!(found[0], CLOSED | KEPT_FOR_A_WHILE))
    }

    fn waiting(&self) -> Result<u32, i64> {
        let mut count = 0;
        let code = unsafe { ioctlsocket(self.handle, 0x4004_667f, &mut count) };
        if code == 0 { Ok(count) } else { Err(error()) }
    }

    /// Takes the errors out of the queue of a datagram socket that has one receiver.
    fn sort(&self) {
        if !self.is_datagram || self.phase() != Phase::Connected { return; }
        static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
        let _turn = ONE_AT_A_TIME.lock();
        const PEEK: u32 = 2;
        let is_error = |mut flags: u32| {
            let (mut byte, mut got) = (0u8, 0);
            let buffer = WsaBuf { len: 1, buf: &mut byte };
            let code = unsafe { WSARecvFrom(self.handle, &buffer, 1, &mut got, &mut flags, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null(), std::ptr::null()) };
            code != 0 && error() == -104
        };
        while self.waiting().is_ok_and(|count| count > 0) && is_error(PEEK) {
            is_error(0);
            self.is_refused.store(true, SeqCst);
        }
    }

    /// Whether nobody was there, which is said once.
    fn take_refusal(&self) -> bool {
        self.sort();
        self.is_refused.swap(false, SeqCst)
    }

    fn has_connected(&self) -> bool {
        const SECONDS: i32 = 0x700c;
        let (mut time, mut size) = (u32::MAX, 4);
        unsafe { getsockopt(self.handle, 0xffff, SECONDS, (&raw mut time).cast(), &mut size) == 0 && time != u32::MAX }
    }

    /// What Linux says to somebody who waits for it without looking further, and whether to ask Windows too.
    pub fn ready_by_itself(&self) -> (u32, bool) {
        use events::{ERR, HUP, IN, OUT, RDHUP};
        let (phase, shut) = (self.phase(), self.shut.load(SeqCst));
        self.sort();
        let (seen, asks_windows) = match shut {
            _ if !self.is_datagram && self.is_over.load(SeqCst) => (IN | OUT | HUP | RDHUP, false),
            _ if !self.is_datagram => if matches!(phase, Phase::New | Phase::Bound) { (OUT | HUP | if shut & 1 != 0 { IN | RDHUP } else { 0 }, false) } else if shut & 1 != 0 { (IN | RDHUP, true) } else { (0, true) },
            3 => (IN | HUP | RDHUP, true),
            1 => (IN | RDHUP, true),
            _ if phase == Phase::New => (OUT, false),
            _ => (0, true),
        };
        (seen | if self.is_refused.load(SeqCst) { ERR } else { 0 }, asks_windows)
    }

    /// Both sides are done with a connection once the other one has closed it and this one doesn't write any more.
    pub fn stops_writing(&self) -> bool { !self.is_datagram && self.shut.load(SeqCst) & 2 != 0 }

    /// Linux picks a port if the program didn't.
    fn take_port(&self) {
        let (address, size) = unnamed(self);
        unsafe { crate::win::bind(self.handle, address.as_ptr(), size) };
    }

    /// How many bytes the other side hasn't got yet.
    pub fn unsent(&self) -> u32 {
        let Ok(found) = details(self.handle) else { return 0 };
        let (left, on_the_way) = (found[12] as u64 | (found[13] as u64) << 32, found[7] as u64);
        (self.sent.load(SeqCst).saturating_sub(left) + on_the_way) as u32
    }

    /// Sets one of Windows' own switches.
    fn switch(&self, what: u32, value: &[u8]) { unsafe { WSAIoctl(self.handle, what, value.as_ptr().cast(), value.len() as u32, std::ptr::null_mut(), 0, &mut 0, std::ptr::null(), std::ptr::null()) }; }
}

/// A socket, and what keeps it open meanwhile.
#[derive(Clone)]
struct Found(Open);

impl std::ops::Deref for Found {
    type Target = Socket;
    fn deref(&self) -> &Socket { match &self.0.what { What::Socket(socket) => socket, _ => unreachable!() } }
}

fn find(number: u64) -> Result<Found, i64> {
    let open = files::find(number).ok_or(-9i64)?;
    if let What::Socket(_) = open.what { Ok(Found(open)) } else { Err(-88) }
}

macro_rules! socket { ($number:expr) => { match find($number) { Ok(found) => found, Err(error) => return error } } }

/// A socket with a name, or one that could get a name, as long as it has no connection.
struct Named(Open);
impl std::ops::Deref for Named { type Target = Local; fn deref(&self) -> &Local { self.0.object().and_then(|o| o.local()).unwrap() } }
fn named(number: u64) -> Option<Named> { files::find(number).filter(|o| o.object().is_some_and(|o| o.local().is_some() && o.pair().is_none())).map(Named) }

/// One end of a connection that stays on this computer.
fn paired(number: u64) -> Option<Open> { files::find(number).filter(|o| o.object().is_some_and(|o| o.pair().is_some())) }

fn result(code: i32) -> i64 { if code == 0 { 0 } else { error() } }

/// IPv6 is family 10 on Linux and 23 on Windows.
unsafe fn address(at: u64, size: i32) -> ([u8; 128], i32) {
    let mut bytes = [0; 128];
    let size = size.clamp(0, 128);
    unsafe { std::ptr::copy_nonoverlapping(at as *const u8, bytes.as_mut_ptr(), if at == 0 { 0 } else { size as usize }) };
    if bytes[..2] == [10, 0] { bytes[0] = 23; }
    (bytes, size)
}

unsafe fn give_address(mut bytes: [u8; 128], size: i32, to: u64, to_size: u64) {
    if to == 0 || to_size == 0 { return; }
    if bytes[..2] == [23, 0] { bytes[0] = 10; }
    unsafe {
        let room = get::<u32>(to_size).min(size as u32);
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), to as *mut u8, room as usize);
        put(to_size, size as u32);
    }
}

/// Whether an unreachable receiver counts as an error. On Linux it does once there is only one, and on Windows always.
const TELLS_UNREACHABLE: u32 = 0x9800_000c;

unsafe fn finish(handle: usize, kind: i32, phase: Phase) -> i64 {
    const CLOSES_ON_EXEC: i32 = 0o200_0000;
    if kind as u32 & NONBLOCKING != 0 { unsafe { ioctlsocket(handle, 0x8004_667eu32 as i32, &mut 1) }; }
    let socket = Socket { handle, base: base_of(handle), is_datagram: kind & 15 == 2, phase: AtomicU8::new(phase as u8), has_news: false.into(), is_over: false.into(), is_refused: false.into(), shut: 0.into(), sent: 0.into() };
    if socket.is_datagram { socket.switch(TELLS_UNREACHABLE, &[0; 4]); }
    files::add(What::Socket(socket), 2 | kind as u32 & NONBLOCKING, kind & CLOSES_ON_EXEC != 0)
}

/// The size of Windows' `WSAPROTOCOL_INFOW`.
const PROTOCOL_INFO: usize = 628;

fn start() {
    static START: Once = Once::new();
    START.call_once(|| { unsafe { WSAStartup(0x0202, [0u8; 512].as_mut_ptr()) }; });
}

/// Windows can put layers on a socket, and this is the lowest.
fn base_of(handle: usize) -> usize {
    const GET_BASE: u32 = 0x4800_0022;
    let (mut base, mut size) = (handle, 0);
    unsafe { WSAIoctl(handle, GET_BASE, std::ptr::null(), 0, (&raw mut base).cast(), 8, &mut size, std::ptr::null(), std::ptr::null()) };
    base
}

/// A socket that another process gave to this one.
pub fn take_over(mut from: &[u8]) -> Option<Socket> {
    const AS_GIVEN: i32 = -1;
    start();
    let from = &mut from;
    let info = Vec::<u8>::take(from);
    let handle = unsafe { WSASocketW(AS_GIVEN, AS_GIVEN, AS_GIVEN, info.as_ptr().cast(), 0, 0x81) };
    if handle == NONE { return None; }
    let ([is_datagram, has_news, is_over, is_refused], [phase, shut], sent) = (<[bool; 4]>::take(from), <[u8; 2]>::take(from), u64::take(from));
    Some(Socket { handle, base: base_of(handle), is_datagram, phase: phase.into(), has_news: has_news.into(), is_over: is_over.into(), is_refused: is_refused.into(), shut: shut.into(), sent: sent.into() })
}

pub unsafe fn socket(family: i32, kind: i32, protocol: i32) -> i64 {
    start();
    const CLOSES_ON_EXEC: i32 = 0o200_0000;
    let family = match family {
        1 => return match local::socket((kind & 15) as u64, protocol) {
            Ok(socket) => files::add(What::Object(Box::new(socket)), 2 | kind as u32 & NONBLOCKING, kind & CLOSES_ON_EXEC != 0),
            Err(error) => error,
        },
        2 => 2, 10 => 23, _ => return -97
    };
    unsafe {
        let socket = WSASocketW(family, kind & 15, protocol, std::ptr::null(), 0, 0x81);
        if socket == NONE { error() } else { finish(socket, kind, Phase::New) }
    }
}

pub unsafe fn connect(number: u64, to: u64, size: i32) -> i64 {
    if let Some(open) = paired(number) {
        let is_name = unsafe { local::name_at(to, size) }.is_ok();
        return if is_name && open.object().and_then(|o| o.pair()).is_some_and(|p| p.kind() != Kind::Datagram) { -106 } else { -22 };
    }
    if let Some(named) = named(number) {
        const NOBODY: u16 = 0;
        if size >= 2 && named.kind() == Kind::Datagram && unsafe { get::<u16>(to) } == NOBODY { return named.disconnect(); }
        return match unsafe { local::name_at(to, size) } { Ok(name) => named.connect(&name, waits_here(&named.0, 0, true)), Err(error) => error };
    }
    let (address, size) = unsafe { address(to, size) };
    let socket = socket!(number);
    let before = socket.phase();
    match before {
        // The first one to ask once it's there hears that it worked.
        Phase::Connected if socket.has_news.swap(false, SeqCst) => return 0,
        Phase::Connected | Phase::Listening if !socket.is_datagram => return -106,
        Phase::Connecting => {
            let failure = if socket.is_over.load(SeqCst) { Some(-103) } else { socket.failure() };
            let Some(failure) = failure else { return -114 };
            socket.is_over.store(false, SeqCst);
            socket.enter(Phase::Bound);
            return failure;
        }
        _ => {}
    }
    if socket.is_datagram {
        socket.switch(TELLS_UNREACHABLE, &[1, 0, 0, 0]);
    } else if matches!(address[..5], [2, 0, _, _, 127]) || address[0] == 23 && address[8..24] == std::net::Ipv6Addr::LOCALHOST.octets() {
        // Windows tries a port of this computer that nobody listens at again and again for two seconds.
        const FIRST_TRIES: u32 = 0x9800_0011;
        const NO_MORE: [u8; 4] = [0xff, 0xff, 0xfe, 0];
        socket.switch(FIRST_TRIES, &NO_MORE);
    }
    let result = result(unsafe { crate::win::connect(socket.handle, address.as_ptr(), size) });
    socket.enter(match result { 0 => Phase::Connected, -11 | -114 | -115 => Phase::Connecting, _ => before });
    (socket.0.tell(0), socket.0.tell(1));
    if result == -11 { -115 } else { result }
}

pub unsafe fn bind(number: u64, to: u64, size: i32) -> i64 {
    if paired(number).is_some() { return -22; }
    if let Some(named) = named(number) { return match unsafe { local::name_at(to, size) } { Ok(name) => named.bind(&name), Err(error) => error }; }
    let (address, size) = unsafe { address(to, size) };
    let socket = socket!(number);
    let result = result(unsafe { crate::win::bind(socket.handle, address.as_ptr(), size) });
    if result == 0 { socket.enter(Phase::Bound); }
    result
}

pub unsafe fn listen(number: u64, backlog: i32) -> i64 {
    if let Some(error) = refused_by_pair(number) { return error; }
    if let Some(named) = named(number) { return named.listen(backlog); }
    let socket = socket!(number);
    if socket.is_datagram { return -95; }
    match socket.phase() {
        Phase::New => socket.take_port(),
        Phase::Connecting | Phase::Connected => return -22,
        _ => {}
    }
    let result = result(unsafe { crate::win::listen(socket.handle, backlog) });
    if result == 0 { socket.enter(Phase::Listening); }
    result
}

/// The pairs are connected from the start, so these calls never work on them.
fn refused_by_pair(number: u64) -> Option<i64> { Some(if paired(number)?.object()?.pair()?.kind() == crate::pipes::Kind::Datagram { -95 } else { -22 }) }

pub unsafe fn shutdown(number: u64, how: i32) -> i64 {
    if let Some(open) = paired(number).or(named(number).map(|n| n.0)) { return open.object().map_or(0, |o| o.shut_down(how as u32 as u64)); }
    let socket = socket!(number);
    if !(0..=2).contains(&how) { return -22; }
    if socket.phase() == Phase::Listening {
        // This is how a server tells a thread of its own that waits for the next connection to stop.
        if how != 1 { socket.enter(Phase::Bound); }
        return 0;
    }
    // Linux says that there is no connection, and still remembers this.
    if socket.phase() != Phase::Connected { socket.shut.fetch_or(how as u8 + 1, SeqCst); events::changed(); }
    if socket.phase() != Phase::Connected || !socket.is_datagram && (socket.is_over.load(SeqCst) || socket.is_closed()) { return -107; }
    // Windows breaks the connection if more arrives after this, or drops it without a word, and Linux doesn't.
    // Only a thread that waits for it right now needs Windows to wake it up.
    let needs_windows = socket.0.status() & NONBLOCKING == 0;
    let done = match how {
        _ if needs_windows => result(unsafe { crate::win::shutdown(socket.handle, how) }),
        1 | 2 if !socket.is_datagram => result(unsafe { crate::win::shutdown(socket.handle, 1) }),
        _ => 0,
    };
    if done != 0 && !socket.is_datagram { return done; }
    socket.has_news.store(false, SeqCst);
    socket.shut.fetch_or(how as u8 + 1, SeqCst);
    events::changed();
    0
}

pub unsafe fn accept(number: u64, from: u64, from_size: u64, kind: i32) -> i64 {
    if let Some(error) = refused_by_pair(number) { return error; }
    if let Some(named) = named(number) {
        const CLOSES_ON_EXEC: i32 = 0o200_0000;
        return match named.accept(waits_here(&named.0, 0, false)) {
            Ok((open, name)) => {
                open.set_status(2 | kind as u32 & NONBLOCKING);
                unsafe { local::tell_name(&name, from, from_size) };
                files::add_open(open, kind & CLOSES_ON_EXEC != 0)
            }
            Err(error) => error,
        };
    }
    let (mut bytes, mut size) = ([0; 128], 128);
    let listener = socket!(number);
    if listener.is_datagram { return -95; }
    if listener.0.status() & NONBLOCKING == 0 {
        while listener.phase() == Phase::Listening && !events::is_ready(&listener.0, events::IN) {
            if signals::interrupts() { return signals::RESTARTS; }
            events::wait_for(&listener.0, events::IN, None);
        }
    }
    if listener.phase() != Phase::Listening { return -22; }
    unsafe {
        let socket = crate::win::accept(listener.handle, bytes.as_mut_ptr(), &mut size);
        listener.0.tell(0);
        if socket == NONE { return error(); }
        // Windows lets the new socket inherit this, and Linux doesn't.
        if listener.0.status() & NONBLOCKING != 0 && kind as u32 & NONBLOCKING == 0 { ioctlsocket(socket, 0x8004_667eu32 as i32, &mut 0); }
        give_address(bytes, size, from, from_size);
        finish(socket, kind & !15 | 1, Phase::Connected)
    }
}

/// The address that stands for none.
fn unnamed(socket: &Socket) -> ([u8; 128], i32) {
    let (mut protocol, mut length, mut bytes) = ([0u8; 628], 628, [0; 128]);
    const PROTOCOL: i32 = 0x2005;
    const FAMILY: usize = 76;
    unsafe { getsockopt(socket.handle, 0xffff, PROTOCOL, protocol.as_mut_ptr(), &mut length) };
    bytes[..2].copy_from_slice(&protocol[FAMILY..FAMILY + 2]);
    (bytes, if bytes[0] == 2 { 16 } else { 28 })
}

pub unsafe fn name(number: u64, to: u64, to_size: u64, ask: unsafe extern "system" fn(usize, *mut u8, *mut i32) -> i32) -> i64 {
    let (mut bytes, mut size) = ([0; 128], 128);
    let asks_peer = ask as usize == getpeername as *const () as usize;
    if let Some(open) = paired(number) {
        let Some(pair) = open.object().and_then(|o| o.pair()) else { return -88 };
        if asks_peer && pair.is_alone() { return -107; }
        unsafe { local::tell_name(&pair.about(!asks_peer).name, to, to_size) };
        return 0;
    }
    if let Some(named) = named(number) {
        let Some(name) = (if asks_peer { named.partner() } else { Some(named.name()) }) else { return -107 };
        unsafe { local::tell_name(&name, to, to_size) };
        return 0;
    }
    let socket = socket!(number);
    unsafe {
        if asks_peer && (socket.phase() != Phase::Connected || !socket.is_datagram && socket.is_closed()) { return -107; }
        if ask(socket.handle, bytes.as_mut_ptr(), &mut size) != 0 {
            // Without an address yet, Linux says that there is none.
            if socket.phase() != Phase::New || asks_peer { return error(); }
            (bytes, size) = unnamed(&socket);
        }
        give_address(bytes, size, to, to_size);
    }
    0
}

pub unsafe fn send_to(number: u64, from: u64, size: u64, flags: u64, to: u64, to_size: i32) -> i64 {
    let buffer = WsaBuf { len: size.min(1 << 30) as u32, buf: from as *mut u8 };
    unsafe { send(number, &[buffer], flags, to, to_size, &[]) }
}

/// Windows says this when a time limit that the program set is over. Linux says then what it says without waiting.
const TIMED_OUT: i64 = -110;
const AGAIN: i64 = -11;

/// Windows has no flag for not waiting, so this asks first.
const DONT_WAIT: u64 = 0x40;

fn waits(open: &Open, flags: u64) -> bool { flags & DONT_WAIT == 0 && open.status() & NONBLOCKING == 0 }
/// The same for sockets of this computer, whose limits Windows doesn't know.
fn waits_here(open: &Open, flags: u64, writes: bool) -> Waits { if waits(open, flags) { open.waits(writes) } else { Waits::Never } }

/// Waits here until a socket is ready, as a signal couldn't end a call to Windows that waits. Returns what the call
/// has to say if it ends without that. A call with a limit of its own never starts again.
fn until_ready(socket: &Found, wanted: u32) -> Option<i64> {
    if !signals::may_interrupt() { return None; }
    const LIMITS: [i32; 2] = [0x1006, 0x1005];
    let (mut limit, mut size) = (0u32, 4);
    unsafe { getsockopt(socket.handle, 0xffff, LIMITS[(wanted != events::IN) as usize], (&raw mut limit).cast(), &mut size) };
    let end = if limit == 0 { None } else { events::after(limit as i64) };
    while !events::is_ready(&socket.0, wanted) {
        if end.is_some_and(|e| e <= std::time::Instant::now()) { return Some(AGAIN); }
        if signals::interrupts() { return Some(if end.is_some() { signals::EINTR } else { signals::RESTARTS }); }
        events::wait_for(&socket.0, wanted, end);
    }
    None
}

/// `gifts` are open files that go along, which only works with sockets of this computer.
unsafe fn send(number: u64, buffers: &[WsaBuf], flags: u64, to: u64, to_size: i32, gifts: &[Open]) -> i64 {
    let all_bytes = || -> Vec<u8> { buffers.iter().filter(|b| b.len > 0).flat_map(|b| unsafe { std::slice::from_raw_parts(b.buf, b.len as usize) }).copied().collect() };
    if let Some(open) = paired(number) {
        let (text, waits) = (all_bytes(), waits_here(&open, flags, true));
        let Some(object) = open.object() else { return -88 };
        let Some(pair) = object.pair().filter(|_| !gifts.is_empty()) else { return events::write(object, &text, waits) };
        let mut gifts = match pair.pack(gifts) { Ok(gifts) => gifts, Err(error) => return error };
        return events::write_by(object, &text, waits, |part| pair.send(part, &mut gifts));
    }
    if let Some(named) = named(number) {
        let name = if to == 0 || to_size == 0 { None } else { match unsafe { local::name_at(to, to_size) } { Ok(name) => Some(name), Err(error) => return error } };
        return named.send(&all_bytes(), name.as_deref(), gifts, waits_here(&named.0, flags, true));
    }
    let (address, size) = unsafe { address(to, to_size) };
    let (to, mut sent) = (if to == 0 { std::ptr::null() } else { address.as_ptr() }, 0);
    let socket = socket!(number);
    let is_waited_for = waits(&socket.0, flags);
    let size_of_all: u64 = buffers.iter().map(|b| b.len as u64).sum();
    if socket.is_datagram {
        if socket.phase() == Phase::New { (socket.take_port(), socket.enter(Phase::Bound)); }
        if size_of_all > 0xffff { return -90; }
        if to.is_null() && socket.phase() != Phase::Connected { return -89; }
        if socket.take_refusal() { return -111; }
        if socket.shut.load(SeqCst) & 2 != 0 { return -32; }
    } else {
        if !matches!(socket.phase(), Phase::Connecting | Phase::Connected) { return -32; }
        if socket.is_over.load(SeqCst) || socket.shut.load(SeqCst) & 2 != 0 { return socket.failure().unwrap_or(-32); }
        if socket.phase() == Phase::Connecting && !is_waited_for { return socket.failure().unwrap_or(AGAIN); }
    }
    if flags & DONT_WAIT != 0 && !events::is_ready(&socket.0, events::OUT) { return AGAIN; }
    if is_waited_for && let Some(result) = until_ready(&socket, events::OUT) { return result; }
    let code = unsafe { WSASendTo(socket.handle, buffers.as_ptr(), buffers.len() as u32, &mut sent, 0, to, if to.is_null() { 0 } else { size }, std::ptr::null(), std::ptr::null()) };
    if code != 0 || (sent as u64) < size_of_all { socket.0.tell(1); }
    socket.sent.fetch_add(sent as u64, SeqCst);
    if code == 0 { return sent as i64; }
    match error() {
        -104 if socket.is_datagram => -111,
        -103 | -104 => { socket.is_over.store(true, SeqCst); -32 }
        // Nobody to send to. Only a stream ends by that.
        -107 => if socket.is_datagram { -89 } else { -32 },
        TIMED_OUT => AGAIN,
        other => other,
    }
}

pub unsafe fn receive_from(number: u64, to: u64, size: u64, flags: u64, from: u64, from_size: u64) -> i64 {
    let buffer = WsaBuf { len: size.min(1 << 30) as u32, buf: to as *mut u8 };
    unsafe { receive(number, &[buffer], flags, from, from_size, &mut More::default()) }
}

/// What else came with a message.
#[derive(Default)]
struct More {
    /// There was no room for all of it.
    is_cut: bool,
    who: Who,
    gifts: Vec<Open>,
}

unsafe fn receive(number: u64, buffers: &[WsaBuf], flags: u64, from: u64, from_size: u64, more: &mut More) -> i64 {
    const PEEK: u64 = 2;
    const WHOLE_SIZE: u64 = 0x20;
    const WAITS_FOR_ALL: u64 = 0x100;
    if let Some(open) = paired(number).or(named(number).map(|n| n.0)) {
        let mut text = vec![0; buffers.iter().map(|b| b.len as usize).sum::<usize>().min(1 << 20)];
        let Some(object) = open.object() else { return -88 };
        let (removes, waits) = (flags & PEEK == 0, waits_here(&open, flags, false));
        let mut ask = |from: usize| match (object.pair(), object.local()) {
            (Some(pair), _) => pair.receive(&mut text[from..], removes, waits),
            (_, Some(local)) => local.receive(&mut text, removes, waits),
            _ => Err(-88),
        };
        let mut got = match ask(0) { Ok(got) => got, Err(error) => return error };
        let gets_all = flags & WAITS_FOR_ALL != 0 && removes && waits != Waits::Never && object.pair().is_some_and(|p| p.kind() == Kind::Stream);
        let room: usize = buffers.iter().map(|b| b.len as usize).sum::<usize>().min(1 << 20);
        while gets_all && got.gifts.is_none() && got.size > 0 && got.size < room {
            let Ok(next) = ask(got.size) else { break };
            if next.size == 0 { break; }
            (got.size, got.whole, got.gifts) = (got.size + next.size, got.whole + next.size, next.gifts);
        }
        let (size, whole) = (got.size, got.whole);
        (more.is_cut, more.who, more.gifts) = (whole > size, got.who, got.gifts.map_or(vec![], files::Parcel::open));
        let mut left = &text[..size];
        for buffer in buffers {
            let (part, rest) = left.split_at(left.len().min(buffer.len as usize));
            unsafe { std::ptr::copy_nonoverlapping(part.as_ptr(), buffer.buf, part.len()) };
            left = rest;
        }
        if from_size != 0 {
            let name = object.pair().filter(|p| p.kind() != Kind::Datagram).map_or(got.name, |p| p.about(false).name);
            unsafe { if name.is_empty() { put(from_size, 0u32); } else { local::tell_name(&name, from, from_size); } }
        }
        return if flags & WHOLE_SIZE != 0 { whole as i64 } else { size as i64 };
    }
    let (mut bytes, mut size, mut got) = ([0; 128], 128, 0);
    let socket = socket!(number);
    let is_waited_for = waits(&socket.0, flags);
    let is_shut = socket.shut.load(SeqCst) & 1 != 0;
    match socket.phase() {
        // Nothing can arrive as long as it has no port, which another thread may still give it.
        Phase::New if socket.is_datagram && is_shut => return if is_waited_for { 0 } else { AGAIN },
        Phase::New if socket.is_datagram => loop { if !is_waited_for { return AGAIN; } if socket.phase() != Phase::New { break; } if signals::interrupts() { return signals::RESTARTS; } unsafe { Sleep(10) }; },
        _ if !socket.is_datagram && socket.is_over.load(SeqCst) => return 0,
        Phase::Connecting if !is_waited_for => return socket.failure().unwrap_or(AGAIN),
        Phase::New | Phase::Bound | Phase::Listening if !socket.is_datagram => return if is_shut { 0 } else { -107 },
        _ => {}
    }
    if socket.take_refusal() { return -111; }
    if (flags & DONT_WAIT != 0 || is_shut && socket.is_datagram) && socket.waiting() == Ok(0) && (is_shut || !events::is_ready(&socket.0, events::IN)) {
        return if is_shut && (is_waited_for || !socket.is_datagram) { 0 } else { AGAIN };
    }
    if is_waited_for && let Some(result) = until_ready(&socket, events::IN) { return result; }
    let room = buffers.iter().map(|b| b.len as i64).sum();
    // Windows can't say how long a message is that doesn't fit, so this takes the rest too.
    let mut rest = vec![0u8; if flags & WHOLE_SIZE != 0 { 1 << 16 } else { 0 }];
    let all = [buffers, &[WsaBuf { len: rest.len() as u32, buf: rest.as_mut_ptr() }]].concat();
    let buffers = if rest.is_empty() { buffers } else { &all };
    let mut flags = flags as u32 & PEEK_AND_WAIT_ALL | (flags as u32 & 0x100) >> 5;
    let code = unsafe { WSARecvFrom(socket.handle, buffers.as_ptr(), buffers.len() as u32, &mut got, &mut flags, bytes.as_mut_ptr(), &mut size, std::ptr::null(), std::ptr::null()) };
    socket.0.tell(0);
    let result = if code == 0 { got as i64 } else { match error() { -32 => return if is_shut && socket.is_datagram && !is_waited_for { AGAIN } else { 0 }, -90 => room, TIMED_OUT => return AGAIN, AGAIN if is_shut && !socket.is_datagram => return 0, -104 if socket.is_datagram => { socket.sort(); socket.is_refused.store(false, SeqCst); return -111 }, other @ (-103 | -104) => { socket.is_over.store(true, SeqCst); return other }, other => return other } };
    more.is_cut = if code != 0 { true } else { result > room };
    unsafe { give_address(bytes, size, from, from_size) };
    result
}

unsafe fn buffers(message: u64) -> Vec<WsaBuf> {
    unsafe {
        let (list, count) = (get::<u64>(message + 16), get::<u64>(message + 24).min(1024));
        (0..count).map(|i| get::<[u64; 2]>(list + 16 * i)).map(|[at, size]| WsaBuf { len: size.min(1 << 30) as u32, buf: at as *mut u8 }).collect()
    }
}

/// What goes along with a message, such as open files: what it is, and where its bytes are.
unsafe fn extras(message: u64) -> Result<Vec<(u64, u64, u64)>, i64> {
    let (mut at, end) = unsafe { (get::<u64>(message + 32), get::<u64>(message + 32).saturating_add(get::<u64>(message + 40))) };
    let mut all = vec![];
    while at != 0 && at + HEAD <= end {
        let (size, kind) = unsafe { (get::<u64>(at), get::<u64>(at + 8)) };
        if size < HEAD || size > end - at { return Err(-22); }
        all.push((kind, at + HEAD, size - HEAD));
        at += size.next_multiple_of(8);
    }
    Ok(all)
}
const HEAD: u64 = 16;
/// Level and kind, as they stand in memory.
const FILES: u64 = 1 << 32 | 1;
const SENDER: u64 = 2 << 32 | 1;

pub unsafe fn send_message(number: u64, message: u64, flags: u64) -> i64 {
    unsafe {
        let mut gifts = vec![];
        if paired(number).is_some() || named(number).is_some() {
            const MOST: usize = 253;
            let extras = match extras(message) { Ok(extras) => extras, Err(error) => return error };
            for (_, at, size) in extras.into_iter().filter(|e| e.0 == FILES) {
                for n in 0..size / 4 { match files::find(get::<u32>(at + 4 * n) as u64) { Some(open) => gifts.push(open), None => return -9 } }
            }
            if gifts.len() > MOST { return -22; }
        }
        send(number, &buffers(message), flags, get(message), get(message + 8), &gifts)
    }
}

pub unsafe fn receive_message(number: u64, message: u64, flags: u64) -> i64 {
    const TELLS_SENDER: u64 = 16;
    const CLOSES_ON_EXEC: u64 = 0x4000_0000;
    const IS_CUT: u32 = 0x20;
    const LOST_SOME: u32 = 8;
    unsafe {
        let from = get::<u64>(message);
        let mut more = More::default();
        let got = receive(number, &buffers(message), flags, from, if from == 0 { 0 } else { message + 8 }, &mut more);
        if got < 0 { return got; }
        let (to, room, mut used) = (get::<u64>(message + 32), if get::<u64>(message + 32) == 0 { 0 } else { get::<u64>(message + 40) }, 0);
        let mut seen = if more.is_cut { IS_CUT } else { 0 } | (flags & CLOSES_ON_EXEC) as u32;
        if files::find(number).is_some_and(|o| o.object().is_some_and(|o| o.pair().is_some() || o.local().is_some()) && o.remembers(1, TELLS_SENDER)) {
            if room >= HEAD + 12 { put(to, HEAD + 12); put(to + 8, SENDER); put(to + HEAD, more.who); used = (HEAD + 16).min(room); } else { seen |= LOST_SOME; }
        }
        if !more.gifts.is_empty() {
            let fit = (room - used).saturating_sub(HEAD) / 4;
            if (more.gifts.len() as u64) > fit { seen |= LOST_SOME; }
            let numbers: Vec<i32> = more.gifts.drain(..).take(fit as usize).map(|open| files::add_open(open, flags & CLOSES_ON_EXEC != 0) as i32).collect();
            if !numbers.is_empty() {
                let (at, size) = (to + used, HEAD + 4 * numbers.len() as u64);
                (put(at, size), put(at + 8, FILES));
                for (n, number) in numbers.iter().enumerate() { put(at + HEAD + 4 * n as u64, *number); }
                used = (used + size.next_multiple_of(8)).min(room);
            }
        }
        (put(message + 40, used), put(message + 48, seen));
        got
    }
}

/// Linux's `FIONBIO`.
/// Sends or receives several messages at once. Returns how many, unless the first one failed already.
pub unsafe fn many(count: u64, messages: u64, one: impl Fn(u64, bool) -> i64) -> i64 {
    const SIZE: u64 = 64;
    const MOST: u64 = 1024;
    for n in 0..count.min(MOST) {
        let at = messages + n * SIZE;
        let done = one(at, n == 0);
        if done < 0 { return if n == 0 { done } else { n as i64 }; }
        unsafe { put(at + 56, done as u32) };
    }
    count.min(MOST) as i64
}

pub unsafe fn receive_many(number: u64, messages: u64, count: u64, flags: u64, timeout: u64) -> i64 {
    const WAIT_FOR_ONE: u64 = 0x1_0000;
    unsafe {
        let end = match events::after_span(timeout) { Ok(end) => end, Err(error) => return error };
        many(count, messages, |at, is_first| {
            // Linux looks at the time only after each message.
            let is_late = !is_first && end.is_some_and(|end| std::time::Instant::now() >= end);
            if is_late { return -11; }
            receive_message(number, at, flags & !WAIT_FOR_ONE | if !is_first && flags & WAIT_FOR_ONE != 0 { DONT_WAIT } else { 0 })
        })
    }
}

pub unsafe fn set_blocking(number: u64, value: u64) -> i64 {
    unsafe { result(ioctlsocket(socket!(number).handle, 0x8004_667eu32 as i32, &mut (get::<u32>(value) != 0).into())) }
}

/// How many bytes wait to be read.
pub unsafe fn unread(number: u64, to: u64) -> i64 {
    let socket = socket!(number);
    if socket.phase() == Phase::Listening { return -22; }
    socket.sort();
    match socket.waiting() {
        // Windows counts all messages, and Linux the first one.
        Ok(count) if socket.is_datagram && count > 0 => {
            let (mut all, mut got, mut flags) = (vec![0u8; 1 << 16], 0, 2);
            let buffer = WsaBuf { len: 1 << 16, buf: all.as_mut_ptr() };
            let code = unsafe { WSARecvFrom(socket.handle, &buffer, 1, &mut got, &mut flags, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null(), std::ptr::null()) };
            unsafe { put(to, if code == 0 { got } else { 0 }) };
            0
        }
        Ok(count) => { unsafe { put(to, count) }; 0 }
        Err(error) => error,
    }
}

/// What Windows knows of a connection, as its `TCP_INFO_v0` has it.
fn details(socket: usize) -> Result<[u32; 22], i64> {
    const ASK: u32 = 0xd800_0027;
    let (mut found, mut size) = ([0u32; 22], 0);
    let code = unsafe { WSAIoctl(socket, ASK, (&raw const size).cast(), 4, found.as_mut_ptr().cast(), 88, &mut size, std::ptr::null(), std::ptr::null()) };
    if code == 0 { Ok(found) } else { Err(error()) }
}

/// The part of Linux's `tcp_info` that Windows can answer.
fn connection(socket: usize) -> Result<[u32; 62], i64> {
    let (found, mut info) = (details(socket)?, [0u32; 62]);
    const STATES: [u32; 11] = [7, 10, 2, 3, 1, 4, 5, 8, 11, 9, 6];
    info[0] = STATES[found[0].min(10) as usize];
    (info[4], info[5], info[6]) = (found[1], found[1], found[7] / found[1].max(1));
    (info[17], info[20], info[25]) = (found[5], found[8] / found[1].max(1), found[17] / found[1].max(1));
    (info[30], info[31]) = (found[12], found[13]);
    (info[32], info[33]) = (found[14], found[15]);
    Ok(info)
}

/// Where Windows has an option that is one number, if it means the same there.
fn option(level: u64, name: u64) -> Option<(i32, i32)> {
    const SOCKET: i32 = 0xffff;
    Some(match (level, name) {
        (1, 3) => (SOCKET, 0x1008),
        (1, 6) => (SOCKET, 0x20),
        (1, 7) => (SOCKET, 0x1001),
        (1, 8) => (SOCKET, 0x1002),
        (1, 9) => (SOCKET, 8),
        (1, 30) => (SOCKET, 2),
        (6, 1) => (6, 1),
        (6, 4) => (6, 3),
        (6, 5) => (6, 17),
        (6, 6) => (6, 16),
        (6, 18) => (6, 14),
        (0, 1) => (0, 3),
        (0, 2) => (0, 4),
        (0, 32) => (0, 9),
        (0, 33) => (0, 10),
        (0, 34) => (0, 11),
        (41, 16) => (41, 4),
        (41, 17) => (41, 9),
        (41, 18) => (41, 10),
        (41, 19) => (41, 11),
        (41, 26) => (41, 27),
        _ => return None,
    })
}

/// Windows already lets a server reuse its port, and its own option means something else. An acknowledgement that
/// goes out at once isn't for the program to choose. Both are remembered only.
fn is_remembered(level: u64, name: u64) -> bool { matches!((level, name), (1, 2 | 15) | (6, 12) | (0, 10 | 11) | (41, 23 | 25)) }

const NO_SUCH_OPTION: i64 = -92;
/// Programs don't count on the options that Linux got later, such as 77, which opens the process on the other side. They
/// have to hear that these are missing.
const NEWER: u64 = 47;

/// Linux acknowledges at once until a program says otherwise.
fn starts_on(level: u64, name: u64) -> bool { (level, name) == (6, 12) }

pub unsafe fn set_option(number: u64, level: u64, name: u64, value: u64, size: i32) -> i64 {
    const ONE_PORT_FOR_MANY: u64 = 15;
    if let Some(open) = paired(number).or(named(number).map(|n| n.0)) {
        if level != 1 || name == ONE_PORT_FOR_MANY { return -95; }
        if name >= NEWER { return NO_SUCH_OPTION; }
        if let (20 | 21, 16..) = (name, size) {
            let [seconds, micros] = unsafe { get::<[i64; 2]>(value) };
            if !(0..1_000_000).contains(&micros) { return -33; }
            // Linux takes a time in the past for none at all.
            open.limits[(name == 21) as usize].store(if seconds < 0 { 1 } else { (seconds as u64).saturating_mul(1_000_000).saturating_add(micros as u64) }, SeqCst);
            return 0;
        }
        if matches!(name, 2 | 6 | 9 | 16) && size >= 4 { open.remember(level, name, unsafe { get::<i32>(value) } != 0); }
        return 0;
    }
    let socket = socket!(number);
    let open = &socket.0;
    let set = |(level, name): (i32, i32), value: &[u8]| result(unsafe { setsockopt(socket.handle, level, name, value.as_ptr(), value.len() as i32) });
    unsafe {
        if size < 4 && !(level == 0 && size > 0) { return -22; }
        let word = if size < 4 { get::<u8>(value) as i32 } else { get::<i32>(value) };
        match (level, name) {
            (6, _) if socket.is_datagram => NO_SUCH_OPTION,
            _ if is_remembered(level, name) => { open.remember(level, name, (word != 0) != starts_on(level, name)); 0 }
            (6, 18) if word < 0 => -22,
            (1, 3 | 4 | 30) => -92,
            (1, 13) if size >= 8 => set((0xffff, 0x80), &[word as u16, get::<i32>(value + 4).clamp(0, 65535) as u16].map(u16::to_le_bytes).concat()),
            (1, 20 | 21) if size >= 16 => {
                let [seconds, micros] = get::<[u64; 2]>(value);
                if micros >= 1_000_000 { return -33; }
                let time = (seconds.saturating_mul(1000).saturating_add(micros.div_ceil(1000))).min(i32::MAX as u64) as i32;
                set((0xffff, if name == 20 { 0x1006 } else { 0x1005 }), &time.to_le_bytes())
            }
            // Joining and leaving a group of receivers.
            (0, 35 | 36) if size >= 8 => set((0, name as i32 - 23), &get::<[u8; 8]>(value)),
            (41, 20 | 21) if size >= 20 => set((41, name as i32 - 8), &get::<[u8; 20]>(value)),
            _ => match option(level, name).map_or(NO_SUCH_OPTION, |to| set(to, &word.to_le_bytes())) {
                // Linux takes some for every kind of socket, even where they do nothing.
                NO_SUCH_OPTION if matches!((level, name), (1, 6 | 9)) => { open.remember(level, name, word != 0); 0 }
                done => done,
            },
        }
    }
}

pub unsafe fn get_option(number: u64, level: u64, name: u64, value: u64, size: u64) -> i64 {
    let (mut answer, mut length) = ([0i32; 4], 4u32);
    if (level, name) == (6, 11) {
        return match connection(socket!(number).handle) {
            Ok(info) => unsafe {
                let room = get::<u32>(size).min(4 * info.len() as u32);
                std::ptr::copy_nonoverlapping(info.as_ptr().cast::<u8>(), value as *mut u8, room as usize);
                put(size, room);
                0
            },
            Err(error) => error,
        };
    }
    const FAMILY: u64 = 39;
    const PROTOCOL: u64 = 38;
    if let Some(open) = paired(number).or(named(number).map(|n| n.0)) {
        let Some(object) = open.object() else { return -88 };
        let (pair, local) = (object.pair(), object.local());
        let kind = pair.map(|p| p.kind()).or(local.map(|l| l.kind())).map_or(0, |k| k as i32);
        match (level, name) {
            (1, 17) => {
                let who = pair.map(|p| p.about(false).who).or(local.map(|l| l.who())).unwrap_or_default();
                ([answer[0], answer[1], answer[2]], length) = (who.map(|n| n as i32), 12);
            }
            (1, FAMILY) => answer[0] = 1,
            (1, 30) => answer[0] = local.is_some_and(|l| pair.is_none() && l.listens()) as i32,
            (1, 28 | 31 | NEWER..) => return NO_SUCH_OPTION,
            (1, 20 | 21) => {
                let limit = open.limits[(name == 21) as usize].load(SeqCst);
                ([answer[0], answer[2]], length) = ([(limit / 1_000_000) as i32, (limit % 1_000_000) as i32], 16);
            }
            (1, 3) => answer[0] = kind, (1, 4) => answer[0] = pair.map_or(0, |p| p.take_error()), (1, 7 | 8) => answer[0] = crate::pipes::BUFFER as i32,
            (1, _) => answer[0] = open.remembers(level, name) as i32, _ => return -95,
        }
    } else {
        let socket = socket!(number);
        let open = &socket.0;
        let ask = |(level, name): (i32, i32)| {
            let (mut answer, mut length) = (0i32, 4);
            let code = unsafe { getsockopt(socket.handle, level, name, (&raw mut answer).cast(), &mut length) };
            if code == 0 { Ok(answer) } else { Err(error()) }
        };
        let found = match (level, name) {
            (6, _) if socket.is_datagram => Err(-95),
            _ if is_remembered(level, name) => Ok((open.remembers(level, name) != starts_on(level, name)) as i32),
            (1, 4) if socket.take_refusal() => Ok(111),
            (1, 4) => Ok(if socket.is_over.load(SeqCst) && !socket.is_datagram { 0 } else { -socket.failure().unwrap_or(0) as i32 }),
            (1, 30) if socket.is_datagram => Ok(0),
            (1, FAMILY) => Ok(if unnamed(&socket).0[0] == 2 { 2 } else { 10 }),
            (1, PROTOCOL) => Ok(if socket.is_datagram { 17 } else { 6 }),
            (1, 13) => ask((0xffff, 0x80)).map(|both| { (answer[1], length) = (both >> 16, 8); both & 0xffff }),
            (1, 20 | 21) => ask((0xffff, if name == 20 { 0x1006 } else { 0x1005 })).map(|ms| { (answer[2], length) = (ms % 1000 * 1000, 16); ms / 1000 }),
            _ => match option(level, name).map_or(Err(NO_SUCH_OPTION), ask) {
                Err(NO_SUCH_OPTION) if matches!((level, name), (1, 6 | 9)) => Ok(open.remembers(level, name) as i32),
                Ok(on) if matches!((level, name), (1, 6 | 9) | (6, 1)) => Ok((on != 0) as i32),
                other => other,
            },
        };
        answer[0] = match found { Ok(first) => first, Err(error) => return error };
    }
    unsafe {
        let room = get::<u32>(size).min(length);
        std::ptr::copy_nonoverlapping(answer.as_ptr().cast::<u8>(), value as *mut u8, room as usize);
        put(size, room);
    }
    0
}
