//! Crossing between a Rattle program and Windows code.
//!
//! Each `mov eax, N; syscall` in the program becomes a jump to a stub, which saves every register,
//! moves to the thread's own Windows stack and calls `rw_syscall`. Linux keeps all registers but
//! `rax`, `rcx` and `r11`, along with the flags and the 128 bytes below `rsp`, and so does this.

use crate::{events, image, memory, rewrite::Slots, win::*};
use std::alloc::{Layout, alloc_zeroed, dealloc};
use std::arch::{asm, global_asm, x86_64::{__cpuid_count, _xgetbv}};
use std::ffi::c_void;
use std::sync::{OnceLock, atomic::{AtomicU32, Ordering::SeqCst}};

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Context {
    pub rax: u64, pub rbx: u64, pub rcx: u64, pub rdx: u64, pub rsi: u64, pub rdi: u64, pub rbp: u64, pub rsp: u64,
    pub r8: u64, pub r9: u64, pub r10: u64, pub r11: u64, pub r12: u64, pub r13: u64, pub r14: u64, pub r15: u64,
    pub rip: u64, host_rsp: u64, vectors: u64, vector_mask: u64, flags: u64,
    /// The thread's own data in C code. Its current value is in the thread's slot.
    pub pointer: u64,
    /// Linux sets this number to 0 and wakes whoever waits there when the thread ends.
    pub clears: u64,
    /// The thread's stack, if it freed that itself.
    pub freed: [u64; 2],
    /// The signals that this thread blocks.
    pub mask: u64,
    pub name: [u8; 16],
}

global_asm!(r#"
    .globl rw_entry
    .globl rw_enter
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
    mov rsp, [rbx+136]
    mov rcx, [rbx+144]
    mov eax, [rbx+152]
    mov edx, [rbx+156]
    xrstor64 [rcx]
    push qword ptr [rbx+160]
    popfq
    mov r11, rbx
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
    mov rcx, [r11+128]
    mov rsp, [r11+56]
    jmp rcx
rw_enter:
    mov rbx, rcx
    and rsp, -16
    mov [rbx+136], rsp
    jmp rw_resume
"#);

unsafe extern "C" {
    fn rw_entry();
    fn rw_enter(context: *mut Context) -> !;
}

pub fn entry_address() -> u64 { rw_entry as *const () as u64 }

/// The thread's slots for its `Context`, its thread pointer, and a register that a stub needs.
fn indexes() -> [u32; 3] {
    static INDEXES: OnceLock<[u32; 3]> = OnceLock::new();
    *INDEXES.get_or_init(|| {
        [(); 3].map(|()| {
            let index = unsafe { TlsAlloc() };
            assert!(index < 64, "Windows gave no thread slot that a stub can reach");
            index
        })
    })
}

pub fn tls_index() -> u32 { indexes()[0] }

pub fn slots() -> Slots {
    let [context, pointer, spare] = indexes().map(|index| 0x1480 + 8 * index);
    Slots { context, pointer, spare }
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
        *child = Context { rax: 0, rsp, vectors: area, host_rsp: 0, clears: 0, freed: [0; 2], ..*self };
        child
    }

    pub fn run(self: Box<Context>) -> ! {
        let context = Box::into_raw(self);
        unsafe {
            TlsSetValue(tls_index(), context.cast());
            events::mask_changes(!0, (*context).mask);
            (*context).set_pointer((*context).pointer);
            rw_enter(context)
        }
    }

    /// Only for the calling thread.
    pub fn set_pointer(&mut self, to: u64) {
        self.pointer = to;
        unsafe { TlsSetValue(indexes()[1], to as *mut c_void) };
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
            ResumeThread(thread);
            CloseHandle(thread);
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
            let Context { clears, freed: [at, size], mask, .. } = *context;
            events::mask_changes(mask, !0);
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
                ExitProcess(139);
            }
            return 0;
        }
        if code == 0xc000_001d && image::is_trap(*rip) {
            registers.add(0x80).cast::<u64>().write(*rip + 2);
            registers.add(0xd0).cast::<u64>().write(context as u64);
            rip.write(entry_address());
            return -1;
        }
        registers.add(0x80).cast::<u64>().write(code as u64);
        registers.add(0x88).cast::<u64>().write(*rip);
        registers.add(0x98).cast::<u64>().write((*context).host_rsp - 40);
        rip.write(crashed as *const () as u64);
        -1
    }
}

fn is_own_code(at: u64) -> bool {
    unsafe {
        let base = GetModuleHandleW(std::ptr::null()) as u64;
        let header = base + crate::calls::get::<u32>(base + 0x3c) as u64;
        (base..base + crate::calls::get::<u32>(header + 0x50) as u64).contains(&at)
    }
}

extern "C" fn crashed(code: u32, rip: u64) -> ! {
    let (status, what) = match code {
        0xc000_001d => (132, "the program panicked"),
        0x8000_0003 => (133, "the program ran out of stack"),
        0xc000_0005 => (139, "the program used memory that it doesn't have"),
        _ => (134, "the program crashed"),
    };
    eprintln!("rattle-win: {what} (at {:#x}, Windows code {code:#x})", crate::image::offset(rip));
    unsafe { ExitProcess(status) }
}
