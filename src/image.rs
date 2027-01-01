//! Loading a program, and aiming its system calls at our stubs.

use crate::shared::pass;
use crate::{context, memory, rewrite, win::*};
use std::sync::{OnceLock, atomic::{AtomicU64, Ordering::Relaxed}};

static START: AtomicU64 = AtomicU64::new(0);

/// Where the stubs are, and the system call or the instruction that each stands for.
#[derive(Clone, Default)]
struct Stubs { start: u64, sites: Vec<u64>, patches: Vec<(u64, bool)> }
pass!(Stubs { start, sites, patches });
static STUBS: OnceLock<Stubs> = OnceLock::new();

/// Whether a thread that stops there runs the program's code, and not ours or Windows' own.
pub fn is_program(at: u64) -> bool {
    const FROM_A_FILE_OF_WINDOWS: u32 = 0x100_0000;
    let mut info = MemoryInfo::default();
    unsafe { VirtualQuery(at as *const _, &mut info, size_of::<MemoryInfo>()) != 0 && info.kind != FROM_A_FILE_OF_WINDOWS && info.state == MEM_COMMIT }
}

/// The instruction that a stub stands for, and whether the thread has made the system call there already.
fn in_stub(at: u64) -> Option<(u64, bool)> {
    let stubs = STUBS.get()?;
    let from = usize::try_from(at.checked_sub(stubs.start)?).ok()?;
    if let Some(&site) = stubs.sites.get(from / STUB) { return Some((site, false)); }
    let from = from - stubs.sites.len() * STUB;
    let &(site, is_call) = stubs.patches.get(from / rewrite::STUB)?;
    Some((site, is_call && from % rewrite::STUB >= 64))
}

/// Where the program would be on Linux, which has no stubs. C libraries look at this in their handlers.
pub fn shown(at: u64) -> u64 { in_stub(at).map_or(at, |(site, is_done)| if is_done { site + 2 } else { site }) }

/// The system call that comes back to `at`.
pub fn shown_call(at: u64) -> u64 { in_stub(at).map_or(at - 2, |s| s.0) }

/// How far into the program an address is, for messages.
pub fn offset(at: u64) -> u64 { at.wrapping_sub(START.load(Relaxed)) }

/// All memory that the program itself was put into.
static WHOLE: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

/// Where nothing of Windows ever is, so that a copy of the program can have the same place in its own process.
const USUAL_PLACE: u64 = 0x1230_0000_0000;
const USUAL_STACK: u64 = 0x1232_0000_0000;

/// What a copy of this program needs to have it at the same place.
pub struct Given { start: u64, whole: [u64; 2], stack: [u64; 2], stack_from: u64, stubs: Stubs, traps: Vec<u64>, without_room: Vec<(u64, u64)> }
pass!(Given { start, whole, stack, stack_from, stubs, traps, without_room });

/// The stack has nothing of interest below `rsp`, if the thread is on that one.
pub fn give(rsp: u64) -> Given {
    let (whole, stack) = ([0, 1].map(|i| WHOLE[i].load(Relaxed)), [STACK_LOW.load(Relaxed), STACK_HIGH.load(Relaxed)]);
    let stack_from = if (stack[0]..stack[1]).contains(&rsp) { (rsp - 4 * PAGE).max(stack[0]) & !(PAGE - 1) } else { stack[0] };
    Given { start: START.load(Relaxed), whole, stack, stack_from, stubs: STUBS.get().cloned().unwrap_or_default(), traps: TRAPS.get().cloned().unwrap_or_default(), without_room: WITHOUT_ROOM.get().cloned().unwrap_or_default() }
}

pub fn receive(given: Given, from: Handle) -> bool {
    for ([low, high], start) in [(given.whole, given.whole[0]), (given.stack, given.stack_from)] {
        if !memory::reserve_at(low, high - low) || !memory::copy_from(from, low, high, start) { return false; }
    }
    unsafe { FlushInstructionCache(GetCurrentProcess(), given.whole[0] as *const _, (given.whole[1] - given.whole[0]) as usize) };
    for (to, value) in [(&START, given.start), (&WHOLE[0], given.whole[0]), (&WHOLE[1], given.whole[1]), (&STACK_LOW, given.stack[0]), (&STACK_HIGH, given.stack[1])] { to.store(value, Relaxed); }
    STUBS.set(given.stubs).is_ok() && TRAPS.set(given.traps).is_ok() && WITHOUT_ROOM.set(given.without_room).is_ok()
}

pub struct Image { pub base: u64, pub entry: u64, pub headers: u64, pub header_count: u64, pub summary: String }

const PAGE: u64 = 4096;
/// Windows gives out addresses in steps of this.
const STEP: u64 = 1 << 16;
const STUB: usize = 48;

struct Segment { flags: u32, offset: u64, address: u64, in_file: u64, in_memory: u64, align: u64 }

fn number(file: &[u8], at: u64, size: usize) -> Result<u64, String> {
    let bytes = usize::try_from(at).ok().and_then(|at| file.get(at..at.checked_add(size)?)).ok_or("the file is cut short")?;
    let mut word = [0; 8];
    word[..size].copy_from_slice(bytes);
    Ok(u64::from_le_bytes(word))
}

pub fn load(file: &[u8]) -> Result<Image, String> {
    if file.get(..6) != Some(b"\x7fELF\x02\x01") || number(file, 18, 2)? != 62 { return Err("this isn't an x86-64 Linux program".into()); }
    let is_fixed = match number(file, 16, 2)? { 2 => true, 3 => false, _ => return Err("this is a part of a program, and not a whole one".into()) };
    let (entry, headers, count) = (number(file, 24, 8)?, number(file, 32, 8)?, number(file, 56, 2)?);

    let (mut segments, mut links_c) = (Vec::new(), false);
    for index in 0..count {
        let at = headers.checked_add(index * 56).ok_or("the file is malformed")?;
        match number(file, at, 4)? {
            1 => segments.push(Segment {
                flags: number(file, at + 4, 4)? as u32, offset: number(file, at + 8, 8)?, address: number(file, at + 16, 8)?,
                in_file: number(file, at + 32, 8)?, in_memory: number(file, at + 40, 8)?, align: number(file, at + 48, 8)?,
            }),
            3 => return Err("this program loads shared libraries, which isn't supported. Link it statically".into()),
            7 => links_c = true,
            _ => {}
        }
    }

    let size = segments.iter().map(|s| s.address.saturating_add(s.in_memory)).max().ok_or("the program is empty")?;
    let lowest = segments.iter().map(|s| s.address).min().unwrap_or(0) & !(STEP - 1);
    if size >= 1 << 40 || segments.iter().any(|s| s.in_file > s.in_memory) { return Err("the program is malformed".into()); }
    // A jump reaches 2 GB. C code comes first in large programs, so what is added to it goes before that.
    let is_large = size >= 1 << 31;
    if is_large && is_fixed { return Err("a program of over 2 GB has to be position-independent".into()); }
    let size = size.next_multiple_of(PAGE);
    let align = segments.iter().map(|s| s.align).max().unwrap_or(PAGE).max(PAGE);
    if !align.is_power_of_two() || align > 1 << 30 { return Err("the program asks for an odd alignment".into()); }

    let (mut sites, mut unclear) = (Vec::new(), 0);
    let mut found = rewrite::Found::default();
    let plain = rewrite::plain_code(file);
    let functions = match if plain.is_some() { None } else { rewrite::functions(file) } {
        Some(all) => all,
        None if plain.is_some() => Vec::new(),
        None if links_c || is_fixed => return Err("this program lost the tables that say where its code is".into()),
        None => Vec::new(),
    };
    for s in segments.iter().filter(|s| s.flags & 1 != 0) {
        let code = usize::try_from(s.offset).ok().and_then(|at| file.get(at..at.checked_add(s.in_file as usize)?)).ok_or("the file is cut short")?;
        if let Some(plain) = &plain {
            for &(start, end) in plain.iter().filter(|p| p.0 >= s.address && p.1 <= s.address + s.in_file) {
                rewrite::read_plain(&code[(start - s.address) as usize..(end - s.address) as usize], start, &mut found)?;
            }
            continue;
        }
        // Rattle's own part makes all its calls in the one way that `find_calls` knows.
        if functions.iter().any(|f| (s.address..s.address + s.in_file).contains(&f.start)) {
            found.add(rewrite::read_code(code, s.address, &functions)?);
            continue;
        }
        let (calls, other) = find_calls(code);
        sites.extend(calls.into_iter().map(|site| (s.address + site.0 as u64, site.1, site.2)));
        unclear += other;
    }

    let stubs = ((sites.len() * STUB + found.patches.len() * rewrite::STUB).max(1) as u64).next_multiple_of(PAGE);
    let total = if is_fixed { size + stubs - lowest } else { size + stubs + align };
    let space = if is_fixed { memory::reserve_at(lowest, total) && memory::commit(lowest, total) } else { false };
    if is_fixed && !space { return Err("the addresses that this program needs are taken. Try again, or build it position-independent".into()); }
    let space = if is_fixed { lowest } else { memory::somewhere(USUAL_PLACE, total, MEM_RESERVE | MEM_COMMIT) };
    if space == 0 { return Err("Windows has no memory left for the program".into()); }
    let base = if is_fixed { 0 } else if is_large { (space + stubs).next_multiple_of(align) } else { space.next_multiple_of(align) };
    let first_stub = if is_large { base - stubs } else { base + size };
    for s in &segments {
        let bytes = file.get(s.offset as usize..(s.offset + s.in_file) as usize).ok_or("the file is cut short")?;
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), (base + s.address) as *mut u8, bytes.len()) };
    }

    let mut without_room = vec![];
    for (index, &(address, length, call)) in sites.iter().enumerate() {
        let (site, stub) = (base + address, first_stub + (index * STUB) as u64);
        unsafe { aim(site, length, call, stub) };
        if !is_near(site, stub) { without_room.push((site, stub)); }
    }
    let stub_at = |index: usize| first_stub + (sites.len() * STUB + index * rewrite::STUB) as u64;
    let numbered: Vec<(usize, &rewrite::Patch)> = found.patches.iter().enumerate().collect();
    std::thread::scope(|scope| {
        let threads: Vec<_> = numbered.chunks(numbered.len().div_ceil(rewrite::workers()).max(256)).map(|part| scope.spawn(move || {
            for &(index, patch) in part {
                let stub = stub_at(index);
                let code = rewrite::assemble(patch, base, stub, &context::slots(), context::entry_address())?;
                unsafe { put_jump(base + patch.at, patch.length, stub, &code) };
            }
            Ok::<(), String>(())
        })).collect();
        threads.into_iter().try_for_each(|t| t.join().unwrap())
    })?;
    for (index, patch) in numbered { if !patch.has_room || !is_near(base + patch.at, stub_at(index)) { without_room.push((base + patch.at, stub_at(index))); } }
    without_room.sort_unstable();
    let call = |p: &rewrite::Patch| (base + p.at + p.before.iter().map(|i| i.len() as u64).sum::<u64>(), matches!(p.what, rewrite::What::Call));
    let _ = STUBS.set(Stubs { start: first_stub, sites: sites.iter().map(|s| base + s.0 + s.1 as u64 - 2).collect(), patches: found.patches.iter().map(call).collect() });
    for &at in &found.traps { unsafe { ((base + at) as *mut [u8; 2]).write_unaligned([0x0f, 0x0b]) }; }
    found.traps.sort_unstable();

    for s in &segments {
        let protect = if s.flags & 1 != 0 { PAGE_EXECUTE_READ } else if s.flags & 2 != 0 { PAGE_READWRITE } else { PAGE_READONLY };
        set_rights(base + s.address, s.in_memory, protect)?;
    }
    set_rights(first_stub, stubs, PAGE_EXECUTE_READ)?;
    unsafe { FlushInstructionCache(GetCurrentProcess(), space as *const _, total as usize) };
    START.store(base, Relaxed);
    WHOLE[0].store(space, Relaxed);
    WHOLE[1].store(space + total, Relaxed);
    let summary = if !functions.is_empty() || plain.is_some() {
        format!("{} system calls and {} uses of the thread pointer redirected, {} calls that trap, {unclear} look-alikes left alone", sites.len() + found.calls, found.accesses, found.traps.len() + without_room.len())
    } else {
        format!("{} system calls redirected, {unclear} look-alikes left alone", sites.len())
    };
    let _ = TRAPS.set(found.traps);
    let _ = WITHOUT_ROOM.set(without_room);
    let headers = segments.iter().find(|s| (s.offset..s.offset + s.in_file).contains(&headers)).map_or(headers, |s| s.address + headers - s.offset);
    Ok(Image { base, entry: base + entry, headers: base + headers, header_count: count, summary })
}

static TRAPS: OnceLock<Vec<u64>> = OnceLock::new();
/// Instructions that had no room for a jump to their stub, and the stub.
static WITHOUT_ROOM: OnceLock<Vec<(u64, u64)>> = OnceLock::new();

/// Where the thread goes on if the instruction at `at` stands for one that had no room for a jump.
pub fn stub_of(at: u64) -> Option<u64> {
    let all = WITHOUT_ROOM.get()?;
    all.binary_search_by_key(&at, |one| one.0).ok().map(|n| all[n].1)
}

/// Whether the invalid instruction at `at` stands for a system call that had no room for a jump.
pub fn is_trap(at: u64) -> bool { TRAPS.get().is_some_and(|t| t.binary_search(&offset(at)).is_ok()) }

/// Each `mov eax, N; syscall`, as its offset, length and number. Also counts any other place that has the
/// bytes of `syscall`, which are usually part of some constant.
fn find_calls(code: &[u8]) -> (Vec<(usize, usize, u32)>, usize) {
    let (mut found, mut other) = (Vec::new(), 0);
    for at in 0..code.len().saturating_sub(1) {
        if code[at..at + 2] != [0x0f, 0x05] { continue; }
        let word = |from: usize| u32::from_le_bytes(code[from..from + 4].try_into().unwrap());
        if at >= 7 && code[at - 7..at - 4] == [0x48, 0xc7, 0xc0] && word(at - 4) < 1024 {
            found.push((at - 7, 9, word(at - 4)));
        } else if at >= 5 && code[at - 5] == 0xb8 && word(at - 4) < 1024 {
            found.push((at - 5, 7, word(at - 4)));
        } else {
            other += 1;
        }
    }
    (found, other)
}

unsafe fn aim(site: u64, length: usize, call: u32, stub: u64) {
    let mut code = vec![0xb8]; // mov eax, call
    code.extend(call.to_le_bytes());
    code.extend([0x65, 0x4c, 0x8b, 0x1c, 0x25]); // mov r11, gs:[the thread's slot]
    code.extend((0x1480 + 8 * context::tls_index()).to_le_bytes());
    code.extend([0x48, 0xb9]); // mov rcx, where to return
    code.extend((site + length as u64).to_le_bytes());
    code.extend([0xff, 0x25, 0, 0, 0, 0]); // jmp to the address that follows
    code.extend(context::entry_address().to_le_bytes());
    assert!(code.len() <= STUB);
    unsafe { put_jump(site, length, stub, &code) };
}

/// Whether a jump can reach that far.
fn is_near(site: u64, stub: u64) -> bool { i32::try_from(stub.wrapping_sub(site + 5) as i64).is_ok() }

unsafe fn put_jump(site: u64, length: usize, stub: u64, code: &[u8]) {
    let mut jump = vec![0xe9];
    jump.extend((stub.wrapping_sub(site + 5) as i32).to_le_bytes());
    if length < jump.len() || !is_near(site, stub) { jump = vec![0x0f, 0x0b]; }
    jump.resize(length, 0x90);
    unsafe {
        std::ptr::copy_nonoverlapping(code.as_ptr(), stub as *mut u8, code.len());
        std::ptr::copy_nonoverlapping(jump.as_ptr(), site as *mut u8, length);
    }
}

fn set_rights(at: u64, size: u64, protect: u32) -> Result<(), String> {
    let mut old = 0;
    if size == 0 || unsafe { VirtualProtect(at as *mut _, size as usize, protect, &mut old) } != 0 { return Ok(()); }
    Err("Windows refused to set the program's memory rights".into())
}

/// Builds the stack that Linux gives a new program. Returns where `rsp` starts.
pub fn make_stack(image: &Image, args: &[Vec<u8>], env: &[Vec<u8>], size: u64) -> Result<u64, String> {
    let mut strings = Vec::new();
    let mut put = |text: &[u8]| { let at = strings.len() as u64; strings.extend(text.iter().filter(|&&b| b != 0)); strings.push(0); at };
    let args: Vec<u64> = args.iter().map(|a| put(a)).collect();
    let env: Vec<u64> = env.iter().map(|e| put(e)).collect();
    let (name, platform) = (args.first().copied().unwrap_or_else(|| put(b"")), put(b"x86_64"));
    let random = strings.len() as u64;
    strings.resize(strings.len() + 16, 0);
    unsafe { BCryptGenRandom(0, strings[random as usize..].as_mut_ptr(), 16, 2) };

    const ABOVE: u64 = 1 << 16;
    let total = (size + strings.len() as u64 + (1 << 20)).next_multiple_of(1 << 16);
    let low = memory::somewhere(USUAL_STACK, total, MEM_RESERVE | MEM_COMMIT);
    if low == 0 { return Err("Windows has no memory left for the stack".into()); }
    let text = low + total - ABOVE - strings.len() as u64;
    unsafe { std::ptr::copy_nonoverlapping(strings.as_ptr(), text as *mut u8, strings.len()) };

    let mut words = vec![args.len() as u64];
    words.extend(args.iter().map(|a| text + a).chain([0]).chain(env.iter().map(|e| text + e)).chain([0]));
    for (tag, value) in [(3, image.headers), (4, 56), (5, image.header_count), (6, PAGE), (7, 0), (8, 0), (9, image.entry), (11, 1000), (12, 1000), (13, 1000), (14, 1000), (15, text + platform), (17, 100), (23, 0), (25, text + random), (31, text + name), (0, 0)] {
        words.extend([tag, value]);
    }
    let rsp = (text - 8 * words.len() as u64) & !15;
    unsafe { std::ptr::copy_nonoverlapping(words.as_ptr(), rsp as *mut u64, words.len()) };
    STACK_LOW.store(low, Relaxed);
    STACK_HIGH.store(low + total, Relaxed);
    Ok(rsp)
}

static STACK_LOW: AtomicU64 = AtomicU64::new(0);
static STACK_HIGH: AtomicU64 = AtomicU64::new(0);

/// Rattle's start code looks for the stack's low end this way.
pub fn on_main_stack(at: u64) -> bool { (STACK_LOW.load(Relaxed)..STACK_HIGH.load(Relaxed) - 8).contains(&at) }
