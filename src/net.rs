//! Sockets. Windows and Linux agree on most of this, but not on numbers.

use crate::calls::{get, put};
use crate::files::{self, Open};
use crate::win::*;
use std::sync::Once;

const NONE: usize = usize::MAX;
const PEEK_AND_WAIT_ALL: u32 = 2;

fn error() -> i64 { -linux_error(unsafe { WSAGetLastError() }) }

fn linux_error(code: i32) -> i64 {
    match code {
        0 => 0, 10004 => 4, 10013 => 13, 10014 => 14, 10022 => 22, 10024 => 24, 10035 => 11, 10036 => 115, 10037 => 114,
        10038 => 88, 10039 => 89, 10040 => 90, 10042 => 92, 10043 => 93, 10045 => 95, 10047 => 97, 10048 => 98, 10049 => 99,
        10050 => 100, 10051 => 101, 10053 => 103, 10054 => 104, 10055 => 105, 10056 => 106, 10057 => 107, 10058 => 32,
        10060 => 110, 10061 => 111, 10065 => 113, _ => 5,
    }
}

fn socket_of(number: u64) -> Result<usize, i64> {
    match files::find(number) { Some(Open::Socket(s)) => Ok(s), Some(_) => Err(-88), None => Err(-9) }
}

macro_rules! socket { ($number:expr) => { match socket_of($number) { Ok(socket) => socket, Err(error) => return error } } }

fn result(code: i32) -> i64 { if code == 0 { 0 } else { error() } }

/// IPv6 is family 10 on Linux and 23 on Windows.
unsafe fn address(at: u64, size: i32) -> ([u8; 128], i32) {
    let mut bytes = [0; 128];
    let size = size.clamp(0, 128);
    unsafe { std::ptr::copy_nonoverlapping(at as *const u8, bytes.as_mut_ptr(), if at == 0 { 0 } else { size as usize }) };
    if bytes[..2] == [10, 0] { bytes[0] = 23; }
    (bytes, size)
}

unsafe fn give_address(mut bytes: [u8; 128], size: i32, to: u64, to_size: u64) {
    if to == 0 || to_size == 0 { return; }
    if bytes[..2] == [23, 0] { bytes[0] = 10; }
    unsafe {
        let room = get::<u32>(to_size).min(size as u32);
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), to as *mut u8, room as usize);
        put(to_size, size as u32);
    }
}

unsafe fn finish(socket: usize, kind: i32) -> i64 {
    if kind & 0o4000 != 0 { unsafe { ioctlsocket(socket, 0x8004_667eu32 as i32, &mut 1) }; }
    files::add(Open::Socket(socket))
}

pub unsafe fn socket(family: i32, kind: i32, protocol: i32) -> i64 {
    static START: Once = Once::new();
    START.call_once(|| { unsafe { WSAStartup(0x0202, [0u8; 512].as_mut_ptr()) }; });
    let family = match family { 2 => 2, 10 => 23, _ => return -97 };
    unsafe {
        let socket = WSASocketW(family, kind & 15, protocol, std::ptr::null(), 0, 0x81);
        if socket == NONE { error() } else { finish(socket, kind) }
    }
}

pub unsafe fn connect(number: u64, to: u64, size: i32) -> i64 {
    let (address, size) = unsafe { address(to, size) };
    match result(unsafe { crate::win::connect(socket!(number), address.as_ptr(), size) }) { -11 => -115, other => other }
}

pub unsafe fn bind(number: u64, to: u64, size: i32) -> i64 {
    let (address, size) = unsafe { address(to, size) };
    result(unsafe { crate::win::bind(socket!(number), address.as_ptr(), size) })
}

pub unsafe fn listen(number: u64, backlog: i32) -> i64 { result(unsafe { crate::win::listen(socket!(number), backlog) }) }

pub unsafe fn shutdown(number: u64, how: i32) -> i64 { result(unsafe { crate::win::shutdown(socket!(number), how) }) }

pub unsafe fn accept(number: u64, from: u64, from_size: u64, kind: i32) -> i64 {
    let (mut bytes, mut size) = ([0; 128], 128);
    unsafe {
        let socket = crate::win::accept(socket!(number), bytes.as_mut_ptr(), &mut size);
        if socket == NONE { return error(); }
        give_address(bytes, size, from, from_size);
        finish(socket, kind)
    }
}

pub unsafe fn name(number: u64, to: u64, to_size: u64, ask: unsafe extern "system" fn(usize, *mut u8, *mut i32) -> i32) -> i64 {
    let (mut bytes, mut size) = ([0; 128], 128);
    unsafe {
        if ask(socket!(number), bytes.as_mut_ptr(), &mut size) != 0 { return error(); }
        give_address(bytes, size, to, to_size);
    }
    0
}

pub unsafe fn send_to(number: u64, from: u64, size: u64, flags: u64, to: u64, to_size: i32) -> i64 {
    let buffer = WsaBuf { len: size.min(1 << 30) as u32, buf: from as *mut u8 };
    unsafe { send(number, &[buffer], flags, to, to_size) }
}

unsafe fn send(number: u64, buffers: &[WsaBuf], _flags: u64, to: u64, to_size: i32) -> i64 {
    let (address, size) = unsafe { address(to, to_size) };
    let (to, mut sent) = (if to == 0 { std::ptr::null() } else { address.as_ptr() }, 0);
    let code = unsafe { WSASendTo(socket!(number), buffers.as_ptr(), buffers.len() as u32, &mut sent, 0, to, if to.is_null() { 0 } else { size }, std::ptr::null(), std::ptr::null()) };
    if code == 0 { sent as i64 } else { match error() { -103 | -104 => -32, other => other } }
}

pub unsafe fn receive_from(number: u64, to: u64, size: u64, flags: u64, from: u64, from_size: u64) -> i64 {
    let buffer = WsaBuf { len: size.min(1 << 30) as u32, buf: to as *mut u8 };
    unsafe { receive(number, &[buffer], flags, from, from_size) }
}

unsafe fn receive(number: u64, buffers: &[WsaBuf], flags: u64, from: u64, from_size: u64) -> i64 {
    let (mut bytes, mut size, mut got) = ([0; 128], 128, 0);
    let mut flags = flags as u32 & PEEK_AND_WAIT_ALL | (flags as u32 & 0x100) >> 5;
    let code = unsafe { WSARecvFrom(socket!(number), buffers.as_ptr(), buffers.len() as u32, &mut got, &mut flags, bytes.as_mut_ptr(), &mut size, std::ptr::null(), std::ptr::null()) };
    if code != 0 { return match error() { -32 => 0, other => other }; }
    unsafe { give_address(bytes, size, from, from_size) };
    got as i64
}

unsafe fn buffers(message: u64) -> Vec<WsaBuf> {
    unsafe {
        let (list, count) = (get::<u64>(message + 16), get::<u64>(message + 24).min(1024));
        (0..count).map(|i| get::<[u64; 2]>(list + 16 * i)).map(|[at, size]| WsaBuf { len: size.min(1 << 30) as u32, buf: at as *mut u8 }).collect()
    }
}

pub unsafe fn send_message(number: u64, message: u64, flags: u64) -> i64 {
    unsafe { send(number, &buffers(message), flags, get(message), get(message + 8)) }
}

pub unsafe fn receive_message(number: u64, message: u64, flags: u64) -> i64 {
    unsafe {
        let from = get::<u64>(message);
        let got = receive(number, &buffers(message), flags, from, if from == 0 { 0 } else { message + 8 });
        if got >= 0 { put(message + 40, 0u64); put(message + 48, 0u32); }
        got
    }
}

/// Linux's `FIONBIO`.
pub unsafe fn set_blocking(number: u64, value: u64) -> i64 {
    unsafe { result(ioctlsocket(socket!(number), 0x8004_667eu32 as i32, &mut (get::<u32>(value) != 0).into())) }
}

/// Linux's number for a keep-alive setting of TCP, as Windows has it: idle time, interval and count.
fn keep_alive(name: u64) -> i32 { match name { 4 => 3, 5 => 17, _ => 16 } }

pub unsafe fn set_option(number: u64, level: u64, name: u64, value: u64, size: i32) -> i64 {
    let socket = socket!(number);
    let set = |level, name, value: &[u8]| result(unsafe { setsockopt(socket, level, name, value.as_ptr(), value.len() as i32) });
    unsafe {
        let word = || get::<i32>(value).to_le_bytes();
        if size < 4 { return -22; }
        match (level, name) {
            (1, 2) => 0, // Windows already lets a server reuse its port, and its own option means something else.
            (1, 6) => set(0xffff, 0x20, &word()),
            (1, 7) => set(0xffff, 0x1001, &word()),
            (1, 8) => set(0xffff, 0x1002, &word()),
            (1, 9) => set(0xffff, 8, &word()),
            (1, 20 | 21) if size >= 16 => {
                let [seconds, micros] = get::<[u64; 2]>(value);
                let time = (seconds * 1000 + micros.div_ceil(1000)).min(i32::MAX as u64) as i32;
                set(0xffff, if name == 20 { 0x1006 } else { 0x1005 }, &time.to_le_bytes())
            }
            (6, 1) => set(6, 1, &word()),
            (6, 4..=6) => set(6, keep_alive(name), &word()),
            (41, 26) => set(41, 27, &word()),
            _ => -92,
        }
    }
}

pub unsafe fn get_option(number: u64, level: u64, name: u64, value: u64, size: u64) -> i64 {
    let socket = socket!(number);
    let (theirs, ours) = match (level, name) { (1, 3) => (0xffff, 0x1008), (1, 4) => (0xffff, 0x1007), (1, 7) => (0xffff, 0x1001), (1, 6) => (0xffff, 0x20), (1, 8) => (0xffff, 0x1002), (1, 9) => (0xffff, 8), (6, 1) => (6, 1), (6, 4..=6) => (6, keep_alive(name)), (41, 26) => (41, 27), _ => return -92 };
    let (mut answer, mut length) = (0i32, 4);
    unsafe {
        if getsockopt(socket, theirs, ours, (&raw mut answer).cast(), &mut length) != 0 { return error(); }
        if (level, name) == (1, 4) { answer = linux_error(answer) as i32; }
        put(value, answer);
        put(size, 4u32);
    }
    0
}

pub unsafe fn poll(list: u64, count: u64, timeout: i32) -> i64 {
    unsafe {
        let mut sockets = Vec::new();
        let mut ready = 0;
        for index in 0..count {
            let at = list + 8 * index;
            let (number, events) = (get::<i32>(at), get::<i16>(at + 4));
            put(at + 6, 0i16);
            match files::find(number as u64) {
                _ if number < 0 => {}
                Some(Open::Socket(socket)) => {
                    let wanted = (events & 1) * 0x100 | (events & 4) << 2;
                    sockets.push((at, WsaPollFd { socket, events: wanted, revents: 0 }));
                }
                Some(_) => { put(at + 6, events & 5); ready += (events & 5 != 0) as i64; }
                None => { put(at + 6, 0x20i16); ready += 1; }
            }
        }
        if sockets.is_empty() {
            if ready == 0 { Sleep(timeout as u32); }
            return ready;
        }
        let mut fds: Vec<_> = sockets.iter().map(|s| s.1).collect();
        if WSAPoll(fds.as_mut_ptr(), fds.len() as u32, if ready > 0 { 0 } else { timeout }) < 0 { return error(); }
        for ((at, _), fd) in sockets.iter().zip(&fds) {
            let r = fd.revents;
            let seen = (r & 0x100 != 0) as i16 | ((r & 0x10 != 0) as i16) << 2 | (r & 1) << 3 | ((r & 2 != 0) as i16) << 4 | ((r & 4 != 0) as i16) << 5;
            put(at + 6, seen);
            ready += (seen != 0) as i64;
        }
        ready
    }
}
