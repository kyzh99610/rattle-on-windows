//! Crossing between a Rattle program and Windows code.
//!
//! Each `mov eax, N; syscall` in the program becomes a jump to a stub, which saves every register,
//! moves to the thread's own Windows stack and calls `rw_syscall`. Linux keeps all registers but
//! `rax`, `rcx` and `r11`, along with the flags and the 128 bytes below `rsp`, and so does this.

use crate::shared::pass;
use crate::{image, memory, rewrite::Slots, signals, win::*};
use crate::calls::{get, put};
use std::alloc::{Layout, alloc_zeroed, dealloc};
use std::arch::{asm, global_asm, x86_64::{__cpuid_count, _xgetbv}};
use std::ffi::c_void;
use std::sync::{OnceLock, atomic::{AtomicU32, Ordering::SeqCst}};

#[repr(C)]
#[derive(Default)]
pub struct Context {
    pub rax: u64, pub rbx: u64, pub rcx: u64, pub rdx: u64, pub rsi: u64, pub rdi: u64, pub rbp: u64, pub rsp: u64,
    pub r8: u64, pub r9: u64, pub r10: u64, pub r11: u64, pub r12: u64, pub r13: u64, pub r14: u64, pub r15: u64,
    pub rip: u64, host_rsp: u64, vectors: u64, vector_mask: u64, pub flags: u64,
    /// Not 0 if the thread has to look for signals before it goes back to the program.
    pub attention: AtomicU32,
    /// The thread's own data in C code. Its current value is in the thread's slot.
    pub pointer: u64,
    /// What the program set the register `gs` to. Windows needs the real one.
    pub second_pointer: u64,
    /// Linux sets this number to 0 and wakes whoever waits there when the thread ends.
    pub clears: u64,
    /// The thread's stack, if it freed that itself.
    pub freed: [u64; 2],
    pub name: [u8; 16],
    /// What `signals` knows about this thread.
    pub thread: u64,
    /// Where handlers run that ask for their own stack, and how large that is.
    pub handler_stack: [u64; 2],
    /// The mask from before a call that waits with another one.
    pub old_mask: Option<u64>,
    pub fault: Option<signals::Fault>,
    /// The child that this thread plays at the moment.
    pub newborn: Option<Box<crate::family::Newborn>>,
}

global_asm!(r#"
    .globl rw_entry
    .globl rw_enter
    .globl rw_leave
    .globl rw_interrupted
    .globl rw_again
rw_entry:
    mov [r11+56], rsp
    mov [r11+128], rcx
    mov [r11], rax
    mov [r11+8], rbx
    mov [r11+24], rdx
    mov [r11+32], rsi
    mov [r11+40], rdi
    mov [r11+48], rbp
    mov [r11+64], r8
    mov [r11+72], r9
    mov [r11+80], r10
    mov [r11+96], r12
    mov [r11+104], r13
    mov [r11+112], r14
    mov [r11+120], r15
    mov rsp, [r11+136]
    pushfq
    pop qword ptr [r11+160]
    cld
    mov rbx, r11
    mov rcx, [rbx+144]
    mov eax, [rbx+152]
    mov edx, [rbx+156]
    xsave64 [rcx]
    mov rcx, rbx
    sub rsp, 32
    call rw_syscall
rw_resume:
    cmp dword ptr [rbx+168], 0
    jne rw_again
rw_leave:
    mov rsp, [rbx+136]
    mov rcx, [rbx+144]
    mov eax, [rbx+152]
    mov edx, [rbx+156]
    xrstor64 [rcx]
    push qword ptr [rbx+160]
    popfq
    mov r11, rbx
    mov rax, [r11+128]
    mov gs:[0x28], rax
    mov rax, [r11]
    mov rbx, [r11+8]
    mov rdx, [r11+24]
    mov rsi, [r11+32]
    mov rdi, [r11+40]
    mov rbp, [r11+48]
    mov r8, [r11+64]
    mov r9, [r11+72]
    mov r10, [r11+80]
    mov r12, [r11+96]
    mov r13, [r11+104]
    mov r14, [r11+112]
    mov r15, [r11+120]
    mov rsp, [r11+56]
    mov rcx, [r11+16]
    mov r11, [r11+88]
    jmp qword ptr gs:[0x28]
rw_interrupted:
    mov rcx, [rbx+144]
    mov eax, [rbx+152]
    mov edx, [rbx+156]
    xsave64 [rcx]
rw_again:
    mov rsp, [rbx+136]
    mov rcx, rbx
    sub rsp, 32
    call rw_deliver
    jmp rw_resume
rw_enter:
    mov rbx, rcx
    and rsp, -16
    mov [rbx+136], rsp
    jmp rw_resume
"#);

#[allow(improper_ctypes)] // The assembly only uses the fields that it knows.
unsafe extern "C" {
    fn rw_entry();
    fn rw_enter(context: *mut Context) -> !;
    fn rw_leave();
    fn rw_interrupted();
    fn rw_again();
}

pub fn entry_address() -> u64 { rw_entry as *const () as u64 }

const SLOTS: usize = 5;
/// The thread's slots for its `Context`, its two pointers, and two registers that a stub needs.
static INDEXES: OnceLock<[u32; SLOTS]> = OnceLock::new();

fn indexes() -> [u32; SLOTS] {
    *INDEXES.get_or_init(|| {
        [(); SLOTS].map(|()| {
            let index = unsafe { TlsAlloc() };
            assert!(index < 64, "Windows gave no thread slot that a stub can reach");
            index
        })
    })
}

pub fn tls_index() -> u32 { indexes()[0] }

/// The context of the calling thread, if it's one of the program's.
pub fn current() -> Option<*mut Context> { Some(unsafe { TlsGetValue(tls_index()) }.cast::<Context>()).filter(|c| !c.is_null()) }

/// Takes the slots that the code in a copy of a program already has in it. False, if that can't work here.
pub fn claim(given: &Given) -> bool {
    let (mut others, mut found) = (vec![], 0);
    while found < SLOTS {
        let index = unsafe { TlsAlloc() };
        if index == u32::MAX { break; }
        if given.slots.contains(&index) { found += 1; } else { others.push(index); }
    }
    for index in others { unsafe { TlsFree(index) }; }
    found == SLOTS && INDEXES.set(given.slots).is_ok() && entry_address() == given.entry
}

/// A thread's registers and all else that belongs to it, for a copy of it.
pub struct Given { registers: [u64; 17], flags: u64, pointer: u64, second_pointer: u64, spare: [u64; 2], clears: u64, handler_stack: [u64; 2], name: [u8; 16], vectors: Vec<u8>, slots: [u32; SLOTS], entry: u64 }
pass!(Given { registers, flags, pointer, second_pointer, spare, clears, handler_stack, name, vectors, slots, entry });

impl Given {
    /// What is different for a child, which sees 0 as the result of its call.
    pub fn become_child(&mut self, stack: u64, pointer: Option<u64>, clears: u64) {
        const RAX: usize = 0;
        const RSP: usize = 7;
        self.registers[RAX] = 0;
        if stack != 0 { self.registers[RSP] = stack; }
        if let Some(pointer) = pointer { self.pointer = pointer; }
        self.clears = clears;
    }
}

pub fn slots() -> Slots {
    let [context, pointer, second_pointer, spare, second_spare] = indexes().map(|index| 0x1480 + 8 * index);
    Slots { context, pointer, second_pointer, spare, second_spare }
}

fn vector_layout() -> Layout {
    Layout::from_size_align(__cpuid_count(0xd, 0).ebx as usize, 64).unwrap()
}

#[target_feature(enable = "xsave")]
fn enabled_vectors() -> u64 { unsafe { _xgetbv(0) } }

impl Context {
    pub fn new(rip: u64, rsp: u64) -> Box<Context> {
        let area = unsafe { alloc_zeroed(vector_layout()) };
        unsafe { area.add(24).cast::<u32>().write(0x1f80) };
        Box::new(Context {
            rip, rsp, vectors: area as u64, vector_mask: unsafe { enabled_vectors() }, flags: 0x202, ..Default::default()
        })
    }

    /// The same registers for a new thread, which sees 0 as the result of its `clone`.
    fn child(&self, rsp: u64) -> Box<Context> {
        let mut child = Context::new(self.rip, rsp);
        let area = child.vectors;
        unsafe { std::ptr::copy_nonoverlapping(self.vectors as *const u8, area as *mut u8, vector_layout().size()) };
        *child = Context {
            rax: 0, rsp, vectors: area, rbx: self.rbx, rcx: self.rcx, rdx: self.rdx, rsi: self.rsi, rdi: self.rdi, rbp: self.rbp,
            r8: self.r8, r9: self.r9, r10: self.r10, r11: self.r11, r12: self.r12, r13: self.r13, r14: self.r14, r15: self.r15,
            rip: self.rip, vector_mask: self.vector_mask, flags: self.flags, pointer: self.pointer, second_pointer: self.second_pointer, name: self.name, ..Default::default()
        };
        child
    }

    /// What a copy of this thread needs. Only for the calling thread.
    pub fn give(&self) -> Given {
        let (vectors, size) = self.vectors();
        let (registers, vectors) = unsafe { (get(self as *const _ as u64), std::slice::from_raw_parts(vectors, size).to_vec()) };
        Given { registers, flags: self.flags, pointer: self.pointer, second_pointer: self.second_pointer, spare: spare(), clears: self.clears, handler_stack: self.handler_stack, name: self.name, vectors, slots: indexes(), entry: entry_address() }
    }

    /// Only for the calling thread.
    pub fn restore(&mut self, given: &Given) {
        unsafe {
            put(self as *mut _ as u64, given.registers);
            std::ptr::copy_nonoverlapping(given.vectors.as_ptr(), self.vectors as *mut u8, given.vectors.len().min(vector_layout().size()));
        }
        (self.flags, self.handler_stack, self.name, self.clears) = (given.flags, given.handler_stack, given.name, given.clears);
        self.set_pointer(given.pointer);
        self.set_second_pointer(given.second_pointer);
        set_spare(given.spare);
    }

    pub fn receive(given: &Given) -> Box<Context> {
        let mut context = Context::new(0, 0);
        context.restore(given);
        context
    }

    /// Starts the program on the calling thread.
    pub fn start(self: Box<Context>, mask: u64) -> ! {
        let (context, id, process, mut own) = unsafe { (Box::into_raw(self), GetCurrentThreadId(), GetCurrentProcess(), 0) };
        const SAME_RIGHTS: u32 = 2;
        unsafe { DuplicateHandle(process, GetCurrentThread(), process, &mut own, 0, 0, SAME_RIGHTS) };
        signals::join(crate::family::number(), id, own, mask, context);
        unsafe { Box::from_raw(context) }.run()
    }

    fn run(self: Box<Context>) -> ! {
        let context = Box::into_raw(self);
        unsafe {
            TlsSetValue(tls_index(), context.cast());
            (*context).set_pointer((*context).pointer);
            (*context).set_second_pointer((*context).second_pointer);
            rw_enter(context)
        }
    }

    /// The registers that hold more than one number, as the processor saves them.
    pub fn vectors(&self) -> (*mut u8, usize) { (self.vectors as *mut u8, vector_layout().size()) }
    pub fn vector_mask(&self) -> u64 { self.vector_mask }

    pub fn is_on_handler_stack(&self) -> bool { let [low, size] = self.handler_stack; size != 0 && (1..=size).contains(&self.rsp.wrapping_sub(low)) }

    /// Takes the registers from what Windows knows of a thread that was stopped.
    unsafe fn take(&mut self, from: *const u8) {
        unsafe {
            let all = get::<[u64; 17]>(from as u64 + 0x78);
            [self.rax, self.rcx, self.rdx, self.rbx, self.rsp, self.rbp, self.rsi, self.rdi, self.r8, self.r9, self.r10, self.r11, self.r12, self.r13, self.r14, self.r15, self.rip] = all;
            self.flags = get::<u32>(from as u64 + 0x44) as u64;
        }
    }

    /// Makes a stopped thread go on in our own code, with this context.
    unsafe fn redirect(&self, registers: *mut u8, to: u64) {
        unsafe {
            let at = registers as u64;
            put(at + 0x44, 0x202u32);
            put(at + 0x90, self as *const _ as u64);
            put(at + 0x98, self.host_rsp);
            put(at + 0xf8, to);
        }
    }

    /// Only for the calling thread.
    pub fn set_pointer(&mut self, to: u64) {
        self.pointer = to;
        unsafe { TlsSetValue(indexes()[1], to as *mut c_void) };
    }

    /// Only for the calling thread.
    pub fn set_second_pointer(&mut self, to: u64) {
        self.second_pointer = to;
        unsafe { TlsSetValue(indexes()[2], to as *mut c_void) };
    }

    /// Starts a thread as `clone` does, and returns its id.
    pub fn spawn(&self, flags: u64, rsp: u64, id_to: u64, clears: u64, pointer: u64) -> Option<u32> {
        let mut child = self.child(rsp);
        if flags & 0x8_0000 != 0 { child.pointer = pointer; }
        if flags & 0x20_0000 != 0 { child.clears = clears; }
        let child = Box::into_raw(child);
        const SUSPENDED: u32 = 4;
        let mut id = 0;
        let thread = unsafe { CreateThread(std::ptr::null(), 0, start_thread, child.cast(), SUSPENDED, &mut id) };
        if thread == 0 {
            unsafe { Context::release(child) };
            return None;
        }
        unsafe {
            if flags & 0x10_0000 != 0 { (id_to as *mut u32).write_unaligned(id); }
            signals::join(id, id, thread, signals::me().map_or(0, |t| t.mask()), child);
            ResumeThread(thread);
        }
        Some(id)
    }

    unsafe fn release(context: *mut Context) {
        unsafe {
            let context = Box::from_raw(context);
            dealloc(context.vectors as *mut u8, vector_layout());
        }
    }

    /// Ends the calling thread, which has to be on its Windows stack.
    pub unsafe fn exit_thread(context: *mut Context) -> ! {
        unsafe {
            let (clears, [at, size]) = ((*context).clears, (*context).freed);
            signals::leave((*context).thread);
            TlsSetValue(tls_index(), std::ptr::null_mut());
            Context::release(context);
            if size != 0 { memory::unmap(at, size); }
            if clears != 0 {
                (*(clears as *const AtomicU32)).store(0, SeqCst);
                WakeByAddressSingle(clears as *const u32);
            }
            ExitThread(0)
        }
    }
}

unsafe extern "system" fn start_thread(context: *mut c_void) -> u32 {
    unsafe { Box::from_raw(context.cast::<Context>()) }.run()
}

/// Turns a crash in the program into the exit code that a Linux shell would show. Windows runs this on
/// the program's stack, so it only redirects the thread to its Windows stack.
pub unsafe extern "system" fn on_exception(info: *mut ExceptionPointers) -> i32 {
    unsafe {
        let (code, registers) = (*(*info).record, (*info).context);
        let rip = registers.add(0xf8).cast::<u64>();
        let context = TlsGetValue(tls_index()).cast::<Context>();
        let (high, low): (u64, u64);
        asm!("mov {}, gs:[8]", "mov {}, gs:[16]", out(reg) high, out(reg) low, options(nostack, readonly));
        let on_windows_stack = (low..high).contains(&registers.add(0x98).cast::<u64>().read());
        if context.is_null() || (*context).host_rsp == 0 { return 0; }
        if on_windows_stack {
            // Only a system call that got a bad address from the program does this in our own code.
            if code == 0xc000_0005 && is_own_code(*rip) {
                eprintln!("rattle-win: the program gave Linux an address that it doesn't have");
                signals::end(11);
            }
            return 0;
        }
        if code == 0xc000_001d && let Some(stub) = image::stub_of(*rip) {
            rip.write(stub);
            return -1;
        }
        if code == 0xc000_001d && image::is_trap(*rip) {
            registers.add(0x80).cast::<u64>().write(*rip + 2);
            registers.add(0xd0).cast::<u64>().write(context as u64);
            rip.write(entry_address());
            return -1;
        }
        let record = (*info).record as u64;
        let (how, address) = if get::<u32>(record + 24) >= 2 { (get(record + 32), get(record + 40)) } else { (0, 0) };
        let fault = signals::fault(code, *rip, how, address);
        if let Some(fault) = fault.filter(|f| signals::hears(f.info.signal)) {
            (*context).take(registers);
            if crate::calls::is_traced() { eprintln!("[{} fault {code:#x} at {}, address {address:#x}]", GetCurrentThreadId(), image::place_of(*rip)); }
            // Linux says where the next instruction is, and Windows where this one.
            if code == BREAKPOINT { (*context).rip += 1; }
            (*context).fault = Some(fault);
            (*context).redirect(registers, rw_interrupted as *const () as u64);
            return -1;
        }
        if crate::calls::is_traced() {
            (*context).take(registers);
            let c = &*context;
            eprintln!("[{} crashes at {}, address {address:#x}, called by {}\n rax {:x} rbx {:x} rcx {:x} rdx {:x} rsi {:x} rdi {:x} rbp {:x} rsp {:x}\n r8 {:x} r9 {:x} r10 {:x} r11 {:x} r12 {:x} r13 {:x} r14 {:x} r15 {:x}]", GetCurrentThreadId(),
                image::place_of(*rip), callers(c.rsp), c.rax, c.rbx, c.rcx, c.rdx, c.rsi, c.rdi, c.rbp, c.rsp, c.r8, c.r9, c.r10, c.r11, c.r12, c.r13, c.r14, c.r15);
        }
        registers.add(0x80).cast::<u64>().write(code as u64);
        registers.add(0x88).cast::<u64>().write(*rip);
        registers.add(0x98).cast::<u64>().write((*context).host_rsp - 40);
        rip.write(crashed as *const () as u64);
        -1
    }
}

const BREAKPOINT: u32 = 0x8000_0003;

/// What a thread's stub kept of the registers that it needs for itself.
pub fn spare() -> [u64; 2] { [3, 4].map(|n| unsafe { TlsGetValue(indexes()[n]) as u64 }) }
pub fn set_spare(to: [u64; 2]) { for (n, to) in to.into_iter().enumerate() { unsafe { TlsSetValue(indexes()[3 + n], to as *mut c_void) }; } }

#[repr(C, align(16))]
struct Registers([u8; 1232]);

/// Says where another thread is in the program or in which call, and who called that.
pub unsafe fn what_it_does(thread: Handle, context: *const Context) -> String {
    const NUMBERS_AND_PLACE: u32 = 0x10_0003;
    let mut registers = Registers([0; 1232]);
    let at = registers.0.as_mut_ptr();
    unsafe {
        at.add(0x30).cast::<u32>().write(NUMBERS_AND_PLACE);
        // Nothing may take memory before the thread goes on, as it may be about to do the same.
        if SuspendThread(thread) == u32::MAX { return "has ended".into(); }
        GetThreadContext(thread, at);
        ResumeThread(thread);
        let (c, rip) = (&*context, get::<u64>(at as u64 + 0xf8));
        let name = String::from_utf8_lossy(&c.name).trim_end_matches('\0').to_string();
        let (what, rsp) = if image::is_program(rip) { (format!("runs at {}", image::place_of(rip)), get::<u64>(at as u64 + 0x98)) }
            else { (format!("is in call {} {:x?} at {}", c.rax, [c.rdi, c.rsi, c.rdx, c.r10, c.r8, c.r9], image::place_of(c.rip)), c.rsp) };
        let ([mut user, mut kernel], mut rest) = ([0u64; 2], [0u64; 2]);
        let [created, ended] = &mut rest;
        GetThreadTimes(thread, created, ended, &mut kernel, &mut user);
        format!("{name:?} ({} ms) {what}, called by {}", (user + kernel) / 10_000, callers(rsp))
    }
}

/// Who called, as far as the top of a stack tells. Places that a call comes back to may also be old ones.
unsafe fn callers(rsp: u64) -> String {
    let mut stack = [0u64; 512];
    for (n, part) in stack.chunks_mut(64).enumerate() {
        unsafe { ReadProcessMemory(GetCurrentProcess(), (rsp + n as u64 * 512) as *const _, part.as_mut_ptr().cast(), size_of_val(part), std::ptr::null_mut()) };
    }
    stack.iter().filter(|&&at| image::comes_from_call(at)).take(12).map(|&at| image::place_of(at)).collect::<Vec<_>>().join(", ")
}

/// Makes another thread look for signals, if it runs the program's code or is about to go back to it. In all other
/// places it will look by itself. Until it runs again, this must not wait for anything that the thread may hold.
pub unsafe fn interrupt(thread: Handle, context: *mut Context) {
    const NUMBERS_AND_PLACE: u32 = 0x10_0003;
    let mut registers = Registers([0; 1232]);
    let at = registers.0.as_mut_ptr();
    unsafe {
        at.add(0x30).cast::<u32>().write(NUMBERS_AND_PLACE);
        if SuspendThread(thread) == u32::MAX { return; }
        if GetThreadContext(thread, at) != 0 {
            let rip = get::<u64>(at as u64 + 0xf8);
            let to = if (rw_leave as *const () as u64..rw_interrupted as *const () as u64).contains(&rip) { rw_again as *const () as u64 }
                else if image::is_program(rip) { (*context).take(at); rw_interrupted as *const () as u64 } else { 0 };
            if to != 0 {
                (*context).redirect(at, to);
                SetThreadContext(thread, at);
            }
        }
        ResumeThread(thread);
    }
}

fn is_own_code(at: u64) -> bool {
    unsafe {
        let base = GetModuleHandleW(std::ptr::null()) as u64;
        let header = base + get::<u32>(base + 0x3c) as u64;
        (base..base + get::<u32>(header + 0x50) as u64).contains(&at)
    }
}

extern "C" fn crashed(code: u32, rip: u64) -> ! {
    let (status, what) = match code {
        0xc000_001d => (132, "the program panicked"),
        0x8000_0003 => (133, "the program ran out of stack"),
        0xc000_0005 | 0xc000_0096 => (139, "the program used memory that it doesn't have"),
        0xc000_0006 | 0x8000_0002 => (135, "the program couldn't read memory that stands for a file"),
        0xc000_008d..=0xc000_0095 => (136, "the program divided by zero, or did something similar"),
        _ => (134, "the program crashed"),
    };
    eprintln!("rattle-win: {what} (at {}, Windows code {code:#x})", crate::image::place_of(rip));
    signals::end(status - 128)
}
