//! A Linux program that starts, asks for memory and makes threads exactly as Rattle's runtime does.
//! It checks the loader, and runs the same way on real Linux.

#![no_std]
#![no_main]
#![allow(unused_unsafe)]
use core::arch::{asm, global_asm};
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering::SeqCst};

// As in Rattle, each call is `mov rax, N; syscall`. `spawn` is Rattle's `_spawn`, which keeps two words below `rsp`.
global_asm!(r#"
    .macro linux n
    mov rax, \n
    syscall
    .endm
    .globl _start
    .hidden __ehdr_start
    .hidden _DYNAMIC
_start:
    mov rdi, rsp
    xor ebp, ebp
    and rsp, -16
    lea r8, [rip + __ehdr_start]
    lea r9, [rip + _DYNAMIC]
3:  mov rax, [r9]        // As Rattle's start code does, add the load address to each pointer.
    mov rcx, [r9+8]
    add r9, 16
    cmp rax, 7
    cmove r10, rcx
    cmp rax, 8
    cmove r11, rcx
    test rax, rax
    jne 3b
    add r10, r8
    add r11, r10
4:  cmp r10, r11
    jae 5f
    mov rax, [r10]
    mov rcx, [r10+16]
    add rcx, r8
    mov [r8+rax], rcx
    add r10, 24
    jmp 4b
5:  call begin
    ud2
    .globl spawn
spawn:
    mov [rsp-8], rdi
    mov [rsp-16], rsi
    mov rsi, rdx
    xor edi, edi
    mov edx, 3
    mov r10d, 0x20022
    mov r8, -1
    xor r9d, r9d
    linux 9
    mov r8, [rsp-16]
    mov r9, [rsp-8]
    cmp rax, 0
    jl 2f
    mov rdx, rax
    mov edi, 0x50f00
    add rsi, rdx
    linux 56
    cmp rax, 0
    jl 2f
    je 1f
    mov eax, 1
    ret
1:  mov rbx, rdx
    mov rdi, r8
    call r9
    mov rdi, rbx
    mov rsi, rsp
    sub rsi, rdi
    add rsi, 8
    and rsi, -4096
    linux 11
    xor edi, edi
    linux 60
2:  xor eax, eax
    ret
"#);

macro_rules! call {
    ($n:literal $(, $($reg:tt = $value:expr),*)?) => {{
        let result: i64;
        unsafe { asm!("mov rax, {n}", "syscall", n = const $n, out("rax") result, out("rcx") _, out("r11") _, $($(in($reg) $value),*)?) };
        result
    }};
}

unsafe extern "C" { fn spawn(run: extern "C" fn(u64), argument: u64, stack: u64) -> bool; }

fn print(text: &[u8]) { call!(1, "rdi" = 1u64, "rsi" = text.as_ptr(), "rdx" = text.len()); }

fn print_number(mut n: u64) {
    let (mut text, mut at) = ([0u8; 20], 20);
    loop { at -= 1; text[at] = b'0' + (n % 10) as u8; n /= 10; if n == 0 { break; } }
    print(&text[at..]);
}

fn check(name: &str, ok: bool) {
    print(if ok { b"ok    " } else { b"FAIL  " });
    print(name.as_bytes());
    print(b"\n");
    if !ok { FAILED.store(1, SeqCst); }
}

static FAILED: AtomicU32 = AtomicU32::new(0);
static TOTAL: AtomicU64 = AtomicU64::new(0);
static LEFT: AtomicU32 = AtomicU32::new(0);
static LOCK: AtomicU32 = AtomicU32::new(0);

unsafe fn text(at: *const u8) -> &'static [u8] {
    let mut n = 0;
    unsafe { while *at.add(n) != 0 { n += 1; } core::slice::from_raw_parts(at, n) }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn begin(stack: *const u64) -> ! {
    let count = unsafe { *stack } as usize;
    let arg = |i: usize| unsafe { text(*stack.add(1 + i) as *const u8) };
    match if count > 1 { arg(1) } else { b"" } {
        b"panic" => unsafe { asm!("ud2", options(noreturn)) },
        b"overflow" => unsafe { asm!("int3", "ud2", options(noreturn)) },
        b"http" => http(arg(2), arg(3)),
        b"echo" => echo(),
        b"speed" => speed(),
        _ => {}
    }
    print("中文输出正常\n".as_bytes());
    startup(stack);
    registers();
    memory();
    files();
    threads();
    timing();
    end(FAILED.load(SeqCst) as u64)
}

fn end(code: u64) -> ! { call!(231, "rdi" = code); loop {} }

/// What `_start` asks for before `main`.
fn startup(stack: *const u64) {
    let mut settings = [0u64; 14];
    let info = call!(99, "rdi" = settings.as_mut_ptr());
    check("sysinfo reports memory", info == 0 && settings[4] > 1 << 30);
    let limit = call!(97, "rdi" = 3u64, "rsi" = settings.as_mut_ptr());
    check("stack limit is given", limit == 0 && settings[0] >= 1 << 20);
    let low = (stack as u64 & !4095) - (4 << 20);
    let probe = call!(14, "rdi" = 3u64, "rsi" = low, "rdx" = 0u64, "r10" = 8u64);
    check("stack probe finds the stack", probe == -22);
    let bad = call!(14, "rdi" = 3u64, "rsi" = 4096u64, "rdx" = 0u64, "r10" = 8u64);
    check("stack probe refuses bad memory", bad == -14);
}

/// Linux keeps the flags, the bytes below `rsp`, and every register but three.
fn registers() {
    let (bad, vectors): (u64, u64);
    unsafe {
        asm!(
            "push rbx", "push rbp", "sub rsp, 256",
            "mov rbx, 0x1111", "mov rbp, 0x2222", "mov r12, 0x3333", "mov r15, 0x4444", "mov r8, 0x5555", "mov r9, 0x6666",
            "mov qword ptr [rsp-8], 0x7777", "mov qword ptr [rsp-128], 0x1234",
            "vpcmpeqd ymm0, ymm0, ymm0", "vmovdqu ymm15, ymm0", "stc",
            "mov rax, 24", "syscall",
            "setnc cl", "movzx ecx, cl", "xor rbx, 0x1111", "or rcx, rbx", "xor rbp, 0x2222", "or rcx, rbp",
            "xor r12, 0x3333", "or rcx, r12", "xor r15, 0x4444", "or rcx, r15", "xor r8, 0x5555", "or rcx, r8", "xor r9, 0x6666", "or rcx, r9",
            "mov rax, [rsp-8]", "xor rax, 0x7777", "or rcx, rax", "mov rax, [rsp-128]", "xor rax, 0x1234", "or rcx, rax",
            "vpand ymm0, ymm0, ymm15", "vpmovmskb edx, ymm0", "vzeroupper",
            "add rsp, 256", "pop rbp", "pop rbx",
            out("rcx") bad, out("rdx") vectors, out("rax") _, out("r8") _, out("r9") _, out("r11") _, out("r12") _, out("r15") _,
        );
    }
    check("registers, flags and the red zone survive a call", bad == 0);
    check("vector registers survive a call", vectors == 0xffff_ffff);
}

fn map(size: u64) -> i64 { call!(9, "rdi" = 0u64, "rsi" = size, "rdx" = 3u64, "r10" = 0x22u64, "r8" = -1i64, "r9" = 0u64) }
fn unmap(at: u64, size: u64) -> i64 { call!(11, "rdi" = at, "rsi" = size) }

fn memory() {
    let at = map(3 << 20) as u64;
    let word = |offset: u64| (at + offset) as *mut u64;
    unsafe {
        for page in 0..768 { word(page * 4096).write(page + 1); }
        check("unmaps single pages in the middle", unmap(at + 4096 * 5, 4096) == 0 && word(4096 * 4).read() == 5 && word(4096 * 6).read() == 7);
        call!(28, "rdi" = at + 4096 * 8, "rsi" = 8192u64, "rdx" = 4u64);
        check("discarded pages read as zero", word(4096 * 8).read() == 0 && word(4096 * 9).read() == 0 && word(4096 * 10).read() == 11);
        let small = map(8192) as u64;
        (small as *mut u64).write(42);
        let grown = call!(25, "rdi" = small, "rsi" = 8192u64, "rdx" = 64u64 << 20, "r10" = 1u64) as u64;
        ((grown + (63 << 20)) as *mut u64).write(7);
        check("grows a mapping and keeps its bytes", (grown as *const u64).read() == 42);
        unmap(grown, 64 << 20);
    }
    let mut kept = [0u64; 64];
    let mut good = true;
    for round in 0..4000u64 {
        let slot = (round.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 58) as usize;
        if kept[slot] != 0 {
            let at = kept[slot] as *const u64;
            unsafe { good &= *at == slot as u64 + 1 && *at.add(1) == 0; }
            good &= unmap(kept[slot], 4096 * (slot as u64 + 1)) == 0;
        }
        kept[slot] = map(4096 * (slot as u64 + 1)) as u64;
        unsafe { (kept[slot] as *mut u64).write(slot as u64 + 1); }
    }
    check("4000 mixed maps and unmaps never overlap", good);
}

fn files() {
    let name = "rattle-win-测试.tmp\0".as_ptr();
    let file = call!(257, "rdi" = -100i64, "rsi" = name, "rdx" = 0o1102u64, "r10" = 0o644u64);
    let wrote = call!(1, "rdi" = file, "rsi" = b"hello world".as_ptr(), "rdx" = 11u64);
    check("creates and writes a file", file > 2 && wrote == 11);
    let mut part = [0u8; 5];
    let got = call!(17, "rdi" = file, "rsi" = part.as_mut_ptr(), "rdx" = 5u64, "r10" = 6u64);
    let place = call!(8, "rdi" = file, "rsi" = 0u64, "rdx" = 1u64);
    check("reads at an offset without moving", got == 5 && &part == b"world" && place == 11);
    let mut status = [0u64; 18];
    check("fstat gives the size", call!(5, "rdi" = file, "rsi" = status.as_mut_ptr()) == 0 && status[6] == 11);
    call!(3, "rdi" = file);
    check("a closed file is refused", call!(1, "rdi" = file, "rsi" = name, "rdx" = 1u64) == -9);
    check("removes the file", call!(263, "rdi" = -100i64, "rsi" = name, "rdx" = 0u64) == 0);
    check("a missing file is ENOENT", call!(257, "rdi" = -100i64, "rsi" = name, "rdx" = 0u64, "r10" = 0u64) == -2);
}

fn wait(word: &AtomicU32, value: u32) { call!(202, "rdi" = word.as_ptr(), "rsi" = 128u64, "rdx" = value as u64, "r10" = 0u64); }
fn wake(word: &AtomicU32, count: u64) { call!(202, "rdi" = word.as_ptr(), "rsi" = 129u64, "rdx" = count); }

extern "C" fn work(argument: u64) {
    for _ in 0..20_000 {
        // The usual futex lock: 0 is free, 1 is held, 2 is held with others waiting.
        if LOCK.compare_exchange(0, 1, SeqCst, SeqCst).is_err() {
            while LOCK.swap(2, SeqCst) != 0 { wait(&LOCK, 2); }
        }
        let now = TOTAL.load(core::sync::atomic::Ordering::Relaxed);
        TOTAL.store(now + argument, core::sync::atomic::Ordering::Relaxed);
        if LOCK.swap(0, SeqCst) == 2 { wake(&LOCK, 1); }
    }
    if LEFT.fetch_sub(1, SeqCst) == 1 { wake(&LEFT, 0x7fff_ffff); }
}

fn threads() {
    LEFT.store(16, SeqCst);
    let mut started = true;
    for argument in 1..=16 { started &= unsafe { spawn(work, argument, 256 << 10) }; }
    check("starts 16 threads the way Rattle does", started);
    loop { let left = LEFT.load(SeqCst); if left == 0 { break; } wait(&LEFT, left); }
    check("a futex lock keeps 320,000 additions exact", TOTAL.load(SeqCst) == 20_000 * 136);
}

fn now(clock: u64) -> u64 { let mut t = [0u64; 2]; call!(228, "rdi" = clock, "rsi" = t.as_mut_ptr()); t[0] * 1_000_000_000 + t[1] }

fn timing() {
    let start = now(1);
    let word = AtomicU32::new(5);
    let limit = [0u64, 30_000_000];
    let result = call!(202, "rdi" = word.as_ptr(), "rsi" = 128u64, "rdx" = 5u64, "r10" = limit.as_ptr());
    let passed = now(1) - start;
    check("a timed wait ends on time", result == -110 && passed >= 29_000_000 && passed < 500_000_000);
    check("the date is sensible", now(0) / 1_000_000_000 > 1_790_000_000);
}

fn speed() -> ! {
    let start = now(1);
    for _ in 0..1_000_000 { call!(39); }
    print(b"ns per system call: ");
    print_number((now(1) - start) / 1_000_000);
    print(b"\n");
    end(0)
}

fn echo() -> ! {
    let mut buffer = [0u8; 4096];
    loop {
        let got = call!(0, "rdi" = 0u64, "rsi" = buffer.as_mut_ptr(), "rdx" = 4096u64);
        if got <= 0 { end(-got as u64) }
        print(&buffer[..got as usize]);
    }
}

/// Fetches a path from a server on this PC, as the scenario generator will ask the model.
fn http(port: &[u8], path: &[u8]) -> ! {
    let port = port.iter().fold(0u16, |n, d| n * 10 + (d - b'0') as u16).to_be_bytes();
    let to = [2, 0, port[0], port[1], 127, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0u8];
    let socket = call!(41, "rdi" = 2u64, "rsi" = 0o2000001u64, "rdx" = 0u64);
    let code = call!(42, "rdi" = socket, "rsi" = to.as_ptr(), "rdx" = 16u64);
    if code < 0 { print(b"connect failed: "); print_number(-code as u64); print(b"\n"); end(1) }
    let parts: [&[u8]; 3] = [b"GET ", path, b" HTTP/1.0\r\nHost: localhost\r\n\r\n"];
    let list = parts.map(|p| [p.as_ptr() as u64, p.len() as u64]);
    let message = [0, 0, list.as_ptr() as u64, 3, 0, 0, 0u64];
    call!(46, "rdi" = socket, "rsi" = message.as_ptr(), "rdx" = 0x4000u64);
    let mut buffer = [0u8; 4096];
    loop {
        let got = call!(0, "rdi" = socket, "rsi" = buffer.as_mut_ptr(), "rdx" = 4096u64);
        if got <= 0 { end(-got as u64) }
        print(&buffer[..got as usize]);
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! { unsafe { asm!("ud2", options(noreturn)) } }
