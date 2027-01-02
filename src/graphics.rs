//! The graphics cards, as Linux's `/dev/dxg`.
//!
//! Windows brings Linux versions of Direct3D, and the makers' drivers bring Linux versions of theirs and of CUDA. All of
//! that is for WSL, where a device of Linux's kernel hands every call to Windows outside. Here there is no outside: each
//! of its calls has a function in Windows, and both take the same structure, field by field. So most calls go straight on.
//! What differs is that Linux has numbers of files where Windows has handles.

use crate::calls::{get, put};
use crate::events::{self, IN, OUT, Object, Turn};
use crate::files::{self, Open, Receiver, What};
use crate::shared::Pass;
use crate::steps::{Result, digest, make_folder, remove};
use crate::win::*;
use crate::{setup, tree};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};

pub const NAME: &str = "/dev/dxg";

/// Windows' functions, each at the number of its call. They all begin with `D3DKMT`.
const FUNCTIONS: [&str; 0x4a] = [
    "", "OpenAdapterFromLuid", "CreateDevice", "", "CreateContextVirtual", "DestroyContext", "CreateAllocation2", "CreatePagingQueue",
    "ReserveGpuVirtualAddress", "QueryAdapterInfo", "QueryVideoMemoryInfo", "MakeResident", "MapGpuVirtualAddress", "Escape", "GetDeviceState", "SubmitCommand",
    "CreateSynchronizationObject2", "SignalSynchronizationObject2", "WaitForSynchronizationObject2", "DestroyAllocation2", "EnumAdapters2", "CloseAdapter", "ChangeVideoMemoryReservation", "",
    "CreateHwQueue", "DestroyDevice", "", "DestroyHwQueue", "DestroyPagingQueue", "DestroySynchronizationObject", "Evict", "FlushHeapTransitions",
    "FreeGpuVirtualAddress", "GetContextInProcessSchedulingPriority", "GetContextSchedulingPriority", "", "InvalidateCache", "Lock2", "MarkDeviceAsError", "OfferAllocations",
    "", "", "QueryAllocationResidency", "", "ReclaimAllocations2", "", "SetAllocationPriority", "SetContextInProcessSchedulingPriority",
    "SetContextSchedulingPriority", "SignalSynchronizationObjectFromCpu", "SignalSynchronizationObjectFromGpu", "SignalSynchronizationObjectFromGpu2", "SubmitCommandToHwQueue", "SubmitSignalSyncObjectsToHwQueue", "SubmitWaitForSyncObjectsToHwQueue", "Unlock2",
    "UpdateAllocationProperty", "UpdateGpuVirtualAddress", "WaitForSynchronizationObjectFromCpu", "WaitForSynchronizationObjectFromGpu", "GetAllocationPriority", "QueryClockCalibration", "EnumAdapters3", "ShareObjects",
    "OpenSyncObjectFromNtHandle2", "QueryResourceInfoFromNtHandle", "OpenResourceFromNtHandle", "QueryStatistics", "", "", "", "",
    "EnumProcesses", "IsFeatureEnabled",
];

const ASK: usize = 0x09;
const CREATE_SYNC: usize = 0x10;
const SIGNAL: usize = 0x11;
const DESTROY_SYNC: usize = 0x1d;
const SIGNAL_FROM_GPU: usize = 0x33;
const WAIT: usize = 0x3a;
const SHARE: usize = 0x3f;
const OPEN_SYNC: usize = 0x40;
const ASK_RESOURCE: usize = 0x41;
const OPEN_RESOURCE: usize = 0x42;

/// Windows' function for a call, or 0.
fn function(call: usize) -> usize {
    static FOUND: OnceLock<[usize; FUNCTIONS.len()]> = OnceLock::new();
    const ONLY_FROM_WINDOWS: u32 = 0x800;
    FOUND.get_or_init(|| {
        let library = unsafe { LoadLibraryExW("gdi32.dll\0".encode_utf16().collect::<Vec<_>>().as_ptr(), 0, ONLY_FROM_WINDOWS) };
        FUNCTIONS.map(|name| if name.is_empty() || library == 0 { 0 } else { unsafe { GetProcAddress(library, format!("D3DKMT{name}\0").as_ptr()) as usize } })
    })[call]
}

/// Linux's device passes good answers on as they are, and has an error of Linux's for some bad ones.
fn answer(status: i32) -> i64 {
    match status as u32 {
        0..0x8000_0000 => status as i64,
        0xc000_0035 => -17,
        0xc000_0017 => -12,
        0xc000_0033 | 0xc000_0034 => -2,
        0xc000_0023 => -75,
        0xc000_02b6 => -19,
        0xc000_0022 => -13,
        0xc000_00bb | 0xc000_0002 => -1,
        0xc000_001d => -95,
        0xc000_0008 => -9,
        0xc01e_0102 => -115,
        0xc000_0024 => -91,
        _ => -22,
    }
}

const NOT_SUPPORTED: i64 = -1;
const EBADF: i64 = -9;

unsafe fn pass_on(call: usize, to: u64) -> i64 {
    let function = function(call);
    if function == 0 { return NOT_SUPPORTED; }
    answer(unsafe { std::mem::transmute::<usize, unsafe extern "system" fn(*mut c_void) -> i32>(function)(to as *mut c_void) })
}

/// The `ioctl`s of the device.
pub unsafe fn control(request: u64, to: u64) -> i64 {
    const NO_SUCH_CALL: i64 = -25;
    let call = (request & 0xff) as usize;
    if request >> 8 & 0xff != 0x47 || call >= FUNCTIONS.len() || FUNCTIONS[call].is_empty() { return NO_SUCH_CALL; }
    unsafe {
        match call {
            WAIT => wait(to),
            ASK if get::<u32>(to + 4) == DRIVER_NAME => name_driver(to),
            CREATE_SYNC if get::<u32>(to + 8) == TELLS => create_teller(to),
            DESTROY_SYNC => { let sync = get::<u32>(to); let result = pass_on(call, to); if result >= 0 { TELLERS.lock().unwrap().retain(|t| t.0 != sync); } result }
            SIGNAL if get::<u32>(to + 136) & SETS_EVENT != 0 => tell_once(call, to, to + 400),
            SIGNAL_FROM_GPU if get::<u32>(to + 16) & SETS_EVENT != 0 => tell_once(call, to, to + 32),
            SHARE => share(to),
            OPEN_SYNC => with_handle(call, to, to),
            ASK_RESOURCE | OPEN_RESOURCE => with_handle(call, to, to + 8),
            _ => pass_on(call, to),
        }
    }
}

/// The question for the name of the driver's own library.
const DRIVER_NAME: u32 = 1;
/// How long a path may be in most of Windows' structures.
const PATH: usize = 260;

/// A card's `QueryAdapterInfo`.
#[repr(C)]
struct Question { card: u32, kind: u32, answer: u64, size: u32 }

/// Asks for one of the values that a driver noted in the registry.
#[repr(C)]
struct Noted { place: u32, flags: u32, name: [u16; PATH], kind: u32, card: u32, size: u32, status: u32, text: [u16; PATH] }

/// Windows would name its own driver, a `.dll`.
unsafe fn name_driver(to: u64) -> i64 {
    unsafe {
        let question = &*(to as *const Question);
        if (question.size as usize) < 4 + 2 * PATH { return -22; }
        match linux_driver(question.card) { Ok(name) => { put(question.answer + 4, name); 0 } Err(error) => error }
    }
}

/// Where a card's driver for Linux programs is, which only WSL gets to hear of otherwise.
fn linux_driver(card: u32) -> std::result::Result<[u16; PATH], i64> {
    const IN_REGISTRY: u32 = 48;
    const OF_CARD: u32 = 1;
    const TEXTS: u32 = 7;
    const NOT_THERE: i64 = -2;
    let mut noted = Noted { place: OF_CARD, flags: 0, name: [0; PATH], kind: TEXTS, card: 0, size: 0, status: 0, text: [0; PATH] };
    for (to, from) in noted.name.iter_mut().zip("UserModeDriverNameWsl".encode_utf16()) { *to = from; }
    let ask = Question { card, kind: IN_REGISTRY, answer: (&raw mut noted) as u64, size: size_of::<Noted>() as u32 };
    let result = unsafe { pass_on(ASK, (&raw const ask) as u64) };
    if result < 0 { return Err(result); }
    if noted.status != 0 || noted.text[0] == 0 { return Err(NOT_THERE); }
    noted.text[PATH - 1] = 0;
    Ok(noted.text)
}

/// The names of the graphics cards, and whether their drivers have a part for Linux programs.
fn cards() -> Vec<(String, bool)> {
    const LIST: usize = 0x14;
    const CLOSE: usize = 0x15;
    const KIND: u32 = 15;
    const ONLY_SOFTWARE: u32 = 4;
    const TEXTS: u32 = 8;
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Card { number: u32, place: [u32; 2], screens: u32, moves: u32 }
    let mut all = [Card::default(); 64];
    let list = [all.len() as u64, all.as_mut_ptr() as u64];
    if unsafe { pass_on(LIST, list.as_ptr() as u64) } < 0 { return vec![]; }
    let mut found = vec![];
    for card in &all[..(list[0] as u32 as usize).min(all.len())] {
        let (mut kind, mut texts) = (0u32, [[0u16; PATH]; 4]);
        let ask = |kind, answer, size| { let ask = Question { card: card.number, kind, answer, size }; unsafe { pass_on(ASK, (&raw const ask) as u64) } };
        ask(KIND, (&raw mut kind) as u64, 4);
        ask(TEXTS, texts.as_mut_ptr() as u64, size_of_val(&texts) as u32);
        let name = String::from_utf16_lossy(texts[0].split(|&c| c == 0).next().unwrap_or_default());
        if kind & ONLY_SOFTWARE == 0 && !name.is_empty() && !found.iter().any(|(other, _)| *other == name) { found.push((name, linux_driver(card.number).is_ok())); }
        unsafe { pass_on(CLOSE, (&raw const card.number) as u64) };
    }
    found
}

/// Where WSL has these libraries too, so some programs look there.
const LIBRARIES: &str = "usr/lib/wsl/lib";

/// Whether programs in this Linux system can use the cards.
pub fn is_connected(tree: &str) -> bool { Path::new(tree).join(LIBRARIES).join("libd3d12.so").symlink_metadata().is_ok() }

/// Microsoft's own libraries come with WSL. Who doesn't have that gets them out of an older package of it: these two
/// parts of the file hold them, and nothing else has to be downloaded.
const PACKAGE: &str = "https://github.com/microsoft/WSL/releases/download/1.3.17/Microsoft.WSL_1.3.17.0_x64_ARM64.msixbundle";
const PARTS: [&str; 2] = ["176022936-177952816", "314071406-314349531"];
const OWN: [(&str, &str); 3] = [
    ("libd3d12.so", "798f0f238731912f0decea9df43ca98c4d9f30213eaf7b2a16eea25441307181"),
    ("libd3d12core.so", "a6219560ce47c1f38b754dedd72036b060caf6fa729c7ceabdf3c493cadce965"),
    ("libdxcore.so", "d5af693582084b0dd197cf66396b7c034778d2d995e5e1ca56b2d2fe87c260c7"),
];

/// These want to hear when a thread ends, and forget to take that back when a program unloads them. Then the thread's end
/// would be the program's too, as it is in WSL. So they stay where they are.
pub fn is_called_late(library: &str) -> bool { OWN.iter().any(|(name, _)| *name == library) }

fn download_own(to: &Path) -> Result<()> {
    println!("Downloading Microsoft's three libraries for this, which are 2 MB of {PACKAGE}");
    let place = to.join("parts");
    remove(&place)?;
    make_folder(&place)?;
    let mut all = vec![];
    for part in PARTS {
        let got = setup::windows_own("curl.exe").args(["--fail", "--silent", "--show-error", "--location", "--retry", "3", "--ssl-revoke-best-effort", "--range", part, PACKAGE])
            .stderr(Stdio::inherit()).output().map_err(|e| format!("curl.exe, which comes with Windows, can't run: {e}"))?;
        if !got.status.success() { return Err("the download stopped. Run this again".into()); }
        all.extend(got.stdout);
    }
    let archive = place.join("three.zip");
    std::fs::write(&archive, all).map_err(|e| format!("{}: {e}", archive.display()))?;
    // It complains that the archive has no end. Whether the files are right shows below.
    let _ = setup::windows_own("tar.exe").arg("-xf").arg(&archive).arg("-C").arg(&place).stderr(Stdio::null()).status();
    for (name, sign) in OWN {
        let from = place.join("lib").join(name);
        let file = std::fs::read(&from).map_err(|e| format!("{}: {e}", from.display()))?;
        if digest(&file)? != sign { return Err(format!("{name} isn't the file that this version needs, or it's damaged: its SHA-256 should be {sign}")); }
        std::fs::write(to.join(name), file).map_err(|e| format!("{name}: {e}"))?;
    }
    remove(&place)
}

/// Mesa's driver for the cards waits for itself in some versions, until somebody ends the program. Ubuntu 26.04 has one of
/// them, and also an older one that is right. So `apt` takes this one only if there is no other, or a later one.
const NOT_THIS_MESA: &str = "\
Explanation: The driver for graphics cards locks itself out in this version. Mesa repaired it in 26.2.6.
Package: src:mesa
Pin: version 26.2.4*
Pin-Priority: 1
";
const REPLACE_MESA: &str = r#"
installed=$(dpkg-query -W -f '${source:Package} ${Version} ${binary:Package}\n' | sed -n 's/^mesa 26\.2\.4.* //p')
[ "$installed" ] || exit 0
apt-get update -qq
set --
for name in $installed; do
    version=$(apt-cache madison "$name" | awk '$3 !~ /^26\.2\.4/ { print $3; exit }')
    [ "$version" ] && set -- "$@" "$name=$version"
done
[ $# != 0 ] || exit 1
echo "Replacing Mesa 26.2.4, whose driver for graphics cards locks itself out, with $version"
DEBIAN_FRONTEND=noninteractive apt-get install -qq --allow-downgrades "$@" > /dev/null"#;

/// Lets the programs of a Linux system find the makers' drivers and Microsoft's libraries, as WSL does.
pub fn connect(folder: Option<&str>) -> Result<()> {
    let tree = match folder { Some(folder) => PathBuf::from(folder), None => setup::tree_folder("ubuntu").ok_or("there is no folder for it")? };
    if !tree.join("etc").is_dir() || !tree::enter(&tree) { return Err(format!("there is no Linux system in {}. `rattle-win setup ubuntu` downloads one", tree.display())); }
    if !tree.join("usr/lib/x86_64-linux-gnu/libc.so.6").is_file() && !tree.join("usr/lib64/libc.so.6").is_file() {
        return Err(format!("the makers' drivers need the C library of systems like Ubuntu, and {} has another one. `rattle-win setup ubuntu` downloads a system that has it", tree.display()));
    }
    let cards = cards();
    if !cards.iter().any(|card| card.1) { return Err("no graphics card here has a driver with a part for Linux programs. A newer driver from the card's maker may have one".into()); }

    let to = tree.join(LIBRARIES);
    make_folder(&to)?;
    // Links from before may lead nowhere by now. Each is deleted itself, and not what it leads to.
    for old in std::fs::read_dir(&to).map_err(|e| format!("{}: {e}", to.display()))?.flatten() { let _ = std::fs::remove_file(old.path()); }
    let link = |target: &Path, place: &Path| tree::make_link(&files::linux_name(&target.to_string_lossy()), &place.to_string_lossy()).map_err(|e| format!("{}: {}", place.display(), std::io::Error::from_raw_os_error(e as i32)));
    let windows = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into()));
    let programs = PathBuf::from(std::env::var_os("ProgramFiles").unwrap_or_else(|| "C:\\Program Files".into()));
    for from in [programs.join("WSL\\lib"), windows.join("System32\\lxss\\lib")] {
        for file in std::fs::read_dir(from).into_iter().flatten().flatten() {
            let place = to.join(file.file_name());
            if place.symlink_metadata().is_err() { link(&file.path(), &place)?; }
        }
    }
    if !OWN.iter().all(|(name, _)| to.join(name).symlink_metadata().is_ok()) { download_own(&to)?; }
    let drivers = to.with_file_name("drivers");
    let _ = std::fs::remove_file(&drivers);
    link(&windows.join("System32\\DriverStore\\FileRepository"), &drivers)?;

    let list = tree.join("etc/ld.so.conf.d");
    make_folder(&list)?;
    std::fs::write(list.join("ld.wsl.conf"), format!("/{LIBRARIES}\n")).map_err(|e| format!("{}: {e}", list.display()))?;
    let this = std::env::current_exe().map_err(|e| e.to_string())?;
    let run = |args: &[&str]| { let mut run = Command::new(&this); run.arg("in").arg(&tree).args(args).env_remove(tree::VARIABLE); run };
    // It complains that some of them aren't links, which doesn't matter.
    if !run(&["ldconfig"]).stderr(Stdio::null()).status().is_ok_and(|s| s.success()) { return Err("`ldconfig` couldn't enter the libraries in the system's list".into()); }

    let choices = tree.join("etc/apt/preferences.d");
    if choices.is_dir() {
        std::fs::write(choices.join("mesa-on-windows"), NOT_THIS_MESA).map_err(|e| format!("{}: {e}", choices.display()))?;
        if !run(&["sh", "-c", REPLACE_MESA]).status().is_ok_and(|s| s.success()) { println!("Mesa 26.2.4 is installed there, whose driver for graphics cards locks itself out, and replacing it didn't work. So programs that draw may hang"); }
    }

    for (name, is_ready) in cards { println!("{name}: {}", if is_ready { "ready" } else { "its driver has no part for Linux programs" }); }
    println!("Programs in there draw with OpenGL on a card now, and CUDA and PyTorch find one from NVIDIA.\nMESA_D3D12_DEFAULT_ADAPTER_NAME=NVIDIA, or a part of another name, picks the card for OpenGL.");
    Ok(())
}

/// The kind of object that sets an event whenever it is signalled.
const TELLS: u32 = 4;
/// The flag of a signal that sets an event, and not an object.
const SETS_EVENT: u32 = 2;

fn new_event() -> Handle { unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) } }

/// Adds one to the counter of an `eventfd`.
fn count(open: &Open) { if let What::Object(object) = &open.what { object.write(&1u64.to_le_bytes()); } }

/// An event of Windows' that counts an `eventfd` up when it's set.
struct Teller { event: Handle, wait: Handle, open: *const Open }
unsafe impl Send for Teller {}

unsafe extern "system" fn tells(open: *mut c_void, _timed_out: u8) { count(unsafe { &*open.cast::<Open>() }); }

impl Teller {
    fn new(open: Open) -> Option<Teller> {
        let (event, open, mut wait) = (new_event(), Box::into_raw(Box::new(open)).cast_const(), 0);
        let teller = Teller { event, wait: unsafe { if RegisterWaitForSingleObject(&mut wait, event, tells, open.cast_mut().cast(), u32::MAX, 0) == 0 { 0 } else { wait } }, open };
        (teller.wait != 0).then_some(teller)
    }
}

impl Drop for Teller {
    fn drop(&mut self) {
        // This waits for a call of `tells` that runs just now.
        unsafe { if self.wait != 0 { UnregisterWaitEx(self.wait, INVALID); } CloseHandle(self.event); drop(Box::from_raw(self.open.cast_mut())); }
    }
}

/// The objects that tell, by their number.
static TELLERS: Mutex<Vec<(u32, Teller)>> = Mutex::new(vec![]);

unsafe fn create_teller(to: u64) -> i64 {
    const EVENT: u64 = 16;
    const NUMBER: u64 = 88;
    unsafe {
        let number = get::<u64>(to + EVENT);
        let Some(open) = files::find(number) else { return EBADF };
        let Some(teller) = Teller::new(open) else { return -12 };
        put(to + EVENT, teller.event as u64);
        let result = pass_on(CREATE_SYNC, to);
        put(to + EVENT, number);
        if result >= 0 { TELLERS.lock().unwrap().push((get(to + NUMBER), teller)); }
        result
    }
}

/// An event that counts an `eventfd` up once, when it's set for the first time.
fn once(open: Open) -> Option<(Handle, *mut Once)> {
    const ONCE: u32 = 8;
    let event = new_event();
    let once = Box::into_raw(Box::new(Once { event, wait: 0.into(), open }));
    unsafe {
        let mut wait = 0;
        // The event can't be set before the caller gets it, so nobody frees this earlier.
        if RegisterWaitForSingleObject(&mut wait, event, tells_once, once.cast(), u32::MAX, ONCE) == 0 { CloseHandle(event); drop(Box::from_raw(once)); return None; }
        (*once).wait.store(wait, std::sync::atomic::Ordering::SeqCst);
    }
    Some((event, once))
}

struct Once { event: Handle, wait: std::sync::atomic::AtomicIsize, open: Open }

unsafe extern "system" fn tells_once(once: *mut c_void, _timed_out: u8) {
    unsafe {
        let once = Box::from_raw(once.cast::<Once>());
        count(&once.open);
        UnregisterWaitEx(once.wait.load(std::sync::atomic::Ordering::SeqCst), 0);
        CloseHandle(once.event);
    }
}

/// A call with the number of an `eventfd` at `place`, which Windows is to set once.
unsafe fn tell_once(call: usize, to: u64, place: u64) -> i64 {
    unsafe {
        let number = get::<u64>(place);
        let Some(open) = files::find(number) else { return EBADF };
        let Some((event, once)) = once(open) else { return -12 };
        put(place, event as u64);
        let result = pass_on(call, to);
        put(place, number);
        if result < 0 {
            let once = Box::from_raw(once);
            UnregisterWaitEx(once.wait.load(std::sync::atomic::Ordering::SeqCst), INVALID);
            CloseHandle(once.event);
        }
        result
    }
}

/// Waits until the card is done with something. A signal may end that early, so Windows never waits by itself here.
unsafe fn wait(to: u64) -> i64 {
    const EVENT: u64 = 24;
    unsafe {
        if get::<u64>(to + EVENT) != 0 { return tell_once(WAIT, to, to + EVENT); }
        let event = new_event();
        put(to + EVENT, event as u64);
        let result = pass_on(WAIT, to);
        put(to + EVENT, 0u64);
        let result = if result < 0 || events::wait_for_event(event) { result } else { crate::signals::RESTARTS };
        CloseHandle(event);
        result
    }
}

/// Something on a card that several processes use, such as a picture.
struct Shared(Handle);

impl Drop for Shared { fn drop(&mut self) { unsafe { CloseHandle(self.0) }; } }

impl Object for Shared {
    fn ready(&self) -> u32 { IN | OUT }
    fn turn(&self) -> &Turn { &NEVER }
    fn news(&self) -> [u32; 2] { [0; 2] }
    fn handle(&self) -> Option<Handle> { Some(self.0) }
    fn give(&self, to: &Receiver) -> Option<(u8, Vec<u8>)> {
        const SAME_RIGHTS: u32 = 2;
        let (mut its, mut rest) = (0, vec![]);
        if unsafe { DuplicateHandle(GetCurrentProcess(), self.0, to.handle, &mut its, 0, 0, SAME_RIGHTS) } == 0 { return None; }
        (its as u64).put(&mut rest);
        Some((events::ON_CARD, rest))
    }
}

pub fn receive(from: &mut &[u8]) -> Box<dyn Object> { Box::new(Shared(u64::take(from) as Handle)) }

static NEVER: Turn = Turn::new();

unsafe fn share(to: u64) -> i64 {
    const CLOSES: bool = true;
    let function = function(SHARE);
    if function == 0 { return NOT_SUPPORTED; }
    unsafe {
        let [count, _] = get::<[u32; 2]>(to);
        let [objects, _rights_of_others] = get::<[u64; 2]>(to + 8);
        let (rights, place, mut handle) = (get::<u32>(to + 24), get::<u64>(to + 32), 0);
        let nobody = ObjectAttributes { length: size_of::<ObjectAttributes>() as u32, root: 0, name: std::ptr::null(), attributes: 0, security: [0; 2] };
        let run: unsafe extern "system" fn(u32, u64, *const ObjectAttributes, u32, *mut Handle) -> i32 = std::mem::transmute(function);
        let result = answer(run(count, objects, &nobody, rights, &mut handle));
        if result < 0 { return result; }
        let number = files::add(What::Object(Box::new(Shared(handle))), 2, CLOSES);
        if number < 0 { return number; }
        put(place, number as u64);
        result
    }
}

/// A call with the number of something shared at `place`.
unsafe fn with_handle(call: usize, to: u64, place: u64) -> i64 {
    unsafe {
        let number = get::<u64>(place);
        let Some(handle) = files::find(number).and_then(|open| open.object()?.handle()) else { return EBADF };
        put(place, handle as u64);
        let result = pass_on(call, to);
        put(place, number);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_has_every_function() {
        let missing: Vec<_> = (0..FUNCTIONS.len()).filter(|&call| !FUNCTIONS[call].is_empty() && function(call) == 0).map(|call| FUNCTIONS[call]).collect();
        assert!(missing.iter().all(|name| ["EnumProcesses", "IsFeatureEnabled"].contains(name)), "{missing:?}");
    }
}
