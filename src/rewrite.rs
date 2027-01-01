//! Programs that link C, such as the `rattle` command itself, keep each thread's data behind the register `fs`, and
//! Windows forgets that register whenever it switches threads. They also make system calls in code of any shape.
//!
//! So this finds both kinds of instructions in the program's functions, and turns each into a jump to a stub that does
//! the same with the thread pointer kept in one of the thread's Windows slots. No stub touches the stack, because such
//! code keeps data below `rsp`, and for the same reason nothing here relies on Windows handling a fault.

use iced_x86::{
    BlockEncoder, BlockEncoderOptions, Code, Decoder, DecoderOptions, FlowControl, Instruction, InstructionBlock,
    InstructionInfoFactory, MemoryOperand, Mnemonic, OpKind, Register,
};
use std::collections::{BTreeMap, HashSet};

/// Where a thread's slots are, seen from `gs`.
pub struct Slots { pub context: u32, pub pointer: u32, pub spare: u32 }

pub enum What { Access(Instruction), Call { before: Vec<Instruction>, after: Vec<Instruction> } }

/// Bytes `at..at + length` of the program become a jump to a stub.
pub struct Patch { pub at: u64, pub length: usize, pub what: What }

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

fn touches_pointer(i: &Instruction) -> bool { i.segment_prefix() == Register::FS }

fn is_movable(i: &Instruction) -> bool {
    i.flow_control() == FlowControl::Next && !touches_pointer(i) && i.mnemonic() != Mnemonic::Syscall && !i.is_invalid()
}

/// Whether the bytes could hold something for us. Most functions don't.
fn is_worth_reading(code: &[u8]) -> bool { code.windows(2).any(|w| w[0] == 0x64 || w == [0x0f, 0x05]) }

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
    for (n, i) in list.iter().enumerate() {
        if touches_pointer(i) {
            if i.len() < JUMP || i.flow_control() != FlowControl::Next {
                return Err(format!("the instruction at {:#x} uses the thread pointer in a way that isn't supported", i.ip()));
            }
            found.accesses += 1;
            found.patches.push(Patch { at: i.ip(), length: i.len(), what: What::Access(*i) });
        } else if i.mnemonic() == Mnemonic::Syscall {
            found.calls += 1;
            match around(&list, n, &targets) {
                Some((first, last)) => {
                    let end = list[last].next_ip();
                    found.patches.push(Patch {
                        at: list[first].ip(), length: (end - list[first].ip()) as usize,
                        what: What::Call { before: list[first..n].to_vec(), after: list[n + 1..=last].to_vec() },
                    });
                }
                None => found.traps.push(i.ip()),
            }
        }
    }
    Ok(())
}

/// Reads all functions in one part of the program, several at a time.
pub fn read_code(code: &[u8], address: u64, functions: &[Function]) -> Result<Found, String> {
    let end = address + code.len() as u64;
    let functions: Vec<Function> = functions.iter().copied().filter(|f| f.start >= address && f.end <= end).collect();
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get()).min(16);
    let parts = std::thread::scope(|scope| {
        let threads: Vec<_> = functions.chunks(functions.len().div_ceil(workers)).map(|part| scope.spawn(move || {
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

/// The instructions that have to move along with a system call, so that there is room for a jump. Nothing may jump
/// into the middle of them.
fn around(list: &[Instruction], n: usize, targets: &HashSet<u64>) -> Option<(usize, usize)> {
    let size = |first: usize, last: usize| (list[last].next_ip() - list[first].ip()) as usize;
    let mut first = n;
    while size(first, n) < JUMP && first > 0 && !targets.contains(&list[first].ip()) && is_movable(&list[first - 1]) && list[first - 1].next_ip() == list[first].ip() { first -= 1; }
    if size(first, n) >= JUMP { return Some((first, n)); }
    let mut last = n;
    while size(n, last) < JUMP {
        let next = list.get(last + 1)?;
        if next.ip() != list[last].next_ip() || targets.contains(&next.ip()) || !(is_movable(next) || next.flow_control() == FlowControl::Return) { return None; }
        last += 1;
    }
    Some((n, last))
}

/// The code of a stub at `stub`. `base` is where the program was loaded, and `entry` is where system calls go.
pub fn assemble(patch: &Patch, base: u64, stub: u64, slots: &Slots, entry: u64) -> Result<Vec<u8>, String> {
    let problem = |e: String| format!("can't move the instruction at {:#x}: {e}", patch.at);
    let wrap = |e: iced_x86::IcedError| problem(e.to_string());
    let slot = |offset: u32| MemoryOperand::new(Register::None, Register::None, 1, offset as i64, 4, false, Register::GS);
    let mut code: Vec<Instruction> = Vec::new();
    let back = base + patch.at + patch.length as u64;
    let move_to_base = |i: &Instruction| {
        // Only what an instruction refers to beside itself changes with the place where the program was loaded.
        let mut i = *i;
        if i.is_ip_rel_memory_operand() { i.set_memory_displacement64(i.memory_displacement64().wrapping_add(base)); }
        i.set_ip(0);
        i
    };
    match &patch.what {
        What::Access(old) => {
            let used: HashSet<Register> = InstructionInfoFactory::new().info(old).used_registers().iter().map(|r| r.register().full_register()).collect();
            let free = [Register::RCX, Register::RDX, Register::RAX, Register::RSI, Register::RDI, Register::R8, Register::R9]
                .into_iter().find(|r| !used.contains(r)).ok_or_else(|| problem("it uses too many registers".into()))?;
            code.push(Instruction::with2(Code::Mov_rm64_r64, slot(slots.spare), free).map_err(wrap)?);
            code.push(Instruction::with2(Code::Mov_r64_rm64, free, slot(slots.pointer)).map_err(wrap)?);
            if old.memory_base() != Register::None {
                let sum = MemoryOperand::with_base_index(free, old.memory_base());
                code.push(Instruction::with2(Code::Lea_r64_m, free, sum).map_err(wrap)?);
            }
            let mut new = *old;
            new.set_segment_prefix(Register::None);
            new.set_memory_base(free);
            new.set_memory_displacement64(old.memory_displacement64() as i32 as i64 as u64);
            new.set_memory_displ_size(8);
            new.set_ip(0);
            code.push(new);
            code.push(Instruction::with2(Code::Mov_r64_rm64, free, slot(slots.spare)).map_err(wrap)?);
            code.push(Instruction::with_branch(Code::Jmp_rel32_64, back).map_err(wrap)?);
        }
        What::Call { before, after } => {
            code.extend(before.iter().map(move_to_base));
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

/// The program's functions in order, from its symbol table. This leaves out the section with Rattle's own code, which
/// has tables between its functions and makes every system call in the same way.
pub fn functions(file: &[u8]) -> Option<Vec<Function>> {
    let word = |at: usize, size: usize| -> Option<u64> {
        let mut w = [0; 8];
        w[..size].copy_from_slice(file.get(at..at.checked_add(size)?)?);
        Some(u64::from_le_bytes(w))
    };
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

    const SLOTS: Slots = Slots { context: 0x1480, pointer: 0x1488, spare: 0x1490 };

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
