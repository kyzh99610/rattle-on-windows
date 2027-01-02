//! `inotify`, by which a program hears that files have changed.
//!
//! Windows tells of changes in one folder, or in all that is inside of it. While it does, nobody can rename what is around
//! that folder. So folders inside of a watched one have no watch of their own in Windows: the one at the top covers all.
//!
//! What Windows tells is also less than what Linux does, and the rest is found out here. Something that moves to another folder
//! is gone in one place and new in the other. A new file may have come from elsewhere, and one that is gone may have been
//! replaced. Changes only say when they were, and not whether the writer has closed the file. So some events wait for a few
//! milliseconds until it's clear what they are, and later ones wait behind them.

use crate::calls::put;
use crate::events::{EBADF, EINVAL, IN, Object, Turn, when};
use crate::files::{self, Receiver};
use crate::shared::{self, Pass, pass};
use crate::{tree, win::*};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

const MODIFY: u32 = 2;
const ATTRIB: u32 = 4;
const CLOSE_WRITE: u32 = 8;
const MOVED_FROM: u32 = 0x40;
const MOVED_TO: u32 = 0x80;
const CREATE: u32 = 0x100;
const DELETE: u32 = 0x200;
const DELETE_SELF: u32 = 0x400;
const MOVE_SELF: u32 = 0x800;
const ALL_EVENTS: u32 = 0xfff;
const OVERFLOW: u32 = 0x4000;
const IGNORED: u32 = 0x8000;
const IS_FOLDER: u32 = 0x4000_0000;

const ONLY_FOLDERS: u32 = 0x0100_0000;
const NOT_THROUGH_LINKS: u32 = 0x0200_0000;
const ONLY_NEW: u32 = 0x1000_0000;
const ADDS: u32 = 0x2000_0000;
const ONCE: u32 = 0x8000_0000;
const ALL_OPTIONS: u32 = ONLY_FOLDERS | NOT_THROUGH_LINKS | 0x0400_0000 | ONLY_NEW | ADDS | IS_FOLDER | ONCE;

/// As many as Linux keeps.
const MOST: usize = 16384;
/// How long it may take until the other half of a move is heard of, or the next write.
const MOMENT: Duration = Duration::from_millis(10);

/// A file by its disk and its number there.
pub type File = (u32, u64);

#[derive(Clone, PartialEq, Debug)]
struct Event { watch: i32, bits: u32, cookie: u32, name: String }
pass!(Event { watch, bits, cookie, name });

impl Event {
    fn room(&self) -> usize { if self.name.is_empty() { 0 } else { (self.name.len() + 1).next_multiple_of(16) } }
    fn size(&self) -> usize { 16 + self.room() }
}

/// `place` is the full name that Windows has for it. `file` is missing for what only Linux has, such as `/proc`.
#[derive(Clone)]
struct Watch { place: String, file: Option<File>, mask: u32, is_folder: bool }
pass!(Watch { place, file, mask, is_folder });

/// Who watches something: the folder around it, where it has this name, and the thing itself. Later its place may mean another one.
#[derive(Clone)]
struct Ears { around: Option<i32>, name: String, own: Option<i32> }

/// What waits to be told.
enum Waiting {
    Known(Event),
    /// Deleted, moved, or replaced by something else.
    Gone { file: File, place: String, ears: Ears, is_folder: bool, until: Instant },
    /// From another folder.
    Arrived { file: File, place: String, ears: Ears, is_folder: bool, until: Instant },
    /// Somebody wrote to it or made it, and may have closed it. With its name gone, others that have it open don't matter.
    Written { file: File, ears: Ears, until: Instant, is_last: bool },
}

/// A file that somebody still has open. If that's a program here, it shows when it's done.
#[derive(Clone, Copy)]
struct Held { file: File, is_ours: bool, since: Instant, next: Instant, pause: Duration }

/// A folder that Windows watches, and whether also all that is inside of it. `shown` tells those that write there.
struct Area { handle: Handle, disk: u32, is_deep: bool, shown: Handle, state: Box<Overlapped>, said: Vec<u64> }
unsafe impl Send for Area {}

const PENDING: usize = 0x103;

impl Area {
    /// `bell` rings when Windows has something to tell.
    fn new(place: &str, is_deep: bool, bell: Handle) -> Option<Area> {
        const LIST: u32 = 1;
        const SEE: u32 = 0x80;
        const SHARE_ALL: u32 = 7;
        const EXISTING: u32 = 3;
        const FOLDER_AND_OVERLAPPED: u32 = 0x4200_0000;
        let name: Vec<u16> = place.encode_utf16().chain([0]).collect();
        let handle = unsafe { CreateFileW(name.as_ptr(), LIST | SEE, SHARE_ALL, std::ptr::null(), EXISTING, FOLDER_AND_OVERLAPPED, 0) };
        if handle == INVALID { return None; }
        let mut info = FileInfo::default();
        unsafe { GetFileInformationByHandle(handle, &mut info) };
        let room = if is_deep { 1 << 19 } else { 1 << 15 };
        let mut area = Area { handle, disk: info.volume, is_deep, shown: show_area(place, is_deep), state: Box::new(Overlapped { event: bell, ..Default::default() }), said: vec![0; room / 8] };
        area.listen().then_some(area)
    }

    fn listen(&mut self) -> bool {
        // All but who reads a file, and when.
        const ALL: u32 = 0x1df;
        const WITH_NUMBERS: u32 = 2;
        const LATER: u32 = 997;
        self.state.internal = [PENDING, 0];
        let begun = unsafe { ReadDirectoryChangesExW(self.handle, self.said.as_mut_ptr().cast(), self.said.len() as u32 * 8, self.is_deep as i32, ALL, std::ptr::null_mut(), &mut *self.state, std::ptr::null(), WITH_NUMBERS) } != 0
            || unsafe { GetLastError() } == LATER;
        if !begun { self.state.internal = [0; 2]; }
        begun
    }

    /// Somebody renamed it, or something around it.
    fn moves(&mut self, place: &str) { unsafe { CloseHandle(std::mem::replace(&mut self.shown, show_area(place, self.is_deep))) }; }

    /// Nothing in there can change any more.
    fn is_gone(&self) -> bool { links(self.handle) == 0 }

    fn is_done(&self) -> bool { unsafe { std::ptr::read_volatile(&self.state.internal[0]) != PENDING } }

    /// What Windows told, or nothing if that was too much to keep. An error is the end.
    fn take(&self) -> Result<Option<Vec<Record>>, ()> {
        const TOO_MUCH: usize = 0x10c;
        // The thread that began to listen has ended. Nothing is lost by that.
        const CANCELLED: usize = 0xc000_0120;
        let [status, size] = self.state.internal;
        if status & 0xffff_ffff == CANCELLED { return Ok(None); }
        if status != 0 && status != TOO_MUCH { return Err(()); }
        let all = unsafe { std::slice::from_raw_parts(self.said.as_ptr().cast::<u8>(), size.min(self.said.len() * 8)) };
        let (mut records, mut at) = (vec![], 0);
        while status == 0 && let Some(rest) = all.get(at..).filter(|rest| rest.len() >= Record::HEAD) {
            let (record, next) = Record::read(rest);
            records.push(record);
            if next == 0 { break; }
            at += next;
        }
        Ok(Some(records))
    }
}

impl Drop for Area {
    fn drop(&mut self) {
        let mut done = [0; 2];
        unsafe {
            // Even if it's too late for that, Windows may not have written everything yet.
            if !self.is_done() { NtCancelIoFileEx(self.handle, std::ptr::null(), &mut done); while !self.is_done() { std::thread::yield_now(); } }
            CloseHandle(self.handle);
            CloseHandle(self.shown);
        }
    }
}

const ADDED: u32 = 1;
const REMOVED: u32 = 2;
const MODIFIED: u32 = 3;
const OLD_NAME: u32 = 4;
const NEW_NAME: u32 = 5;

/// Windows' `FILE_NOTIFY_EXTENDED_INFORMATION`.
struct Record { what: u32, written: u64, changed: u64, size: u64, attributes: u32, tag: u32, number: u64, name: String }

impl Record {
    const HEAD: usize = 84;

    fn read(from: &[u8]) -> (Record, usize) {
        let word = |at: usize| u32::from_le_bytes(from[at..at + 4].try_into().unwrap());
        let long = |at: usize| u64::from_le_bytes(from[at..at + 8].try_into().unwrap());
        let length = (word(80) as usize).min(from.len() - Self::HEAD);
        let name: Vec<u16> = from[Self::HEAD..][..length].chunks_exact(2).map(|two| u16::from_le_bytes([two[0], two[1]])).collect();
        (Record { what: word(4), written: long(16), changed: long(24), size: long(48), attributes: word(56), tag: word(60), number: long(64), name: String::from_utf16_lossy(&name) }, word(0) as usize)
    }

    /// Whether it's a link, or something else that only stands for itself. Other files with such a mark are ordinary ones, such
    /// as those of OneDrive.
    fn is_special(&self) -> bool {
        const MARKED: u32 = 0x400;
        const LINK: u32 = 0xa000_000c;
        const JUNCTION: u32 = 0xa000_0003;
        const LINUX_LINK: u32 = 0xa000_001d;
        const SOCKET_TO_DEVICE: std::ops::RangeInclusive<u32> = 0x8000_0023..=0x8000_0026;
        self.attributes & MARKED != 0 && (matches!(self.tag, LINK | JUNCTION | LINUX_LINK) || SOCKET_TO_DEVICE.contains(&self.tag))
    }

    fn is_folder(&self) -> bool { self.attributes & 0x10 != 0 && !self.is_special() }
    /// Making or writing a file sets both times. Moving it or changing its permissions sets only one.
    fn is_written(&self) -> bool { self.written == self.changed }
}

// Names

fn join(folder: &str, name: &str) -> String { if folder.ends_with('\\') { format!("{folder}{name}") } else { format!(r"{folder}\{name}") } }

/// The folder that it's in, and its name there.
fn split(place: &str) -> Option<(&str, &str)> {
    let at = place.rfind('\\').filter(|_| !place.ends_with('\\'))?;
    // The `\` after a drive belongs to its name.
    Some((if place[..at].ends_with(':') { &place[..=at] } else { &place[..at] }, &place[at + 1..]))
}

fn folders_around(place: &str) -> impl Iterator<Item = &str> { std::iter::successors(split(place), |(folder, _)| split(folder)).map(|(folder, _)| folder) }

/// All names inside of a folder are between these two.
fn inside(folder: &str) -> std::ops::Range<String> { let folder = folder.trim_end_matches('\\'); format!(r"{folder}\")..format!("{folder}]") }

/// Looks at a file by its number, wherever it is now. `near` is any handle on the same disk.
fn by_number<T>(near: Handle, number: u64, look: impl FnOnce(Handle) -> Option<T>) -> Option<T> {
    const SEE: u32 = 0x80;
    const SHARE_ALL: u32 = 7;
    const FOLDERS_AND_LINKS: u32 = 0x0220_0000;
    let id = FileId { size: size_of::<FileId>() as u32, kind: 0, number: [number, 0] };
    let handle = unsafe { OpenFileById(near, &id, SEE, SHARE_ALL, std::ptr::null(), FOLDERS_AND_LINKS) };
    if handle == INVALID { return None; }
    let seen = look(handle);
    unsafe { CloseHandle(handle) };
    seen
}

fn links(handle: Handle) -> u32 { let mut info = FileInfo::default(); unsafe { GetFileInformationByHandle(handle, &mut info) }; info.links }

/// Where it is, unless it's deleted and only still open.
fn place_of(handle: Handle) -> Option<String> { if links(handle) == 0 { None } else { files::full_name(handle).filter(|name| !name.contains(r"\$Extend\$Deleted\")) } }

/// Whether another process has it open.
fn is_open_elsewhere(handle: Handle) -> bool {
    const PROCESSES: u32 = 47;
    let (mut status, mut list) = ([0u64; 2], [0u64; 64]);
    if unsafe { NtQueryInformationFile(handle, &mut status, list.as_mut_ptr().cast(), size_of_val(&list) as u32, PROCESSES) } != 0 { return false; }
    let count = (list[0] as u32 as usize).min(list.len() - 1);
    list[1..=count].iter().any(|&process| process != std::process::id() as u64)
}

// What Linux programs here tell about their files

static IN_THIS_PROCESS: AtomicUsize = AtomicUsize::new(0);
/// How long an answer counts.
const PAUSE_IN_MS: u64 = 30;

/// Whether any program here watches files. Others are only asked from time to time.
fn anyone() -> bool {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    static LAST: AtomicBool = AtomicBool::new(false);
    if IN_THIS_PROCESS.load(Relaxed) > 0 { return true; }
    let now = unsafe { GetTickCount64() };
    if now >= NEXT.load(Relaxed) {
        LAST.store(exists(&shared::name("watches")), Relaxed);
        NEXT.store(now + PAUSE_IN_MS, Relaxed);
    }
    LAST.load(Relaxed)
}

fn name_of_area(place: &str, is_deep: bool) -> Vec<u16> {
    // FNV-1a, which is the same in every version of this program.
    let number = place.encode_utf16().fold(0xcbf2_9ce4_8422_2325u64, |number, unit| (number ^ unit as u64).wrapping_mul(0x100_0000_01b3));
    shared::name(&format!("{}-{number:x}", if is_deep { "tree" } else { "folder" }))
}

fn show_area(place: &str, is_deep: bool) -> Handle { unsafe { CreateEventW(std::ptr::null(), 1, 0, name_of_area(place, is_deep).as_ptr()) } }

/// Whether a program here watches the file. `known` keeps the answer for a moment.
pub fn is_watched(handle: Handle, known: &AtomicU64) -> bool {
    if !anyone() { return false; }
    let (now, last) = (unsafe { GetTickCount64() }, known.load(Relaxed));
    if now < last >> 1 && IN_THIS_PROCESS.load(Relaxed) == 0 { return last & 1 != 0; }
    let is_watched = files::full_name(handle).is_some_and(|place| folders_around(&place).enumerate().any(|(above, folder)| above == 0 && exists(&name_of_area(folder, false)) || exists(&name_of_area(folder, true))));
    known.store((now + PAUSE_IN_MS) << 1 | is_watched as u64, Relaxed);
    is_watched
}

fn exists(name: &[u16]) -> bool {
    const MAY_WAIT: u32 = 0x10_0000;
    unsafe { let handle = OpenEventW(MAY_WAIT, 0, name.as_ptr()); handle != 0 && CloseHandle(handle) != 0 }
}

fn name_of_writer((disk, number): File) -> Vec<u16> { shared::name(&format!("written-{disk:x}-{number:x}")) }

/// Shows that a program here has written to a file, until the handle is closed.
pub fn show_writer(handle: Handle) -> Handle {
    let mut info = FileInfo::default();
    unsafe { GetFileInformationByHandle(handle, &mut info) };
    unsafe { CreateEventW(std::ptr::null(), 1, 0, name_of_writer((info.volume, info.number())).as_ptr()) }
}

/// Windows tells of changes once the file is closed, or when its times are set. So this sets the time of the change, and then lets
/// Windows go on setting them. The clock may have gone on between the two times, which are the same after a change.
pub fn tell_of_change(handle: Handle) {
    const TIMES: i32 = 0;
    const BY_ITSELF: i64 = -2;
    let mut now = [0i64; 5];
    let size = size_of_val(&now) as u32;
    unsafe {
        if GetFileInformationByHandleEx(handle, TIMES, now.as_mut_ptr().cast(), size) == 0 { return; }
        for time in [now[2].max(now[3]), BY_ITSELF] { SetFileInformationByHandle(handle, TIMES, [0, 0, time, time, 0].as_ptr().cast(), size); }
    }
}

// What is watched

#[derive(Default)]
struct State {
    bell: Handle,
    watches: HashMap<i32, Watch>,
    by_place: BTreeMap<String, i32>,
    by_file: HashMap<File, i32>,
    areas: BTreeMap<String, Area>,
    last_watch: i32,
    last_cookie: u32,
    ready: VecDeque<Event>,
    size: usize,
    news: u32,
    waiting: VecDeque<Waiting>,
    held: Vec<Held>,
    /// The size and times that changed files had when they were last heard of.
    known: HashMap<u64, [u64; 3]>,
    /// Files that have several names. Losing one of them isn't a move.
    linked: HashSet<u64>,
    old_name: Option<String>,
    /// Since when, and for how long, this has asked who has files open.
    asked: Option<(Instant, Duration)>,
}

impl State {
    // What Windows watches

    fn is_covered(&self, place: &str) -> bool { folders_around(place).any(|folder| self.areas.get(folder).is_some_and(|area| area.is_deep)) }

    /// Lets Windows watch all that matters for one of ours.
    fn cover(&mut self, place: &str, is_folder: bool) -> bool {
        if self.is_covered(place) { return true; }
        let around = split(place).map(|(folder, _)| folder);
        let top = folders_around(place).filter(|&folder| self.by_place.contains_key(folder)).last();
        if let Some(top) = top { return self.watch(top, is_folder || around != Some(top)); }
        if is_folder && !self.watch(place, self.by_place.range(inside(place)).next().is_some()) { return false; }
        // What happens to the thing itself is told around it. Nobody has to be allowed to look there.
        if let Some(around) = around && !self.watch(around, false) && !is_folder { return false; }
        true
    }

    fn watch(&mut self, place: &str, is_deep: bool) -> bool {
        if self.areas.get(place).is_some_and(|area| area.is_deep || !is_deep) { return true; }
        let Some(area) = Area::new(place, is_deep, self.bell) else { return false };
        // What the others know from before comes first.
        self.catch_up();
        self.areas.insert(place.into(), area);
        if is_deep { let less: Vec<String> = self.areas.range(inside(place)).map(|(place, _)| place.clone()).collect(); for one in less { self.areas.remove(&one); } }
        true
    }

    fn is_used(&self, area: &str) -> bool { self.by_place.contains_key(area) || self.by_place.range(inside(area)).next().is_some() }

    /// Ends a watch, which the program hears of too.
    fn forget(&mut self, watch: i32, to: &mut Vec<Event>) {
        let Some(one) = self.watches.remove(&watch) else { return };
        if self.by_place.get(&one.place) == Some(&watch) { self.by_place.remove(&one.place); }
        if let Some(file) = one.file && self.by_file.get(&file) == Some(&watch) { self.by_file.remove(&file); }
        to.push(Event { watch, bits: IGNORED, cookie: 0, name: String::new() });
        let unused: Vec<&str> = std::iter::once(one.place.as_str()).chain(folders_around(&one.place)).filter(|area| !self.is_used(area)).collect();
        for area in unused { self.areas.remove(area); }
    }

    // What the program hears

    fn say(&mut self, watch: i32, bits: u32, cookie: u32, name: &str, to: &mut Vec<Event>) {
        let Some(mask) = self.watches.get(&watch).map(|w| w.mask) else { return };
        if mask & bits & ALL_EVENTS == 0 { return; }
        to.push(Event { watch, bits, cookie, name: tree::decode(name) });
        if mask & ONCE != 0 { self.forget(watch, to); }
    }

    fn ears(&self, place: &str) -> Ears {
        let (folder, name) = split(place).unwrap_or_default();
        Ears { around: self.by_place.get(folder).copied(), name: name.into(), own: self.by_place.get(place).copied() }
    }

    /// Tells the one that watches the folder.
    fn tell(&mut self, ears: &Ears, bits: u32, cookie: u32, to: &mut Vec<Event>) { if let Some(around) = ears.around { self.say(around, bits, cookie, &ears.name, to); } }

    /// Also tells the one that watches the thing itself.
    fn tell_all(&mut self, ears: &Ears, bits: u32, to: &mut Vec<Event>) {
        self.tell(ears, bits, 0, to);
        if let Some(own) = ears.own { self.say(own, bits, 0, "", to); }
    }

    fn new_cookie(&mut self) -> u32 { self.last_cookie = self.last_cookie.wrapping_add(1).max(1); self.last_cookie }

    fn make_ready(&mut self, event: Event) {
        // As on Linux, the same twice is once.
        if self.ready.back() == Some(&event) { return; }
        let event = if self.ready.len() < MOST { event } else if self.ready.back().is_some_and(|last| last.bits == OVERFLOW) { return } else { Event { watch: -1, bits: OVERFLOW, cookie: 0, name: String::new() } };
        self.size += event.size();
        self.news = self.news.wrapping_add(1);
        self.ready.push_back(event);
    }

    fn add(&mut self, events: Vec<Event>) {
        for event in events { if self.waiting.is_empty() { self.make_ready(event) } else { self.waiting.push_back(Waiting::Known(event)) } }
    }

    /// Puts events where something waited for its meaning.
    fn replace(&mut self, at: usize, events: Vec<Event>) {
        self.waiting.remove(at);
        for event in events.into_iter().rev() { self.waiting.insert(at, Waiting::Known(event)); }
    }

    // Finding out what happened

    /// Takes what Windows has told up to now.
    fn catch_up(&mut self) {
        // What happens inside of a folder comes before what happens to the folder.
        while let Some(place) = self.areas.iter().rev().find(|(_, area)| area.is_done()).map(|(place, _)| place.clone()) { self.take_from(&place); }
    }

    /// Returns whether more can come.
    fn take_from(&mut self, place: &str) -> bool {
        let Some(area) = self.areas.get_mut(place) else { return false };
        let (disk, said) = (area.disk, area.take());
        let goes_on = said.is_ok() && area.listen();
        // While records are read, it may get another name.
        if !goes_on { self.areas.remove(place); }
        match said {
            Ok(Some(records)) if records.is_empty() => self.make_ready(Event { watch: -1, bits: OVERFLOW, cookie: 0, name: String::new() }),
            Ok(Some(records)) => for record in records { self.hear(place, disk, record); },
            _ => {}
        }
        goes_on
    }

    /// Takes the last that Windows has to tell of a folder that is deleted.
    fn finish(&mut self, place: &str) {
        const LONG_ENOUGH: Duration = Duration::from_millis(50);
        let end = Instant::now() + LONG_ENOUGH;
        while let Some(area) = self.areas.get(place) && area.is_gone() && Instant::now() < end {
            if !area.is_done() { std::thread::yield_now(); } else if !self.take_from(place) { break; }
        }
    }

    fn hear(&mut self, area: &str, disk: u32, record: Record) {
        let place = join(area, &record.name);
        let (file, now) = ((disk, record.number), Instant::now());
        let is_folder = record.is_folder();
        let folder_bit = when(is_folder, IS_FOLDER);
        let ears = self.ears(&place);
        let is_near = ears.around.is_some() || ears.own.is_some();
        let mut events = vec![];
        match record.what {
            OLD_NAME => self.old_name = Some(place),
            NEW_NAME => {
                let Some(old) = self.old_name.take() else { return };
                self.close(file, now);
                let from = self.ears(&old);
                self.moves((&old, from), (&place, ears), folder_bit, &mut events);
                self.add(events);
            }
            ADDED if !is_near => {}
            ADDED => {
                self.know(&record);
                let came = !record.is_written();
                let from = self.waiting.iter().position(|one| matches!(one, Waiting::Gone { file: gone, .. } if came && *gone == file));
                if let Some(at) = from && let Some(Waiting::Gone { place: old, ears: from, .. }) = self.waiting.remove(at) {
                    self.moves((&old, from), (&place, ears), folder_bit, &mut events);
                    return self.add(events);
                }
                if came && !self.has_several_names(file) { return self.waiting.push_back(Waiting::Arrived { file, place, ears, is_folder, until: now + MOMENT }); }
                self.tell(&ears, CREATE | folder_bit, 0, &mut events);
                if came { self.linked.insert(record.number); if let Some(&own) = self.by_file.get(&file) { self.say(own, ATTRIB, 0, "", &mut events); } }
                self.add(events);
                if !came && !is_folder && !record.is_special() { self.wait_for_close(file, ears, now); }
            }
            REMOVED => {
                if is_folder { self.finish(&place); }
                if !is_near && self.by_place.range(inside(&place)).next().is_none() { return; }
                self.close(file, now);
                if let Some(at) = self.waiting.iter().position(|one| matches!(one, Waiting::Arrived { file: arrived, .. } if *arrived == file))
                    && let Waiting::Arrived { place: new, ears: to, .. } = &self.waiting[at] {
                    let (new, to) = (new.clone(), to.clone());
                    self.moves((&place, ears), (&new, to), folder_bit, &mut events);
                    return self.replace(at, events);
                }
                // Somebody may make another one of this name, and watch that.
                if ears.own.is_some() && !is_folder { self.by_place.remove(&place); }
                self.waiting.push_back(Waiting::Gone { file, place, ears, is_folder, until: now + MOMENT });
            }
            MODIFIED if !is_near => {}
            // A link is a file at first.
            MODIFIED if record.is_special() => self.waiting.retain(|one| !matches!(one, Waiting::Written { file: written, .. } if *written == file)),
            MODIFIED => {
                let before = self.known.get(&record.number).copied();
                if before == Some(self.know(&record)) { return; }
                if is_folder {
                    // Linux doesn't tell of a folder that something in it has changed.
                    if !record.is_written() { self.tell_all(&ears, ATTRIB | IS_FOLDER, &mut events); }
                    return self.add(events);
                }
                let is_written = record.is_written() || before.is_some_and(|[size, ..]| size != record.size);
                if is_written {
                    self.waiting.retain(|one| !matches!(one, Waiting::Written { file: written, .. } if *written == file));
                    self.settle(now);
                    self.tell_all(&ears, MODIFY, &mut events);
                }
                if !record.is_written() { self.tell_all(&ears, ATTRIB, &mut events); }
                self.add(events);
                if is_written { self.wait_for_close(file, ears, now); }
            }
            _ => {}
        }
    }

    fn know(&mut self, record: &Record) -> [u64; 3] {
        const ENOUGH: usize = 1 << 14;
        let now = [record.size, record.written, record.changed];
        if self.known.len() >= ENOUGH { self.known.clear(); }
        self.known.insert(record.number, now);
        now
    }

    /// Any handle on that disk.
    fn near(&self, disk: u32) -> Option<Handle> { self.areas.values().find(|area| area.disk == disk).map(|area| area.handle) }
    fn has_several_names(&self, (disk, number): File) -> bool { self.near(disk).and_then(|near| by_number(near, number, |file| Some(links(file) > 1))).unwrap_or(false) }

    /// Tells of a move, and follows it.
    fn moves(&mut self, (old, from): (&str, Ears), (new, at): (&str, Ears), folder_bit: u32, to: &mut Vec<Event>) {
        let replaced = self.waiting.iter().position(|one| matches!(one, Waiting::Gone { place, .. } if place == new)).and_then(|at| self.waiting.remove(at));
        let cookie = self.new_cookie();
        self.tell(&from, MOVED_FROM | folder_bit, cookie, to);
        self.tell(&at, MOVED_TO | folder_bit, cookie, to);
        self.follow(old, new, from.own, to);
        if let Some(Waiting::Gone { ears: Ears { own: Some(own), .. }, is_folder, .. }) = replaced { self.end(own, is_folder, to); }
    }

    fn end(&mut self, own: i32, is_folder: bool, to: &mut Vec<Event>) {
        if !is_folder { self.say(own, ATTRIB, 0, "", to); }
        self.say(own, DELETE_SELF, 0, "", to);
        self.forget(own, to);
    }

    /// Something is in another place now, with all that is inside of it.
    fn follow(&mut self, old: &str, new: &str, own: Option<i32>, to: &mut Vec<Event>) {
        if let Some(own) = own && self.by_place.get(old) == Some(&own) { self.by_place.remove(old); }
        let moved: Vec<(String, i32)> = self.by_place.range(inside(old)).map(|(place, &watch)| (place.clone(), watch)).collect();
        for (place, _) in &moved { self.by_place.remove(place); }
        let areas: Vec<String> = self.areas.range(inside(old)).map(|(place, _)| place.clone()).chain([old.to_string()]).collect();
        for place in areas { if let Some(mut area) = self.areas.remove(&place) { let place = format!("{new}{}", &place[old.len()..]); area.moves(&place); self.areas.insert(place, area); } }
        let moved: Vec<(String, i32)> = moved.into_iter().map(|(place, watch)| (format!("{new}{}", &place[old.len()..]), watch)).chain(own.map(|own| (new.to_string(), own))).collect();
        for (place, watch) in &moved {
            self.by_place.insert(place.clone(), *watch);
            if let Some(one) = self.watches.get_mut(watch) { one.place = place.clone(); }
        }
        for (place, watch) in moved { if let Some(is_folder) = self.watches.get(&watch).map(|w| w.is_folder) { self.cover(&place, is_folder); } }
        if let Some(own) = own { self.say(own, MOVE_SELF, 0, "", to); }
    }

    fn settle(&mut self, now: Instant) {
        while let Some(first) = self.waiting.front() {
            match first { Waiting::Gone { until, .. } | Waiting::Arrived { until, .. } | Waiting::Written { until, .. } if *until > now => break, _ => {} }
            let mut events = vec![];
            match self.waiting.pop_front().unwrap() {
                Waiting::Known(event) => events.push(event),
                Waiting::Gone { file, place, ears, is_folder, .. } => self.gone(file, &place, ears, is_folder, &mut events),
                Waiting::Arrived { ears, is_folder, .. } => { let cookie = self.new_cookie(); self.tell(&ears, MOVED_TO | when(is_folder, IS_FOLDER), cookie, &mut events); }
                Waiting::Written { file, ears, is_last, .. } => match self.is_held(file) {
                    Some(is_ours) if is_ours || !is_last => { const PAUSE: Duration = Duration::from_millis(20); self.held.push(Held { file, is_ours, since: now, next: now + PAUSE, pause: PAUSE }); }
                    _ => self.tell_all(&ears, CLOSE_WRITE, &mut events),
                },
            }
            for event in events { self.make_ready(event); }
        }
        self.look_at_held(now);
    }

    fn gone(&mut self, file: File, place: &str, ears: Ears, is_folder: bool, to: &mut Vec<Event>) {
        let folder_bit = when(is_folder, IS_FOLDER);
        let Some(new) = self.near(file.0).and_then(|near| by_number(near, file.1, place_of)) else {
            if is_folder && let Some(own) = ears.own { self.end(own, true, to); }
            if !is_folder && let Some(own) = ears.own { self.say(own, ATTRIB, 0, "", to); }
            self.tell(&ears, DELETE | folder_bit, 0, to);
            if !is_folder && let Some(own) = ears.own { self.say(own, DELETE_SELF, 0, "", to); self.forget(own, to); }
            return;
        };
        if self.linked.contains(&file.1) {
            self.tell(&ears, DELETE, 0, to);
            if let Some(own) = ears.own { self.say(own, ATTRIB, 0, "", to); self.by_place.insert(new.clone(), own); if let Some(one) = self.watches.get_mut(&own) { one.place = new; } }
            return;
        }
        let cookie = self.new_cookie();
        self.tell(&ears, MOVED_FROM | folder_bit, cookie, to);
        self.follow(place, &new, ears.own, to);
    }

    // When a writer is done

    fn wait_for_close(&mut self, file: File, ears: Ears, now: Instant) {
        if let Some(held) = self.held.iter_mut().find(|held| held.file == file) { held.since = now; return; }
        let is_wanted = [ears.around, ears.own].iter().flatten().any(|watch| self.watches.get(watch).is_some_and(|watch| watch.mask & CLOSE_WRITE != 0));
        if is_wanted { self.waiting.push_back(Waiting::Written { file, ears, until: now + MOMENT, is_last: false }); }
    }

    /// Nobody will write to it in this place any more.
    fn close(&mut self, file: File, now: Instant) {
        for one in &mut self.waiting { if let Waiting::Written { file: written, until, is_last, .. } = one && *written == file { (*until, *is_last) = (now, true); } }
    }

    /// Whether a program here has it open and has written to it, or whether at least another program has it open.
    fn is_held(&mut self, file: File) -> Option<bool> {
        // Windows takes some milliseconds to answer. With many files at once there is no time for that.
        const SPAN: Duration = Duration::from_secs(1);
        const MOST: Duration = Duration::from_millis(50);
        if exists(&name_of_writer(file)) { return Some(true); }
        let begun = Instant::now();
        let (since, spent) = self.asked.filter(|(since, _)| begun - *since < SPAN).unwrap_or((begun, Duration::ZERO));
        if spent >= MOST { return None; }
        let is_open = by_number(self.near(file.0)?, file.1, |handle| Some(is_open_elsewhere(handle))) == Some(true);
        self.asked = Some((since, spent + begun.elapsed()));
        is_open.then_some(false)
    }

    fn look_at_held(&mut self, now: Instant) {
        /// Others may only read it. If one still writes, Windows tells of that later, and then this starts again.
        const LONG_ENOUGH: Duration = Duration::from_secs(1);
        const LONGEST_PAUSE: Duration = Duration::from_millis(160);
        let mut at = 0;
        while at < self.held.len() {
            let held = self.held[at];
            if held.next > now { at += 1; continue; }
            let file = held.file;
            if let Some(is_ours) = self.is_held(file) && (is_ours || !held.is_ours && now - held.since < LONG_ENOUGH) {
                let pause = (held.pause * 2).min(LONGEST_PAUSE);
                self.held[at] = Held { is_ours, next: now + pause, pause, ..held };
                at += 1;
                continue;
            }
            self.held.swap_remove(at);
            let Some(place) = self.near(file.0).and_then(|near| by_number(near, file.1, place_of)) else { continue };
            let mut events = vec![];
            let ears = self.ears(&place);
            self.tell_all(&ears, CLOSE_WRITE, &mut events);
            for event in events { self.make_ready(event); }
        }
    }

    /// When to look again.
    fn due(&self) -> Option<Instant> {
        let first = self.waiting.front().map(|one| match one { Waiting::Known(_) => Instant::now(), Waiting::Gone { until, .. } | Waiting::Arrived { until, .. } | Waiting::Written { until, .. } => *until });
        first.into_iter().chain(self.held.iter().map(|held| held.next)).min()
    }

    fn refresh(&mut self) { self.catch_up(); self.settle(Instant::now()); }

    fn add_watch(&mut self, place: String, file: Option<File>, is_folder: bool, mask: u32) -> i64 {
        const EEXIST: i64 = -17;
        const UNSUPPORTED: i64 = -95;
        // Nothing from before counts for a new one.
        self.refresh();
        let there = match file { Some(file) => self.by_file.get(&file), None => self.by_place.get(&place) }.copied();
        if let Some(watch) = there && let Some(one) = self.watches.get_mut(&watch) {
            if mask & ONLY_NEW != 0 { return EEXIST; }
            one.mask = if mask & ADDS != 0 { one.mask | mask } else { mask };
            return watch as i64;
        }
        if file.is_some() && !self.cover(&place, is_folder) { return UNSUPPORTED; }
        self.last_watch += 1;
        self.insert(self.last_watch, Watch { place, file, mask, is_folder });
        self.catch_up();
        self.last_watch as i64
    }

    fn insert(&mut self, watch: i32, one: Watch) {
        self.by_place.insert(one.place.clone(), watch);
        if let Some(file) = one.file { self.by_file.insert(file, watch); }
        self.watches.insert(watch, one);
    }

    fn remove_watch(&mut self, watch: i32) -> i64 {
        self.refresh();
        if !self.watches.contains_key(&watch) { return EINVAL; }
        let mut events = vec![];
        self.forget(watch, &mut events);
        self.add(events);
        0
    }
}

/// What the callback of Windows needs, which stays in its place.
struct Inner { state: Mutex<State>, turn: Turn }

pub struct Watches { inner: Box<Inner>, bell: Handle, shown: Handle, wait: Handle }

unsafe extern "system" fn rings(inner: *mut std::ffi::c_void, _: u8) {
    let inner = unsafe { &*inner.cast::<Inner>() };
    inner.state.lock().unwrap().catch_up();
    inner.turn.next();
}

impl Watches {
    fn new(mut state: State) -> Watches {
        IN_THIS_PROCESS.fetch_add(1, Relaxed);
        unsafe {
            let bell = CreateEventW(std::ptr::null(), 0, 0, std::ptr::null());
            let shown = CreateEventW(std::ptr::null(), 1, 0, shared::name("watches").as_ptr());
            state.bell = bell;
            let (inner, mut wait) = (Box::new(Inner { state: state.into(), turn: Turn::default() }), 0);
            RegisterWaitForSingleObject(&mut wait, bell, rings, (&raw const *inner).cast_mut().cast(), u32::MAX, 0);
            Watches { inner, bell, shown, wait }
        }
    }

    pub fn receive(from: &mut &[u8]) -> Watches {
        let ((last_watch, last_cookie), (watches, ready)) = <((i32, u32), (Vec<(i32, Watch)>, VecDeque<Event>))>::take(from);
        let all = Watches::new(State { last_watch, last_cookie, size: ready.iter().map(Event::size).sum(), news: ready.len() as u32, ready, ..Default::default() });
        let mut state = all.inner.state.lock().unwrap();
        for (watch, one) in watches {
            if one.file.is_some() { state.cover(&one.place, one.is_folder); }
            state.insert(watch, one);
        }
        drop(state);
        all
    }

    /// How much there is to read.
    pub fn size(&self) -> usize { let mut state = self.inner.state.lock().unwrap(); state.refresh(); state.size }
}

impl Drop for Watches {
    fn drop(&mut self) {
        IN_THIS_PROCESS.fetch_sub(1, Relaxed);
        unsafe {
            // Until no callback runs any more.
            UnregisterWaitEx(self.wait, INVALID);
            self.inner.state.lock().unwrap().areas.clear();
            CloseHandle(self.bell);
            CloseHandle(self.shown);
        }
    }
}

impl Object for Watches {
    fn read(&self, to: &mut [u8]) -> Option<i64> {
        let mut state = self.inner.state.lock().unwrap();
        state.refresh();
        let (mut at, is_empty) = (0, state.ready.is_empty());
        while let Some(event) = state.ready.front() && at + event.size() <= to.len() {
            let event = state.ready.pop_front().unwrap();
            state.size -= event.size();
            let to = &mut to[at..][..event.size()];
            to.fill(0);
            for (at, word) in [event.watch as u32, event.bits, event.cookie, event.room() as u32].into_iter().enumerate() { to[4 * at..][..4].copy_from_slice(&word.to_le_bytes()); }
            to[16..][..event.name.len()].copy_from_slice(event.name.as_bytes());
            at += to.len();
        }
        if is_empty { None } else if at == 0 { Some(EINVAL) } else { Some(at as i64) }
    }

    fn ready(&self) -> u32 { let mut state = self.inner.state.lock().unwrap(); state.refresh(); when(!state.ready.is_empty(), IN) }
    fn turn(&self) -> &Turn { &self.inner.turn }
    fn due(&self) -> Option<Instant> { self.inner.state.lock().unwrap().due() }
    fn news(&self) -> [u32; 2] { [self.inner.state.lock().unwrap().news, 0] }
    fn watches(&self) -> Option<&Watches> { Some(self) }

    /// The other process gets watches of its own, from now on.
    fn give(&self, _to: &Receiver) -> Option<(u8, Vec<u8>)> {
        let mut state = self.inner.state.lock().unwrap();
        state.refresh();
        let mut rest = vec![];
        let watches: Vec<(i32, Watch)> = state.watches.iter().map(|(&watch, one)| (watch, one.clone())).collect();
        ((state.last_watch, state.last_cookie), (watches, state.ready.clone())).put(&mut rest);
        Some((crate::events::WATCHES, rest))
    }
}

pub fn make() -> Watches { Watches::new(State::default()) }

pub unsafe fn add(number: u64, name: u64, mask: u64) -> i64 {
    let mask = mask as u32;
    if mask & (ALL_EVENTS | ALL_OPTIONS) == 0 { return EINVAL; }
    let Some(open) = files::find(number) else { return EBADF };
    if mask & ADDS != 0 && mask & ONLY_NEW != 0 { return EINVAL; }
    let Some(watches) = open.object().and_then(|object| object.watches()) else { return EINVAL };
    match unsafe { files::to_watch(name, mask & NOT_THROUGH_LINKS == 0, mask & ONLY_FOLDERS != 0) } {
        Ok((place, file, is_folder)) => watches.inner.state.lock().unwrap().add_watch(place, file, is_folder, mask),
        Err(error) => error,
    }
}

pub fn remove(number: u64, watch: u64) -> i64 {
    let Some(open) = files::find(number) else { return EBADF };
    let Some(watches) = open.object().and_then(|object| object.watches()) else { return EINVAL };
    let result = watches.inner.state.lock().unwrap().remove_watch(watch as i32);
    watches.inner.turn.next();
    result
}

/// `FIONREAD`.
pub unsafe fn tell_size(watches: &Watches, to: u64) -> i64 { unsafe { put(to, watches.size() as u32) }; 0 }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_come_apart_and_together() {
        for (place, folder, name) in [(r"\\?\C:\a\b", r"\\?\C:\a", "b"), (r"\\?\C:\a", r"\\?\C:\", "a")] {
            assert_eq!(split(place), Some((folder, name)));
            assert_eq!(join(folder, name), place);
        }
        assert_eq!(split(r"\\?\C:\"), None);
        assert_eq!(folders_around(r"\\?\C:\a\b\c").collect::<Vec<_>>(), [r"\\?\C:\a\b", r"\\?\C:\a", r"\\?\C:\"]);
        let all = BTreeMap::from([r"\\?\C:\a", r"\\?\C:\a b", r"\\?\C:\a\b", r"\\?\C:\a\b\c", r"\\?\C:\ab"].map(|place| (place.to_string(), ())));
        assert_eq!(all.range(inside(r"\\?\C:\a")).count(), 2);
        assert_eq!(all.range(inside(r"\\?\C:\")).count(), 5);
    }

    #[test]
    fn a_process_that_writes_finds_the_watch() {
        let folder = std::env::temp_dir().join(format!("rattle-win-watch-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("inner")).unwrap();
        let place = |path: &std::path::Path| std::fs::canonicalize(path).unwrap().to_string_lossy().into_owned();
        let all = make();
        let add = |path: &std::path::Path| all.inner.state.lock().unwrap().add_watch(place(path), Some((1, path.as_os_str().len() as u64)), true, MODIFY);
        assert_eq!(add(&folder), 1);
        use std::os::windows::io::AsRawHandle;
        let file = |name: &str| std::fs::File::create(folder.join(name)).unwrap();
        let (near, far) = (file("near"), file(r"inner\far"));
        let is_heard = |file: &std::fs::File| is_watched(file.as_raw_handle() as Handle, &AtomicU64::new(0));
        assert!(is_heard(&near));
        assert!(!is_heard(&far));
        assert_eq!(add(&folder.join("inner")), 2);
        // One watch of Windows covers both folders, and another one the folder around them.
        assert_eq!(all.inner.state.lock().unwrap().areas.values().filter(|area| area.is_deep).count(), 1);
        assert_eq!(all.inner.state.lock().unwrap().areas.len(), 2);
        assert!(is_heard(&far));
        drop(all);
        assert!(!is_heard(&near));
        drop((near, far));
        std::fs::remove_dir_all(folder).unwrap();
    }
}
