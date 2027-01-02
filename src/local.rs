//! Sockets that stay on this computer, as `AF_UNIX` has them. They find each other by a file or by a name of their own,
//! in all processes. Windows has such sockets too, but without datagrams, without names that aren't files, and
//! without passing open files on.

use crate::calls::{get, put};
use crate::display::{self, older};
use crate::events::{Waits, self, AGAIN, EINVAL, HUP, IN, OUT, Object, RDHUP, Turn, when};
use crate::files::{self, Open, Parcel, Receiver, What};
use crate::pipes::{self, About, BUFFER, Got, Kind, Mail, Message, Paired, Who};
use crate::shared::{Pass, Process, Shared, State, pass};
use crate::{signals, sound};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering::SeqCst};
use std::sync::{Arc, Mutex, OnceLock};

const REFUSED: i64 = -111;
const NOT_CONNECTED: i64 = -107;
const WRONG_KIND: i64 = -91;
const IN_USE: i64 = -98;
/// As many datagrams wait at one socket, and then whoever sends more has to wait as well.
const MOST_DATAGRAMS: u32 = 11;
const MOST_BYTES: usize = 3 << 19;

/// What others see of a socket with a name: who wants to connect to it, or what they sent to it.
pub struct Post {
    queue: VecDeque<Message>,
    /// How many may wait here. None, as long as a stream socket doesn't listen.
    most: u32,
    news: [u32; 2],
    name: Vec<u8>,
    kind: u8,
    who: Who,
    /// The only one that it gets datagrams from, or 0.
    partner: u64,
    is_shut: bool,
    is_gone: bool,
}
pass!(Post { queue, most, news, name, kind, who, partner, is_shut, is_gone });

impl State for Post {
    const MOST: usize = 2 << 20;
    fn closed(&mut self, side: usize) { if side == OWNER { self.is_gone = true; } self.news[1] += 1; }
    fn changed(shared: &Shared<Post>) { pipes::pass_on(shared); }
}

impl Mail for Post {
    const SIDES: usize = 1;
    fn letters(&self, _side: usize) -> &VecDeque<Message> { &self.queue }
    fn letters_mut(&mut self, _side: usize) -> &mut VecDeque<Message> { &mut self.queue }
}

impl Post {
    fn new(kind: Kind, name: &[u8]) -> Post {
        let most = if kind == Kind::Datagram { MOST_DATAGRAMS } else { 0 };
        Post { queue: VecDeque::new(), most, news: [0; 2], name: name.to_vec(), kind: kind as u8, who: pipes::who(), partner: 0, is_shut: false, is_gone: false }
    }

    fn has_room(&self, size: usize) -> bool {
        self.queue.is_empty() || self.queue.len() < self.most as usize && self.queue.iter().map(|m| m.bytes.len()).sum::<usize>() + size <= MOST_BYTES
    }
}

/// Who has a name holds this side of it, and whoever wants to hear of changes there the other one.
const OWNER: usize = 0;
const GUEST: usize = 1;

pub struct Local {
    kind: Kind,
    turn: Turn,
    news: AtomicU32,
    post: OnceLock<Arc<Shared<Post>>>,
    /// The connection, for all but datagrams.
    pair: OnceLock<Paired>,
    /// Where datagrams go to if the program doesn't say.
    target: Mutex<Option<Guest>>,
    shut: AtomicU8,
}

/// Hears of changes at somebody else's socket while it lives.
#[derive(Clone)]
struct Guest(Arc<Visit>);
struct Visit(Arc<Shared<Post>>);

impl Guest {
    fn at(post: &Arc<Shared<Post>>) -> Guest { post.give(Process::own(), [0, 1]); Guest(Arc::new(Visit(post.clone()))) }
    fn post(&self) -> &Arc<Shared<Post>> { &self.0.0 }
}
impl Drop for Visit { fn drop(&mut self) { self.0.leave(GUEST); } }

// Names

/// The name in Linux's `sockaddr_un`. One that starts with a zero byte isn't a file's.
pub unsafe fn name_at(at: u64, size: i32) -> Result<Vec<u8>, i64> {
    if !(2..=110).contains(&size) || unsafe { get::<u16>(at) } != 1 { return Err(EINVAL); }
    let bytes = unsafe { std::slice::from_raw_parts((at + 2) as *const u8, size as usize - 2) };
    Ok(match bytes.first() {
        Some(0) | None => bytes.to_vec(),
        _ => bytes.split(|&b| b == 0).next().unwrap_or_default().to_vec(),
    })
}

pub unsafe fn tell_name(name: &[u8], to: u64, to_size: u64) {
    if to_size == 0 { return; }
    let mut all = vec![1, 0];
    all.extend(name);
    if name.first().is_some_and(|&b| b != 0) { all.push(0); }
    unsafe {
        let room = all.len().min(get::<u32>(to_size) as usize);
        if to != 0 { std::ptr::copy_nonoverlapping(all.as_ptr(), to as *mut u8, room); }
        put(to_size, all.len() as u32);
    }
}

/// Names that aren't files are apart for each kind of socket.
fn number_of(name: &[u8], kind: Kind) -> u64 {
    let hash = [kind as u8].iter().chain(name).fold(0xcbf2_9ce4_8422_2325u64, |hash, &byte| (hash ^ byte as u64).wrapping_mul(0x100_0000_01b3));
    1 << 62 | hash & ((1 << 62) - 1)
}

fn find(name: &[u8], kind: Kind) -> Result<Arc<Shared<Post>>, i64> {
    let id = match name.first() { None => return Err(EINVAL), Some(0) => number_of(name, kind), _ => files::find_socket(name)? };
    let post: Arc<Shared<Post>> = Shared::open(id).ok_or(REFUSED)?;
    let (is_gone, its) = { let seen = post.lock(); (seen.is_gone, seen.kind) };
    if is_gone { Err(REFUSED) } else if its != kind as u8 { Err(WRONG_KIND) } else { Ok(post) }
}

// Calls

pub fn socket(kind: u64, protocol: i32) -> Result<Local, i64> {
    if !matches!(protocol, 0 | 1) { return Err(-93); }
    let kind = Kind::of(kind).ok_or(-94i64)?;
    Ok(Local { kind, turn: Turn::new(), news: 0.into(), post: OnceLock::new(), pair: OnceLock::new(), target: Mutex::new(None), shut: 0.into() })
}

impl Local {
    pub fn kind(&self) -> Kind { self.kind }
    pub fn name(&self) -> Vec<u8> { self.post.get().map_or(vec![], |post| post.lock().name.clone()) }
    pub fn partner(&self) -> Option<Vec<u8>> { self.target.lock().unwrap().as_ref().map(|guest| guest.post().lock().name.clone()) }
    pub fn listens(&self) -> bool { self.kind != Kind::Datagram && self.post.get().is_some_and(|post| post.lock().most > 0) }
    pub fn who(&self) -> Who { if self.listens() { self.post.get().unwrap().lock().who } else { [0, u32::MAX, u32::MAX] } }

    /// Something else than before tells from now on what this is ready for.
    fn moves(&self) {
        self.news.fetch_add(1, SeqCst);
        self.turn.next();
    }

    pub fn bind(&self, name: &[u8]) -> i64 {
        if self.post.get().is_some() { return EINVAL; }
        let post = match name.first() {
            None => {
                // It gets a name that nobody has.
                static NEXT: AtomicU32 = AtomicU32::new(0);
                let start = std::process::id().wrapping_mul(2_654_435_761) >> 12;
                let free = (0..1 << 20).find_map(|_| reserve(self.kind, format!("\0{:05x}", (start + NEXT.fetch_add(1, SeqCst)) & 0xf_ffff).as_bytes()));
                match free { Some(post) => post, None => return -28 }
            }
            Some(0) => match reserve(self.kind, name) { Some(post) => post, None => return IN_USE },
            _ => {
                let id = match files::make_socket(name) { Ok(id) => id, Err(-17) => return IN_USE, Err(error) => return error };
                let post = Shared::with_id(id, Post::new(self.kind, name), [1, 0]);
                if !post.publish() { return -12; }
                post
            }
        };
        if self.post.set(post).is_err() { return EINVAL; }
        self.moves();
        0
    }

    pub fn listen(&self, backlog: i32) -> i64 {
        if self.kind == Kind::Datagram { return -95; }
        let Some(post) = self.post.get() else { return EINVAL };
        let mut state = post.lock();
        (state.most, state.who) = ((backlog as u32).min(4096) + 1, pipes::who());
        drop(state);
        self.moves();
        0
    }

    pub fn connect(&self, name: &[u8], waits: Waits) -> i64 {
        let post = match find(name, self.kind) {
            Ok(post) => post,
            // Nobody else shows windows here, so the bridge does.
            Err(_) if self.kind == Kind::Stream && display::is_at(name) && self.pair.get().is_none() => {
                let _ = self.pair.set(display::welcome(self.kind, About { who: pipes::who(), name: self.name() }, name));
                self.moves();
                return 0;
            }
            // It's the same with sound.
            Err(_) if self.kind == Kind::Stream && sound::is_at(name) && self.pair.get().is_none() => {
                let _ = self.pair.set(sound::welcome(About { who: pipes::who(), name: self.name() }, name));
                self.moves();
                return 0;
            }
            Err(error) if older::is_at(name) => match older::start().and_then(|helper| older::wait(helper, || find(name, self.kind).ok())) { Some(post) => post, None => return error },
            Err(error) => return error,
        };
        if self.kind == Kind::Datagram {
            let own = self.post.get().map_or(u64::MAX, |own| own.id);
            let partner = post.lock().partner;
            if partner != 0 && partner != own { return -1; }
            if let Some(own) = self.post.get() { own.lock().partner = post.id; }
            *self.target.lock().unwrap() = Some(Guest::at(&post));
            self.moves();
            return 0;
        }
        if self.listens() { return EINVAL; }
        let guest = Guest::at(&post);
        loop {
            let seen = post.turn.now();
            let (most, is_shut, has_room, who) = { let state = post.lock(); (state.most, state.is_shut || state.is_gone, state.has_room(0), state.who) };
            if most == 0 || is_shut { return REFUSED; }
            if has_room {
                let Some(keeper) = pipes::keeper(&post, OWNER) else { return REFUSED };
                let own = About { who: pipes::who(), name: self.name() };
                let (mine, its) = pipes::pair_of(self.kind, [own, About { who, name: name.to_vec() }]);
                if older::is_at(name) { older::use_it(); }
                let its = files::new_open(What::Object(Box::new(its)), 2);
                let parcel = match Parcel::pack(&[its], keeper) { Ok(parcel) => parcel, Err(_) => return REFUSED };
                let mut state = post.lock();
                state.queue.push_back(Message { bytes: vec![], start: 0, weight: 0, who: pipes::who(), name: self.name(), gifts: Some(parcel) });
                state.news[0] += 1;
                drop(state);
                post.turn.next();
                drop(guest);
                if self.pair.set(mine).is_err() { return -106; }
                self.moves();
                return 0;
            }
            if waits.is_over() { return AGAIN; }
            if signals::interrupts() { return waits.when_interrupted(); }
            guest.post().turn.wait(seen, waits.end());
        }
    }

    pub fn disconnect(&self) -> i64 {
        if let Some(own) = self.post.get() { own.lock().partner = 0; }
        *self.target.lock().unwrap() = None;
        self.moves();
        0
    }

    /// The next connection, and the name of who made it.
    pub fn accept(&self, waits: Waits) -> Result<(Open, Vec<u8>), i64> {
        if self.kind == Kind::Datagram { return Err(-95); }
        let post = self.post.get().ok_or(EINVAL)?;
        loop {
            let seen = post.turn.now();
            let next = {
                let state = post.lock();
                if state.most == 0 || state.is_shut { return Err(EINVAL); }
                // Another process may have asked for the first one already.
                state.queue.iter().filter_map(|m| m.gifts.as_ref()).find(|g| g.is_free()).map(|g| g.id)
            };
            if let Some(id) = next {
                let Some(message) = pipes::take_out(post, OWNER, id) else { continue };
                let open = message.gifts.and_then(|gifts| gifts.open().pop());
                if let Some(open) = open { return Ok((open, message.name)); }
                continue;
            }
            if waits.is_over() { return Err(AGAIN); }
            if signals::interrupts() { return Err(waits.when_interrupted()); }
            post.turn.wait(seen, waits.end());
        }
    }

    /// Sends a datagram.
    pub fn send(&self, text: &[u8], to: Option<&[u8]>, gifts: &[Open], waits: Waits) -> i64 {
        if self.kind != Kind::Datagram { return if to.is_some() { -95 } else { NOT_CONNECTED }; }
        if self.shut.load(SeqCst) & 2 != 0 { return -32; }
        if text.len() > BUFFER - 32 { return -90; }
        let target = match to {
            Some(name) => match find(name, self.kind) { Ok(post) => Guest::at(&post), Err(error) => return error },
            None => match self.target.lock().unwrap().clone() { Some(target) => target, None => return NOT_CONNECTED },
        };
        let (post, own) = (target.post(), self.post.get().map_or(u64::MAX, |own| own.id));
        loop {
            let seen = post.turn.now();
            {
                let state = post.lock();
                if state.is_gone { drop(state); if to.is_none() { self.disconnect(); } return REFUSED; }
                if state.is_shut { return -32; }
                if state.partner != 0 && state.partner != own { return -1; }
                if state.has_room(text.len()) {
                    drop(state);
                    let gifts = match gifts { [] => None, gifts => match pipes::keeper(post, OWNER).ok_or(REFUSED).and_then(|k| Parcel::pack(gifts, k)) { Ok(parcel) => Some(parcel), Err(error) => return error } };
                    let mut state = post.lock();
                    state.queue.push_back(Message { bytes: text.to_vec(), start: 0, weight: 0, who: pipes::who(), name: self.name(), gifts });
                    state.news[0] += 1;
                    drop(state);
                    post.turn.next();
                    return text.len() as i64;
                }
            }
            if waits.is_over() { return AGAIN; }
            if signals::interrupts() { return waits.when_interrupted(); }
            post.turn.wait(seen, waits.end());
        }
    }

    fn try_receive(&self, to: &mut [u8], removes: bool) -> Option<Result<Got, i64>> {
        if self.kind != Kind::Datagram { return Some(Err(if self.kind == Kind::Stream { EINVAL } else { NOT_CONNECTED })); }
        let nothing = || (self.shut.load(SeqCst) & 1 != 0).then(|| Ok(Got::default()));
        let Some(post) = self.post.get() else { return nothing() };
        if removes { pipes::bring_first(post, OWNER); }
        let mut state = post.lock();
        let Some(message) = state.queue.front() else { return nothing() };
        let size = message.bytes.len().min(to.len());
        to[..size].copy_from_slice(&message.bytes[..size]);
        let mut got = Got { size, whole: message.bytes.len(), who: message.who, name: message.name.clone(), gifts: None };
        if removes {
            got.gifts = state.queue.pop_front().and_then(|m| m.gifts);
            state.news[1] += 1;
            drop(state);
            post.turn.next();
        }
        Some(Ok(got))
    }

    pub fn receive(&self, to: &mut [u8], removes: bool, waits: Waits) -> Result<Got, i64> {
        loop {
            let seen = self.turn().now();
            if let Some(result) = self.try_receive(to, removes) { return result; }
            if waits.is_over() { return Err(AGAIN); }
            if signals::interrupts() { return Err(waits.when_interrupted()); }
            self.turn().wait(seen, waits.end());
        }
    }

    pub fn waiting(&self) -> Option<usize> {
        if self.kind != Kind::Datagram { return None; }
        Some(self.post.get().and_then(|post| post.lock().queue.front().map(|m| m.bytes.len())).unwrap_or(0))
    }

    pub fn receive_from_another_process(from: &mut &[u8]) -> Option<Local> {
        let (post, (target, [kind, shut])) = <(Option<u64>, (Option<u64>, [u8; 2]))>::take(from);
        let local = socket(kind as u64, 0).ok()?;
        local.shut.store(shut, SeqCst);
        if let Some(post) = post { let _ = local.post.set(Shared::open(post)?); }
        if let Some(target) = target && let Some(target) = Shared::open(target) { *local.target.lock().unwrap() = Some(Guest::at(&target)); }
        Some(local)
    }
}

/// A name that isn't a file's belongs to whoever takes it first, for as long as that lives.
fn reserve(kind: Kind, name: &[u8]) -> Option<Arc<Shared<Post>>> {
    let (id, mut is_taken) = (number_of(name, kind), false);
    let mut fresh = Post::new(kind, name);
    // This tells it from what another one left.
    fresh.news[1] = u32::MAX;
    let post = Shared::join(id, fresh, [1, 0], |state| {
        if state.news[1] == u32::MAX { state.news[1] = 0; } else if state.is_gone { *state = Post::new(kind, name); } else { is_taken = true; }
    })?;
    if is_taken { post.leave(OWNER); return None; }
    Some(post)
}

impl Object for Local {
    fn ends(&self) { if let Some(post) = self.post.get() { pipes::leave_letters(post, OWNER, true); } }
    fn read(&self, to: &mut [u8]) -> Option<i64> {
        if let Some(pair) = self.pair.get() { return pair.read(to); }
        self.try_receive(to, true).map(|got| got.map_or_else(|error| error, Got::only_bytes))
    }

    fn write(&self, from: &[u8]) -> Option<i64> {
        if let Some(pair) = self.pair.get() { return pair.write(from); }
        match self.send(from, None, &[], Waits::Never) { AGAIN => None, done => Some(done) }
    }

    fn ready(&self) -> u32 {
        if let Some(pair) = self.pair.get() { return pair.ready(); }
        let shut = self.shut.load(SeqCst);
        if self.kind != Kind::Datagram {
            if self.listens() { let state = self.post.get().unwrap().lock(); return when(!state.queue.is_empty(), IN) | when(state.is_shut, IN | RDHUP | HUP); }
            return OUT | HUP | when(shut & 1 != 0, IN | RDHUP);
        }
        let has_some = self.post.get().is_some_and(|post| !post.lock().queue.is_empty());
        let is_full = self.target.lock().unwrap().as_ref().is_some_and(|target| { let state = target.post().lock(); !state.is_gone && !state.has_room(0) });
        when(has_some, IN) | when(!is_full, OUT) | when(shut & 1 != 0, IN | RDHUP) | when(shut == 3, HUP)
    }

    fn turn(&self) -> &Turn {
        if let Some(pair) = self.pair.get() { return pair.turn(); }
        self.post.get().map_or(&self.turn, |post| &post.turn)
    }

    fn news(&self) -> [u32; 2] {
        let inner = match (self.pair.get(), self.post.get()) { (Some(pair), _) => pair.news(), (_, Some(post)) => post.lock().news, _ => [0; 2] };
        let of_target = if self.kind == Kind::Datagram { self.target.lock().unwrap().as_ref().map_or(0, |t| t.post().lock().news[1]) } else { 0 };
        let own = self.news.load(SeqCst);
        [inner[0].wrapping_add(own), inner[1].wrapping_add(own).wrapping_add(of_target)]
    }

    fn mode(&self) -> u32 { 0o140777 }
    fn pair(&self) -> Option<&Paired> { self.pair.get() }
    fn local(&self) -> Option<&Local> { Some(self) }

    fn shut_down(&self, how: u64) -> i64 {
        if let Some(pair) = self.pair.get() { return pair.shut_down(how); }
        if how > 2 { return EINVAL; }
        self.shut.fetch_or(how as u8 + 1, SeqCst);
        if let Some(post) = self.post.get() {
            if how != 1 { post.lock().is_shut = true; }
            post.turn.next();
        }
        self.moves();
        0
    }

    fn give(&self, to: &Receiver) -> Option<(u8, Vec<u8>)> {
        if let Some(pair) = self.pair.get() { return pair.give(to); }
        if let Some(post) = self.post.get() && !post.give(to.process, [1, 0]) { return None; }
        let target = self.target.lock().unwrap().as_ref().map(|t| t.post().id);
        let mut rest = vec![];
        (self.post.get().map(|post| post.id), (target, [self.kind as u8, self.shut.load(SeqCst)])).put(&mut rest);
        Some((events::LOCAL, rest))
    }
}

impl Drop for Local {
    fn drop(&mut self) {
        let Some(post) = self.post.get() else { return };
        pipes::leave_letters(post, OWNER, false);
        post.leave(OWNER);
    }
}
