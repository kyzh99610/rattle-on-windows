//! Windows of a Linux program as real ones of Windows: their frames, their sizes, and the menus that open on them.
//!
//! Windows calls a function here for everything that happens to one, sometimes in the middle of something that this
//! asked for. So that function answers by itself what has to be answered at once, and leaves the rest in a queue.

use super::desk::*;
use super::picture::*;
use super::surface::{Id, Role};
use super::{Display, Thing, wire::Arg::*, wire::Request};
use crate::win::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

pub const WM_MOVE: u32 = 3;
pub const WM_SIZE: u32 = 5;
pub const WM_ACTIVATE: u32 = 6;
pub const WM_SETFOCUS: u32 = 7;
pub const WM_KILLFOCUS: u32 = 8;
const WM_PAINT: u32 = 0xf;
pub const WM_CLOSE: u32 = 0x10;
const WM_ERASE: u32 = 0x14;
const WM_SETCURSOR: u32 = 0x20;
const WM_MOUSEACTIVATE: u32 = 0x21;
const WM_GETMINMAXINFO: u32 = 0x24;
pub const WM_INPUTLANGCHANGE: u32 = 0x51;
pub const WM_DISPLAYCHANGE: u32 = 0x7e;
const WM_NCCALCSIZE: u32 = 0x83;
const WM_NCHITTEST: u32 = 0x84;
pub const WM_NCLBUTTONDOWN: u32 = 0xa1;
const WM_NCMBUTTONDOWN: u32 = 0xa7;
pub const WM_INPUT: u32 = 0xff;
pub const WM_KEYDOWN: u32 = 0x100;
pub const WM_KEYUP: u32 = 0x101;
pub const WM_CHAR: u32 = 0x102;
pub const WM_SYSKEYDOWN: u32 = 0x104;
pub const WM_SYSKEYUP: u32 = 0x105;
pub const WM_IME_START: u32 = 0x10d;
pub const WM_IME_COMPOSITION: u32 = 0x10f;
const WM_IME_SETCONTEXT: u32 = 0x281;
const WM_IME_CHAR: u32 = 0x286;
pub const WM_MOUSEMOVE: u32 = 0x200;
pub const WM_MOUSEWHEEL: u32 = 0x20a;
pub const WM_MOUSEHWHEEL: u32 = 0x20e;
pub const WM_CAPTURECHANGED: u32 = 0x215;
pub const WM_ENTERSIZEMOVE: u32 = 0x231;
pub const WM_EXITSIZEMOVE: u32 = 0x232;
pub const WM_DROPFILES: u32 = 0x233;
pub const WM_MOUSELEAVE: u32 = 0x2a3;
pub const WM_DPICHANGED: u32 = 0x2e0;
pub const WM_CLIPBOARDUPDATE: u32 = 0x31d;
const WM_PRINTCLIENT: u32 = 0x318;

const STYLE: u32 = 0x00cf_0000;
const CAN_SIZE: u32 = 0x0005_0000;
const POPUP: u32 = 0x8000_0000;
const VISIBLE: u32 = 0x1000_0000;

const KEEPS_SIZE: u32 = 1;
const KEEPS_PLACE: u32 = 2;
const KEEPS_ORDER: u32 = 4;
const STAYS_INACTIVE: u32 = 0x10;
const FRAME_CHANGED: u32 = 0x20;

/// What Windows wants to know at once.
#[derive(Default)]
pub struct Look {
    pub has_frame: Cell<bool>,
    pub is_popup: Cell<bool>,
    pub is_full: Cell<bool>,
    pub can_size: Cell<bool>,
    /// Its picture, as long as there is one.
    pub shown: Cell<(Handle, i32, i32)>,
    pub cursor: Cell<Handle>,
    /// Whether the program shows by itself what an input method is writing.
    pub writes_itself: Cell<bool>,
    /// How small and how large the part that the program draws may get, or 0 if it doesn't matter.
    pub least: Cell<(i32, i32)>,
    pub most: Cell<(i32, i32)>,
}

thread_local! {
    static LOOKS: RefCell<HashMap<Window, Rc<Look>>> = RefCell::default();
    /// The one that is being made.
    static NEXT: RefCell<Option<Rc<Look>>> = const { RefCell::new(None) };
}

/// Where the window's frame ends, for a part of this size inside.
fn around(window: Window, style: u32, has_frame: bool, is_full: bool, dpi: u32) -> Edges {
    let mut edges = Edges::default();
    if is_full { return edges; }
    unsafe { AdjustWindowRectExForDpi(&mut edges, style, 0, 0, if window != 0 { GetDpiForWindow(window) } else { dpi }) };
    // The program draws its own title then.
    if !has_frame { edges.top = 0; }
    edges
}

pub unsafe extern "system" fn run(window: Window, what: u32, w: usize, l: isize) -> isize {
    let look = LOOKS.with_borrow(|all| all.get(&window).cloned()).or_else(|| {
        let new = NEXT.take()?;
        LOOKS.with_borrow_mut(|all| all.insert(window, new.clone()));
        Some(new)
    });
    let usual = || unsafe { DefWindowProcW(window, what, w, l) };
    let Some(look) = look else { return usual() };
    const INSIDE: isize = 1;
    const TOP: isize = 12;
    unsafe {
        match what {
            WM_NCCALCSIZE if !look.is_popup.get() && !look.has_frame.get() => {
                // All but the title stays as Windows wants it, and with it what the mouse can take hold of.
                let edges = l as *mut Edges;
                if look.is_full.get() { return 0; }
                let top = (*edges).top;
                let result = usual();
                let border = if IsZoomed(window) != 0 { let dpi = GetDpiForWindow(window); GetSystemMetricsForDpi(33, dpi) + GetSystemMetricsForDpi(92, dpi) } else { 0 };
                (*edges).top = top + border;
                result
            }
            WM_NCHITTEST if !look.is_popup.get() && !look.has_frame.get() => {
                let place = usual();
                if place != INSIDE || !look.can_size.get() || look.is_full.get() || IsZoomed(window) != 0 { return place; }
                let (mut edges, y) = (Edges::default(), (l >> 16) as i16 as i32);
                GetWindowRect(window, &mut edges);
                if y < edges.top + GetDpiForWindow(window) as i32 * 4 / 96 { TOP } else { place }
            }
            WM_ERASE => 1,
            WM_PAINT => {
                let mut painting = std::mem::zeroed();
                let dc = BeginPaint(window, &mut painting);
                let (from, _, _) = look.shown.get();
                let at = painting.at;
                if from != 0 && !look.is_popup.get() { BitBlt(dc, at.left, at.top, at.width(), at.height(), from, at.left, at.top, COPY); }
                EndPaint(window, &painting);
                0
            }
            WM_PRINTCLIENT => { let (from, wide, high) = look.shown.get(); BitBlt(w as Handle, 0, 0, wide, high, from, 0, 0, COPY); 0 }
            WM_GETMINMAXINFO if !look.is_popup.get() => {
                let info = &mut *(l as *mut MinMax);
                let style = GetWindowLongPtrW(window, -16) as u32;
                let edges = around(window, style, look.has_frame.get(), look.is_full.get(), 96);
                let (least, most) = (look.least.get(), look.most.get());
                let (more_x, more_y) = (edges.width(), edges.height());
                if least.0 > 0 { info.min_track.x = info.min_track.x.max(least.0 + more_x); }
                if least.1 > 0 { info.min_track.y = info.min_track.y.max(least.1 + more_y); }
                if most.0 > 0 { info.max_track.x = most.0 + more_x; }
                if most.1 > 0 { info.max_track.y = most.1 + more_y; }
                0
            }
            WM_MOUSEACTIVATE if look.is_popup.get() => 3,
            WM_SETCURSOR if l as u16 as isize == INSIDE => { SetCursor(look.cursor.get()); 1 }
            // The program shows itself what an input method is writing, if it can.
            WM_IME_SETCONTEXT if look.writes_itself.get() => DefWindowProcW(window, what, w, l & !0x8000_0000),
            WM_IME_START..=WM_IME_COMPOSITION => { super::happened(window, what, w, l); if look.writes_itself.get() { 0 } else { usual() } }
            WM_KEYDOWN | WM_KEYUP | WM_MOUSEMOVE..=WM_MOUSEHWHEEL | WM_MOUSELEAVE | WM_CLOSE | WM_DROPFILES => { super::happened(window, what, w, l); 0 }
            WM_CHAR => { super::happened(window, what, w, l); 0 }
            // What the input method finished is in its other message.
            WM_IME_CHAR => 0,
            // Windows keeps what closes a window or opens its menu for itself.
            WM_SYSKEYDOWN | WM_SYSKEYUP => { super::happened(window, what, w, l); if matches!(w, 0x73 | 0x20) { usual() } else { 0 } }
            WM_DPICHANGED => {
                let to = *(l as *const Edges);
                super::happened(window, what, w, l);
                SetWindowPos(window, 0, to.left, to.top, to.width(), to.height(), KEEPS_ORDER | STAYS_INACTIVE);
                0
            }
            WM_NCLBUTTONDOWN..=WM_NCMBUTTONDOWN | WM_MOVE | WM_SIZE | WM_ACTIVATE | WM_SETFOCUS | WM_KILLFOCUS | WM_INPUTLANGCHANGE | WM_INPUT | WM_CAPTURECHANGED | WM_ENTERSIZEMOVE | WM_EXITSIZEMOVE => {
                super::happened(window, what, w, l);
                usual()
            }
            _ => usual(),
        }
    }
}

fn class() -> *const u16 {
    thread_local! { static NAME: Vec<u16> = {
        let name = wide("rattle-win");
        unsafe {
            let class = Class { size: size_of::<Class>() as u32, style: 0, run, more: [0; 2], program: GetModuleHandleW(std::ptr::null()), icon: 0, cursor: 0, brush: 0, menu: 0, name: name.as_ptr(), small_icon: 0 };
            RegisterClassExW(&class);
        }
        name
    } }
    NAME.with(|name| name.as_ptr())
}

/// Makes a window that isn't seen yet.
fn make(look: &Rc<Look>, more: u32, style: u32, place: Rect, owner: Window) -> Window {
    NEXT.set(Some(look.clone()));
    let window = unsafe { CreateWindowExW(more, class(), [0].as_ptr(), style, place.x, place.y, place.w, place.h, owner, 0, GetModuleHandleW(std::ptr::null()), std::ptr::null()) };
    NEXT.set(None);
    window
}

/// What each window says about itself to other programs here.
const OF_DISPLAY: &str = "rattle-win display";
const OF_SURFACE: &str = "rattle-win surface";

/// The window that a program of Linux, maybe another one, gave this name.
fn find_foreign(name: &str) -> Window {
    let Some((display, surface)) = name.split_once('.').and_then(|(d, s)| Some((Handle::from_str_radix(d, 16).ok()?, s.parse::<Handle>().ok()?))) else { return 0 };
    let (of_display, of_surface) = (wide(OF_DISPLAY), wide(OF_SURFACE));
    let mut window = 0;
    loop {
        window = unsafe { FindWindowExW(0, window, class(), std::ptr::null()) };
        if window == 0 || unsafe { GetPropW(window, of_display.as_ptr()) == display && GetPropW(window, of_surface.as_ptr()) == surface } { return window; }
    }
}

/// Shows a picture with its own alpha above everything that the window is on.
pub fn show_layer(window: Window, canvas: &Canvas, x: i32, y: i32) {
    const BY_ALPHA: u32 = 2;
    let blend = Blend { how: 0, flags: 0, alpha: 255, format: 1 };
    unsafe { GdiFlush(); UpdateLayeredWindow(window, 0, &Point { x, y }, &Point { x: canvas.w, y: canvas.h }, canvas.dc, &Point::default(), 0, &blend, BY_ALPHA) };
}

/// A window for what follows the mouse, which doesn't get in its way.
pub fn make_dragged() -> Window {
    const ONLY_LOOKS: u32 = 0x0800_0000 | 0x0008_0000 | 0x80 | 0x20 | 8;
    let look = Rc::new(Look::default());
    look.is_popup.set(true);
    let window = make(&look, ONLY_LOOKS, POPUP, Rect::default(), 0);
    const SHOW_INACTIVE: i32 = 8;
    unsafe { ShowWindow(window, SHOW_INACTIVE) };
    window
}

// Menus and hints

/// Where a menu should be, as a program describes it for a place that it doesn't know.
#[derive(Clone, Copy, Default)]
pub struct Positioner { pub size: (i32, i32), pub beside: Rect, pub anchor: u32, pub gravity: u32, pub may: u32, pub offset: (i32, i32) }

/// Where that is from left to right, and from top to bottom: before, in the middle, or after.
fn sides(of: u32) -> [i32; 2] {
    match of { 1 => [0, -1], 2 => [0, 1], 3 => [-1, 0], 4 => [1, 0], 5 => [-1, -1], 6 => [-1, 1], 7 => [1, -1], 8 => [1, 1], _ => [0, 0] }
}

impl Positioner {
    /// The best place inside of this area.
    pub fn place(&self, area: Rect) -> Rect {
        let one = |n: usize, beside: (i32, i32), offset: i32, size: i32, area: (i32, i32)| -> (i32, i32) {
            let (anchor, gravity) = (sides(self.anchor)[n], sides(self.gravity)[n]);
            let may = |bit: u32| self.may >> n & bit != 0;
            let at = |turn: i32| {
                let from = match anchor * turn { -1 => beside.0, 0 => beside.0 + beside.1 / 2, _ => beside.0 + beside.1 };
                from + offset * turn + match gravity * turn { -1 => -size, 0 => -size / 2, _ => 0 }
            };
            let fits = |start: i32| start >= area.0 && start + size <= area.1;
            let (start, flipped) = (at(1), at(-1));
            if fits(start) { return (start, size); }
            if may(4) && fits(flipped) { return (flipped, size); }
            if may(1) && size <= area.1 - area.0 { return (start.clamp(area.0, area.1 - size), size); }
            if may(16) { let (from, to) = (start.max(area.0), (start + size).min(area.1)); if to > from { return (from, to - from); } }
            if may(1) { return (area.0, size); }
            (start, size)
        };
        let (x, w) = one(0, (self.beside.x, self.beside.w), self.offset.0, self.size.0, (area.x, area.right()));
        let (y, h) = one(1, (self.beside.y, self.beside.h), self.offset.1, self.size.1, (area.y, area.bottom()));
        Rect { x, y, w, h }
    }

    /// Returns whether the request makes sense.
    pub fn request(&mut self, code: u16, a: &mut Request) -> bool {
        match code {
            1 => { let [w, h] = a.ints(); self.size = (w, h); return w > 0 && h > 0; }
            2 => { let [x, y, w, h] = a.ints(); self.beside = Rect { x, y, w, h }; return w >= 0 && h >= 0; }
            3 => self.anchor = a.number(),
            4 => self.gravity = a.number(),
            5 => self.may = a.number(),
            6 => { let [x, y] = a.ints(); self.offset = (x, y); }
            7..=9 => {}
            _ => a.is_bad = true,
        }
        true
    }
}

// Windows

#[derive(Default, Clone)]
pub struct Icon { pub name: Option<String>, pub pictures: Vec<Picture> }

#[derive(Clone, Copy, PartialEq)]
pub enum Kind { None, Top, Menu { on: Id, grabs: bool } }

pub struct Shown {
    pub xdg: Id,
    /// What the program calls it in that role.
    pub role: Id,
    pub kind: Kind,
    pub window: Window,
    pub look: Rc<Look>,
    pub canvas: Option<Canvas>,
    /// How many dots one of the program's has on this screen.
    pub scale: f64,
    /// The size of what the program draws, in dots.
    pub dots: (i32, i32),
    pub geometry: Option<Rect>,
    pub least: (i32, i32),
    pub most: (i32, i32),
    /// Something else than parts of its pictures changed, so that all of it has to be drawn.
    pub is_moved: bool,
    /// The last one that the program was told, and the last one that it answered.
    serial: u32,
    answered: u32,
    told: Option<((i32, i32), Vec<u32>)>,
    // For those with a title
    pub title: String,
    pub name: String,
    pub owner: Id,
    /// The name of a window of another program that this one belongs to.
    foreign_owner: String,
    wants_max: bool,
    wants_full: bool,
    is_active: bool,
    is_sizing: bool,
    before_full: Placement,
    icon: Handle,
    /// What the program chose as its icon, if it did.
    pub own_icon: Icon,
    // For menus
    pub positioner: Positioner,
    pub place: Rect,
}

impl Shown {
    fn new(xdg: Id, scale: f64) -> Shown {
        Shown { xdg, role: 0, kind: Kind::None, window: 0, look: Rc::default(), canvas: None, scale, dots: (0, 0), geometry: None, least: (0, 0), most: (0, 0), is_moved: true, serial: 0, answered: 0, told: None,
            title: String::new(), name: String::new(), owner: 0, foreign_owner: String::new(), wants_max: false, wants_full: false, is_active: false, is_sizing: false, before_full: Placement::default(), icon: 0, own_icon: Icon::default(),
            positioner: Positioner::default(), place: Rect::default() }
    }

    pub fn is_hidden(&self) -> bool { self.window != 0 && unsafe { IsIconic(self.window) != 0 } }
    fn to_dots(&self, size: (i32, i32)) -> (i32, i32) { ((size.0 as f64 * self.scale).round() as i32, (size.1 as f64 * self.scale).round() as i32) }
    fn from_dots(&self, size: (i32, i32)) -> (i32, i32) { (((size.0 as f64 / self.scale).round() as i32).max(1), ((size.1 as f64 / self.scale).round() as i32).max(1)) }
    fn style(&self) -> u32 { let is_fixed = self.least.0 > 0 && self.least == self.most; if self.look.is_full.get() { POPUP } else if is_fixed { STYLE & !CAN_SIZE } else { STYLE } }
    fn has_fixed_size(&self) -> bool { self.look.is_full.get() || self.is_sizing || self.window != 0 && unsafe { IsZoomed(self.window) != 0 } }

    /// The whole window, if the program draws this much.
    fn whole(&self, dots: (i32, i32), dpi: u32) -> (i32, i32) {
        let edges = around(self.window, self.style(), self.look.has_frame.get(), self.look.is_full.get(), dpi);
        (dots.0 + edges.width(), dots.1 + edges.height())
    }

    /// Lets Windows know how small and how large it may be.
    fn set_limits(&self) {
        self.look.least.set(self.to_dots(self.least));
        self.look.most.set(self.to_dots(self.most));
        self.look.can_size.set(self.style() & CAN_SIZE != 0);
    }
}

impl Drop for Shown {
    fn drop(&mut self) {
        if self.window != 0 {
            unsafe { DestroyWindow(self.window) };
            LOOKS.with_borrow_mut(|all| all.remove(&self.window));
        }
        if self.icon != 0 { unsafe { DestroyIcon(self.icon) }; }
    }
}

impl Display {
    pub fn base_request(&mut self, me: Id, version: u32, code: u16, a: &mut Request) {
        match code {
            0 => self.forget(me),
            1 => { let new = a.number(); self.add(new, Thing::Positioner(Positioner::default()), version); }
            2 => {
                let (new, id) = (a.number(), a.number());
                let Some(surface) = self.surfaces.get_mut(&id) else { return };
                if !matches!(surface.role, Role::None | Role::Window) { return self.fail(me, 0, "this surface is something else already"); }
                surface.role = Role::Window;
                let scale = self.scale;
                self.windows.insert(id, Shown::new(new, scale));
                self.add(new, Thing::Xdg(id), version);
            }
            3 => {}
            _ => a.is_bad = true,
        }
    }

    pub fn xdg_request(&mut self, me: Id, id: Id, version: u32, code: u16, a: &mut Request) {
        let Some(window) = self.windows.get_mut(&id).filter(|w| w.xdg == me) else { if code == 0 { self.forget(me); } return };
        match code {
            0 => { self.close_window(id); self.windows.remove(&id); self.forget(me); }
            1 => {
                let new = a.number();
                (window.role, window.kind) = (new, Kind::Top);
                self.add(new, Thing::Top(id), version);
            }
            2 => {
                let (new, on, positioner) = (a.number(), a.number(), a.number());
                let Some((Thing::Positioner(positioner), _)) = self.things.get(&positioner) else { return self.fail(me, 5, "that isn't a positioner") };
                let positioner = *positioner;
                let Some((Thing::Xdg(on), _)) = self.things.get(&on) else { return self.fail(me, 3, "a menu has to be on a window") };
                let (on, scale) = (*on, self.windows.get(on).map_or(self.scale, |w| w.scale));
                let Some(window) = self.windows.get_mut(&id) else { return };
                (window.role, window.kind, window.positioner, window.scale) = (new, Kind::Menu { on, grabs: false }, positioner, scale);
                self.add(new, Thing::Menu(id), version);
            }
            3 => {
                let [x, y, w, h] = a.ints();
                if w <= 0 || h <= 0 { return self.fail(me, 5, "a window can't be as small as that"); }
                if let Some(surface) = self.surfaces.get_mut(&id) { surface.next.geometry = Some(Rect { x, y, w, h }); }
            }
            4 => window.answered = a.number(),
            _ => a.is_bad = true,
        }
    }

    pub fn top_request(&mut self, me: Id, id: Id, code: u16, a: &mut Request) {
        let Some(window) = self.windows.get_mut(&id).filter(|w| w.role == me) else { if code == 0 { self.forget(me); } return };
        let handle = window.window;
        match code {
            0 => { self.close_window(id); if let Some(window) = self.windows.get_mut(&id) { *window = Shown::new(window.xdg, window.scale); } self.forget(me); }
            1 => {
                let owner = a.number();
                let owner = match self.things.get(&owner) { Some((Thing::Top(owner), _)) => *owner, _ => 0 };
                let above = self.windows.get(&owner).map_or(0, |w| w.window);
                if let Some(window) = self.windows.get_mut(&id) { window.owner = owner; }
                if handle != 0 { unsafe { SetWindowLongPtrW(handle, -8, above) }; }
            }
            2 => { window.title = a.text().unwrap_or_default(); if handle != 0 { unsafe { SetWindowTextW(handle, wide(&window.title).as_ptr()) }; } }
            3 => { window.name = a.text().unwrap_or_default(); let name = window.name.clone(); self.name_program(&name); if handle != 0 { self.set_icon(id); } }
            4 => {
                let (_, _, [x, y]) = (a.number(), a.number(), a.ints::<2>());
                const SHOWS_MENU: u32 = 0x313;
                let at = self.on_screen(id, x as f64, y as f64);
                if handle != 0 { self.end_press(); unsafe { PostMessageW(handle, SHOWS_MENU, 0, (at.y as isize) << 16 | at.x as u16 as isize) }; }
            }
            5 | 6 => {
                let (_, _, edges) = (a.number(), a.number(), if code == 6 { a.number() } else { 0 });
                let part = if code == 5 { 2 } else { match edges { 1 => 12, 2 => 15, 4 => 10, 5 => 13, 6 => 16, 8 => 11, 9 => 14, 10 => 17, _ => return } };
                if handle == 0 || !self.is_pressed() { return; }
                self.end_press();
                let mut at = Point::default();
                unsafe { GetCursorPos(&mut at); PostMessageW(handle, WM_NCLBUTTONDOWN, part, (at.y as isize) << 16 | at.x as u16 as isize) };
            }
            7 | 8 => {
                let [w, h] = a.ints();
                if w < 0 || h < 0 { return self.fail(me, 2, "a size can't be negative"); }
                if let Some(surface) = self.surfaces.get_mut(&id) { *(if code == 7 { &mut surface.next.most } else { &mut surface.next.least }) = Some((w, h)); }
            }
            9 | 10 => {
                window.wants_max = code == 9;
                const MAXIMIZE: i32 = 3;
                const RESTORE: i32 = 9;
                if handle == 0 { return; }
                let is_max = unsafe { IsZoomed(handle) != 0 };
                if is_max != (code == 9) { unsafe { ShowWindow(handle, if code == 9 { MAXIMIZE } else { RESTORE }) }; } else { self.configure(id, true); }
            }
            11 | 12 => { if code == 11 { a.number(); } window.wants_full = code == 11; if handle != 0 { self.fill_screen(id, code == 11); } }
            13 => { const MINIMIZE: i32 = 6; if handle != 0 { unsafe { ShowWindow(handle, MINIMIZE) }; } }
            _ => a.is_bad = true,
        }
    }

    pub fn menu_request(&mut self, me: Id, id: Id, code: u16, a: &mut Request) {
        let Some(window) = self.windows.get_mut(&id).filter(|w| w.role == me) else { if code == 0 { self.forget(me); } return };
        match code {
            0 => { self.close_window(id); if let Some(window) = self.windows.get_mut(&id) { *window = Shown::new(window.xdg, window.scale); } self.forget(me); }
            1 => { if let Kind::Menu { grabs, .. } = &mut window.kind { *grabs = true; } self.menus.retain(|&other| other != id); self.menus.push(id); }
            2 => {
                let (positioner, token) = (a.number(), a.number());
                if let Some((Thing::Positioner(positioner), _)) = self.things.get(&positioner) { window.positioner = *positioner; }
                self.out.tell(me, 2, &[U(token)]);
                self.place_menu(id);
            }
            _ => a.is_bad = true,
        }
    }

    /// Whether Windows draws the frame and the title.
    fn has_frame(&self, id: Id) -> bool {
        // A program that never spoke about its frame and doesn't say where its own begins has none.
        self.surfaces.get(&id).and_then(|s| s.has_frame).unwrap_or(!self.knows_frames && self.windows.get(&id).is_some_and(|w| w.geometry.is_none()))
    }

    pub fn set_frame(&mut self, id: Id, has_frame: Option<bool>) {
        if let Some(surface) = self.surfaces.get_mut(&id) { surface.has_frame = has_frame; }
        let has_frame = self.has_frame(id);
        let Some(window) = self.windows.get_mut(&id) else { return };
        if window.window == 0 || window.look.has_frame.replace(has_frame) == has_frame { return; }
        let size = window.whole(window.dots, 96);
        unsafe { SetWindowPos(window.window, 0, 0, 0, size.0, size.1, KEEPS_PLACE | KEEPS_ORDER | STAYS_INACTIVE | FRAME_CHANGED) };
        self.configure(id, false);
    }

    /// The part of the surface that the window is about. Around it, programs draw shadows.
    fn inner(&self, id: Id) -> Rect {
        let (w, h) = self.surfaces.get(&id).map_or((0, 0), |s| s.size());
        let all = Rect::new(0, 0, w, h);
        match self.windows.get(&id).and_then(|w| w.geometry) { Some(geometry) if !geometry.is_empty() => geometry, _ => all }
    }

    /// A place on the surface as a place on the screen.
    fn on_screen(&self, id: Id, x: f64, y: f64) -> Point {
        let (Some(window), from) = (self.windows.get(&id), self.corner(id)) else { return Point::default() };
        let mut at = Point { x: ((x - from.0) * window.scale).round() as i32, y: ((y - from.1) * window.scale).round() as i32 };
        unsafe { ClientToScreen(window.window, &mut at) };
        at
    }

    /// Where on the surface the window's upper left corner is.
    pub fn corner(&self, id: Id) -> (f64, f64) {
        if matches!(self.windows.get(&id).map(|w| w.kind), Some(Kind::Menu { .. })) { let all = self.extent(id); return (all.x as f64, all.y as f64); }
        let inner = self.inner(id);
        (inner.x as f64, inner.y as f64)
    }

    /// Everything that a menu draws, with its shadow.
    fn extent(&self, id: Id) -> Rect { self.nodes(id).iter().fold(Rect::default(), |all, node| all.or(&node.at)) }

    /// Tells the program how large its window is, and what else is true about it.
    pub fn configure(&mut self, id: Id, always: bool) {
        let inner = self.inner(id);
        let version = self.windows.get(&id).and_then(|w| self.things.get(&w.role)).map_or(1, |t| t.1);
        let Some(window) = self.windows.get(&id) else { return };
        if window.kind != Kind::Top { return; }
        let frame = self.has_frame(id);
        let (is_full, is_max) = if window.window == 0 { (window.wants_full, window.wants_max) } else { (window.look.is_full.get(), unsafe { IsZoomed(window.window) != 0 }) };
        let size = if window.window != 0 {
            if window.is_hidden() { return; }
            let size = window.from_dots(window.dots);
            // It knows its own size best, unless the window was made larger or smaller.
            if window.to_dots((inner.w, inner.h)) == window.dots { (inner.w, inner.h) } else { size }
        } else if is_full || is_max {
            let screen = self.screens.iter().find(|s| s.is_first).or(self.screens.first());
            screen.map_or((0, 0), |s| {
                let (all, edges) = (if is_full { s.all } else { s.work }, if frame && !is_full { around(0, STYLE, true, false, (window.scale * 96.0) as u32).top } else { 0 });
                // A maximized window hides its borders beside the screen.
                window.from_dots((all.w, all.h + if edges != 0 { edges - around(0, STYLE, true, false, (window.scale * 96.0) as u32).left } else { 0 }))
            })
        } else { (0, 0) };
        let mut states = vec![];
        if is_max { states.push(1); }
        if is_full { states.push(2); }
        if window.is_sizing { states.push(3); }
        if window.is_active { states.push(4); }
        // So it draws no shadow and no round corners, as Windows does that.
        if !frame && version >= 2 { states.extend(5..=8); }
        if !always && window.told.as_ref().is_some_and(|told| *told == (size, states.clone())) { return; }
        let (role, xdg, is_first) = (window.role, window.xdg, window.serial == 0);
        if is_first {
            let (scale, screen) = (window.scale, self.screens.iter().find(|s| s.is_first).or(self.screens.first()));
            let most = screen.map_or((0, 0), |s| ((s.work.w as f64 / scale) as i32, (s.work.h as f64 / scale) as i32));
            if version >= 4 { self.out.tell(role, 2, &[I(most.0), I(most.1)]); }
            if version >= 5 { self.out.tell(role, 3, &[B(&[1u32, 2, 3, 4].map(u32::to_le_bytes).concat())]); }
        }
        let serial = self.next_serial();
        self.out.tell(role, 0, &[I(size.0), I(size.1), B(&states.iter().flat_map(|s| s.to_le_bytes()).collect::<Vec<u8>>())]);
        self.out.tell(xdg, 0, &[U(serial)]);
        if let Some(window) = self.windows.get_mut(&id) { (window.serial, window.told) = (serial, Some((size, states))); }
    }

    /// Finds a place for a menu and tells the program.
    fn place_menu(&mut self, id: Id) {
        let Some(&Shown { kind: Kind::Menu { on, .. }, positioner, .. }) = self.windows.get(&id) else { return };
        let area = self.area_around(on);
        let place = positioner.place(area);
        let serial = self.next_serial();
        let Some(window) = self.windows.get_mut(&id) else { return };
        (window.place, window.serial) = (place, serial);
        let (role, xdg) = (window.role, window.xdg);
        self.out.tell(role, 0, &[I(place.x), I(place.y), I(place.w), I(place.h)]);
        self.out.tell(xdg, 0, &[U(serial)]);
    }

    /// The part of the screen that is free for windows, as seen from the corner of this one.
    fn area_around(&self, id: Id) -> Rect {
        let Some(window) = self.windows.get(&id).filter(|w| w.window != 0) else { return Rect::new(-10_000, -10_000, 20_000, 20_000) };
        let (from, mut monitor) = (self.frame_corner(id), Monitor { size: size_of::<Monitor>() as u32, all: Edges::default(), work: Edges::default(), flags: 0, name: [0; 32] });
        unsafe { GetMonitorInfoW(MonitorFromWindow(window.window, 2), &mut monitor) };
        let (work, scale) = (monitor.work, window.scale);
        let to = |n: i32, from: i32| (n - from) as f64 / scale;
        let (x, y) = (to(work.left, from.x).ceil() as i32, to(work.top, from.y).ceil() as i32);
        Rect::new(x, y, to(work.right, from.x).floor() as i32 - x, to(work.bottom, from.y).floor() as i32 - y)
    }

    /// Where on the screen the corner is that menus on this window count from.
    fn frame_corner(&self, id: Id) -> Point { let inner = self.inner(id); self.on_screen(id, inner.x as f64, inner.y as f64) }

    /// Something was committed for a window.
    pub fn update_window(&mut self, id: Id, is_own: bool) {
        let has_content = self.surfaces.get(&id).is_some_and(|s| !s.picture.dots.is_empty());
        let Some(window) = self.windows.get(&id) else { return };
        if window.role == 0 { return; }
        if !has_content {
            if window.window != 0 { self.hide_window(id); }
            else if is_own && window.serial == 0 { if window.kind == Kind::Top { self.configure(id, true) } else { self.place_menu(id) } }
            return;
        }
        if window.window == 0 { self.open_window(id); } else { self.fit_window(id); }
        self.paint(id);
    }

    fn open_window(&mut self, id: Id) {
        let inner = self.inner(id);
        let extent = self.extent(id);
        let frame = self.has_frame(id);
        let cursor = self.cursor;
        let Some(window) = self.windows.get(&id) else { return };
        window.look.cursor.set(cursor);
        if let Kind::Menu { on, .. } = window.kind {
            const LAYERED: u32 = 0x0800_0000 | 0x0008_0000 | 0x80;
            let owner = self.windows.get(&on).map_or(0, |w| w.window);
            if owner == 0 { let role = window.role; return self.out.tell(role, 1, &[]); }
            window.look.is_popup.set(true);
            let handle = make(&window.look, LAYERED, POPUP, Rect::default(), owner);
            if let Some(window) = self.windows.get_mut(&id) { window.window = handle; window.dots = window.to_dots((extent.w, extent.h)); window.is_moved = true; }
            self.say_where(id);
            return;
        }

        window.look.has_frame.set(frame);
        window.look.is_full.set(false);
        window.set_limits();
        let dpi = (window.scale * 96.0).round() as u32;
        let dots = window.to_dots((inner.w, inner.h));
        let (w, h) = window.whole(dots, dpi);
        // In the middle of the window that it belongs to, or of the screen, and a bit beside the last one.
        let owner = self.windows.get(&window.owner).map_or_else(|| find_foreign(&window.foreign_owner), |w| w.window);
        let work = self.screens.iter().find(|s| s.is_first).or(self.screens.first()).map_or(Rect::new(0, 0, 1280, 720), |s| s.work);
        let middle = if owner != 0 { let mut edges = Edges::default(); unsafe { GetWindowRect(owner, &mut edges) }; Rect::new(edges.left, edges.top, edges.width(), edges.height()) } else { work };
        let beside = if owner != 0 { 0 } else { (self.windows.values().filter(|w| w.window != 0 && w.kind == Kind::Top).count() as i32 % 8) * (28.0 * window.scale) as i32 };
        let fit = |start: i32, size: i32, all: i32, from: i32, room: i32| (start + (size - all) / 2 + beside).min(from + room - all).max(from);
        let place = Rect::new(fit(middle.x, middle.w, w, work.x, work.w), fit(middle.y, middle.h, h, work.y, work.h), w, h);
        let handle = make(&window.look, 0, window.style(), place, owner);
        let (is_max, is_full) = (window.wants_max, window.wants_full);
        let Some(window) = self.windows.get_mut(&id) else { return };
        (window.window, window.dots, window.is_moved) = (handle, dots, true);
        unsafe {
            SetWindowTextW(handle, wide(&window.title).as_ptr());
            for (name, value) in [(OF_DISPLAY, self.hub), (OF_SURFACE, id as Handle)] { SetPropW(handle, wide(name).as_ptr(), value); }
            DragAcceptFiles(handle, 1);
            // Dots that the program leaves clear show what is behind the window.
            let nowhere = CreateRectRgn(0, 0, -1, -1);
            DwmEnableBlurBehindWindow(handle, &BlurBehind { flags: 3, is_on: 1, region: nowhere, on_maximized: 0 });
            DeleteObject(nowhere);
            const DARK_TITLE: u32 = 20;
            DwmSetWindowAttribute(handle, DARK_TITLE, (&(super::likes_dark() as u32) as *const u32).cast(), 4);
            ImmAssociateContextEx(handle, 0, 0);
        }
        self.set_icon(id);
        self.paint(id);
        const SHOW: i32 = 5;
        const SHOW_MAXIMIZED: i32 = 3;
        for window in self.windows.values().filter(|w| w.owner == id && w.window != 0) { unsafe { SetWindowLongPtrW(window.window, -8, handle) }; }
        unsafe { ShowWindow(handle, if is_max { SHOW_MAXIMIZED } else { SHOW }); SetForegroundWindow(handle) };
        if is_full { self.fill_screen(id, true); }
        self.say_where(id);
    }

    pub fn set_foreign_owner(&mut self, id: Id, name: String) {
        let Some(window) = self.windows.get_mut(&id) else { return };
        window.foreign_owner = name;
        if window.window != 0 { unsafe { SetWindowLongPtrW(window.window, -8, find_foreign(&window.foreign_owner)) }; }
    }

    /// A program that drew another size than the window has gets that, unless somebody else decides about it.
    fn fit_window(&mut self, id: Id) {
        let (inner, extent) = (self.inner(id), self.extent(id));
        let Some(window) = self.windows.get_mut(&id) else { return };
        if window.kind != Kind::Top {
            let dots = window.to_dots((extent.w, extent.h));
            if dots != window.dots { (window.dots, window.is_moved) = (dots, true); }
            return;
        }
        let style = window.style() | VISIBLE;
        if !window.look.is_full.get() && window.look.can_size.get() != (style & CAN_SIZE != 0) {
            let old = unsafe { GetWindowLongPtrW(window.window, -16) } as u32;
            unsafe { SetWindowLongPtrW(window.window, -16, (old & !CAN_SIZE | style & CAN_SIZE) as isize) };
        }
        window.set_limits();
        let dots = window.to_dots((inner.w, inner.h));
        if dots == window.dots || window.has_fixed_size() || window.answered != window.serial || window.is_hidden() { return; }
        (window.dots, window.is_moved) = (dots, true);
        let (w, h) = window.whole(dots, 96);
        unsafe { SetWindowPos(window.window, 0, 0, 0, w, h, KEEPS_PLACE | KEEPS_ORDER | STAYS_INACTIVE) };
    }

    /// Draws what changed since the last time.
    pub fn paint(&mut self, id: Id) {
        let nodes = self.nodes(id);
        let (corner, extent) = (self.corner(id), self.extent(id));
        let Some(window) = self.windows.get_mut(&id).filter(|w| w.window != 0) else { return };
        let (is_menu, scale) = (window.kind != Kind::Top, window.scale);
        let size = (window.dots.0.max(1), window.dots.1.max(1));
        if window.canvas.as_ref().is_none_or(|c| (c.w, c.h) != size) {
            window.look.shown.set((0, 0, 0));
            window.canvas = Canvas::new(size.0, size.1);
            window.is_moved = true;
            if let Some(canvas) = &window.canvas { window.look.shown.set((canvas.dc, canvas.w, canvas.h)); }
        }
        let Some(canvas) = &mut window.canvas else { return };
        // What each node covers. If the program drew just as many dots as there is room for, each stays what it is.
        let places: Vec<(Id, [f64; 4], Rect)> = nodes.iter().filter_map(|node| {
            let seen = self.surfaces.get(&node.id)?.seen();
            let side = |size: i32, drawn: f64| { let wanted = size as f64 * scale; if (wanted - drawn).abs() < 1.0 { drawn.round() as i32 } else { wanted.round() as i32 } };
            let at = |n: i32, from: f64| ((n as f64 - from) * scale).round() as i32;
            Some((node.id, seen, Rect::new(at(node.at.x, corner.0), at(node.at.y, corner.1), side(node.at.w, seen[2]), side(node.at.h, seen[3]))))
        }).collect();
        let mut clip = Rect::default();
        for (node, seen, place) in &places {
            let Some(surface) = self.surfaces.get_mut(node) else { continue };
            let hurt = std::mem::take(&mut surface.hurt);
            if hurt.is_empty() || window.is_moved { continue; }
            let (by_x, by_y) = (place.w as f64 / seen[2], place.h as f64 / seen[3]);
            // A dot more on each side, as the neighbours have a share in it if the size isn't the same.
            let more = if by_x == 1.0 && by_y == 1.0 { 0 } else { 2 };
            let (left, top) = (((hurt.x as f64 - seen[0]) * by_x).floor() as i32 - more, ((hurt.y as f64 - seen[1]) * by_y).floor() as i32 - more);
            let (right, bottom) = (((hurt.right() as f64 - seen[0]) * by_x).ceil() as i32 + more, ((hurt.bottom() as f64 - seen[1]) * by_y).ceil() as i32 + more);
            clip = clip.or(&Rect::new(place.x + left, place.y + top, right - left, bottom - top).and(place));
        }
        if std::mem::take(&mut window.is_moved) { clip = canvas.all(); }
        let clip = clip.and(&canvas.all());
        if !clip.is_empty() {
            let width = canvas.w;
            let covers = |place: &Rect| place.and(&clip) == clip;
            if !places.first().is_some_and(|(_, _, place)| covers(place)) {
                // While a window gets larger, the program needs a moment to draw the rest. Until then it's like its last corner.
                let rest = if is_menu { 0 } else { places.iter().find(|p| p.0 == id).and_then(|_| self.surfaces.get(&id)).map_or(0, |s| { let p = &s.picture; p.dots[p.dots.len() / 2 + p.w as usize / 2] }) };
                let dots = canvas.dots();
                for y in clip.y..clip.bottom() { dots[(y * width + clip.x) as usize..(y * width + clip.right()) as usize].fill(rest); }
            }
            let dots = canvas.dots();
            for (n, (node, seen, place)) in places.iter().enumerate() {
                if let Some(surface) = self.surfaces.get(node) { draw(dots, width, clip, &surface.picture, *seen, *place, n == 0); }
            }
            if !is_menu { canvas.show(window.window, clip); }
        }
        if is_menu { self.show_menu(id, extent); }
    }

    fn show_menu(&mut self, id: Id, extent: Rect) {
        let Some(&Shown { kind: Kind::Menu { on, .. }, place, .. }) = self.windows.get(&id) else { return };
        let (from, inner) = (self.frame_corner(on), self.inner(id));
        let Some(window) = self.windows.get(&id) else { return };
        let Some(canvas) = &window.canvas else { return };
        let to = |n: i32, from: i32| from + (n as f64 * window.scale).round() as i32;
        show_layer(window.window, canvas, to(place.x - inner.x + extent.x, from.x), to(place.y - inner.y + extent.y, from.y));
        const SHOW_INACTIVE: i32 = 8;
        if unsafe { GetWindowLongPtrW(window.window, -16) } as u32 & VISIBLE == 0 {
            unsafe { ShowWindow(window.window, SHOW_INACTIVE) };
            self.update_focus();
        }
    }

    /// Takes a window off the screen that the program could show again.
    fn hide_window(&mut self, id: Id) {
        self.close_window(id);
        if let Some(old) = self.windows.get_mut(&id) {
            let mut new = Shown::new(old.xdg, old.scale);
            (new.role, new.kind, new.owner, new.positioner) = (old.role, old.kind, old.owner, old.positioner);
            (new.title, new.name, new.own_icon) = (std::mem::take(&mut old.title), std::mem::take(&mut old.name), std::mem::take(&mut old.own_icon));
            new.foreign_owner = std::mem::take(&mut old.foreign_owner);
            *old = new;
        }
    }

    /// Everything about the window goes, and the menus on it with it.
    pub fn close_window(&mut self, id: Id) {
        self.menus.retain(|&menu| menu != id);
        let on_it: Vec<Id> = self.windows.iter().filter(|(_, w)| matches!(w.kind, Kind::Menu { on, .. } if on == id) && w.window != 0).map(|(&menu, _)| menu).collect();
        for menu in on_it { self.dismiss(menu); }
        self.leave_window(id);
        if let Some(window) = self.windows.get_mut(&id) && window.window != 0 {
            let handle = std::mem::take(&mut window.window);
            window.look.shown.set((0, 0, 0));
            window.canvas = None;
            const OWNER: u32 = 4;
            unsafe {
                // Otherwise Windows may choose any other window, even one of another program.
                let owner = GetWindow(handle, OWNER);
                if owner != 0 && GetActiveWindow() == handle && SetActiveWindow(owner) == 0 { SetForegroundWindow(owner); }
                DestroyWindow(handle);
            }
            LOOKS.with_borrow_mut(|all| all.remove(&handle));
        }
        self.update_focus();
    }

    fn dismiss(&mut self, menu: Id) {
        if let Some(window) = self.windows.get(&menu) { let role = window.role; self.out.tell(role, 1, &[]); }
        self.close_window(menu);
    }

    /// Somebody clicked elsewhere, so that all open menus close.
    pub fn dismiss_menus(&mut self) { while let Some(menu) = self.menus.pop() { self.dismiss(menu); } }

    fn fill_screen(&mut self, id: Id, is_full: bool) {
        let Some(window) = self.windows.get_mut(&id) else { return };
        let handle = window.window;
        if window.look.is_full.get() == is_full { return self.configure(id, true); }
        unsafe {
            if is_full {
                window.before_full.length = size_of::<Placement>() as u32;
                GetWindowPlacement(handle, &mut window.before_full);
                window.look.is_full.set(true);
                let mut monitor = Monitor { size: size_of::<Monitor>() as u32, all: Edges::default(), work: Edges::default(), flags: 0, name: [0; 32] };
                GetMonitorInfoW(MonitorFromWindow(handle, 2), &mut monitor);
                SetWindowLongPtrW(handle, -16, (POPUP | VISIBLE) as isize);
                SetWindowPos(handle, 0, monitor.all.left, monitor.all.top, monitor.all.width(), monitor.all.height(), KEEPS_ORDER | FRAME_CHANGED);
            } else {
                window.look.is_full.set(false);
                SetWindowLongPtrW(handle, -16, (window.style() | VISIBLE) as isize);
                let before = window.before_full;
                SetWindowPlacement(handle, &before);
                SetWindowPos(handle, 0, 0, 0, 0, 0, KEEPS_PLACE | KEEPS_SIZE | KEEPS_ORDER | FRAME_CHANGED);
            }
        }
        self.configure(id, false);
    }

    /// Windows changed something about a window.
    pub fn window_happened(&mut self, id: Id, what: u32, w: usize, l: isize) {
        let Some(window) = self.windows.get_mut(&id) else { return };
        let is_top = window.kind == Kind::Top;
        match what {
            WM_SIZE if is_top => {
                const MINIMIZED: usize = 1;
                if w == MINIMIZED { return self.dismiss_menus(); }
                window.dots = ((l & 0xffff) as i32, (l >> 16 & 0xffff) as i32);
                window.is_moved = true;
                self.configure(id, false);
                self.paint(id);
            }
            WM_MOVE if is_top => {
                let menus: Vec<Id> = self.windows.iter().filter(|(_, w)| w.window != 0 && w.kind != Kind::Top).map(|(&menu, _)| menu).collect();
                for menu in menus { let extent = self.extent(menu); self.show_menu(menu, extent); }
                self.say_where(id);
            }
            WM_ACTIVATE if is_top => {
                window.is_active = w & 0xffff != 0;
                if !window.is_active { self.dismiss_menus(); }
                self.configure(id, false);
            }
            WM_ENTERSIZEMOVE | WM_EXITSIZEMOVE => { window.is_sizing = what == WM_ENTERSIZEMOVE; self.configure(id, false); }
            WM_CLOSE => { let role = window.role; self.out.tell(role, if is_top { 1 } else { return }, &[]); }
            WM_DPICHANGED => {
                window.scale = (w & 0xffff) as f64 / 96.0;
                window.is_moved = true;
                window.set_limits();
                self.say_where(id);
            }
            WM_NCLBUTTONDOWN..=WM_NCMBUTTONDOWN => self.dismiss_menus(),
            _ => {}
        }
    }

    /// Tells the surfaces of a window which screen they are on, and how large things are there.
    fn say_where(&mut self, id: Id) {
        let Some(window) = self.windows.get(&id).filter(|w| w.window != 0) else { return };
        let (scale, monitor) = (window.scale, unsafe { MonitorFromWindow(window.window, 2) });
        let screen = self.screens.iter().position(|s| s.handle == monitor);
        let all: Vec<Id> = self.surfaces.keys().copied().filter(|&one| self.root(one) == id).collect();
        for one in all {
            self.tell_scale(one, scale);
            let Some(surface) = self.surfaces.get_mut(&one) else { continue };
            let old = std::mem::replace(&mut surface.screen, screen);
            if old == screen { continue; }
            for (code, screen) in [(1, old), (0, screen)] {
                let outputs: Vec<Id> = self.things.iter().filter(|(_, t)| matches!(t.0, Thing::Screen(n) if Some(n) == screen)).map(|(&id, _)| id).collect();
                for output in outputs { self.out.tell(one, code, &[U(output)]); }
            }
        }
    }

    pub fn tell_scale(&mut self, id: Id, scale: f64) {
        let Some(surface) = self.surfaces.get(&id) else { return };
        let (fraction, version) = (surface.fraction, self.things.get(&id).map_or(1, |t| t.1));
        if fraction != 0 { self.out.tell(fraction, 0, &[U((scale * 120.0).round() as u32)]); }
        if version >= 6 { self.out.tell(id, 2, &[I(scale.ceil() as i32)]); }
    }

    pub fn set_icon(&mut self, id: Id) {
        const SET_ICON: u32 = 0x80;
        let Some(window) = self.windows.get_mut(&id).filter(|w| w.window != 0 && w.kind == Kind::Top) else { return };
        let Icon { name, pictures } = &window.own_icon;
        let icon = match pictures.iter().max_by_key(|p| p.w) {
            Some(picture) => to_icon(picture, None),
            None => match name.as_deref().and_then(super::icon_of).or_else(|| super::icon_of(&window.name)) { Some(icon) => icon, None => return },
        };
        unsafe { for size in 0..2 { SendMessageW(window.window, SET_ICON, size, icon); } if window.icon != 0 { DestroyIcon(window.icon); } }
        window.icon = icon;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menus_find_a_place() {
        let area = Rect::new(0, 0, 100, 100);
        // Below a button, to the right.
        let mut menu = Positioner { size: (30, 40), beside: Rect::new(10, 10, 20, 5), anchor: 6, gravity: 8, may: 0, offset: (0, 1) };
        assert_eq!(menu.place(area), Rect::new(10, 16, 30, 40));
        // No room below, so it opens upwards, or it moves, or it gets smaller.
        menu.beside.y = 80;
        assert_eq!(menu.place(area), Rect::new(10, 86, 30, 40));
        menu.may = 8;
        assert_eq!(menu.place(area), Rect::new(10, 39, 30, 40));
        menu.may = 2;
        assert_eq!(menu.place(area), Rect::new(10, 60, 30, 40));
        menu.may = 32;
        assert_eq!(menu.place(area), Rect::new(10, 86, 30, 14));
        // In the middle of something.
        let hint = Positioner { size: (10, 10), beside: Rect::new(0, 0, 50, 50), ..Default::default() };
        assert_eq!(hint.place(area), Rect::new(20, 20, 10, 10));
    }
}
