//! Locks on files and on parts of them, which Linux programs only ask each other about.
//!
//! Windows has locks too, but those keep everyone else from reading and writing, belong to one handle and can't be
//! split. So the locks are kept in a table in memory that all programs on `rattle-win` share.

use crate::calls::{get, put};
use crate::{rules, signals, win::*};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

const EINVAL: i64 = -22;
const AGAIN: i64 = -11;
/// The table is full.
const ENOLCK: i64 = -37;

/// A file by its disk and its number there.
pub type File = [u32; 3];

/// Two locks only matter to each other if they're on the same file and of the same kind.
#[derive(Clone, Copy, PartialEq)]
pub enum Kind { Part, Whole }

/// `owner` is 0 for a process, and otherwise stands for an opened file, which several processes can have. `end` isn't
/// locked any more.
#[derive(Clone, Copy, PartialEq, Debug)]
#[repr(C)]
struct Lock { file: [u32; 3], is_whole: u32, process: u64, started: u64, owner: u64, start: u64, end: u64, writes: u64 }

struct Shared { turn: Handle, memory: *mut u64 }
unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}

const ROOM: usize = 1 << 20;
const MOST: usize = (ROOM - 8) / size_of::<Lock>();

static SHARED: LazyLock<Option<Shared>> = LazyLock::new(|| {
    let name = |what: &str| -> Vec<u16> { format!("Local\\rattle-win-locks{what}\0").encode_utf16().collect() };
    unsafe {
        let turn = CreateMutexW(std::ptr::null(), 0, name("-turn").as_ptr());
        let section = CreateFileMappingW(INVALID, std::ptr::null(), PAGE_READWRITE, 0, ROOM as u32, name("").as_ptr());
        let memory = MapViewOfFile(section, 2, 0, 0, 0);
        (turn != 0 && !memory.is_null()).then_some(Shared { turn, memory: memory.cast() })
    }
});

/// Whether this process ever had a lock. Most never do, and then closing a file needn't look.
static IN_USE: AtomicBool = AtomicBool::new(false);

/// When this process started. Windows gives the number of a process that has ended to another one.
fn started(process: Handle) -> u64 {
    let (mut created, mut other) = (0, [0; 3]);
    unsafe { GetProcessTimes(process, &mut created, &mut other[0], &mut other[1], &mut other[2]) };
    created
}

/// The number for an opened file that isn't in use, also not in other processes.
pub fn new_owner() -> u64 {
    static FIRST: LazyLock<u64> = LazyLock::new(|| {
        let mut first = [0u8; 8];
        unsafe { BCryptGenRandom(0, first.as_mut_ptr(), 8, 2) };
        u64::from_le_bytes(first)
    });
    static COUNT: AtomicU64 = AtomicU64::new(0);
    FIRST.wrapping_add(COUNT.fetch_add(1, Relaxed)).max(1)
}

fn name_of(owner: u64) -> Vec<u16> { crate::shared::name(&format!("open-{owner:x}")) }

/// Shows other processes that this one has the opened file, until the handle is closed. Windows closes those of a
/// process that ends, however that happens, so nobody has to count.
pub fn hold(owner: u64) -> Handle {
    // The table ends with the last process that has it. That may not be one that locks the file and ends before this one.
    LazyLock::force(&SHARED);
    unsafe { CreateEventW(std::ptr::null(), 1, 0, name_of(owner).as_ptr()) }
}

fn is_held(owner: u64) -> bool {
    const MAY_WAIT: u32 = 0x10_0000;
    unsafe { let handle = OpenEventW(MAY_WAIT, 0, name_of(owner).as_ptr()); handle != 0 && CloseHandle(handle) != 0 }
}

fn is_alive(lock: &Lock) -> bool {
    if lock.owner != 0 { return is_held(lock.owner); }
    const MAY_LOOK: u32 = 0x1000;
    const STILL_ACTIVE: u32 = 259;
    unsafe {
        let process = OpenProcess(MAY_LOOK, 0, lock.process as u32);
        if process == 0 { return false; }
        let mut code = 0;
        let is_it = started(process) == lock.started && GetExitCodeProcess(process, &mut code) != 0 && code == STILL_ACTIVE;
        CloseHandle(process);
        is_it
    }
}

/// Lets nobody else in meanwhile.
fn with_all<T>(run: impl FnOnce(&mut Vec<Lock>) -> T) -> Option<T> {
    let shared = SHARED.as_ref()?;
    unsafe {
        WaitForSingleObject(shared.turn, u32::MAX);
        let list = shared.memory.add(1).cast::<Lock>();
        let before = std::slice::from_raw_parts(list, (*shared.memory as usize).min(MOST)).to_vec();
        let mut all = before.clone();
        let mut result = Some(run(&mut all));
        if all.len() > MOST { all.retain(is_alive); }
        if all.len() > MOST { result = None; } else if all != before {
            std::ptr::copy_nonoverlapping(all.as_ptr(), list, all.len());
            *shared.memory = all.len() as u64;
        }
        ReleaseMutex(shared.turn);
        result
    }
}

impl Lock {
    fn has_owner_of(&self, other: &Lock) -> bool { self.owner == other.owner && (self.owner != 0 || (self.process, self.started) == (other.process, other.started)) }
    fn meets(&self, other: &Lock) -> bool { (self.file, self.is_whole) == (other.file, other.is_whole) && rules::overlap(self.bytes(), other.bytes()) }
    fn bytes(&self) -> (u64, u64) { (self.start, self.end) }
    fn hinders(&self, other: &Lock) -> bool { self.meets(other) && !self.has_owner_of(other) && (self.writes | other.writes) != 0 }
}

fn new(file: File, kind: Kind, owner: u64, (start, end): (u64, u64), writes: bool) -> Lock {
    Lock { file, is_whole: (kind == Kind::Whole) as u32, process: std::process::id() as u64, started: started(unsafe { GetCurrentProcess() }), owner, start, end, writes: writes as u64 }
}

/// The lock that hinders this one. Those of processes that have ended don't.
fn hindrance(all: &mut Vec<Lock>, wanted: &Lock) -> Option<Lock> {
    while let Some(place) = all.iter().position(|l| l.hinders(wanted)) {
        if is_alive(&all[place]) { return Some(all[place]); }
        let gone = all[place];
        all.retain(|l| !l.has_owner_of(&gone));
    }
    None
}

/// Takes what the owner of `part` holds there away.
fn cut(all: &mut Vec<Lock>, part: &Lock) {
    let hit: Vec<Lock> = all.extract_if(.., |l| l.has_owner_of(part) && l.meets(part)).collect();
    for lock in hit {
        let (before, after) = rules::without(lock.bytes(), part.bytes());
        all.extend([before, after].into_iter().filter(|part| part.0 < part.1).map(|(start, end)| Lock { start, end, ..lock }));
    }
}

/// Linux tells of the first lock that's in the way: by who came first, and then by where they start.
fn sort(all: &mut Vec<Lock>, owner: &Lock, first: usize) {
    let mut own: Vec<Lock> = all.extract_if(.., |l| l.has_owner_of(owner) && l.is_whole == owner.is_whole).collect();
    own.sort_by_key(|l| l.start);
    let first = first.min(all.len());
    all.splice(first..first, own);
}

fn add(all: &mut Vec<Lock>, mut lock: Lock) {
    cut(all, &lock);
    // Neighbours of the same kind become one.
    let is_alike = |l: &Lock, lock: &Lock| l.has_owner_of(lock) && (l.file, l.is_whole, l.writes) == (lock.file, lock.is_whole, lock.writes);
    while let Some((place, both)) = all.iter().enumerate().find_map(|(i, l)| Some((i, rules::joined(l.bytes(), lock.bytes()).filter(|_| is_alike(l, &lock))?))) {
        all.swap_remove(place);
        (lock.start, lock.end) = both;
    }
    all.push(lock);
}

/// Locks it, or unlocks it if `writes` is none.
fn change(lock: Lock, writes: Option<bool>, waits: bool) -> i64 {
    if writes.is_some() { IN_USE.store(true, Relaxed); }
    let mut pause = 0;
    loop {
        let done = with_all(|all| match writes {
            Some(_) if hindrance(all, &lock).is_some() => AGAIN,
            _ => {
                let first = all.iter().position(|l| l.has_owner_of(&lock) && l.is_whole == lock.is_whole).unwrap_or(all.len());
                if writes.is_some() { add(all, lock) } else { cut(all, &lock) }
                sort(all, &lock, first);
                0
            }
        });
        match done {
            Some(AGAIN) if waits && signals::interrupts() => return signals::RESTARTS,
            Some(AGAIN) if waits => unsafe { Sleep(pause); pause = (pause + 1).min(10); },
            done => return done.unwrap_or(ENOLCK),
        }
    }
}

/// `flock`, for the whole file.
pub fn whole(file: File, owner: u64, writes: Option<bool>, waits: bool) -> i64 {
    let lock = new(file, Kind::Whole, owner, (0, u64::MAX), writes == Some(true));
    // Linux gives up the old lock even if it then can't have the new one.
    let has_other = with_all(|all| all.iter().any(|l| l.has_owner_of(&lock) && l.meets(&lock) && l.writes != lock.writes));
    if has_other == Some(true) { change(lock, None, false); }
    change(lock, writes, waits)
}

/// `fcntl` with a `struct flock`. `place` and `size` are the file's, and `rights` whether it can be read and written.
pub unsafe fn part(file: File, owner: u64, command: u64, at: u64, (place, size): (i64, i64), rights: [bool; 2]) -> i64 {
    const LOOK: [u64; 2] = [5, 36];
    const WAIT: [u64; 2] = [7, 38];
    const READ: u16 = 0;
    const WRITE: u16 = 1;
    const UNLOCK: u16 = 2;
    unsafe {
        let ([kind, whence], [start, length]) = (get::<[u16; 2]>(at), get::<[i64; 2]>(at + 8));
        let Some(start) = (match whence { 0 => Some(0), 1 => Some(place), 2 => Some(size), _ => None }).map(|from| start.checked_add(from)) else { return EINVAL };
        let Some(mut start) = start else { return -75 };
        if start < 0 { return EINVAL; }
        let end = if length > 0 { match start.checked_add(length - 1) { Some(last) => last as u64 + 1, None => return -75 } } else if length < 0 {
            let end = start;
            start += length;
            if start < 0 { return EINVAL; }
            end as u64
        } else { 1 << 63 };
        let writes = match kind { READ => Some(false), WRITE => Some(true), UNLOCK => None, _ => return EINVAL };
        let lock = new(file, Kind::Part, owner, (start as u64, end), writes == Some(true));
        // The process's number has to be 0 if the lock belongs to an opened file.
        let is_wrong = owner != 0 && get::<i32>(at + 24) != 0;
        if LOOK.contains(&command) {
            if is_wrong || writes.is_none() && owner == 0 { return EINVAL; }
            // For `F_UNLCK` Linux tells what the opened file has locked itself.
            match with_all(|all| if writes.is_some() { hindrance(all, &lock) } else { all.iter().find(|l| l.has_owner_of(&lock) && l.meets(&lock)).copied() }) {
                None => return ENOLCK,
                Some(None) => put(at, UNLOCK),
                Some(Some(found)) => {
                    put(at, [if found.writes != 0 { WRITE } else { READ }, 0]);
                    put(at + 8, [found.start, if found.end == 1 << 63 { 0 } else { found.end - found.start }]);
                    put(at + 24, if found.owner == 0 { found.process as i32 } else { -1 });
                }
            }
            return 0;
        }
        if writes == Some(false) && !rights[0] || writes == Some(true) && !rights[1] { return -9; }
        if is_wrong { return EINVAL; }
        change(lock, writes, WAIT.contains(&command))
    }
}

/// A process loses its locks on a file as soon as it closes that, even if the file is still open under another number.
/// What belongs to one opened file (an owner other than 0) goes with that, once no process has it any more.
pub fn forget(file: impl FnOnce() -> File, owner: u64) {
    if !IN_USE.load(Relaxed) || owner != 0 && is_held(owner) { return; }
    let file = file();
    for kind in [Kind::Part, Kind::Whole] { change(new(file, kind, owner, (0, u64::MAX), false), None, false); }
}

/// Before the process ends. Windows needs a moment for that, in which its parent may already know and want the locks.
pub fn ends() {
    if !IN_USE.load(Relaxed) { return; }
    let own = new([0; 3], Kind::Part, 0, (0, 0), false);
    with_all(|all| all.retain(|l| !l.has_owner_of(&own)));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lock(owner: u64, start: u64, end: u64, writes: bool) -> Lock { Lock { file: [1, 2, 3], is_whole: 0, process: 7, started: 7, owner, start, end, writes: writes as u64 } }

    #[test]
    fn locks_are_split_and_joined() {
        let mut all = vec![];
        add(&mut all, lock(1, 0, 100, false));
        add(&mut all, lock(1, 40, 60, true));
        assert_eq!(all.len(), 3);
        cut(&mut all, &lock(1, 50, 70, false));
        all.sort_by_key(|l| l.start);
        assert_eq!(all, [lock(1, 0, 40, false), lock(1, 40, 50, true), lock(1, 70, 100, false)]);
        add(&mut all, lock(1, 40, 70, false));
        assert_eq!(all, [lock(1, 0, 100, false)]);
    }

    #[test]
    fn only_others_hinder() {
        let held = lock(1, 10, 20, false);
        assert!(!held.hinders(&lock(1, 10, 20, true)) && held.hinders(&lock(2, 19, 30, true)));
        assert!(!held.hinders(&lock(2, 10, 20, false)) && !held.hinders(&lock(2, 20, 30, true)));
    }
}
