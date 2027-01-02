//! Programs that link C, such as the `rattle` command itself, keep each thread's data behind the register `fs`, and
//! Windows forgets that register whenever it switches threads. A few use `gs` for more, which Windows needs for itself.
//! They also make system calls in code of any shape.
//!
//! So this finds both kinds of instructions in the program's functions, and turns each into a jump to a stub that does
//! the same with the two pointers kept in the thread's Windows slots. No stub touches the stack, because such
//! code keeps data below `rsp`, and for the same reason nothing here relies on Windows handling a fault.

use iced_x86::{
    BlockEncoder, BlockEncoderOptions, Code, Decoder, DecoderOptions, FlowControl, Instruction, InstructionBlock,
    InstructionInfoFactory, MemoryOperand, Mnemonic, OpKind, Register,
};
use std::collections::{BTreeMap, HashSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::SeqCst};

/// Where a thread's slots are, seen from `gs`.
pub struct Slots { pub context: u32, pub pointer: u32, pub second_pointer: u32, pub spare: u32, pub second_spare: u32 }

/// What happens there: a system call, or an instruction that uses one of the pointers.
pub enum What { Access(Instruction), Call }

/// Bytes `at..at + length` of the program become a jump to a stub, which also does what stood before and after.
///
/// If there is no room for a jump, something that the processor refuses takes its place, and our handler then goes to
/// the stub.
pub struct Patch { pub at: u64, pub length: usize, pub what: What, pub before: Vec<Instruction>, pub after: Vec<Instruction>, pub has_room: bool }

#[derive(Default)]
pub struct Found { pub patches: Vec<Patch>, pub traps: Vec<u64>, pub accesses: usize, pub calls: usize }

impl Found {
    pub fn add(&mut self, more: Found) {
        self.patches.extend(more.patches);
        self.traps.extend(more.traps);
        self.accesses += more.accesses;
        self.calls += more.calls;
    }
}

const JUMP: usize = 5;
/// No stub is longer than this.
pub const STUB: usize = 128;

/// Before a jump to an address that it has itself, the prefix means nothing. No compiler copies strings with it, but the
/// bytes of "dl" in a text look like that.
fn touches_pointer(i: &Instruction) -> bool { matches!(i.segment_prefix(), Register::FS | Register::GS) && i.op_kinds().any(|kind| kind == OpKind::Memory) }

fn is_movable(i: &Instruction) -> bool {
    i.flow_control() == FlowControl::Next && !touches_pointer(i) && i.mnemonic() != Mnemonic::Syscall && !i.is_invalid()
}

/// Whether the bytes could hold something for us. Most functions don't.
fn is_worth_reading(code: &[u8]) -> bool { code.windows(2).any(|w| matches!(w[0], 0x64 | 0x65) || w == [0x0f, 0x05]) }

/// The instructions that can be reached from the start, in order. Assembly may have data between them.
fn reachable(code: &[u8], start: u64) -> Vec<Instruction> {
    let (mut seen, mut todo) = (BTreeMap::new(), vec![start]);
    while let Some(mut at) = todo.pop() {
        while !seen.contains_key(&at) {
            let Some(rest) = at.checked_sub(start).and_then(|from| code.get(from as usize..)).filter(|c| !c.is_empty()) else { break };
            let i = Decoder::with_ip(64, rest, at, DecoderOptions::NONE).decode();
            if i.is_invalid() { break; }
            seen.insert(at, i);
            if i.op0_kind() == OpKind::NearBranch64 { todo.push(i.near_branch_target()); }
            if matches!(i.flow_control(), FlowControl::Return | FlowControl::UnconditionalBranch | FlowControl::IndirectBranch | FlowControl::Exception) { break; }
            at = i.next_ip();
        }
    }
    seen.into_values().collect()
}

/// Reads one function, whose bytes are `code` and which starts at `start`.
pub fn read_function(code: &[u8], start: u64, has_size: bool, found: &mut Found) -> Result<(), String> {
    if !is_worth_reading(code) { return Ok(()); }
    let list = if has_size { Decoder::with_ip(64, code, start, DecoderOptions::NONE).into_iter().collect() } else { reachable(code, start) };
    let targets: HashSet<u64> = list.iter().filter(|i| matches!(i.op0_kind(), OpKind::NearBranch64)).map(|i| i.near_branch_target()).collect();
    let mut taken = 0;
    for (n, i) in list.iter().enumerate() { if is_ours(i) { add_patch(&list, n, &|at| targets.contains(&at), &mut taken, found)?; } }
    Ok(())
}

fn is_ours(i: &Instruction) -> bool { touches_pointer(i) || i.mnemonic() == Mnemonic::Syscall }

/// Decides what happens to one instruction. `taken` is where the last patch ended.
fn add_patch(list: &[Instruction], n: usize, is_target: &dyn Fn(u64) -> bool, taken: &mut u64, found: &mut Found) -> Result<(), String> {
    let i = &list[n];
    let is_call = !touches_pointer(i);
    if !is_call && i.flow_control() != FlowControl::Next {
        return Err(format!("the instruction at {:#x} uses the thread pointer in a way that isn't supported", i.ip()));
    }
    if is_call { found.calls += 1; } else { found.accesses += 1; }
    let (first, last) = match around(list, n, is_target, *taken) {
        Some(all) => all,
        None if is_call => { found.traps.push(i.ip()); return Ok(()); }
        None => (n, n),
    };
    let (at, end) = (list[first].ip(), list[last].next_ip());
    let length = (end - at) as usize;
    let what = if is_call { What::Call } else { What::Access(*i) };
    found.patches.push(Patch { at, length, what, before: list[first..n].to_vec(), after: list[n + 1..=last].to_vec(), has_room: length >= JUMP });
    *taken = end;
    Ok(())
}

/// Reads code that has nothing but instructions from its start to its end, several parts at a time.
pub fn read_plain(code: &[u8], address: u64, found: &mut Found) -> Result<(), String> {
    const PART: usize = 1 << 17;
    /// As many neighbours as `around` could ever want.
    const NEAR: usize = 5;
    let decode = |at: usize| Decoder::with_ip(64, &code[at..], address + at as u64, DecoderOptions::NONE);
    let starts: Vec<usize> = (0..code.len().div_ceil(PART)).filter_map(|n| if n == 0 { Some(0) } else { start_near(code, n * PART) }).collect();
    let targets: Vec<AtomicU64> = (0..code.len() / 64 + 1).map(|_| AtomicU64::new(0)).collect();
    let (next, parts) = (AtomicUsize::new(0), Mutex::new(vec![]));
    std::thread::scope(|scope| {
        let read = || while let n = next.fetch_add(1, SeqCst) && n < starts.len() {
            let end = address + starts.get(n + 1).copied().unwrap_or(code.len()) as u64;
            // A few more, for those at the edge.
            let mut list: Vec<Instruction> = Vec::with_capacity(PART / 3);
            let mut beyond = 0;
            for i in &mut decode(starts[n]) {
                if i.op0_kind() == OpKind::NearBranch64 && let Some(to) = i.near_branch_target().checked_sub(address).filter(|&to| to < code.len() as u64) {
                    targets[to as usize / 64].fetch_or(1 << (to % 64), SeqCst);
                }
                if i.ip() >= end { beyond += 1; }
                list.push(i);
                if beyond == NEAR { break; }
            }
            let ours = list.iter().enumerate().filter(|(_, i)| i.ip() < end && is_ours(i));
            let windows: Vec<(Vec<Instruction>, usize)> = ours.map(|(n, _)| { let first = n.saturating_sub(NEAR); (list[first..list.len().min(n + NEAR + 1)].to_vec(), n - first) }).collect();
            let rest = list[list.len().saturating_sub(beyond + NEAR)..list.len() - beyond].to_vec();
            parts.lock().unwrap().push((n, windows, rest));
        };
        for _ in 1..workers().min(starts.len()) { scope.spawn(read); }
        read();
    });
    let mut parts = parts.into_inner().unwrap();
    parts.sort_unstable_by_key(|p| p.0);
    let is_target = |at: u64| at.checked_sub(address).is_some_and(|to| targets.get(to as usize / 64).is_some_and(|t| t.load(SeqCst) >> (to % 64) & 1 != 0));
    let mut taken = 0;
    let mut before = vec![];
    for (_, windows, rest) in parts {
        for (list, n) in windows {
            // The first few have neighbours in the part before.
            let (list, n) = if n < NEAR { ([&before[..], &list].concat(), n + before.len()) } else { (list, n) };
            add_patch(&list, n, &is_target, &mut taken, found)?;
        }
        before = rest;
    }
    Ok(())
}

/// Code between two addresses. If nobody says that it's a function, there may be a table in it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Region { pub start: u64, pub end: u64, pub is_function: bool }

/// Reads code whose functions are known, several at a time.
///
/// An instruction that is long enough for a jump needs no neighbours, and then it doesn't matter what jumps there. That
/// is so in nearly all libraries but C's own, and only for those this looks at every jump.
pub fn read_regions(code: &[u8], address: u64, regions: &[Region], found: &mut Found) -> Result<(), String> {
    const NEAR: usize = 5;
    const PART: u64 = 1 << 17;
    let bytes = |r: &Region| &code[(r.start - address) as usize..(r.end - address) as usize];
    let decode = |r: &Region| Decoder::with_ip(64, bytes(r), r.start, DecoderOptions::NONE);
    // Parts of about the same size, as functions are anything from a few bytes to many pages.
    let split = |regions: &[Region]| {
        let (mut parts, mut size) = (vec![vec![]], 0);
        for &r in regions {
            if size >= PART { parts.push(vec![]); size = 0; }
            parts.last_mut().unwrap().push(r);
            size += r.end - r.start;
        }
        parts
    };
    let (worth, rest): (Vec<Region>, Vec<Region>) = regions.iter().partition(|r| is_worth_reading(bytes(r)));
    let targets: Vec<AtomicU64> = (0..code.len() / 64 + 1).map(|_| AtomicU64::new(0)).collect();
    let note = |i: &Instruction| if i.op0_kind() == OpKind::NearBranch64 && let Some(to) = i.near_branch_target().checked_sub(address).filter(|&to| to < code.len() as u64) {
        targets[to as usize / 64].fetch_or(1 << (to % 64), SeqCst);
    };
    let mut windows: Vec<(Vec<Instruction>, usize)> = side_by_side(&split(&worth), |part| {
        let mut windows = vec![];
        for r in part {
            let list: Vec<Instruction> = decode(r).into_iter().collect();
            list.iter().for_each(&note);
            for (n, _) in list.iter().enumerate().filter(|&(n, i)| is_ours(i) && (r.is_function || is_surely_code(&list, n))) {
                let first = n.saturating_sub(NEAR);
                windows.push((list[first..list.len().min(n + NEAR + 1)].to_vec(), n - first));
            }
        }
        windows
    }).into_iter().flatten().collect();
    if windows.iter().any(|(list, n)| list[*n].len() < JUMP) {
        side_by_side(&split(&rest), |part| for r in part { decode(r).into_iter().for_each(|i| note(&i)) });
    }
    windows.sort_by_key(|(list, n)| list[*n].ip());
    let is_target = |at: u64| at.checked_sub(address).is_some_and(|to| targets.get(to as usize / 64).is_some_and(|t| t.load(SeqCst) >> (to % 64) & 1 != 0));
    let mut taken = 0;
    for (list, n) in windows { add_patch(&list, n, &is_target, &mut taken, found)?; }
    Ok(())
}

/// Does something with each part, several at a time, and keeps the order.
fn side_by_side<T: Sync, R: Send>(parts: &[T], run: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let (next, done) = (AtomicUsize::new(0), Mutex::new(vec![]));
    std::thread::scope(|scope| {
        let work = || while let n = next.fetch_add(1, SeqCst) && n < parts.len() {
            let result = run(&parts[n]);
            done.lock().unwrap().push((n, result));
        };
        for _ in 1..workers().min(parts.len()) { scope.spawn(work); }
        work();
    });
    let mut done = done.into_inner().unwrap();
    done.sort_unstable_by_key(|one| one.0);
    done.into_iter().map(|one| one.1).collect()
}

/// Whether this can hardly be a part of a table: a call right after its number was set, a field of the thread's data
/// at a fixed place, or one whose place was read just before, as libraries do for data of their own.
fn is_surely_code(list: &[Instruction], n: usize) -> bool {
    let i = &list[n];
    if touches_pointer(i) {
        if i.memory_index() != Register::None || (i.memory_displacement64() as i32).unsigned_abs() >= 1 << 16 { return false; }
        let base = i.memory_base();
        let reads_place = |i: &Instruction| i.mnemonic() == Mnemonic::Mov && i.op0_kind() == OpKind::Register && i.op0_register() == base && i.is_ip_rel_memory_operand();
        return base == Register::None || base.is_gpr64() && list[n.saturating_sub(3)..n].iter().any(reads_place);
    }
    list[n.saturating_sub(6)..n].iter().any(|i| i.op0_kind() == OpKind::Register && i.op0_register().full_register() == Register::RAX && i.op1_kind() != OpKind::Memory)
}

/// The numbers in a program's file.
fn word(file: &[u8], at: usize, size: usize) -> Option<u64> {
    let mut w = [0; 8];
    w[..size].copy_from_slice(file.get(at..at.checked_add(size)?)?);
    Some(u64::from_le_bytes(w))
}

/// The functions that the table for exceptions tells of, in order. C compilers make one for all functions, and so do
/// those who write in assembly with care.
fn in_exception_table(file: &[u8]) -> Option<Vec<(u64, u64)>> {
    const LOADED: u64 = 1;
    const EXCEPTIONS: u64 = 0x6474_e550;
    let (table, count) = (word(file, 32, 8)? as usize, word(file, 56, 2)? as usize);
    let segments: Vec<[u64; 4]> = (0..count).filter_map(|n| { let at = table + n * 56; Some([word(file, at, 4)?, word(file, at + 8, 8)?, word(file, at + 16, 8)?, word(file, at + 32, 8)?]) }).collect();
    let offset = |address: u64| segments.iter().find(|s| s[0] == LOADED && address >= s[2] && address - s[2] < s[3]).map(|s| (address - s[2] + s[1]) as usize);
    let start = segments.iter().find(|s| s[0] == EXCEPTIONS)?[2];
    let at = offset(start)?;
    // All common linkers write the table in this one form: places as seen from here, in order.
    if file.get(at..at + 4)? != [1, 0x1b, 3, 0x3b] { return None; }
    let near = |at: usize, from: u64| Some(from.wrapping_add_signed(word(file, at, 4)? as u32 as i32 as i64));
    let mut all: Vec<(u64, u64)> = vec![];
    for n in 0..word(file, at + 8, 4)? as usize {
        let (function, entry) = (near(at + 12 + n * 8, start)?, near(at + 16 + n * 8, start)?);
        let about = offset(entry)?;
        if near(about + 8, entry + 8)? != function { return None; }
        // glibc says that the code which ends a signal handler starts one byte early, for the sake of some debuggers.
        let length = word(file, about + 12, 4)?;
        let ends_handler = |from: usize| [&b"\x48\xc7\xc0\x0f\0\0\0\x0f\x05"[..], b"\xb8\x0f\0\0\0\x0f\x05"].iter().any(|code| file.get(from..).is_some_and(|all| all.starts_with(code)));
        let early = (length <= 16 && offset(function + 1).is_some_and(ends_handler)) as u64;
        let (function, length) = (function + early, length.saturating_sub(early));
        // And that the one which makes a thread ends right before its call.
        let ends_early = offset(function + length).is_some_and(|from| file.get(from..from + 2) == Some(&[0x0f, 0x05]));
        let length = length + if ends_early { 2 } else { 0 };
        if let Some(before) = all.last_mut() && before.1 > function { before.1 = function; }
        all.push((function, function.checked_add(length)?));
    }
    Some(all)
}

/// Splits code into its functions and what lies between them. None, if most of the code isn't in the table. Then it's
/// best to take all of it for instructions, as in C libraries that leave the table out.
pub fn regions(file: &[u8], code: &[(u64, u64)]) -> Option<Vec<Region>> {
    let functions = in_exception_table(file)?;
    let (mut all, mut known, mut whole) = (vec![], 0, 0);
    for &(start, end) in code {
        let mut at = start;
        let first = functions.partition_point(|f| f.1 <= start);
        for &(from, to) in functions[first..].iter().take_while(|f| f.0 < end) {
            let (from, to) = (from.max(at), to.min(end));
            if from >= to { continue; }
            if from > at { all.push(Region { start: at, end: from, is_function: false }); }
            all.push(Region { start: from, end: to, is_function: true });
            known += to - from;
            at = to;
        }
        if at < end { all.push(Region { start: at, end, is_function: false }); }
        whole += end - start;
    }
    (known >= whole / 2).then_some(all)
}

/// Where an instruction starts at `at` or soon after it. None is longer than 15 bytes, so one of 15 places in a row is
/// a true start. Reading from each of them soon leads to the same places, and those are true starts too. If it doesn't,
/// this part is read along with the one before.
fn start_near(code: &[u8], at: usize) -> Option<usize> {
    const LONGEST: usize = 15;
    for back in [256, 4096, 1 << 16] {
        let from = at.saturating_sub(back);
        let end = (at + 64).min(code.len());
        let reads: Vec<Vec<usize>> = (from..from + LONGEST).map(|start| {
            let mut all: Vec<usize> = Decoder::with_ip(64, &code[start..end], start as u64, DecoderOptions::NONE).into_iter().map(|i| i.ip() as usize).collect();
            all.retain(|&ip| ip >= at);
            all
        }).collect();
        if let Some(&found) = reads[0].iter().find(|ip| reads.iter().all(|r| r.binary_search(ip).is_ok())) { return Some(found); }
    }
    None
}

pub fn workers() -> usize { std::thread::available_parallelism().map_or(1, |n| n.get()).min(16) }

/// Reads all functions in one part of the program, several at a time.
pub fn read_code(code: &[u8], address: u64, functions: &[Function]) -> Result<Found, String> {
    let end = address + code.len() as u64;
    let functions: Vec<Function> = functions.iter().copied().filter(|f| f.start >= address && f.end <= end).collect();
    let parts = std::thread::scope(|scope| {
        let threads: Vec<_> = functions.chunks(functions.len().div_ceil(workers())).map(|part| scope.spawn(move || {
            let mut found = Found::default();
            for f in part { read_function(&code[(f.start - address) as usize..(f.end - address) as usize], f.start, f.has_size, &mut found)?; }
            Ok::<Found, String>(found)
        })).collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect::<Vec<_>>()
    });
    let mut found = Found::default();
    for part in parts { found.add(part?); }
    Ok(found)
}

/// The instructions that have to move along with one, so that there is room for a jump. Nothing may jump into the
/// middle of them, and what comes before `taken` has moved already.
fn around(list: &[Instruction], n: usize, is_target: &dyn Fn(u64) -> bool, taken: u64) -> Option<(usize, usize)> {
    let size = |first: usize, last: usize| (list[last].next_ip() - list[first].ip()) as usize;
    let mut first = n;
    while size(first, n) < JUMP && first > 0 && !is_target(list[first].ip()) && is_movable(&list[first - 1]) && list[first - 1].ip() >= taken && list[first - 1].next_ip() == list[first].ip() { first -= 1; }
    if size(first, n) >= JUMP { return Some((first, n)); }
    // What already moves along may not be enough, and then the rest comes from behind.
    let mut last = n;
    while size(first, last) < JUMP {
        let next = list.get(last + 1)?;
        if next.ip() != list[last].next_ip() || is_target(next.ip()) || !(is_movable(next) || next.flow_control() == FlowControl::Return) { return None; }
        last += 1;
    }
    Some((first, last))
}

/// The code of a stub at `stub`. `base` is where the program was loaded, and `entry` is where system calls go.
pub fn assemble(patch: &Patch, base: u64, stub: u64, slots: &Slots, entry: u64) -> Result<Vec<u8>, String> {
    let problem = |e: String| format!("can't move the instruction at {:#x}: {e}", patch.at);
    let wrap = |e: iced_x86::IcedError| problem(e.to_string());
    let slot = |offset: u32| MemoryOperand::new(Register::None, Register::None, 1, offset as i64, 4, false, Register::GS);
    let mut code: Vec<Instruction> = Vec::new();
    let back = base.wrapping_add(patch.at + patch.length as u64);
    let move_to_base = |i: &Instruction| {
        // Only what an instruction refers to beside itself changes with the place where the program was loaded.
        let mut i = *i;
        if i.is_ip_rel_memory_operand() { i.set_memory_displacement64(i.memory_displacement64().wrapping_add(base)); }
        i.set_ip(0);
        i
    };
    code.extend(patch.before.iter().map(move_to_base));
    let after = &patch.after;
    match &patch.what {
        What::Access(old) => {
            let used: HashSet<Register> = InstructionInfoFactory::new().info(old).used_registers().iter().map(|r| r.register().full_register()).collect();
            let mut others = [Register::RCX, Register::RDX, Register::RAX, Register::RSI, Register::RDI, Register::R8, Register::R9].into_iter().filter(|r| !used.contains(r));
            let mut other = || others.next().ok_or_else(|| problem("it uses too many registers".into()));
            let free = other()?;
            let pointer = slot(if old.segment_prefix() == Register::GS { slots.second_pointer } else { slots.pointer });
            let (base, index) = (old.memory_base(), old.memory_index());
            let mut new = *old;
            new.set_segment_prefix(Register::None);
            new.set_memory_base(free);
            new.set_memory_displ_size(8);
            new.set_ip(0);
            code.push(Instruction::with2(Code::Mov_rm64_r64, slot(slots.spare), free).map_err(wrap)?);
            if base.is_gpr32() || index.is_gpr32() || (base == Register::None && index == Register::None && old.memory_displ_size() == 4) {
                // The place is a sum of 32 bits, to which the pointer comes only then.
                let sum = other()?;
                let place = MemoryOperand::new(base, index, old.memory_index_scale(), old.memory_displacement64() as i32 as i64, 4, false, Register::None);
                code.push(Instruction::with2(Code::Mov_rm64_r64, slot(slots.second_spare), sum).map_err(wrap)?);
                code.push(Instruction::with2(Code::Lea_r32_m, sum.full_register32(), place).map_err(wrap)?);
                code.push(Instruction::with2(Code::Mov_r64_rm64, free, pointer).map_err(wrap)?);
                new.set_memory_index(sum);
                new.set_memory_index_scale(1);
                new.set_memory_displacement64(0);
                code.push(new);
                code.push(Instruction::with2(Code::Mov_r64_rm64, sum, slot(slots.second_spare)).map_err(wrap)?);
            } else {
                code.push(Instruction::with2(Code::Mov_r64_rm64, free, pointer).map_err(wrap)?);
                if base != Register::None { code.push(Instruction::with2(Code::Lea_r64_m, free, MemoryOperand::with_base_index(free, base)).map_err(wrap)?); }
                new.set_memory_displacement64(old.memory_displacement64() as i32 as i64 as u64);
                code.push(new);
            }
            code.push(Instruction::with2(Code::Mov_r64_rm64, free, slot(slots.spare)).map_err(wrap)?);
            code.extend(after.iter().map(move_to_base));
            if after.last().is_none_or(|i| i.flow_control() == FlowControl::Next) {
                code.push(Instruction::with_branch(Code::Jmp_rel32_64, back).map_err(wrap)?);
            }
        }
        What::Call => {
            code.push(Instruction::with2(Code::Mov_r64_rm64, Register::R11, slot(slots.context)).map_err(wrap)?);
            if after.is_empty() {
                code.push(Instruction::with2(Code::Mov_r64_imm64, Register::RCX, back).map_err(wrap)?);
                code.push(jump_to(stub + STUB as u64 - 8));
            } else {
                // The call comes back to the rest of this stub.
                let rest = stub + 64;
                code.push(Instruction::with2(Code::Mov_r64_imm64, Register::RCX, rest).map_err(wrap)?);
                code.push(jump_to(stub + STUB as u64 - 8));
                let mut tail: Vec<Instruction> = after.iter().map(move_to_base).collect();
                if after.last().is_none_or(|i| i.flow_control() == FlowControl::Next) {
                    tail.push(Instruction::with_branch(Code::Jmp_rel32_64, back).map_err(wrap)?);
                }
                let mut bytes = encode(&code, stub).map_err(problem)?;
                let tail = encode(&tail, rest).map_err(problem)?;
                if bytes.len() > 64 || tail.len() > STUB - 64 - 8 { return Err(problem("it got too long".into())); }
                bytes.resize(64, 0xcc);
                bytes.extend(tail);
                bytes.resize(STUB - 8, 0xcc);
                bytes.extend(entry.to_le_bytes());
                return Ok(bytes);
            }
            let mut bytes = encode(&code, stub).map_err(problem)?;
            if bytes.len() > STUB - 8 { return Err(problem("it got too long".into())); }
            bytes.resize(STUB - 8, 0xcc);
            bytes.extend(entry.to_le_bytes());
            return Ok(bytes);
        }
    }
    let bytes = encode(&code, stub).map_err(problem)?;
    if bytes.len() > STUB { return Err(problem("it got too long".into())); }
    Ok(bytes)
}

/// `jmp [rip + …]` to the address that is stored at `cell`.
fn jump_to(cell: u64) -> Instruction {
    let mut jump = Instruction::default();
    jump.set_code(Code::Jmp_rm64);
    jump.set_op0_kind(OpKind::Memory);
    jump.set_memory_base(Register::RIP);
    jump.set_memory_displ_size(8);
    jump.set_memory_displacement64(cell);
    jump
}

fn encode(code: &[Instruction], at: u64) -> Result<Vec<u8>, String> {
    let block = BlockEncoder::encode(64, InstructionBlock::new(code, at), BlockEncoderOptions::NONE).map_err(|e| e.to_string())?;
    Ok(block.code_buffer)
}

/// A stretch of code. If its size isn't known, `end` is only where the next one starts, and there may be data before.
#[derive(Clone, Copy)]
pub struct Function { pub start: u64, pub end: u64, has_size: bool }

/// All code of a program that Rattle didn't make, as its sections tell. Nobody can say from outside where a function
/// starts in there, but common compilers put only instructions in it, one after the other. Rattle has tables between its
/// functions. Its programs have names in their sections that no others do, with C code or without.
pub fn plain_code(file: &[u8]) -> Option<Vec<(u64, u64)>> {
    let word = |at: usize, size: usize| word(file, at, size);
    let (table, size, count) = (word(40, 8)? as usize, word(58, 2)? as usize, word(60, 2)? as usize);
    let names = word(table.checked_add(word(62, 2)? as usize * size)? + 24, 8)?;
    let mut all = Vec::new();
    for n in 0..count {
        let at = table.checked_add(n * size)?;
        let name = file.get(names.checked_add(word(at, 4)?)? as usize..)?;
        if [&b".rattle"[..], b".bss.tables\0", b".bss.thread\0"].iter().any(|own| name.starts_with(own)) { return None; }
        let (kind, flags, start, length) = (word(at + 4, 4)?, word(at + 8, 8)?, word(at + 16, 8)?, word(at + 32, 8)?);
        const HAS_NO_BYTES: u64 = 8;
        if flags & 4 != 0 && kind != HAS_NO_BYTES { all.push((start, start.checked_add(length)?)); }
    }
    if all.is_empty() { None } else { Some(all) }
}

/// The program's functions in order, from its symbol table. This leaves out the section with Rattle's own code, which
/// has tables between its functions and makes every system call in the same way.
pub fn functions(file: &[u8]) -> Option<Vec<Function>> {
    let word = |at: usize, size: usize| word(file, at, size);
    let (table, size, count) = (word(40, 8)? as usize, word(58, 2)? as usize, word(60, 2)? as usize);
    let (mut named, mut ends) = (Vec::new(), Vec::new());
    let names = word(table.checked_add(word(62, 2)? as usize * size)? + 24, 8)?;
    for n in 0..count {
        let at = table.checked_add(n * size)?;
        let (kind, flags, address, offset, length) = (word(at + 4, 4)?, word(at + 8, 8)?, word(at + 16, 8)?, word(at + 24, 8)?, word(at + 32, 8)?);
        let is_rattle = file.get(names.checked_add(word(at, 4)?)? as usize..)?.starts_with(b".rattle.text\0");
        if flags & 4 != 0 && !is_rattle { ends.push((address, address.checked_add(length)?)); }
        if kind != 2 { continue; }
        for s in file.get(offset as usize..(offset as usize).checked_add(length as usize)?)?.chunks_exact(24) {
            let (kind, section) = (s[4] & 15, u16::from_le_bytes([s[6], s[7]]));
            let at = |from: usize| u64::from_le_bytes(s[from..from + 8].try_into().unwrap());
            // Functions, and the kind without a name that assembly uses.
            if (kind == 2 || kind == 0) && section != 0 && section < 0xff00 { named.push((at(8), at(16))); }
        }
    }
    named.sort_unstable_by_key(|&(start, length)| (start, std::cmp::Reverse(length)));
    let mut functions: Vec<Function> = Vec::new();
    for (n, &(start, length)) in named.iter().enumerate() {
        // A label inside a function isn't a function.
        if functions.last().is_some_and(|f| f.has_size && start < f.end) { continue; }
        let Some(&(_, limit)) = ends.iter().find(|e| (e.0..e.1).contains(&start)) else { continue };
        let end = if length != 0 { start.saturating_add(length) } else { named[n..].iter().map(|f| f.0).find(|&s| s > start).unwrap_or(limit) };
        functions.push(Function { start, end: end.min(limit), has_size: length != 0 });
    }
    if functions.is_empty() { None } else { Some(functions) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SLOTS: Slots = Slots { context: 0x1480, pointer: 0x1488, second_pointer: 0x1498, spare: 0x1490, second_spare: 0x14a0 };

    fn read(code: &[u8]) -> Found {
        let mut found = Found::default();
        read_function(code, 0x1000, true, &mut found).unwrap();
        found
    }

    #[test]
    fn finds_accesses_only_where_instructions_start() {
        // mov rax, fs:[0]; mov eax, 0x0000050f, whose bytes contain those of `syscall`
        let found = read(&[0x64, 0x48, 0x8b, 0x04, 0x25, 0, 0, 0, 0, 0xb8, 0x0f, 0x05, 0, 0, 0xc3]);
        assert_eq!((found.accesses, found.calls, found.patches.len()), (1, 0, 1));
        assert_eq!((found.patches[0].at, found.patches[0].length), (0x1000, 9));
    }

    #[test]
    fn a_call_takes_its_neighbours_along_unless_something_jumps_between_them() {
        // mov r10, rcx; syscall; ret
        let found = read(&[0x49, 0x89, 0xca, 0x0f, 0x05, 0xc3]);
        assert_eq!((found.patches[0].at, found.patches[0].length), (0x1000, 5));
        // jmp to the syscall; mov r10, rcx; syscall; cmp rax, -4095; ret
        let found = read(&[0xeb, 0x03, 0x49, 0x89, 0xca, 0x0f, 0x05, 0x48, 0x3d, 0x01, 0xf0, 0xff, 0xff, 0xc3]);
        assert_eq!((found.patches[0].at, found.patches[0].length), (0x1005, 8));
        // jmp to the syscall; mov r10, rcx; syscall; jmp: there is no room on either side
        let found = read(&[0xeb, 0x03, 0x49, 0x89, 0xca, 0x0f, 0x05, 0xeb, 0xfe]);
        assert_eq!((found.patches.len(), found.traps), (0, vec![0x1005]));
    }

    #[test]
    fn plain_code_is_read_the_same_in_parts_as_in_one() {
        // Instructions of many lengths: some use the thread pointer, and some make calls.
        let pieces: [&[u8]; 9] = [
            &[0x64, 0x48, 0x8b, 0x04, 0x25, 0, 0, 0, 0], &[0x0f, 0x05], &[0xb8, 0x0f, 0x05, 0x64, 0], &[0x64, 0x89, 0x02], &[0x90], &[0x48, 0x89, 0xc7],
            &[0x48, 0xb9, 0x0f, 0x05, 0x64, 0x89, 0x02, 0, 0, 1], &[0xeb, 0x03], &[0x66, 0x0f, 0x1f, 0x84, 0, 0x64, 0x89, 0x02, 0],
        ];
        let (mut code, mut random) = (vec![], 7u32);
        while code.len() < 1 << 20 { random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); code.extend(pieces[(random >> 16) as usize % 9]); }
        let (mut parts, mut whole) = (Found::default(), Found::default());
        read_plain(&code, 0x40_0000, &mut parts).unwrap();
        read_function(&code, 0x40_0000, true, &mut whole).unwrap();
        let all = |found: &Found| found.patches.iter().map(|p| (p.at, p.length, p.before.len(), p.after.len())).collect::<Vec<_>>();
        assert!(all(&parts) == all(&whole) && parts.traps == whole.traps && parts.patches.len() > 1000);
    }

    #[test]
    fn code_that_no_table_tells_of_is_found_by_its_form() {
        // mov rax, [rip + 0x25b1f8d]; mov r11, fs:[rax]; jmp [r11 + 0x898], and then the same without what comes first.
        let code = [0x48, 0x8b, 0x05, 0x8d, 0x1f, 0x5b, 0x02, 0x64, 0x4c, 0x8b, 0x18, 0x41, 0xff, 0xa3, 0x98, 0x08, 0, 0, 0x64, 0x4c, 0x8b, 0x18, 0x90, 0x90];
        let patches = |is_function| {
            let (end, mut found) = (0x1000 + code.len() as u64, Found::default());
            read_regions(&code, 0x1000, &[Region { start: 0x1000, end: 0x1012, is_function }, Region { start: 0x1012, end, is_function }], &mut found).unwrap();
            found.patches.iter().map(|p| (p.at, p.length)).collect::<Vec<_>>()
        };
        assert_eq!(patches(false), [(0x1000, 11)]);
        assert_eq!(patches(true), [(0x1000, 11), (0x1012, 5)]);
    }

    #[test]
    fn data_after_code_without_a_size_is_not_read() {
        // jmp over the letters "ddd_5"; syscall; ret; then more letters
        let code = [0xeb, 5, b'd', b'd', b'd', b'_', b'5', 0x0f, 0x05, 0x48, 0x89, 0xc7, 0xc3, b'd', b'd', b'_', b'5'];
        let mut found = Found::default();
        read_function(&code, 0x1000, false, &mut found).unwrap();
        // The jump goes to the call itself, so what follows moves along.
        assert_eq!((found.accesses, found.patches[0].at, found.patches[0].length), (0, 0x1007, 5));
    }

    #[test]
    fn stubs_fit_and_keep_what_the_instruction_does() {
        // movups fs:[r15 - 0x418], xmm0
        let found = read(&[0x64, 0x41, 0x0f, 0x11, 0x87, 0xe8, 0xfb, 0xff, 0xff]);
        let code = assemble(&found.patches[0], 0, 0x9000, &SLOTS, 0x7777).unwrap();
        let list: Vec<Instruction> = Decoder::with_ip(64, &code, 0x9000, DecoderOptions::NONE).into_iter().collect();
        assert!(list.iter().all(|i| i.segment_prefix() != Register::FS));
        assert!(list.iter().any(|i| i.mnemonic() == Mnemonic::Movups && i.memory_displacement64() as i64 == -0x418));
        assert_eq!(list.last().unwrap().near_branch_target(), 0x1009);
    }

    #[test]
    fn stubs_run_with_either_pointer_and_with_short_addresses() {
        use crate::win::{MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc};
        let slots = crate::context::slots();
        let data = [0u64, 11, 22, 33, 44, 55];
        unsafe { crate::win::TlsSetValue((slots.second_pointer - 0x1480) / 8, data.as_ptr() as *mut _) };
        unsafe { crate::win::TlsSetValue((slots.pointer - 0x1480) / 8, data[1..].as_ptr() as *mut _) };
        let memory = unsafe { VirtualAlloc(std::ptr::null_mut(), 4096, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE) } as u64;
        let run = |code: &[u8], rcx: u64, rdx: u64| -> u64 {
            let mut all = code.to_vec();
            all.push(0xc3);
            let found = read(&all);
            let stub = memory + 1024;
            let bytes = assemble(&found.patches[0], memory.wrapping_sub(0x1000), stub, &slots, 0).unwrap();
            unsafe {
                std::ptr::copy_nonoverlapping(all.as_ptr(), memory as *mut u8, all.len());
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), stub as *mut u8, bytes.len());
                std::mem::transmute::<u64, extern "win64" fn(u64, u64) -> u64>(stub)(rcx, rdx)
            }
        };
        // mov rax, gs:[rcx]; mov rax, fs:[rcx]
        assert_eq!((run(&[0x65, 0x48, 0x8b, 0x01], 8, 0), run(&[0x64, 0x48, 0x8b, 0x01], 8, 0)), (11, 22));
        // mov rax, gs:[ecx], where only the lower half counts
        assert_eq!(run(&[0x65, 0x67, 0x48, 0x8b, 0x01], 7 << 32 | 16, 0), 22);
        // mov rax, gs:[ecx + edx*8 + 8], whose sum goes around
        assert_eq!(run(&[0x65, 0x67, 0x48, 0x8b, 0x44, 0xd1, 0x08], 0xffff_fff8, 3), 33);
        // mov rax, gs:[rcx + rdx*8 - 8]; mov rax, gs:[abs 32]
        assert_eq!((run(&[0x65, 0x48, 0x8b, 0x44, 0xd1, 0xf8], 16, 3), run(&[0x65, 0x48, 0x8b, 0x04, 0x25, 32, 0, 0, 0], 0, 0)), (44, 44));
    }

    #[test]
    fn moved_instructions_still_refer_to_the_same_place() {
        // lea rdi, [rip + 0x100]; syscall, loaded at 0x7000_0000
        let found = read(&[0x48, 0x8d, 0x3d, 0, 1, 0, 0, 0x0f, 0x05]);
        let code = assemble(&found.patches[0], 0x7000_0000, 0x7000_9000, &SLOTS, 0x7777).unwrap();
        let first = Decoder::with_ip(64, &code, 0x7000_9000, DecoderOptions::NONE).decode();
        assert_eq!((first.memory_base(), first.memory_displacement64()), (Register::RIP, 0x7000_1107));
        // mov rax, fs:[rcx*8 + 0x10]
        let found = read(&[0x64, 0x48, 0x8b, 0x04, 0xcd, 0x10, 0, 0, 0]);
        let code = assemble(&found.patches[0], 0, 0x9000, &SLOTS, 0x7777).unwrap();
        for i in &mut Decoder::with_ip(64, &code, 0x9000, DecoderOptions::NONE) { println!("{:x} {:?} {:?} {:?} {:x}", i.ip(), i.code(), i.memory_base(), i.memory_index(), i.memory_displacement64()); }
    }
}
