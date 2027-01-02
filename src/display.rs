//! Windows for Linux programs. They draw into memory that they share, and tell a display server about it through a local
//! socket, as Wayland has it. Here that server is a thread in the program itself. It shows each of the program's
//! windows as one of Windows' own, and tells the program about its mouse, its keys and its clipboard.
//!
//! Every connection has a server of its own. Programs meet each other only where Windows lets them meet, such as in the
//! clipboard.

mod desk;
mod exchange;
mod keys;
pub mod older;
mod picture;
mod seat;
mod surface;
mod text;
mod window;
mod wire;

use crate::events::{Waits, AGAIN, Object};
use crate::files::{Open, Parcel};
use crate::pipes::{self, About, Kind, Paired};
use crate::tree;
use crate::win::*;
use desk::*;
use picture::{Buffer, Content, Form, Picture, Pool, Rect, Region};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, mpsc};
use surface::{Id, Surface};
use window::{Icon, Positioner, Shown};
use wire::{Arg::*, Out, Request};

/// The folder for what programs only need while they run, and the socket in there.
pub const FOLDER: &str = "/run/user/0";
pub const SOCKET: &str = "wayland-0";

/// Whether this is where programs find the display.
pub fn is_at(name: &[u8]) -> bool { std::str::from_utf8(name).ok().and_then(|name| name.strip_prefix(FOLDER)).is_some_and(|rest| rest.trim_start_matches('/') == SOCKET) }

/// Makes the folder for such things, if there is none yet.
pub fn is_possible() -> bool {
    let Ok(folder) = crate::files::resolve(FOLDER) else { return false };
    folder.is_dir() || std::fs::create_dir_all(&folder).is_ok()
}

/// Takes a connection, and returns the program's end of it.
pub fn welcome(kind: Kind, about: About, name: &[u8]) -> Paired {
    let (own, its) = pipes::pair_of(kind, [about, About { who: pipes::who(), name: name.to_vec() }]);
    let _ = std::thread::Builder::new().name("display".into()).spawn(move || serve(its));
    own
}

/// What a program can have from a display, and the newest version of it that this one knows.
const GLOBALS: [(&str, u32); 25] = [
    ("wl_compositor", 6), ("wl_subcompositor", 1), ("wl_shm", 1), ("wl_seat", 8), ("wl_data_device_manager", 3), ("xdg_wm_base", 6),
    ("zxdg_decoration_manager_v1", 1), ("org_kde_kwin_server_decoration_manager", 1), ("wp_viewporter", 1), ("wp_fractional_scale_manager_v1", 1),
    ("zxdg_output_manager_v1", 3), ("wp_cursor_shape_manager_v1", 2), ("xdg_activation_v1", 1), ("zwp_text_input_manager_v3", 1),
    ("zwp_relative_pointer_manager_v1", 1), ("zwp_pointer_constraints_v1", 1), ("zwp_idle_inhibit_manager_v1", 1), ("wp_presentation", 1),
    ("wp_single_pixel_buffer_manager_v1", 1), ("zwp_primary_selection_device_manager_v1", 1), ("xdg_toplevel_icon_manager_v1", 1), ("xdg_system_bell_v1", 1), ("xdg_wm_dialog_v1", 1),
    ("zxdg_exporter_v2", 1), ("zxdg_importer_v2", 1),
];
/// The screens' numbers come after those.
const FIRST_SCREEN: u32 = 100;

/// What an object of the program is. The numbers of surfaces tell those that are about one.
pub enum Thing {
    Display, Registry, Callback, Compositor, Region(Region), Surface, Parts, Part(Id),
    Memory, Pool(Rc<Pool>), Buffer(Rc<Buffer>), Dots, Screen(usize), ScreenMore, ScreenInfo,
    Seat, Pointer, Keyboard, Shapes, Shape, Relatives, Relative, Holds, Hold,
    Base, Positioner(Positioner), Xdg(Id), Top(Id), Menu(Id), Frames, Frame(Id), OldFrames, OldFrame(Id), Dialogs, Dialog,
    Exports, Export, Imports, Import(String), Views, View(Id), Fractions, Fraction(Id), Times, Awake, AwakeFor, Starts, Start, Bell, Icons, Icon(Icon),
    Exchange { is_primary: bool }, Device { is_primary: bool }, Source { is_primary: bool }, Offer { is_primary: bool },
    Texts, Text,
}

pub struct Screen { handle: Handle, all: Rect, work: Rect, scale: f64, rate: u32, name: String, is_first: bool }

pub struct Display {
    out: Out,
    things: HashMap<Id, (Thing, u32)>,
    surfaces: HashMap<Id, Surface>,
    windows: HashMap<Id, Shown>,
    /// The open menus, the last one on top.
    menus: Vec<Id>,
    screens: Vec<Screen>,
    /// What a dot of the program is on the screen where new windows appear.
    scale: f64,
    serial: u32,
    cursor: Handle,
    /// Whether the program can talk about who draws the frames of its windows.
    knows_frames: bool,
    seat: seat::Seat,
    exchange: exchange::Exchange,
    text: text::Text,
    beats: mpsc::Sender<()>,
    is_beating: bool,
    bytes: Vec<u8>,
    files: VecDeque<Open>,
    hub: Window,
    is_over: bool,
}

// The thread

enum Arrived { Bytes(Vec<u8>, Vec<Open>), End }

/// What the other threads tell this one, through a window that nobody sees.
const ARRIVED: u32 = 0x8001;
const BEAT: u32 = 0x8002;
const FETCHED: u32 = 0x8003;
const WM_TIMER: u32 = 0x113;
const SLOW_BEAT: usize = 1;
const GATHERED: usize = 2;

thread_local! {
    static DISPLAY: RefCell<Option<Display>> = const { RefCell::new(None) };
    static HAPPENED: RefCell<VecDeque<(Window, u32, usize, isize)>> = const { RefCell::new(VecDeque::new()) };
    static ARRIVALS: RefCell<Option<(mpsc::Receiver<Arrived>, Arc<AtomicBool>)>> = const { RefCell::new(None) };
}

/// Something happened to a window. It may wait until this thread is done with what it does now.
fn happened(window: Window, what: u32, w: usize, l: isize) {
    HAPPENED.with_borrow_mut(|all| all.push_back((window, what, w, l)));
    take_turn();
}

fn take_turn() {
    DISPLAY.with(|display| {
        let Ok(mut display) = display.try_borrow_mut() else { return };
        while let Some((window, what, w, l)) = HAPPENED.with_borrow_mut(VecDeque::pop_front) {
            let Some(display) = display.as_mut() else { continue };
            if !display.is_over { display.happened(window, what, w, l); }
        }
        if let Some(display) = display.as_mut() { display.out.flush(); display.is_over |= display.out.is_broken; }
    });
}

unsafe extern "system" fn run_hub(window: Window, what: u32, w: usize, l: isize) -> isize {
    match what {
        ARRIVED | BEAT | FETCHED | WM_TIMER | window::WM_CLIPBOARDUPDATE | window::WM_DISPLAYCHANGE => { happened(window, what, w, l); 0 }
        _ => unsafe { DefWindowProcW(window, what, w, l) },
    }
}

fn serve(pair: Paired) {
    const BY_MONITOR: isize = -4;
    unsafe { SetThreadDpiAwarenessContext(BY_MONITOR) };
    let name = wide("rattle-win-hub");
    let hub = unsafe {
        let class = Class { size: size_of::<Class>() as u32, style: 0, run: run_hub, more: [0; 2], program: GetModuleHandleW(std::ptr::null()), icon: 0, cursor: 0, brush: 0, menu: 0, name: name.as_ptr(), small_icon: 0 };
        RegisterClassExW(&class);
        // It's a window like others, as some news don't come to those that only get messages.
        CreateWindowExW(0, name.as_ptr(), name.as_ptr(), 0, 0, 0, 0, 0, 0, 0, class.program, std::ptr::null())
    };
    if hub == 0 { return eprintln!("rattle-win: Windows lets no window open here (error {})", unsafe { GetLastError() }); }
    let (pair, told) = (Arc::new(pair), Arc::new(AtomicBool::new(false)));
    let (sender, arrivals) = mpsc::channel();
    let (beats, wanted) = mpsc::channel();
    ARRIVALS.set(Some((arrivals, told.clone())));
    DISPLAY.set(Some(Display::new(pair.clone(), hub, beats)));
    std::thread::spawn(move || listen(&pair, &sender, &told, hub));
    std::thread::spawn(move || keep_time(&wanted, hub));

    let mut message = Message::default();
    while unsafe { GetMessageW(&mut message, 0, 0, 0) } > 0 {
        // Linux programs make characters of keys themselves. Only an input method's keys, and characters without one, need
        // Windows for that.
        if matches!((message.what, message.w & 0xffff), (window::WM_KEYDOWN | window::WM_SYSKEYDOWN, 0xe5 | 0xe7)) { unsafe { TranslateMessage(&message) }; }
        unsafe { DispatchMessageW(&message) };
        take_turn();
        if DISPLAY.with_borrow(|display| display.as_ref().is_none_or(|d| d.is_over)) { break; }
    }
    // Windows calls back here while the windows go.
    drop(DISPLAY.take());
    unsafe { DestroyWindow(hub) };
}

/// Waits for what the program sends, and for room to send it something.
fn listen(pair: &Paired, to: &mpsc::Sender<Arrived>, told: &AtomicBool, hub: Window) {
    let mut buffer = vec![0u8; 1 << 16];
    loop {
        let seen = pair.turn().now();
        let is_over = loop {
            match pair.receive(&mut buffer, true, Waits::Never) {
                Ok(got) if got.size > 0 => { if to.send(Arrived::Bytes(buffer[..got.size].to_vec(), got.gifts.map_or(vec![], Parcel::open))).is_err() { return; } }
                Err(AGAIN) => break false,
                _ => break true,
            }
        };
        if is_over { let _ = to.send(Arrived::End); }
        if !told.swap(true, SeqCst) { unsafe { PostMessageW(hub, ARRIVED, 0, 0) }; }
        if is_over { return; }
        pair.turn().wait(seen, None);
    }
}

/// Says when the screen was drawn, each time that somebody asks.
fn keep_time(wanted: &mpsc::Receiver<()>, hub: Window) {
    let mut last = std::time::Instant::now();
    while wanted.recv().is_ok() {
        const SHORTEST: u128 = 3;
        if unsafe { DwmFlush() } < 0 || last.elapsed().as_millis() < SHORTEST { unsafe { Sleep(10) }; }
        last = std::time::Instant::now();
        if unsafe { PostMessageW(hub, BEAT, 0, 0) } == 0 { return; }
    }
}

// What the program asks for

impl Display {
    fn new(pair: Arc<Paired>, hub: Window, beats: mpsc::Sender<()>) -> Display {
        let things = HashMap::from([(1, (Thing::Display, 1))]);
        let mut new = Display {
            out: Out::new(pair), things, surfaces: HashMap::new(), windows: HashMap::new(), menus: vec![], screens: vec![], scale: 1.0, serial: 0, cursor: unsafe { LoadCursorW(0, 32512) }, knows_frames: false,
            seat: seat::Seat::default(), exchange: exchange::Exchange::default(), text: text::Text::default(), beats, is_beating: false, bytes: vec![], files: VecDeque::new(), hub, is_over: false,
        };
        new.find_screens();
        unsafe { AddClipboardFormatListener(hub) };
        new
    }

    fn next_serial(&mut self) -> u32 { self.serial = self.serial.wrapping_add(1); self.serial }

    fn add(&mut self, id: Id, thing: Thing, version: u32) { self.things.insert(id, (thing, version)); }

    /// The program knows then that it may use the number again.
    fn forget(&mut self, id: Id) {
        const FIRST_OF_SERVER: u32 = 0xff00_0000;
        if self.things.remove(&id).is_some() && id < FIRST_OF_SERVER { self.out.tell(1, 1, &[U(id)]); }
    }

    /// The program did something that it may not. Wayland ends the connection then.
    fn fail(&mut self, object: Id, code: u32, text: &str) {
        if self.is_over { return; }
        if crate::calls::is_traced() { eprintln!("[display: {text}]"); }
        self.out.tell(1, 0, &[U(object), U(code), T(text)]);
        self.out.flush();
        self.is_over = true;
    }

    fn wants_beat(&mut self) { if !self.is_beating { self.is_beating = self.beats.send(()).is_ok(); } }

    fn happened(&mut self, window: Window, what: u32, w: usize, l: isize) {
        if window != self.hub {
            let Some(id) = self.windows.iter().find(|(_, shown)| shown.window == window).map(|(&id, _)| id) else { return };
            return match what {
                window::WM_MOUSEMOVE..=window::WM_MOUSEHWHEEL | window::WM_MOUSELEAVE | window::WM_CAPTURECHANGED | window::WM_INPUT => self.mouse_happened(id, what, w, l),
                window::WM_KEYDOWN | window::WM_KEYUP | window::WM_SYSKEYDOWN | window::WM_SYSKEYUP | window::WM_SETFOCUS | window::WM_KILLFOCUS | window::WM_INPUTLANGCHANGE => self.key_happened(id, what, w, l),
                window::WM_IME_START..=window::WM_IME_COMPOSITION => self.text_happened(id, what, l),
                window::WM_CHAR => self.character_happened(w as u16),
                window::WM_DROPFILES => self.files_dropped(id, w as Handle),
                _ => self.window_happened(id, what, w, l),
            };
        }
        match what {
            ARRIVED => self.read(),
            BEAT => { self.is_beating = false; self.beat(unsafe { GetMessageTime() } as u32, false); }
            WM_TIMER if w == SLOW_BEAT => { unsafe { KillTimer(self.hub, SLOW_BEAT) }; self.beat(unsafe { GetMessageTime() } as u32, true); }
            WM_TIMER if w == GATHERED => { unsafe { KillTimer(self.hub, GATHERED) }; self.go_on_writing(); }
            window::WM_CLIPBOARDUPDATE => self.clipboard_changed(),
            window::WM_DISPLAYCHANGE => self.screens_changed(),
            FETCHED => self.fetched(),
            _ => {}
        }
    }

    fn read(&mut self) {
        ARRIVALS.with_borrow(|arrivals| {
            let Some((arrivals, told)) = arrivals else { return };
            told.store(false, SeqCst);
            while let Ok(arrived) = arrivals.try_recv() {
                match arrived {
                    Arrived::Bytes(bytes, files) => { self.bytes.extend(bytes); self.files.extend(files); }
                    Arrived::End => { self.answer(); self.is_over = true; return; }
                }
            }
            self.answer();
        });
    }

    fn answer(&mut self) {
        let (bytes, mut files, mut at) = (std::mem::take(&mut self.bytes), std::mem::take(&mut self.files), 0);
        while !self.is_over {
            match Request::first(&bytes[at..], &mut files) {
                None => break,
                Some(Err(())) => self.fail(1, 1, "a message has no such size"),
                Some(Ok((mut request, size))) => {
                    at += size;
                    let (object, code) = (request.object, request.code);
                    self.request(&mut request);
                    if request.is_bad { self.fail(object, 1, &format!("request {code} isn't known, or isn't whole")); }
                }
            }
        }
        self.bytes = bytes[at..].to_vec();
        self.files = files;
    }

    fn request(&mut self, a: &mut Request) {
        let (me, code) = (a.object, a.code);
        // What it does to an object that went already is no fault of the program.
        let Some((thing, version)) = self.things.get_mut(&me) else { return };
        let version = *version;
        match thing {
            Thing::Display => match code {
                0 => { let new = a.number(); self.serial += 1; self.out.tell(new, 0, &[U(self.serial)]); self.out.tell(1, 1, &[U(new)]); }
                1 => { let new = a.number(); self.add(new, Thing::Registry, 1); self.list(new); }
                _ => a.is_bad = true,
            },
            Thing::Registry => if code == 0 {
                let (name, _, version, new) = (a.number(), a.text(), a.number(), a.number());
                self.bind(name, version, new);
            } else { a.is_bad = true; },
            Thing::Callback => a.is_bad = true,
            Thing::Compositor => match code {
                0 => { let new = a.number(); self.surfaces.insert(new, Surface::new(new)); self.add(new, Thing::Surface, version); let scale = self.scale; self.tell_scale(new, scale); }
                1 => { let new = a.number(); self.add(new, Thing::Region(Region::default()), version); }
                _ => a.is_bad = true,
            },
            Thing::Region(region) => match code {
                0 => self.forget(me),
                1 | 2 => { let [x, y, w, h] = a.ints(); region.0.push((Rect { x, y, w, h }, code == 1)); }
                _ => a.is_bad = true,
            },
            Thing::Surface => self.surface_request(me, code, a),
            Thing::Parts => match code { 0 => self.forget(me), 1 => { let [new, id, of] = a.ints().map(|n| n as u32); self.make_part(new, id, of, version); } _ => a.is_bad = true },
            &mut Thing::Part(id) => self.part_request(me, id, code, a),
            Thing::Memory => match code {
                0 => { let (new, file, _) = (a.number(), a.file(), a.int()); if let Some(file) = file { self.add(new, Thing::Pool(Rc::new(Pool::new(file))), version); } }
                1 => self.forget(me),
                _ => a.is_bad = true,
            },
            Thing::Pool(pool) => match code {
                0 => {
                    let (new, [offset, w, h, stride], form) = (a.number(), a.ints::<4>(), a.number());
                    let pool = pool.clone();
                    let Some(form) = Form::of(form) else { return self.fail(me, 0, "this display doesn't know that format") };
                    if offset < 0 || w <= 0 || h <= 0 || stride < w.saturating_mul(4) || offset % 4 != 0 || stride % 4 != 0 { return self.fail(me, 1, "a buffer can't be like that"); }
                    let content = Content::Shared { pool, offset: offset as usize, stride: stride as usize, form };
                    self.add(new, Thing::Buffer(Rc::new(Buffer { id: new, w, h, content, is_gone: false.into() })), version);
                }
                1 => self.forget(me),
                // The next buffer that needs more of it finds that there is more.
                2 => { a.int(); }
                _ => a.is_bad = true,
            },
            Thing::Buffer(buffer) => if code == 0 { buffer.is_gone.set(true); self.forget(me); } else { a.is_bad = true; },
            Thing::Dots => match code {
                0 => self.forget(me),
                1 => {
                    let (new, [r, g, b, alpha]) = (a.number(), a.ints().map(|n| n as u32 >> 24));
                    self.add(new, Thing::Buffer(Rc::new(Buffer { id: new, w: 1, h: 1, content: Content::Color(alpha << 24 | r << 16 | g << 8 | b), is_gone: false.into() })), 1);
                }
                _ => a.is_bad = true,
            },
            Thing::Screen(_) | Thing::ScreenInfo | Thing::Frame(_) | Thing::OldFrame(_) | Thing::Dialog | Thing::Export | Thing::AwakeFor | Thing::Fraction(_) if code == 0 => self.end_small(me),
            Thing::ScreenMore => match code {
                0 => self.forget(me),
                1 => { let (new, screen) = (a.number(), a.number()); self.add(new, Thing::ScreenInfo, version); if let Some((Thing::Screen(n), _)) = self.things.get(&screen) { let n = *n; self.describe_more(new, n, screen, version); } }
                _ => a.is_bad = true,
            },
            Thing::Base => self.base_request(me, version, code, a),
            Thing::Positioner(positioner) => if code == 0 { self.forget(me); } else if !positioner.request(code, a) { self.fail(me, 0, "a size has to be positive"); },
            &mut Thing::Xdg(id) => self.xdg_request(me, id, version, code, a),
            &mut Thing::Top(id) => self.top_request(me, id, code, a),
            &mut Thing::Menu(id) => self.menu_request(me, id, code, a),
            Thing::Frames => match code {
                0 => self.forget(me),
                1 => {
                    let (new, top) = (a.number(), a.number());
                    let Some(&(Thing::Top(id), _)) = self.things.get(&top) else { return };
                    self.add(new, Thing::Frame(id), version);
                    self.choose_frame(new, id, 2);
                }
                _ => a.is_bad = true,
            },
            &mut Thing::Frame(id) => match code { 1 => { let mode = a.number(); self.choose_frame(me, id, mode); } 2 => self.choose_frame(me, id, 2), _ => a.is_bad = true },
            Thing::OldFrames => match code {
                0 => { let (new, id) = (a.number(), a.number()); self.add(new, Thing::OldFrame(id), version); self.out.tell(new, 0, &[U(2)]); }
                _ => a.is_bad = true,
            },
            &mut Thing::OldFrame(id) => match code {
                1 => { let mode = a.number(); self.out.tell(me, 0, &[U(mode)]); self.set_frame(id, Some(mode == 2)); }
                _ => a.is_bad = true,
            },
            Thing::Dialogs => match code { 0 => self.forget(me), 1 => { let (new, _) = (a.number(), a.number()); self.add(new, Thing::Dialog, version); } _ => a.is_bad = true },
            Thing::Dialog => if code > 2 { a.is_bad = true; },
            // A program tells another one the name of its window, so that it can put its own in front.
            Thing::Exports => match code {
                0 => self.forget(me),
                1 => { let (new, id) = (a.number(), a.number()); self.add(new, Thing::Export, version); let name = format!("{:x}.{id}", self.hub); self.out.tell(new, 0, &[T(&name)]); }
                _ => a.is_bad = true,
            },
            Thing::Imports => match code { 0 => self.forget(me), 1 => { let (new, name) = (a.number(), a.text().unwrap_or_default()); self.add(new, Thing::Import(name), version); } _ => a.is_bad = true },
            Thing::Import(name) => match code { 0 => self.forget(me), 1 => { let (name, id) = (name.clone(), a.number()); self.set_foreign_owner(id, name); } _ => a.is_bad = true },
            Thing::Views => match code { 0 => self.forget(me), 1 => { let (new, id) = (a.number(), a.number()); self.add(new, Thing::View(id), version); } _ => a.is_bad = true },
            &mut Thing::View(id) => {
                let surface = self.surfaces.get_mut(&id);
                match code {
                    0 => { if let Some(surface) = surface { (surface.next.source, surface.next.target) = (Some(None), Some(None)); } self.forget(me); }
                    1 => {
                        let source = [a.fixed(), a.fixed(), a.fixed(), a.fixed()];
                        let is_none = source == [-1.0; 4];
                        if !is_none && (source[0] < 0.0 || source[1] < 0.0 || source[2] <= 0.0 || source[3] <= 0.0) { return self.fail(me, 0, "a part of a picture can't be like that"); }
                        if let Some(surface) = surface { surface.next.source = Some((!is_none).then_some(source)); }
                    }
                    2 => {
                        let [w, h] = a.ints();
                        if (w, h) != (-1, -1) && (w <= 0 || h <= 0) { return self.fail(me, 0, "a size has to be positive"); }
                        if let Some(surface) = surface { surface.next.target = Some((w > 0).then_some((w, h))); }
                    }
                    _ => a.is_bad = true,
                }
            }
            Thing::Fractions => match code {
                0 => self.forget(me),
                1 => {
                    let (new, id) = (a.number(), a.number());
                    self.add(new, Thing::Fraction(id), version);
                    if let Some(surface) = self.surfaces.get_mut(&id) { surface.fraction = new; }
                    let scale = self.windows.get(&self.root(id)).map_or(self.scale, |w| w.scale);
                    self.out.tell(new, 0, &[U((scale * 120.0).round() as u32)]);
                }
                _ => a.is_bad = true,
            },
            Thing::Times => match code {
                0 => self.forget(me),
                1 => { let (id, new) = (a.number(), a.number()); self.add(new, Thing::Callback, version); if let Some(surface) = self.surfaces.get_mut(&id) { surface.next.feedback.push(new); } }
                _ => a.is_bad = true,
            },
            Thing::Awake => match code { 0 => self.forget(me), 1 => { let (new, _) = (a.number(), a.number()); self.add(new, Thing::AwakeFor, version); self.stay_awake(); } _ => a.is_bad = true },
            Thing::Starts => match code {
                0 => self.forget(me),
                1 => { let new = a.number(); self.add(new, Thing::Start, version); }
                2 => { let (_, id) = (a.text(), a.number()); let root = self.root(id); if let Some(window) = self.windows.get(&root) && window.window != 0 { ask_for_attention(window.window); } }
                _ => a.is_bad = true,
            },
            Thing::Start => match code { 0 => { a.number(); a.number(); } 1 => { a.text(); } 2 => { a.number(); } 3 => self.out.tell(me, 0, &[T("rattle-win")]), 4 => self.forget(me), _ => a.is_bad = true },
            Thing::Bell => match code { 0 => self.forget(me), 1 => { a.number(); let _ = std::io::Write::write_all(&mut std::io::stderr(), b"\x07"); } _ => a.is_bad = true },
            Thing::Icons => match code {
                0 => self.forget(me),
                1 => { let new = a.number(); self.add(new, Thing::Icon(Icon::default()), version); }
                2 => {
                    let (top, icon) = (a.number(), a.number());
                    let icon = match self.things.get(&icon) { Some((Thing::Icon(icon), _)) => icon.clone(), _ => Icon::default() };
                    let Some(&(Thing::Top(id), _)) = self.things.get(&top) else { return };
                    if let Some(window) = self.windows.get_mut(&id) { window.own_icon = icon; }
                    self.set_icon(id);
                }
                _ => a.is_bad = true,
            },
            Thing::Icon(icon) => match code {
                0 => self.forget(me),
                1 => icon.name = a.text(),
                2 => {
                    let (buffer, _) = (a.number(), a.int());
                    let Some((Thing::Buffer(buffer), _)) = self.things.get(&buffer) else { return };
                    let mut picture = Picture::default();
                    picture.take(buffer, &[Rect::new(0, 0, buffer.w, buffer.h)], 0);
                    if let Some((Thing::Icon(icon), _)) = self.things.get_mut(&me) && !picture.dots.is_empty() { icon.pictures.push(picture); }
                }
                _ => a.is_bad = true,
            },
            Thing::Seat | Thing::Pointer | Thing::Keyboard | Thing::Shapes | Thing::Shape | Thing::Relatives | Thing::Relative | Thing::Holds | Thing::Hold => self.seat_request(me, version, code, a),
            &mut (Thing::Exchange { is_primary } | Thing::Device { is_primary } | Thing::Source { is_primary } | Thing::Offer { is_primary }) => self.exchange_request(me, version, is_primary, code, a),
            Thing::Texts | Thing::Text => self.text_request(me, version, code, a),
            Thing::Screen(_) | Thing::ScreenInfo | Thing::AwakeFor | Thing::Fraction(_) | Thing::Export => a.is_bad = true,
        }
    }

    /// Ends what only has to be forgotten, or almost.
    fn end_small(&mut self, me: Id) {
        match self.things.get(&me) {
            Some(&(Thing::Frame(id) | Thing::OldFrame(id), _)) => self.set_frame(id, None),
            Some(&(Thing::Fraction(id), _)) => if let Some(surface) = self.surfaces.get_mut(&id) { surface.fraction = 0; },
            _ => {}
        }
        self.forget(me);
        self.stay_awake();
    }

    /// Who draws the frame: 1 for the program, 2 for Windows.
    fn choose_frame(&mut self, me: Id, id: Id, mode: u32) {
        self.out.tell(me, 0, &[U(mode)]);
        self.set_frame(id, Some(mode == 2));
        self.configure(id, true);
    }

    fn stay_awake(&self) {
        const KEEPS_SCREEN_ON: u32 = 3;
        const FROM_NOW_ON: u32 = 0x8000_0000;
        let is_wanted = self.things.values().any(|t| matches!(t.0, Thing::AwakeFor));
        unsafe { SetThreadExecutionState(FROM_NOW_ON | if is_wanted { KEEPS_SCREEN_ON } else { 0 }) };
    }

    fn list(&mut self, registry: Id) {
        for (n, (name, version)) in GLOBALS.iter().enumerate() { self.out.tell(registry, 0, &[U(n as u32 + 1), T(name), U(*version)]); }
        for n in 0..self.screens.len() { self.out.tell(registry, 0, &[U(FIRST_SCREEN + n as u32), T("wl_output"), U(4)]); }
    }

    fn bind(&mut self, name: u32, version: u32, new: Id) {
        if name >= FIRST_SCREEN {
            let n = (name - FIRST_SCREEN) as usize;
            self.add(new, Thing::Screen(n), version);
            return self.describe(new, n, version);
        }
        let Some((interface, newest)) = GLOBALS.get((name as usize).wrapping_sub(1)) else { return self.fail(1, 0, "there is no such thing") };
        if version > *newest || version == 0 { return self.fail(1, 0, "that version isn't known"); }
        let thing = match *interface {
            "wl_compositor" => Thing::Compositor,
            "wl_subcompositor" => Thing::Parts,
            "wl_shm" => { for (number, _) in Form::ALL { self.out.tell(new, 0, &[U(number)]); } Thing::Memory }
            "wl_seat" => { self.out.tell(new, 0, &[U(3)]); if version >= 2 { self.out.tell(new, 1, &[T("seat0")]); } Thing::Seat }
            "wl_data_device_manager" => Thing::Exchange { is_primary: false },
            "zwp_primary_selection_device_manager_v1" => Thing::Exchange { is_primary: true },
            "xdg_wm_base" => Thing::Base,
            "zxdg_decoration_manager_v1" => { self.knows_frames = true; Thing::Frames }
            "org_kde_kwin_server_decoration_manager" => { self.knows_frames = true; self.out.tell(new, 0, &[U(2)]); Thing::OldFrames }
            "wp_viewporter" => Thing::Views,
            "zxdg_exporter_v2" => Thing::Exports,
            "zxdg_importer_v2" => Thing::Imports,
            "wp_fractional_scale_manager_v1" => Thing::Fractions,
            "zxdg_output_manager_v1" => Thing::ScreenMore,
            "wp_cursor_shape_manager_v1" => Thing::Shapes,
            "xdg_activation_v1" => Thing::Starts,
            "zwp_text_input_manager_v3" => Thing::Texts,
            "zwp_relative_pointer_manager_v1" => Thing::Relatives,
            "zwp_pointer_constraints_v1" => Thing::Holds,
            "zwp_idle_inhibit_manager_v1" => Thing::Awake,
            "wp_presentation" => { self.out.tell(new, 0, &[U(1)]); Thing::Times }
            "wp_single_pixel_buffer_manager_v1" => Thing::Dots,
            "xdg_toplevel_icon_manager_v1" => { self.out.tell(new, 1, &[]); Thing::Icons }
            "xdg_system_bell_v1" => Thing::Bell,
            _ => Thing::Dialogs,
        };
        self.add(new, thing, version);
    }

    fn tell_shown(&mut self, feedback: Id) {
        let mut now = [0u64; 2];
        unsafe { crate::calls::clock(1, now.as_mut_ptr() as u64) };
        let rate = self.screens.first().map_or(60_000, |s| s.rate).max(1000);
        self.out.tell(feedback, 1, &[U((now[0] >> 32) as u32), U(now[0] as u32), U(now[1] as u32), U((1_000_000_000_000u64 / rate as u64) as u32), U(0), U(0), U(1)]);
        self.forget(feedback);
    }

    // Screens

    fn find_screens(&mut self) {
        unsafe extern "system" fn note(monitor: Handle, _dc: Handle, _at: *mut Edges, all: *mut std::ffi::c_void) -> i32 { unsafe { (*all.cast::<Vec<Handle>>()).push(monitor) }; 1 }
        let (mut all, mut cursor) = (Vec::<Handle>::new(), Point::default());
        unsafe { EnumDisplayMonitors(0, std::ptr::null(), note, (&raw mut all).cast()); GetCursorPos(&mut cursor); }
        let first = unsafe { MonitorFromPoint(cursor, 1) };
        self.screens = all.into_iter().map(|handle| {
            let mut info = Monitor { size: size_of::<Monitor>() as u32, all: Edges::default(), work: Edges::default(), flags: 0, name: [0; 32] };
            let (mut mode, mut dpi) = (unsafe { std::mem::zeroed::<Mode>() }, [96; 2]);
            mode.size = size_of::<Mode>() as u16;
            let [x, y] = &mut dpi;
            const NOW: u32 = u32::MAX;
            unsafe { GetMonitorInfoW(handle, &mut info); EnumDisplaySettingsW(info.name.as_ptr(), NOW, &mut mode); GetDpiForMonitor(handle, 0, x, y); }
            let rect = |e: Edges| Rect::new(e.left, e.top, e.width(), e.height());
            let name = String::from_utf16_lossy(info.name.split(|&c| c == 0).next().unwrap_or_default());
            Screen { handle, all: rect(info.all), work: rect(info.work), scale: dpi[0] as f64 / 96.0, rate: mode.rate.max(1) * 1000, name: name.trim_start_matches(r"\\.\").to_string(), is_first: handle == first }
        }).collect();
        self.scale = self.screens.iter().find(|s| s.is_first).or(self.screens.first()).map_or(1.0, |s| s.scale);
    }

    /// The same screens are larger or smaller now. If there are others, only programs that start later hear of them.
    fn screens_changed(&mut self) {
        let old = self.screens.len();
        self.find_screens();
        if old != self.screens.len() { return; }
        let known: Vec<(Id, usize, u32)> = self.things.iter().filter_map(|(&id, (thing, version))| if let Thing::Screen(n) = thing { Some((id, *n, *version)) } else { None }).collect();
        for (id, n, version) in known { self.describe(id, n, version); }
    }

    fn describe(&mut self, id: Id, n: usize, version: u32) {
        let Some(Screen { all, scale, rate, name, .. }) = self.screens.get(n) else { return };
        let millimeters = |dots: i32| (dots as f64 / scale / 96.0 * 25.4).round() as i32;
        self.out.tell(id, 0, &[I(all.x), I(all.y), I(millimeters(all.w)), I(millimeters(all.h)), I(0), T("Windows"), T(name), I(0)]);
        self.out.tell(id, 1, &[U(3), I(all.w), I(all.h), I(*rate as i32)]);
        if version >= 2 { self.out.tell(id, 3, &[I(scale.ceil() as i32)]); }
        if version >= 4 { self.out.tell(id, 4, &[T(name)]); self.out.tell(id, 5, &[T(name)]); }
        if version >= 2 { self.out.tell(id, 2, &[]); }
    }

    fn describe_more(&mut self, id: Id, n: usize, output: Id, version: u32) {
        let Some(Screen { all, scale, name, .. }) = self.screens.get(n) else { return };
        let to = |n: i32| (n as f64 / scale).round() as i32;
        self.out.tell(id, 0, &[I(to(all.x)), I(to(all.y))]);
        self.out.tell(id, 1, &[I(to(all.w)), I(to(all.h))]);
        if version >= 2 { self.out.tell(id, 3, &[T(name)]); self.out.tell(id, 4, &[T(name)]); }
        if version >= 3 { self.out.tell(output, 2, &[]); } else { self.out.tell(id, 2, &[]); }
    }

    /// Windows puts the windows of one program together in its taskbar. To it, all of these would be the same program.
    fn name_program(&mut self, name: &str) {
        static ONCE: std::sync::Once = std::sync::Once::new();
        if name.is_empty() { return; }
        ONCE.call_once(|| {
            let id: String = name.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '.').take(100).collect();
            unsafe { SetCurrentProcessExplicitAppUserModelID(wide(&format!("rattle-win.{id}")).as_ptr()) };
        });
    }
}

fn ask_for_attention(window: Window) {
    const UNTIL_LOOKED_AT: u32 = 0xf;
    unsafe {
        if SetForegroundWindow(window) == 0 { FlashWindowEx(&Flash { size: size_of::<Flash>() as u32, window, flags: UNTIL_LOOKED_AT, count: 3, time: 0 }); }
    }
}

/// Whether the user chose dark windows.
fn likes_dark() -> bool {
    const CURRENT_USER: isize = 0x8000_0001u32 as i32 as isize;
    const IS_NUMBER: u32 = 0x10;
    let (mut value, mut size) = (1u32, 4);
    let path = wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    unsafe { RegGetValueW(CURRENT_USER, path.as_ptr(), wide("AppsUseLightTheme").as_ptr(), IS_NUMBER, std::ptr::null_mut(), (&mut value as *mut u32).cast(), &mut size) };
    value == 0
}

/// The icon that the Linux system has for a program of this name.
fn icon_of(name: &str) -> Option<Handle> {
    if name.is_empty() || name.contains(['/', '\\']) { return None; }
    tree::root()?;
    let read = |path: &str| crate::files::resolve(path).ok().and_then(|path| std::fs::read(path).ok());
    let entry = read(&format!("/usr/share/applications/{name}.desktop"));
    let wanted = entry.and_then(|text| String::from_utf8_lossy(&text).lines().find_map(|line| line.strip_prefix("Icon=").map(|icon| icon.trim().to_string()))).unwrap_or(name.to_string());
    let places = if wanted.starts_with('/') { vec![wanted] } else {
        [256, 128, 64, 48, 32].iter().map(|size| format!("/usr/share/icons/hicolor/{size}x{size}/apps/{wanted}.png")).chain([format!("/usr/share/pixmaps/{wanted}.png")]).collect()
    };
    let picture = places.iter().filter(|place| place.ends_with(".png")).find_map(|place| read(place))?;
    const VERSION: u32 = 0x3_0000;
    let icon = unsafe { CreateIconFromResourceEx(picture.as_ptr(), picture.len() as u32, 1, VERSION, 0, 0, 0) };
    (icon != 0).then_some(icon)
}
