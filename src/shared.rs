//! What several processes of a program share, such as a pipe to a program that it started.
//!
//! Nothing is shared at first. Once a pipe goes to another process, its content moves into memory that both can see.
//! Whoever uses it then takes the turn, reads what is there, and writes it back if that changed. After that it rings
//! the other processes' bells, so that whoever waits there looks again.
//!
//! Each process also counts who still has which side. Windows tells when one of them has ended, in whatever way.

use crate::events::Turn;
use crate::win::*;
use std::any::Any;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, Mutex, MutexGuard, Once, OnceLock, Weak};

/// What can be written down and read again in another process.
pub trait Pass: Sized {
    fn put(&self, to: &mut Vec<u8>);
    fn take(from: &mut &[u8]) -> Self;
    fn put_all(all: &[Self], to: &mut Vec<u8>) { for one in all { one.put(to); } }
    fn take_all(count: usize, from: &mut &[u8]) -> Vec<Self> { (0..count).map(|_| Self::take(from)).collect() }
}

fn cut<'a>(from: &mut &'a [u8], size: usize) -> &'a [u8] {
    let (part, rest) = from.split_at(size);
    *from = rest;
    part
}

macro_rules! numbers { ($($kind:ty)*) => { $(impl Pass for $kind {
    fn put(&self, to: &mut Vec<u8>) { to.extend(self.to_le_bytes()); }
    fn take(from: &mut &[u8]) -> Self { Self::from_le_bytes(cut(from, size_of::<Self>()).try_into().unwrap()) }
})* } }
numbers!(u16 u32 u64 usize i32 i64 isize);

impl Pass for u8 {
    fn put(&self, to: &mut Vec<u8>) { to.push(*self); }
    fn take(from: &mut &[u8]) -> u8 { cut(from, 1)[0] }
    fn put_all(all: &[u8], to: &mut Vec<u8>) { to.extend_from_slice(all); }
    fn take_all(count: usize, from: &mut &[u8]) -> Vec<u8> { cut(from, count).to_vec() }
}

impl Pass for bool {
    fn put(&self, to: &mut Vec<u8>) { to.push(*self as u8); }
    fn take(from: &mut &[u8]) -> bool { u8::take(from) != 0 }
}

impl<T: Pass, const N: usize> Pass for [T; N] {
    fn put(&self, to: &mut Vec<u8>) { for one in self { one.put(to); } }
    fn take(from: &mut &[u8]) -> Self { std::array::from_fn(|_| T::take(from)) }
}

impl<T: Pass> Pass for Vec<T> {
    fn put(&self, to: &mut Vec<u8>) { self.len().put(to); T::put_all(self, to); }
    fn take(from: &mut &[u8]) -> Self { let count = usize::take(from); T::take_all(count, from) }
}

impl<T: Pass> Pass for std::collections::VecDeque<T> {
    fn put(&self, to: &mut Vec<u8>) { self.len().put(to); for one in self { one.put(to); } }
    fn take(from: &mut &[u8]) -> Self { Vec::take(from).into() }
}

impl<T: Pass> Pass for Option<T> {
    fn put(&self, to: &mut Vec<u8>) { self.is_some().put(to); if let Some(one) = self { one.put(to); } }
    fn take(from: &mut &[u8]) -> Self { bool::take(from).then(|| T::take(from)) }
}

impl<A: Pass, B: Pass> Pass for (A, B) {
    fn put(&self, to: &mut Vec<u8>) { self.0.put(to); self.1.put(to); }
    fn take(from: &mut &[u8]) -> Self { (A::take(from), B::take(from)) }
}

impl Pass for String {
    fn put(&self, to: &mut Vec<u8>) { self.len().put(to); to.extend_from_slice(self.as_bytes()); }
    fn take(from: &mut &[u8]) -> Self { String::from_utf8_lossy(&Vec::take(from)).into_owned() }
}

impl Pass for BTreeMap<u64, u64> {
    fn put(&self, to: &mut Vec<u8>) { self.iter().map(|(&a, &b)| (a, b)).collect::<Vec<_>>().put(to); }
    fn take(from: &mut &[u8]) -> Self { Vec::<(u64, u64)>::take(from).into_iter().collect() }
}

/// Lets a structure be passed, field by field.
macro_rules! pass { ($name:ident { $($field:ident),* $(,)? }) => {
    impl $crate::shared::Pass for $name {
        fn put(&self, to: &mut Vec<u8>) { $($crate::shared::Pass::put(&self.$field, to);)* }
        fn take(from: &mut &[u8]) -> Self { $name { $($field: $crate::shared::Pass::take(from)),* } }
    }
} }
pub(crate) use pass;

// Processes

/// Windows gives the number of a process that has ended to another one, so the time when it started belongs to it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Process { pub id: u32, pub started: u64 }
pass!(Process { id, started });

impl Process {
    pub fn own() -> Process {
        static OWN: OnceLock<Process> = OnceLock::new();
        *OWN.get_or_init(|| Process::of(unsafe { GetCurrentProcess() }, std::process::id()))
    }

    pub fn of(handle: Handle, id: u32) -> Process {
        let (mut started, mut other) = (0, [0; 3]);
        unsafe { GetProcessTimes(handle, &mut started, &mut other[0], &mut other[1], &mut other[2]) };
        Process { id, started }
    }

    /// None, if it has ended.
    pub fn open(self) -> Option<Handle> { self.open_to(0x1) }

    /// The same with other rights than to end it.
    pub fn open_to(self, rights: u32) -> Option<Handle> {
        const MAY_WAIT_AND_LOOK: u32 = 0x10_1000;
        unsafe {
            let handle = OpenProcess(MAY_WAIT_AND_LOOK | rights, 0, self.id);
            if handle == 0 { return None; }
            if Process::of(handle, self.id) == self && WaitForSingleObject(handle, 0) != 0 { return Some(handle); }
            CloseHandle(handle);
            None
        }
    }

    pub fn is_alive(self) -> bool { self.open().map(|handle| unsafe { CloseHandle(handle) }).is_some() }

    /// Makes that process look at everything that it shares.
    fn ring(self) {
        static BELLS: Mutex<Vec<(u32, Handle)>> = Mutex::new(Vec::new());
        let mut bells = BELLS.lock().unwrap();
        // This makes it if that process hasn't come so far yet.
        let bell = bells.iter().find(|b| b.0 == self.id).map(|b| b.1).unwrap_or_else(|| {
            let bell = bell(self.id);
            bells.push((self.id, bell));
            bell
        });
        unsafe { SetEvent(bell) };
    }
}

fn bell(process: u32) -> Handle { unsafe { CreateEventW(std::ptr::null(), 0, 0, name(&format!("bell-{process}")).as_ptr()) } }

/// The name of something that other processes can find.
pub fn name(what: &str) -> Vec<u16> { format!("Local\\rattle-win-{what}\0").encode_utf16().collect() }

static GONE: Mutex<Vec<Process>> = Mutex::new(Vec::new());

/// Notices when that process ends.
pub fn watch(process: Process) {
    /// Each with its handle, and with what waits for it.
    static WATCHED: Mutex<Vec<(Process, Handle, Handle)>> = Mutex::new(Vec::new());
    unsafe extern "system" fn ends(which: *mut c_void, _timed_out: u8) {
        let process = *unsafe { Box::from_raw(which.cast::<Process>()) };
        // It's in the list, as nobody else gets at that before it is. A shell watches many, so nothing may be left of it.
        WATCHED.lock().unwrap().retain(|&(other, handle, wait)| {
            if other == process { unsafe { UnregisterWait(wait); CloseHandle(handle); } }
            other != process
        });
        GONE.lock().unwrap().push(process);
        Process::own().ring();
    }
    let mut watched = WATCHED.lock().unwrap();
    if process == Process::own() || watched.iter().any(|w| w.0 == process) { return; }
    let Some(handle) = process.open() else {
        GONE.lock().unwrap().push(process);
        return Process::own().ring();
    };
    const ONCE: u32 = 8;
    let mut wait = 0;
    unsafe { RegisterWaitForSingleObject(&mut wait, handle, ends, Box::into_raw(Box::new(process)).cast(), u32::MAX, ONCE) };
    watched.push((process, handle, wait));
}

// What they share

trait Watched: Any + Send + Sync {
    /// Wakes whoever waits for it here, if another process changed it.
    fn look(&self);
    fn lose(&self, process: Process);
}

static ALL: Mutex<BTreeMap<u64, Weak<dyn Watched>>> = Mutex::new(BTreeMap::new());

fn all() -> Vec<Arc<dyn Watched>> {
    let mut all = ALL.lock().unwrap();
    all.retain(|_, one| one.strong_count() > 0);
    all.values().filter_map(Weak::upgrade).collect()
}

/// Starts to listen to the other processes.
pub fn listen() {
    static START: Once = Once::new();
    START.call_once(|| {
        let bell = bell(Process::own().id);
        std::thread::spawn(move || loop {
            unsafe { WaitForSingleObject(bell, u32::MAX) };
            let gone = std::mem::take(&mut *GONE.lock().unwrap());
            for one in all() {
                for &process in &gone { one.lose(process); }
                one.look();
            }
            crate::family::look(&gone);
        });
    });
}

/// Something with two sides that several processes can have.
pub trait State: Pass + Send + 'static {
    /// How many bytes it takes at most when it's written down.
    const MOST: usize;
    /// Nobody has this side any more.
    fn closed(&mut self, side: usize);
    /// Another process changed something.
    fn changed(_: &Shared<Self>) {}
}

#[derive(Clone, PartialEq)]
struct Holder { process: Process, sides: [u32; 2] }
pass!(Holder { process, sides });

/// Memory that other processes can open by its number. A process could be killed while it writes, so it writes to the
/// half that isn't in use, and says so only at the end.
struct Place { turn: Handle, section: Handle, memory: *mut u64, room: usize }
unsafe impl Send for Place {}

impl Place {
    fn open(id: u64, room: usize) -> Option<Place> {
        let size = 32 + 2 * room;
        unsafe {
            let turn = CreateMutexW(std::ptr::null(), 0, name(&format!("{id:x}-turn")).as_ptr());
            let section = CreateFileMappingW(INVALID, std::ptr::null(), PAGE_READWRITE, 0, size as u32, name(&format!("{id:x}")).as_ptr());
            let memory = MapViewOfFile(section, 2, 0, 0, 0).cast::<u64>();
            let place = Place { turn, section, memory, room };
            (turn != 0 && !memory.is_null()).then_some(place)
        }
    }

    fn version(&self) -> u64 { unsafe { (*self.memory.cast::<AtomicU64>()).load(SeqCst) } }

    fn content(&self) -> &[u8] {
        let half = (self.version() & 1) as usize;
        unsafe { std::slice::from_raw_parts(self.memory.add(4).cast::<u8>().add(half * self.room), (*self.memory.add(1 + half) as usize).min(self.room)) }
    }

    fn write(&self, content: &[u8]) -> u64 {
        assert!(content.len() <= self.room, "something shared grew too large");
        let next = self.version() + 1;
        let half = (next & 1) as usize;
        unsafe {
            std::ptr::copy_nonoverlapping(content.as_ptr(), self.memory.add(4).cast::<u8>().add(half * self.room), content.len());
            *self.memory.add(1 + half) = content.len() as u64;
            (*self.memory.cast::<AtomicU64>()).store(next, SeqCst);
        }
        next
    }
}

impl Drop for Place { fn drop(&mut self) { unsafe { UnmapViewOfFile(self.memory.cast()); CloseHandle(self.section); CloseHandle(self.turn); } } }

struct Own<S> { state: S, holders: Vec<Holder>, place: Option<Place>, seen: u64 }

impl<S: State> Own<S> {
    /// Takes over what another process wrote.
    fn refresh(&mut self) {
        let Some(place) = &self.place else { return };
        let version = place.version();
        if version == self.seen { return; }
        let mut content = place.content();
        let (holders, state) = (Vec::take(&mut content), S::take(&mut content));
        (self.holders, self.state, self.seen) = (holders, state, version);
        for holder in &self.holders { watch(holder.process); }
    }

    fn write_down(&self) -> Vec<u8> {
        let mut all = Vec::new();
        self.holders.put(&mut all);
        self.state.put(&mut all);
        all
    }

    /// Changes who has what, and tells the state of a side that nobody has any more.
    fn change_holders(&mut self, change: impl FnOnce(&mut Vec<Holder>)) {
        let has = |holders: &[Holder], side: usize| holders.iter().any(|h| h.sides[side] > 0);
        let before = [0, 1].map(|side| has(&self.holders, side));
        change(&mut self.holders);
        self.holders.retain(|h| h.sides != [0; 2]);
        for side in 0..2 { if before[side] && !has(&self.holders, side) { self.state.closed(side); } }
    }
}

thread_local! { static ANCHORS: RefCell<Option<(Handle, Vec<u64>)>> = const { RefCell::new(None) }; }

/// What is shared goes away with the last process that has it open. Whatever this thread `gives` meanwhile stays until
/// the process that got it closes the handles that are returned here.
pub fn with_anchors<T>(to: Handle, gives: impl FnOnce() -> T) -> (T, Vec<u64>) {
    ANCHORS.with_borrow_mut(|anchors| *anchors = Some((to, vec![])));
    let result = gives();
    (result, ANCHORS.take().map_or(vec![], |(_, all)| all))
}

impl Place {
    fn anchor(&self) {
        ANCHORS.with_borrow_mut(|anchors| if let Some((to, all)) = anchors {
            const SAME_RIGHTS: u32 = 2;
            let mut its = 0;
            unsafe { DuplicateHandle(GetCurrentProcess(), self.section, *to, &mut its, 0, 0, SAME_RIGHTS) };
            all.push(its as u64);
        });
    }
}

pub struct Shared<S: State> {
    /// Tells it from all others, in all processes.
    pub id: u64,
    pub turn: Turn,
    own: Mutex<Own<S>>,
    told: AtomicU64,
}

/// Keeps all others out, in all processes.
pub struct Guard<'a, S: State> { own: MutexGuard<'a, Own<S>>, is_changed: bool }

impl<S: State> Deref for Guard<'_, S> { type Target = S; fn deref(&self) -> &S { &self.own.state } }
impl<S: State> DerefMut for Guard<'_, S> { fn deref_mut(&mut self) -> &mut S { self.is_changed = true; &mut self.own.state } }

impl<S: State> Drop for Guard<'_, S> {
    fn drop(&mut self) {
        let Some(place) = &self.own.place else { return };
        // Much asks for the right to change it and then doesn't. Nobody should be woken for that.
        let content = if self.is_changed { Some(self.own.write_down()).filter(|c| c != place.content()) } else { None };
        let version = content.as_ref().map(|content| place.write(content));
        unsafe { ReleaseMutex(place.turn) };
        let Some(version) = version else { return };
        self.own.seen = version;
        for holder in &self.own.holders { if holder.process != Process::own() { holder.process.ring(); } }
    }
}

impl<S: State> Shared<S> {
    /// Something new, both sides of which are here.
    pub fn new(state: S, sides: [u32; 2]) -> Arc<Shared<S>> {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        Shared::with_id((Process::own().id as u64) << 32 | COUNT.fetch_add(1, SeqCst) as u64, state, sides)
    }

    pub fn with_id(id: u64, state: S, sides: [u32; 2]) -> Arc<Shared<S>> {
        let holders = vec![Holder { process: Process::own(), sides }];
        Arc::new(Shared { id, turn: Turn::new(), own: Mutex::new(Own { state, holders, place: None, seen: 0 }), told: 0.into() })
    }

    pub fn lock(&self) -> Guard<'_, S> {
        let mut own = self.own.lock().unwrap();
        if let Some(place) = &own.place {
            unsafe { WaitForSingleObject(place.turn, u32::MAX) };
            own.refresh();
        }
        Guard { own, is_changed: false }
    }

    /// Lets go of a side.
    pub fn leave(&self, side: usize) {
        let mut guard = self.lock();
        guard.is_changed = true;
        guard.own.change_holders(|all| for holder in all { if holder.process == Process::own() { holder.sides[side] -= 1; } });
        drop(guard);
        self.turn.next();
    }

    /// From now on, other processes can open it.
    pub fn publish(self: &Arc<Self>) -> bool {
        let mut own = self.own.lock().unwrap();
        if own.place.is_none() {
            let Some(place) = Place::open(self.id, S::MOST) else { return false };
            own.seen = place.write(&own.write_down());
            self.told.store(own.seen, SeqCst);
            own.place = Some(place);
            ALL.lock().unwrap().insert(self.id, Arc::downgrade(self) as _);
        }
        drop(own);
        listen();
        true
    }

    /// Lets another process have sides of it too. That one opens it by its `id`.
    pub fn give(self: &Arc<Self>, process: Process, sides: [u32; 2]) -> bool {
        if !self.publish() { return false; }
        let mut guard = self.lock();
        guard.is_changed = true;
        match guard.own.holders.iter_mut().find(|h| h.process == process) {
            Some(holder) => for side in 0..2 { holder.sides[side] += sides[side]; },
            None => guard.own.holders.push(Holder { process, sides }),
        }
        if let Some(place) = &guard.own.place { place.anchor(); }
        watch(process);
        true
    }

    /// Who has that side.
    pub fn holders(&self, side: usize) -> Vec<Process> { self.lock().own.holders.iter().filter(|h| h.sides[side] > 0).map(|h| h.process).collect() }
    /// How often this process has it.
    pub fn count(&self, side: usize) -> u32 { self.lock().own.holders.iter().find(|h| h.process == Process::own()).map_or(0, |h| h.sides[side]) }

    /// Takes sides of what has this number, which starts out as `fresh` if nobody has it yet.
    pub fn join(id: u64, fresh: S, sides: [u32; 2], changes: impl FnOnce(&mut S)) -> Option<Arc<Shared<S>>> {
        // Only one thread of all processes at a time may find out that nobody has it. This isn't the turn to change it, as
        // another thread here could wait for that turn already, and keep this one from ever getting to it.
        static JOINS: Mutex<()> = Mutex::new(());
        let _alone = JOINS.lock().unwrap();
        let first = Place::open(id, S::MOST)?;
        let alone = unsafe { CreateMutexW(std::ptr::null(), 0, name(&format!("{id:x}-join")).as_ptr()) };
        unsafe { WaitForSingleObject(alone, u32::MAX) };
        let shared = if first.version() == 0 {
            let new = Shared::with_id(id, fresh, [0; 2]);
            new.publish();
            Some(new)
        } else { Shared::open(id) };
        if let Some(shared) = &shared {
            shared.give(Process::own(), sides);
            changes(&mut shared.lock());
        }
        unsafe { ReleaseMutex(alone); CloseHandle(alone); }
        shared
    }

    /// What another process gave to this one, or what has this number.
    pub fn open(id: u64) -> Option<Arc<Shared<S>>> {
        let known = ALL.lock().unwrap().get(&id).and_then(Weak::upgrade);
        if let Some(known) = known { return (known as Arc<dyn Any + Send + Sync>).downcast().ok(); }
        let place = Place::open(id, S::MOST)?;
        unsafe { WaitForSingleObject(place.turn, u32::MAX) };
        let version = place.version();
        let read = (version != 0).then(|| { let mut content = place.content(); (Vec::<Holder>::take(&mut content), S::take(&mut content)) });
        unsafe { ReleaseMutex(place.turn) };
        let (holders, state) = read?;
        let processes: Vec<Process> = holders.iter().map(|h| h.process).collect();
        let shared = Arc::new(Shared { id, turn: Turn::new(), own: Mutex::new(Own { state, holders, place: Some(place), seen: version }), told: version.into() });
        ALL.lock().unwrap().insert(id, Arc::downgrade(&shared) as _);
        listen();
        // Only now, as one of them may be gone already, and then everything in that list hears of it.
        for process in processes { watch(process); }
        Some(shared)
    }
}

impl<S: State> Watched for Shared<S> {
    fn look(&self) {
        let version = self.own.lock().unwrap().place.as_ref().map_or(0, Place::version);
        if self.told.swap(version, SeqCst) != version { self.turn.next(); S::changed(self); }
    }

    fn lose(&self, process: Process) {
        let mut guard = self.lock();
        if !guard.own.holders.iter().any(|h| h.process == process) { return; }
        guard.is_changed = true;
        guard.own.change_holders(|all| all.retain(|h| h.process != process));
        drop(guard);
        self.turn.next();
        S::changed(self);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(PartialEq, Debug)]
    struct Both { text: Vec<u8>, closed: [bool; 2] }
    pass!(Both { text, closed });
    impl State for Both { const MOST: usize = 1 << 16; fn closed(&mut self, side: usize) { self.closed[side] = true; } }

    #[test]
    fn everything_comes_back_as_it_was() {
        let all = (vec![(1u64, "ä€".to_string()), (2, String::new())], (Some([true, false]), (-5i64, BTreeMap::from([(7u64, 8u64)]))));
        let mut text = vec![];
        all.put(&mut text);
        let mut rest = &text[..];
        fn again<T: Pass>(_like: &T, from: &mut &[u8]) -> T { T::take(from) }
        assert_eq!(again(&all, &mut rest), all);
        assert!(rest.is_empty());
    }

    #[test]
    fn a_side_is_closed_once_the_last_process_lets_go() {
        let one = Shared::new(Both { text: vec![], closed: [false; 2] }, [1, 1]);
        // It waits for a key that never comes.
        let mut child = std::process::Command::new("cmd.exe").args(["/c", "pause"]).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::null()).spawn().unwrap();
        let other = Process::of(std::os::windows::io::AsRawHandle::as_raw_handle(&child) as Handle, child.id());
        assert!(one.give(other, [1, 0]));
        // This one reads what the first one wrote, as another process would.
        let place = Place::open(one.id, Both::MOST).unwrap();
        one.lock().text = b"text".to_vec();
        let mut content = place.content();
        assert_eq!((Vec::<Holder>::take(&mut content).len(), Both::take(&mut content)), (2, Both { text: b"text".to_vec(), closed: [false; 2] }));
        let version = place.version();
        one.lock().text = b"text".to_vec();
        assert_eq!(place.version(), version);
        one.leave(1);
        assert_eq!(one.lock().closed, [false, true]);
        one.leave(0);
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert_eq!(one.lock().closed, [false, true]);
        assert!(one.holders(0) == [other]);
        child.kill().unwrap();
        for _ in 0..200 { if one.lock().closed == [true; 2] { return; } std::thread::sleep(std::time::Duration::from_millis(5)); }
        panic!("nobody noticed that the other process ended");
    }
}
