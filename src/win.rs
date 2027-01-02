//! The few Windows functions that the loader calls.

#![allow(non_snake_case)]
use std::ffi::c_void;

pub type Handle = isize;
pub const INVALID: Handle = -1;
pub const MEM_COMMIT: u32 = 0x1000;
pub const MEM_FREE: u32 = 0x1_0000;
pub const MEM_RESERVE: u32 = 0x2000;
pub const MEM_DECOMMIT: u32 = 0x4000;
pub const MEM_RELEASE: u32 = 0x8000;
/// Address space that's kept for a view of a file.
pub const MEM_RESERVE_PLACEHOLDER: u32 = 0x40000;
pub const MEM_REPLACE_PLACEHOLDER: u32 = 0x4000;
pub const MEM_PRESERVE_PLACEHOLDER: u32 = 2;
pub const PAGE_NOACCESS: u32 = 1;
pub const PAGE_READONLY: u32 = 2;
pub const PAGE_READWRITE: u32 = 4;
/// A process that writes there gets a copy of its own.
pub const PAGE_WRITECOPY: u32 = 8;
pub const PAGE_EXECUTE_READ: u32 = 0x20;
pub const PAGE_EXECUTE_READWRITE: u32 = 0x40;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Overlapped { pub internal: [usize; 2], pub offset: u64, pub event: Handle }

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct FileInfo {
    pub attributes: u32, pub created: [u32; 2], pub accessed: [u32; 2], pub written: [u32; 2],
    pub volume: u32, pub size_high: u32, pub size_low: u32, pub links: u32, pub index_high: u32, pub index_low: u32,
}

impl FileInfo { pub fn number(&self) -> u64 { (self.index_high as u64) << 32 | self.index_low as u64 } }

#[repr(C)]
pub struct FileId { pub size: u32, pub kind: u32, pub number: [u64; 2] }

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct MemoryStatus { pub length: u32, pub load: u32, pub total: u64, pub free: u64, pub all_promises: u64, pub free_promises: u64, pub rest: [u64; 3] }

#[repr(C)]
pub struct ProcessEntry { pub size: u32, pub uses: u32, pub id: u32, pub heap: usize, pub module: u32, pub threads: u32, pub parent: u32, pub priority: i32, pub flags: u32, pub name: [u16; 260] }

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct MemoryUse { pub length: u32, pub faults: u32, pub most: usize, pub now: usize, pub pools: [usize; 4], pub promised: usize, pub most_promised: usize }

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct MemoryInfo { pub at: u64, pub whole_at: u64, pub whole_rights: u32, pub part: u32, pub size: u64, pub state: u32, pub rights: u32, pub kind: u32, pub rest: u32 }

#[repr(C)]
pub struct ReadControl { pub size: u32, pub before: u32, pub wakes: u32, pub keys: u32 }

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct StartupInfo { pub size: u32, pub texts: [usize; 3], pub numbers: [u32; 8], pub shown: [u16; 2], pub more: usize, pub handles: [Handle; 3] }

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ProcessInfo { pub process: Handle, pub thread: Handle, pub id: u32, pub thread_id: u32 }

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WsaBuf { pub len: u32, pub buf: *mut u8 }

#[repr(C)]
pub struct UnicodeString { pub length: u16, pub room: u16, pub text: *const u16 }

#[repr(C)]
pub struct ObjectAttributes { pub length: u32, pub root: Handle, pub name: *const UnicodeString, pub attributes: u32, pub security: [usize; 2] }

pub type OnWait = unsafe extern "system" fn(*mut c_void, u8);

#[link(name = "kernel32")]
unsafe extern "system" {
    pub fn VirtualAlloc(at: *mut c_void, size: usize, kind: u32, protect: u32) -> *mut c_void;
    pub fn VirtualFree(at: *mut c_void, size: usize, kind: u32) -> i32;
    pub fn UnmapViewOfFile(at: *const c_void) -> i32;
    pub fn CreateFileMappingW(file: Handle, sec: *const c_void, protect: u32, size_high: u32, size_low: u32, name: *const u16) -> Handle;
    pub fn DeviceIoControl(h: Handle, what: u32, from: *const c_void, size: u32, to: *mut c_void, room: u32, done: *mut u32, o: *mut Overlapped) -> i32;
    pub fn VirtualProtect(at: *mut c_void, size: usize, protect: u32, old: *mut u32) -> i32;
    pub fn FlushInstructionCache(process: Handle, at: *const c_void, size: usize) -> i32;
    pub fn GetCurrentProcess() -> Handle;
    pub fn GetLastError() -> u32;
    pub fn SetLastError(code: u32);
    pub fn GetStdHandle(which: u32) -> Handle;
    pub fn GetConsoleMode(h: Handle, mode: *mut u32) -> i32;
    pub fn SetConsoleMode(h: Handle, mode: u32) -> i32;
    pub fn GetConsoleWindow() -> Handle;
    pub fn PeekConsoleInputW(h: Handle, to: *mut c_void, count: u32, done: *mut u32) -> i32;
    pub fn ReadConsoleInputW(h: Handle, to: *mut c_void, count: u32, done: *mut u32) -> i32;
    pub fn FlushConsoleInputBuffer(h: Handle) -> i32;
    pub fn SetConsoleOutputCP(page: u32) -> i32;
    pub fn ReadConsoleW(h: Handle, to: *mut u16, count: u32, done: *mut u32, control: *const c_void) -> i32;
    pub fn GetConsoleScreenBufferInfo(h: Handle, to: *mut u16) -> i32;
    pub fn SetConsoleCtrlHandler(run: Option<unsafe extern "system" fn(u32) -> i32>, adds: i32) -> i32;
    pub fn SetConsoleCP(page: u32) -> i32;
    pub fn ReadFile(h: Handle, buf: *mut u8, len: u32, done: *mut u32, o: *mut Overlapped) -> i32;
    pub fn WriteFile(h: Handle, buf: *const u8, len: u32, done: *mut u32, o: *mut Overlapped) -> i32;
    pub fn CreateFileW(name: *const u16, access: u32, share: u32, sec: *const c_void, how: u32, flags: u32, t: Handle) -> Handle;
    pub fn CloseHandle(h: Handle) -> i32;
    pub fn SetFilePointerEx(h: Handle, to: i64, now: *mut i64, origin: u32) -> i32;
    pub fn SetEndOfFile(h: Handle) -> i32;
    pub fn FlushFileBuffers(h: Handle) -> i32;
    pub fn GetFileType(h: Handle) -> u32;
    pub fn GetFileInformationByHandle(h: Handle, info: *mut FileInfo) -> i32;
    pub fn DeleteFileW(name: *const u16) -> i32;
    pub fn OpenFileById(near: Handle, id: *const FileId, access: u32, share: u32, sec: *const c_void, flags: u32) -> Handle;
    pub fn SetFileInformationByHandle(h: Handle, what: i32, from: *const c_void, size: u32) -> i32;
    pub fn ReadDirectoryChangesExW(h: Handle, to: *mut c_void, size: u32, is_deep: i32, what: u32, done: *mut u32, o: *mut Overlapped, run: *const c_void, form: u32) -> i32;
    pub fn GetFileInformationByHandleEx(h: Handle, what: i32, to: *mut c_void, size: u32) -> i32;
    pub fn RemoveDirectoryW(name: *const u16) -> i32;
    pub fn CreateDirectoryW(name: *const u16, sec: *const c_void) -> i32;
    pub fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
    pub fn GlobalMemoryStatusEx(s: *mut MemoryStatus) -> i32;
    pub fn K32GetProcessMemoryInfo(h: Handle, to: *mut MemoryUse, size: u32) -> i32;
    pub fn GetTempFileNameW(folder: *const u16, start: *const u16, number: u32, to: *mut u16) -> u32;
    pub fn GetSystemTimePreciseAsFileTime(t: *mut u64);
    pub fn QueryPerformanceCounter(t: *mut i64) -> i32;
    pub fn QueryPerformanceFrequency(t: *mut i64) -> i32;
    pub fn WaitForSingleObject(h: Handle, ms: u32) -> u32;
    pub fn FreeConsole() -> i32;
    pub fn WaitForMultipleObjects(count: u32, handles: *const Handle, all: i32, ms: u32) -> u32;
    pub fn UnregisterWait(wait: Handle) -> i32;
    pub fn UnregisterWaitEx(wait: Handle, done: Handle) -> i32;
    pub fn RegisterWaitForSingleObject(new: *mut Handle, h: Handle, run: OnWait, with: *mut c_void, ms: u32, flags: u32) -> i32;
    pub fn CreateEventW(sec: *const c_void, manual: i32, set: i32, name: *const u16) -> Handle;
    pub fn OpenEventW(access: u32, inherit: i32, name: *const u16) -> Handle;
    pub fn SetEvent(h: Handle) -> i32;
    pub fn CreateSemaphoreW(sec: *const c_void, first: i32, most: i32, name: *const u16) -> Handle;
    pub fn OpenSemaphoreW(access: u32, inherit: i32, name: *const u16) -> Handle;
    pub fn ReleaseSemaphore(h: Handle, by: i32, before: *mut i32) -> i32;
    pub fn CreateWaitableTimerExW(sec: *const c_void, name: *const u16, flags: u32, access: u32) -> Handle;
    pub fn SetWaitableTimer(h: Handle, due: *const i64, period: i32, run: *const c_void, with: *const c_void, resume: i32) -> i32;
    pub fn CreateMutexW(sec: *const c_void, owned: i32, name: *const u16) -> Handle;
    pub fn ReleaseMutex(h: Handle) -> i32;
    pub fn Sleep(ms: u32);
    pub fn SwitchToThread() -> i32;
    pub fn CreateThread(sec: *const c_void, stack: usize, run: unsafe extern "system" fn(*mut c_void) -> u32, arg: *mut c_void, flags: u32, id: *mut u32) -> Handle;
    pub fn ExitThread(code: u32) -> !;
    pub fn ResumeThread(thread: Handle) -> u32;
    pub fn SuspendThread(thread: Handle) -> u32;
    pub fn GetCurrentThread() -> Handle;
    pub fn SetThreadPriority(thread: Handle, priority: i32) -> i32;
    pub fn GetThreadContext(thread: Handle, to: *mut u8) -> i32;
    pub fn SetThreadContext(thread: Handle, from: *const u8) -> i32;
    pub fn GetThreadTimes(h: Handle, created: *mut u64, ended: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
    pub fn CancelSynchronousIo(thread: Handle) -> i32;
    pub fn DuplicateHandle(from: Handle, h: Handle, to: Handle, new: *mut Handle, access: u32, inherits: i32, options: u32) -> i32;
    pub fn VirtualQuery(at: *const c_void, to: *mut MemoryInfo, size: usize) -> usize;
    pub fn GetFullPathNameW(name: *const u16, size: u32, to: *mut u16, file: *mut *mut u16) -> u32;
    pub fn GetFinalPathNameByHandleW(h: Handle, to: *mut u16, size: u32, flags: u32) -> u32;
    pub fn GetFileAttributesW(name: *const u16) -> u32;
    pub fn SetFileAttributesW(name: *const u16, attributes: u32) -> i32;
    pub fn GetFileSizeEx(h: Handle, size: *mut i64) -> i32;
    pub fn SetFileTime(h: Handle, created: *const u64, read: *const u64, written: *const u64) -> i32;
    pub fn GetDiskFreeSpaceExW(folder: *const u16, mine: *mut u64, total: *mut u64, free: *mut u64) -> i32;
    pub fn CreateSymbolicLinkW(name: *const u16, target: *const u16, flags: u32) -> i32;
    pub fn MapViewOfFile(section: Handle, rights: u32, from_high: u32, from: u32, size: usize) -> *mut c_void;
    pub fn FlushViewOfFile(at: *const c_void, size: usize) -> i32;
    pub fn CreateToolhelp32Snapshot(what: u32, id: u32) -> Handle;
    pub fn Process32FirstW(h: Handle, to: *mut ProcessEntry) -> i32;
    pub fn Process32NextW(h: Handle, to: *mut ProcessEntry) -> i32;
    pub fn LoadLibraryExW(name: *const u16, file: Handle, flags: u32) -> Handle;
    pub fn GetProcAddress(library: Handle, name: *const u8) -> *const c_void;
    pub fn OpenProcess(access: u32, inherit: i32, id: u32) -> Handle;
    pub fn GetExitCodeProcess(h: Handle, code: *mut u32) -> i32;
    pub fn GetProcessTimes(h: Handle, created: *mut u64, ended: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
    pub fn FlushProcessWriteBuffers();
    pub fn GetCurrentProcessorNumber() -> u32;
    pub fn GetTickCount64() -> u64;
    pub fn GetLogicalDrives() -> u32;
    pub fn ExitProcess(code: u32) -> !;
    pub fn GetCurrentThreadId() -> u32;
    pub fn GetModuleHandleW(name: *const u16) -> Handle;
    pub fn TlsAlloc() -> u32;
    pub fn TlsFree(i: u32) -> i32;
    pub fn GetConsoleCP() -> u32;
    pub fn SetStdHandle(which: u32, h: Handle) -> i32;
    pub fn CreatePipe(reads: *mut Handle, writes: *mut Handle, sec: *const c_void, size: u32) -> i32;
    pub fn CreateProcessW(exe: *const u16, line: *mut u16, sec: *const c_void, thread_sec: *const c_void, inherits: i32, flags: u32, env: *const u16, folder: *const u16, how: *const StartupInfo, made: *mut ProcessInfo) -> i32;
    pub fn TerminateProcess(h: Handle, code: u32) -> i32;
    pub fn CreateJobObjectW(sec: *const c_void, name: *const u16) -> Handle;
    pub fn SetInformationJobObject(job: Handle, what: i32, from: *const c_void, size: u32) -> i32;
    pub fn AssignProcessToJobObject(job: Handle, process: Handle) -> i32;
    pub fn VirtualQueryEx(process: Handle, at: *const c_void, to: *mut MemoryInfo, size: usize) -> usize;
    pub fn VirtualProtectEx(process: Handle, at: *mut c_void, size: usize, protect: u32, old: *mut u32) -> i32;
    pub fn ReadProcessMemory(process: Handle, at: *const c_void, to: *mut c_void, size: usize, done: *mut usize) -> i32;
    pub fn TlsSetValue(i: u32, v: *mut c_void) -> i32;
    pub fn TlsGetValue(i: u32) -> *mut c_void;
    pub fn AddVectoredExceptionHandler(first: u32, run: unsafe extern "system" fn(*mut ExceptionPointers) -> i32) -> *mut c_void;
}

#[repr(C)]
pub struct ExceptionPointers { pub record: *mut u32, pub context: *mut u8 }

#[link(name = "kernelbase", kind = "raw-dylib")]
unsafe extern "system" {
    pub fn VirtualAlloc2(process: Handle, at: *mut c_void, size: usize, kind: u32, protect: u32, more: *const c_void, count: u32) -> *mut c_void;
    pub fn MapViewOfFile3(section: Handle, process: Handle, at: *mut c_void, from: u64, size: usize, kind: u32, protect: u32, more: *const c_void, count: u32) -> *mut c_void;
    pub fn UnmapViewOfFile2(process: Handle, at: *const c_void, flags: u32) -> i32;
}

#[link(name = "synchronization")]
unsafe extern "system" {
    pub fn WaitOnAddress(at: *const u32, expected: *const u32, size: usize, ms: u32) -> i32;
    pub fn WakeByAddressSingle(at: *const u32);
    pub fn WakeByAddressAll(at: *const u32);
}

#[link(name = "bcrypt")]
unsafe extern "system" {
    pub fn BCryptGenRandom(algorithm: Handle, buf: *mut u8, len: u32, flags: u32) -> i32;
    pub fn BCryptHash(algorithm: usize, secret: *const u8, secret_size: u32, from: *const u8, size: u32, to: *mut u8, to_size: u32) -> i32;
}

#[link(name = "ws2_32")]
unsafe extern "system" {
    pub fn WSAStartup(version: u16, data: *mut u8) -> i32;
    pub fn WSAGetLastError() -> i32;
    pub fn WSASocketW(family: i32, kind: i32, protocol: i32, info: *const c_void, group: u32, flags: u32) -> usize;
    pub fn WSADuplicateSocketW(s: usize, process: u32, info: *mut u8) -> i32;
    pub fn closesocket(s: usize) -> i32;
    pub fn connect(s: usize, to: *const u8, len: i32) -> i32;
    pub fn bind(s: usize, to: *const u8, len: i32) -> i32;
    pub fn listen(s: usize, backlog: i32) -> i32;
    pub fn accept(s: usize, from: *mut u8, len: *mut i32) -> usize;
    pub fn shutdown(s: usize, how: i32) -> i32;
    pub fn getsockname(s: usize, name: *mut u8, len: *mut i32) -> i32;
    pub fn getpeername(s: usize, name: *mut u8, len: *mut i32) -> i32;
    pub fn setsockopt(s: usize, level: i32, name: i32, value: *const u8, len: i32) -> i32;
    pub fn getsockopt(s: usize, level: i32, name: i32, value: *mut u8, len: *mut i32) -> i32;
    pub fn ioctlsocket(s: usize, command: i32, value: *mut u32) -> i32;
    pub fn WSASendTo(s: usize, bufs: *const WsaBuf, n: u32, sent: *mut u32, flags: u32, to: *const u8, len: i32, o: *const c_void, f: *const c_void) -> i32;
    pub fn WSARecvFrom(s: usize, bufs: *const WsaBuf, n: u32, got: *mut u32, flags: *mut u32, from: *mut u8, len: *mut i32, o: *const c_void, f: *const c_void) -> i32;
    pub fn WSAIoctl(s: usize, what: u32, from: *const c_void, size: u32, to: *mut c_void, room: u32, done: *mut u32, o: *const c_void, f: *const c_void) -> i32;
}

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    pub fn NtCreateFile(h: *mut Handle, access: u32, about: *const ObjectAttributes, status: *mut [usize; 2], size: *const i64, attributes: u32, share: u32, how: u32, options: u32, more: *const c_void, count: u32) -> i32;
    pub fn NtDeviceIoControlFile(h: Handle, event: Handle, run: usize, with: usize, status: *mut [usize; 2], what: u32, from: *const c_void, size: u32, to: *mut c_void, room: u32) -> i32;
    pub fn NtCancelIoFileEx(h: Handle, which: *const [usize; 2], status: *mut [usize; 2]) -> i32;
    pub fn NtQuerySystemInformation(what: u32, to: *mut c_void, size: u32, done: *mut u32) -> i32;
    pub fn NtQueryInformationProcess(h: Handle, what: u32, to: *mut c_void, size: u32, done: *mut u32) -> i32;
    pub fn NtQuerySemaphore(h: Handle, what: u32, to: *mut c_void, size: u32, done: *mut u32) -> i32;
    pub fn NtQueryInformationFile(h: Handle, status: *mut [u64; 2], to: *mut c_void, size: u32, what: u32) -> i32;
    pub fn NtSetInformationFile(h: Handle, status: *mut [u64; 2], from: *const c_void, size: u32, what: u32) -> i32;
    pub fn NtSetEaFile(h: Handle, status: *mut [u64; 2], from: *const c_void, size: u32) -> i32;
}

#[link(name = "iphlpapi", kind = "raw-dylib")]
unsafe extern "system" {
    pub fn GetAdaptersAddresses(family: u32, flags: u32, zero: *const c_void, to: *mut c_void, size: *mut u32) -> u32;
}

#[link(name = "advapi32")]
unsafe extern "system" {
    pub fn RegGetValueW(key: isize, path: *const u16, name: *const u16, flags: u32, kind: *mut u32, to: *mut c_void, size: *mut u32) -> i32;
}

/// A text as Windows wants it.
pub fn wide(text: &str) -> Vec<u16> { text.encode_utf16().filter(|&c| c != 0).chain([0]).collect() }
