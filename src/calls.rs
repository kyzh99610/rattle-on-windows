//! What each Linux system call does on Windows. A negative result is a Linux error number.

use crate::{context::Context, files, image, memory, net, win::*};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

pub fn is_traced() -> bool {
    static TRACED: LazyLock<bool> = LazyLock::new(|| std::env::var_os("RATTLE_WIN_TRACE").is_some());
    *TRACED
}

pub unsafe fn get<T: Copy>(at: u64) -> T { unsafe { (at as *const T).read_unaligned() } }
pub unsafe fn put<T>(at: u64, value: T) { unsafe { (at as *mut T).write_unaligned(value) } }

#[unsafe(no_mangle)]
unsafe extern "C" fn rw_syscall(context: *mut Context) {
    let c = unsafe { &mut *context };
    let (call, args) = (c.rax, [c.rdi, c.rsi, c.rdx, c.r10, c.r8, c.r9]);
    if call == 158 && matches!(args[0], 0x1002) { c.set_pointer(args[1]); }
    if call == 218 { c.clears = args[0]; }
    // A thread can't lose the stack that it still runs on, so that waits until it ends.
    if call == 11 && (args[0]..args[0].saturating_add(args[1])).contains(&c.rsp) {
        (c.freed, c.rax) = ([args[0], args[1]], 0);
        return;
    }
    if call == 60 {
        unsafe { Context::exit_thread(context) };
    }
    if is_traced() && matches!(call, 7 | 35 | 202) { eprintln!("[{} call {call} {args:x?} … at {:#x}, rsp {:#x}]", unsafe { GetCurrentThreadId() }, image::offset(c.rip), c.rsp); }
    let result = unsafe { answer(c, call, args) };
    if is_traced() {
        let name = match call { 2 | 4 | 6 | 82 | 83 | 84 | 87 | 89 => args[0], 257 | 258 | 262 | 263 | 264 | 267 | 316 | 332 => args[1], _ => 0 };
        let name = if name == 0 { String::new() } else { format!(" {:?}", unsafe { std::ffi::CStr::from_ptr(name as *const _) }) };
        eprintln!("[{} call {call} {args:x?}{name} = {result}]", unsafe { GetCurrentThreadId() });
    }
    c.rax = result as u64;
}

unsafe fn answer(c: &Context, call: u64, [a, b, d, e, f, g]: [u64; 6]) -> i64 {
    unsafe {
        match call {
            0 => files::read(a, b, d),
            1 => files::write(a, b, d),
            2 => files::open(a, b),
            3 => files::close(a),
            4 | 6 => files::stat(a, b),
            5 => files::fstat(a, b),
            7 => net::poll(a, b, d as i32),
            8 => files::seek(a, b as i64, d as u32),
            9 if e & 0x10_0020 == 0x10_0020 && a != 0 => memory::map_at(a, b, d),
            9 if e & 0x20 != 0 && e & 0x10 == 0 => memory::map(b, d),
            10 => memory::protect(a, b, d),
            11 => memory::unmap(a, b),
            12 => 0x1_0000, // Never what was asked for, and then C takes its memory from `mmap`.
            13 => { if d != 0 { put(d, [0u8; 32]); } 0 } // No signal ever comes. A write to a closed pipe is already an error.
            14 if a <= 2 => { if d != 0 { put(d, 0u64); } 0 }
            14 => if b == 0 || image::on_main_stack(b) { -22 } else { -14 },
            16 if b == 0x5421 => net::set_blocking(a, d),
            16 => files::terminal(a, b),
            17 => files::read_at(a, b, d, e),
            18 => files::write_at(a, b, d, e),
            19 => files::vectored(b, d, |at, size| files::read(a, at, size)),
            20 => files::vectored(b, d, |at, size| files::write(a, at, size)),
            24 => { SwitchToThread(); 0 }
            25 => memory::remap(a, b, d, e & 1 != 0),
            28 => memory::advise(a, b, d),
            35 => { Sleep(milliseconds(a).unwrap_or(0)); 0 }
            39 => std::process::id() as i64,
            41 => net::socket(a as i32, b as i32, d as i32),
            42 => net::connect(a, b, d as i32),
            43 => net::accept(a, b, d, 0),
            44 => net::send_to(a, b, d, e, f, g as i32),
            45 => net::receive_from(a, b, d, e, f, g),
            46 => net::send_message(a, b, d),
            47 => net::receive_message(a, b, d),
            48 => net::shutdown(a, b as i32),
            49 => net::bind(a, b, d as i32),
            50 => net::listen(a, b as i32),
            51 => net::name(a, b, d, getsockname),
            52 => net::name(a, b, d, getpeername),
            54 => net::set_option(a, b, d, e, f as i32),
            55 => net::get_option(a, b, d, e, f),
            56 if a & 0x1_0100 == 0x1_0100 => c.spawn(a, b, d, e, f).map_or(-11, i64::from),
            72 => files::control(a, b, d),
            74 | 75 => files::sync(a),
            77 => files::truncate(a, b),
            79 => files::current_folder(a, b),
            82 => files::rename(a, b, false),
            83 => files::make_folder(a),
            84 => files::remove(a, true),
            87 => files::remove(a, false),
            89 => files::read_link(a),
            97 => { put(b, limit(a)); 0 }
            99 => system_information(a),
            131 | 157 => 0, // A stack for signals, and a thread's name.
            158 if a == 0x1002 => 0,
            158 if a == 0x1003 => { put(b, c.pointer); 0 }
            186 | 218 => GetCurrentThreadId() as i64,
            200 | 234 => ExitProcess(128 + if call == 200 { b } else { d } as u32),
            202 => futex(a, b & 127, d as u32, e, b & 256 != 0),
            204 => affinity(b, d),
            217 => files::read_folder(a, b, d),
            228 => clock(a, b),
            231 => ExitProcess(a as u32 & 0xff),
            257 => files::open(b, d),
            258 => files::make_folder(b),
            262 => files::stat(b, d),
            263 => files::remove(b, d & 0x200 != 0),
            264 | 316 => files::rename(b, e, f & 1 != 0),
            267 => files::read_link(b),
            288 => net::accept(a, b, d, e as i32),
            302 if d != 0 => -1,
            302 => { if e != 0 { put(e, limit(b)); } 0 }
            295 => files::vectored_at(b, d, e, |at, size, from| files::read_at(a, at, size, from)),
            296 => files::vectored_at(b, d, e, |at, size, to| files::write_at(a, at, size, to)),
            318 => if BCryptGenRandom(0, a as *mut u8, b as u32, 2) == 0 { b as i64 } else { -5 },
            327 if e as i64 == -1 => files::vectored(b, d, |at, size| files::read(a, at, size)),
            327 => files::vectored_at(b, d, e, |at, size, from| files::read_at(a, at, size, from)),
            328 if e as i64 == -1 => files::vectored(b, d, |at, size| files::write(a, at, size)),
            328 => files::vectored_at(b, d, e, |at, size, to| files::write_at(a, at, size, to)),
            332 => files::statx(a, b, d, f),
            _ => {
                if is_traced() { eprintln!("[call {call} isn't supported]"); }
                -38
            }
        }
    }
}

/// Reads a Linux `timespec`, rounded up.
unsafe fn milliseconds(at: u64) -> Option<u32> {
    if at == 0 { return None; }
    let [seconds, nanoseconds] = unsafe { get::<[u64; 2]>(at) };
    Some(seconds.saturating_mul(1000).saturating_add(nanoseconds.div_ceil(1_000_000)).min(u32::MAX as u64 - 1) as u32)
}

unsafe fn futex(word: u64, operation: u64, value: u32, timeout: u64, realtime: bool) -> i64 {
    const WAIT: u64 = 0;
    const WAKE: u64 = 1;
    const REQUEUE: u64 = 3;
    const WAIT_BITSET: u64 = 9;
    const WAKE_BITSET: u64 = 10;
    unsafe {
        match operation {
            WAIT | WAIT_BITSET => {
                let word = word as *const u32;
                if std::ptr::read_volatile(word) != value { return -11; }
                let limit = if operation == WAIT { milliseconds(timeout) } else { until(timeout, realtime) };
                let Some(limit) = limit else {
                    WaitOnAddress(word, &value, 4, u32::MAX);
                    return 0;
                };
                // Windows may give up a clock tick early, and Linux never does.
                let end = Instant::now() + Duration::from_millis(limit as u64);
                loop {
                    let left = end.saturating_duration_since(Instant::now()).as_micros().div_ceil(1000);
                    if left == 0 { return -110; }
                    if WaitOnAddress(word, &value, 4, left as u32) != 0 { return 0; }
                }
            }
            // Windows doesn't say how many threads woke, and Rattle's runtime doesn't ask.
            WAKE | WAKE_BITSET if value >= 64 => { WakeByAddressAll(word as *const u32); 0 }
            // Instead of moving waiting threads to another word, this wakes them. They all look again what they waited for.
            REQUEUE => { WakeByAddressAll(word as *const u32); 0 }
            WAKE | WAKE_BITSET => { for _ in 0..value { WakeByAddressSingle(word as *const u32); } 0 }
            _ => -38,
        }
    }
}

/// How long it is until a moment, on the clock that runs since the start or on that of the day.
unsafe fn until(at: u64, realtime: bool) -> Option<u32> {
    if at == 0 { return None; }
    let nanoseconds = |[s, n]: [u64; 2]| s as u128 * 1_000_000_000 + n as u128;
    let mut now = [0u64; 2];
    unsafe { clock(!realtime as u64, now.as_mut_ptr() as u64) };
    let left = nanoseconds(unsafe { get(at) }).saturating_sub(nanoseconds(now));
    Some(left.div_ceil(1_000_000).min(u32::MAX as u128 - 1) as u32)
}

unsafe fn clock(which: u64, to: u64) -> i64 {
    unsafe {
        let time = match which {
            0 | 5 => {
                let mut ticks = 0;
                GetSystemTimePreciseAsFileTime(&mut ticks);
                let ticks = ticks - 116_444_736_000_000_000;
                [ticks / 10_000_000, ticks % 10_000_000 * 100]
            }
            1 | 4 | 6 | 7 => {
                let (mut ticks, mut rate) = (0, 1);
                QueryPerformanceCounter(&mut ticks);
                QueryPerformanceFrequency(&mut rate);
                let (ticks, rate) = (ticks as u64, rate as u64);
                [ticks / rate, (ticks % rate) as u64 * 1_000_000_000 / rate]
            }
            _ => return -22,
        };
        put(to, time);
        0
    }
}

/// What a program may have of something, now and at most.
fn limit(of: u64) -> [u64; 2] {
    match of { 3 => [crate::STACK_BYTES, u64::MAX], 9 => [*memory::LIMIT; 2], _ => [u64::MAX; 2] }
}

unsafe fn system_information(to: u64) -> i64 {
    let mut status = MemoryStatus { length: size_of::<MemoryStatus>() as u32, ..Default::default() };
    unsafe {
        GlobalMemoryStatusEx(&mut status);
        put(to, [0u8; 112]);
        put(to + 32, status.total);
        put(to + 40, status.free);
        put(to + 104, 1u32);
    }
    0
}

unsafe fn affinity(size: u64, to: u64) -> i64 {
    let count = std::thread::available_parallelism().map_or(1, |n| n.get()).min(64);
    if size < 8 { return -22; }
    unsafe { put(to, u64::MAX >> (64 - count)) };
    8
}
