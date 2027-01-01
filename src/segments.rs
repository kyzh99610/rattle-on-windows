//! Memory that processes share by a number (`shmget`), as databases have it. Each piece is a file in the folder for
//! temporary files, and all processes of a tree share the list of them. Once none of those is left, neither is the list.

use crate::calls::put;
use crate::shared::{Process, Shared, State, pass};
use crate::{family, files, memory, system, tree};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

const ENOENT: i64 = -2;
const ENOMEM: i64 = -12;
const EEXIST: i64 = -17;
const EINVAL: i64 = -22;
const PAGE: u64 = 4096;

#[derive(Clone)]
struct Segment {
    id: u32,
    /// What programs find it by, or 0.
    key: u32,
    size: u64,
    mode: u32,
    owner: [u32; 2],
    /// Who made it, and who used it last.
    numbers: [u32; 2],
    /// When somebody last took it, let go of it, and changed it.
    times: [u64; 3],
    /// Each process that has it, and how often.
    users: Vec<(Process, u32)>,
    is_removed: bool,
}
pass!(Segment { id, key, size, mode, owner, numbers, times, users, is_removed });

struct Segments { all: Vec<Segment>, next: u32 }
pass!(Segments { all, next });
impl State for Segments { const MOST: usize = 1 << 18; fn closed(&mut self, _side: usize) {} }

/// Where this process has which.
static HERE: Mutex<Vec<(u64, u64, u32)>> = Mutex::new(Vec::new());

fn hash() -> u64 { tree::root().unwrap_or_default().to_lowercase().bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| (hash ^ byte as u64).wrapping_mul(0x100_0000_01b3)) }
fn folder() -> PathBuf { std::env::temp_dir().join(format!("rattle-win-segments-{:08x}", hash() as u32)) }
fn file(id: u32) -> PathBuf { folder().join(id.to_string()) }
fn now() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs()) }

fn list() -> Option<&'static Arc<Shared<Segments>>> {
    static LIST: OnceLock<Option<Arc<Shared<Segments>>>> = OnceLock::new();
    LIST.get_or_init(|| {
        let id = 1 << 61 | hash() & ((1 << 61) - 1);
        Shared::join(id, Segments { all: vec![], next: 0 }, [1, 0], |list| if list.next == 0 {
            // Nobody has anything of what may still be there.
            let _ = std::fs::remove_dir_all(folder());
            list.next = 1;
        })
    }).as_ref()
}

/// Forgets who is gone, and what nobody has any more.
fn tidy(list: &mut Segments) {
    for one in &mut list.all { one.users.retain(|&(process, count)| count > 0 && (process == Process::own() || process.is_alive())); }
    list.all.retain(|one| {
        let is_over = one.is_removed && one.users.is_empty();
        if is_over { let _ = std::fs::remove_file(file(one.id)); }
        !is_over
    });
}

pub fn get(key: u64, size: u64, flags: u64) -> i64 {
    const CREATES: u64 = 0o1000;
    const ONLY_NEW: u64 = 0o2000;
    const LARGE_PAGES: u64 = 0o4000;
    const MOST: u64 = 1 << 40;
    let Some(list) = list() else { return ENOMEM };
    let mut list = list.lock();
    tidy(&mut list);
    let key = key as u32;
    if key != 0 && let Some(one) = list.all.iter().find(|one| one.key == key) {
        if flags & (CREATES | ONLY_NEW) == CREATES | ONLY_NEW { return EEXIST; }
        return if size > one.size { EINVAL } else { one.id as i64 };
    }
    if key != 0 && flags & CREATES == 0 { return ENOENT; }
    if size == 0 || size > MOST { return EINVAL; }
    if flags & LARGE_PAGES != 0 { return ENOMEM; }
    let id = list.next;
    let is_made = std::fs::create_dir_all(folder()).and_then(|_| std::fs::File::create(file(id))).and_then(|file| file.set_len(size.next_multiple_of(PAGE)));
    if is_made.is_err() { return ENOMEM; }
    list.next += 1;
    let owner = [system::ids(false)[1], system::ids(true)[1]];
    list.all.push(Segment { id, key, size, mode: flags as u32 & 0o777, owner, numbers: [family::number(), 0], times: [0, 0, now()], users: vec![], is_removed: false });
    id as i64
}

pub fn attach(id: u64, at: u64, flags: u64) -> i64 {
    const ONLY_READS: u64 = 0o10000;
    const SHARED: u64 = 1;
    const READS: u64 = 1;
    const WRITES: u64 = 2;
    if at != 0 { return EINVAL; }
    let Some(list) = list() else { return ENOMEM };
    let mut list = list.lock();
    tidy(&mut list);
    let Some(one) = list.all.iter_mut().find(|one| one.id == id as u32) else { return EINVAL };
    let Ok(name) = std::ffi::CString::new(file(one.id).to_string_lossy().replace('\\', "/")) else { return EINVAL };
    let does_write = flags & ONLY_READS == 0;
    let number = unsafe { files::open(files::HERE, name.as_ptr() as u64, if does_write { 2 } else { 0 }) };
    if number < 0 { return number; }
    let at = memory::map_file(0, one.size, READS | if does_write { WRITES } else { 0 }, SHARED, number as u64, 0);
    files::close(number as u64);
    if at < 0 { return at; }
    take(one);
    HERE.lock().unwrap().push((at as u64, one.size, one.id));
    at
}

fn take(one: &mut Segment) {
    match one.users.iter_mut().find(|user| user.0 == Process::own()) { Some(user) => user.1 += 1, None => one.users.push((Process::own(), 1)) }
    (one.times[0], one.numbers[1]) = (now(), family::number());
}

pub fn detach(at: u64) -> i64 {
    let mut here = HERE.lock().unwrap();
    let Some(place) = here.iter().position(|piece| piece.0 == at) else { return EINVAL };
    let (at, size, id) = here.swap_remove(place);
    drop(here);
    memory::unmap(at, size);
    let Some(list) = list() else { return 0 };
    let mut list = list.lock();
    if let Some(one) = list.all.iter_mut().find(|one| one.id == id) {
        if let Some(user) = one.users.iter_mut().find(|user| user.0 == Process::own()) { user.1 -= 1; }
        (one.times[1], one.numbers[1]) = (now(), family::number());
    }
    tidy(&mut list);
    0
}

pub unsafe fn control(id: u64, call: u64, to: u64) -> i64 {
    const REMOVE: u64 = 0;
    const SET: u64 = 1;
    const TELL: u64 = 2;
    const LOCK: u64 = 11;
    const UNLOCK: u64 = 12;
    const IS_REMOVED: u32 = 0o1000;
    let Some(list) = list() else { return ENOMEM };
    let mut list = list.lock();
    tidy(&mut list);
    let user = system::ids(false)[1];
    let Some(one) = list.all.iter_mut().find(|one| one.id == id as u32) else { return EINVAL };
    let is_allowed = user == 0 || user == one.owner[0];
    match call {
        REMOVE | SET if !is_allowed => return -1,
        REMOVE => { (one.is_removed, one.key) = (true, 0); tidy(&mut list); }
        SET => unsafe {
            one.owner = crate::calls::get(to + 4);
            one.mode = crate::calls::get::<u32>(to + 20) & 0o777;
            one.times[2] = now();
        },
        TELL => unsafe {
            put(to, [0u8; 112]);
            put(to, one.key);
            put(to + 4, [one.owner, one.owner]);
            put(to + 20, one.mode | if one.is_removed { IS_REMOVED } else { 0 });
            put(to + 48, one.size);
            put(to + 56, one.times);
            put(to + 80, one.numbers);
            put(to + 88, one.users.iter().map(|user| user.1 as u64).sum::<u64>());
        },
        LOCK | UNLOCK => {}
        _ => return EINVAL,
    }
    0
}

/// What a copy of this process has from the start.
pub fn give() -> Vec<([u64; 2], u32)> { HERE.lock().unwrap().iter().map(|&(at, size, id)| ([at, size], id)).collect() }

pub fn receive(given: Vec<([u64; 2], u32)>) {
    if given.is_empty() { return; }
    if let Some(list) = list() {
        let mut list = list.lock();
        for (_, id) in &given { if let Some(one) = list.all.iter_mut().find(|one| one.id == *id) { take(one); } }
    }
    *HERE.lock().unwrap() = given.into_iter().map(|([at, size], id)| (at, size, id)).collect();
}

/// This process ends, or another program takes its place.
pub fn let_go() {
    if std::mem::take(&mut *HERE.lock().unwrap()).is_empty() { return; }
    let Some(list) = list() else { return };
    let mut list = list.lock();
    for one in &mut list.all { one.users.retain(|user| user.0 != Process::own()); }
    // Windows only lets go of the memory itself a moment later, so whoever looks next deletes it.
}
