//! The mouse and the keyboard. Wayland tells only the surface that they are at, and says when they come and go.

use super::desk::*;
use super::picture::{Rect, to_icon};
use super::surface::{Id, Role};
use super::window::*;
use super::{Display, Thing, wire::Arg::*, wire::Request};
use super::keys;
use crate::files::Open;
use crate::win::*;

/// A pointer that stays in its place, or inside of the window.
#[derive(Clone, Copy)]
struct Hold { me: Id, on: Id, is_locked: bool, lasts: bool, is_on: bool, hint: Option<(f64, f64)> }

#[derive(Default)]
pub struct Seat {
    pointers: Vec<(Id, u32)>,
    relatives: Vec<Id>,
    keyboards: Vec<(Id, u32)>,
    holds: Vec<Hold>,
    /// The surface under the mouse, and where on it.
    pub over: Option<Id>,
    pub at: (f64, f64),
    /// The buttons that are down, and since the first of them, the surface that hears of all of them.
    held: Vec<u32>,
    /// What draws the mouse pointer, if the program does that.
    cursor_of: Option<Id>,
    own_cursor: Handle,
    /// The window that gets the keys, and the surface that the program knows as the one that does.
    pub window: Option<Id>,
    pub focus: Option<Id>,
    keys: Vec<u32>,
    told: [u32; 3],
    layout: Handle,
    has_third: bool,
    keymap: Option<(Open, u32)>,
    /// The characters that the spare keys have, and when each was last needed.
    spare: Vec<(char, u32)>,
    spare_turn: u32,
    /// Parts of a step of the wheel that came already.
    wheel: [i32; 2],
}

const LEFT: u32 = 0x110;

/// Windows' own pointer for what the program wants it to look like.
fn pointer_like(shape: u32) -> usize {
    match shape {
        3 | 1 | 2 => if shape == 3 { 32651 } else { 32512 },
        4 | 16 | 17 => 32649,
        5 => 32650,
        6 => 32514,
        7 | 8 => 32515,
        9 | 10 => 32513,
        13 | 32 | 36 => 32646,
        14 | 15 => 32648,
        18 | 25 | 26 | 30 => 32644,
        19 | 22 | 27 | 31 => 32645,
        20 | 24 | 28 => 32643,
        21 | 23 | 29 => 32642,
        _ => 32512,
    }
}

impl Display {
    pub fn seat_request(&mut self, me: Id, version: u32, code: u16, a: &mut Request) {
        let Some((thing, _)) = self.things.get(&me) else { return };
        match (thing, code) {
            (Thing::Seat, 0) => { let new = a.number(); self.add(new, Thing::Pointer, version); self.seat.pointers.push((new, version)); self.come_over(new, version); }
            (Thing::Seat, 1) => { let new = a.number(); self.add(new, Thing::Keyboard, version); self.add_keyboard(new, version); }
            (Thing::Seat, 2) => self.fail(me, 0, "there is no touch screen"),
            (Thing::Seat, 3) | (Thing::Shapes | Thing::Relatives | Thing::Holds, 0) => self.forget(me),
            (Thing::Shape, 0) => self.forget(me),
            (Thing::Pointer, 0) => {
                let (_, surface, [x, y]) = (a.number(), a.number(), a.ints::<2>());
                let Some(Role::None | Role::Cursor { .. }) = self.surfaces.get(&surface).map(|s| s.role) else {
                    if surface == 0 { self.seat.cursor_of = None; self.set_cursor(0); } else { self.fail(me, 0, "this surface is something else already"); }
                    return;
                };
                if let Some(surface) = self.surface(surface) { surface.role = Role::Cursor { x, y }; }
                self.seat.cursor_of = Some(surface);
                self.make_cursor();
            }
            (Thing::Pointer, 1) => { self.seat.pointers.retain(|p| p.0 != me); self.forget(me); }
            (Thing::Keyboard, 0) => { self.seat.keyboards.retain(|k| k.0 != me); self.forget(me); }
            (Thing::Shapes, 1 | 2) => { let (new, _) = (a.number(), a.number()); self.add(new, Thing::Shape, version); }
            (Thing::Shape, 1) => {
                let (_, shape) = (a.number(), a.number());
                self.seat.cursor_of = None;
                self.set_cursor(unsafe { LoadCursorW(0, pointer_like(shape)) });
            }
            (Thing::Relatives, 1) => { let (new, _) = (a.number(), a.number()); self.add(new, Thing::Relative, version); self.seat.relatives.push(new); self.listen_to_mouse(); }
            (Thing::Relative, 0) => { self.seat.relatives.retain(|&r| r != me); self.forget(me); self.listen_to_mouse(); }
            (Thing::Holds, 1 | 2) => {
                let (new, on, _, _, lifetime) = (a.number(), a.number(), a.number(), a.number(), a.number());
                self.add(new, Thing::Hold, version);
                self.seat.holds.push(Hold { me: new, on, is_locked: code == 1, lasts: lifetime == 2, is_on: false, hint: None });
                self.update_holds();
            }
            (Thing::Hold, 0) => {
                if let Some(at) = self.seat.holds.iter().position(|h| h.me == me) { self.let_loose(at); self.seat.holds.remove(at); }
                self.forget(me);
            }
            (Thing::Hold, 1 | 2) => {
                let Some(hold) = self.seat.holds.iter_mut().find(|h| h.me == me) else { return };
                if hold.is_locked && code == 1 { hold.hint = Some((a.fixed(), a.fixed())); } else { a.number(); }
            }
            _ => a.is_bad = true,
        }
    }

    // The mouse

    fn tell_pointers(&mut self, mut event: impl FnMut(&mut super::Out, Id, u32)) { for (id, version) in &self.seat.pointers { event(&mut self.out, *id, *version); } }

    /// The events that belong together end here.
    fn end_frame(&mut self) { self.tell_pointers(|out, id, version| if version >= 5 { out.tell(id, 5, &[]); }); }

    /// A new one hears where the mouse is already.
    fn come_over(&mut self, new: Id, version: u32) {
        let (Some(over), (x, y), serial) = (self.seat.over, self.seat.at, self.next_serial()) else { return };
        self.out.tell(new, 0, &[U(serial), U(over), F(x), F(y)]);
        if version >= 5 { self.out.tell(new, 5, &[]); }
    }

    /// The mouse is over another surface now, or over none.
    fn go_over(&mut self, new: Option<Id>, x: f64, y: f64) {
        if self.seat.over == new { return; }
        if let Some(old) = self.seat.over.take() {
            let serial = self.next_serial();
            self.tell_pointers(|out, id, _| out.tell(id, 1, &[U(serial), U(old)]));
            self.end_frame();
        }
        if let Some(new) = new {
            let serial = self.next_serial();
            (self.seat.over, self.seat.at) = (Some(new), (x, y));
            self.tell_pointers(|out, id, _| out.tell(id, 0, &[U(serial), U(new), F(x), F(y)]));
            self.end_frame();
        }
        self.update_holds();
    }

    /// The surface at a place of a window, and where on that surface it is.
    pub fn surface_at(&self, root: Id, x: f64, y: f64) -> Option<(Id, f64, f64)> {
        self.nodes(root).iter().rev().find_map(|node| {
            let (on_x, on_y) = (x - node.at.x as f64, y - node.at.y as f64);
            let is_there = node.at.has(x, y) && self.surfaces.get(&node.id)?.input.as_ref().is_none_or(|region| region.has(on_x, on_y));
            is_there.then_some((node.id, on_x, on_y))
        })
    }

    /// Where a dot of the window is, in the program's measure.
    pub fn from_window(&self, root: Id, x: i32, y: i32) -> (f64, f64) {
        let (corner, scale) = (self.corner(root), self.windows.get(&root).map_or(1.0, |w| w.scale));
        (corner.0 + x as f64 / scale, corner.1 + y as f64 / scale)
    }

    fn moved(&mut self, root: Id, x: i32, y: i32) {
        if self.seat.holds.iter().any(|h| h.is_on && h.is_locked) { return; }
        let (x, y) = self.from_window(root, x, y);
        if self.exchange.is_dragging() { return self.drag_over(root, x, y); }
        let time = unsafe { GetMessageTime() } as u32;
        let found = if self.seat.held.is_empty() { self.surface_at(root, x, y) } else {
            // All goes to the surface where the first button was pressed, also from outside of it.
            self.seat.over.map(|id| { let at = self.nodes(self.root(id)).iter().find(|n| n.id == id).map_or((0, 0), |n| (n.at.x, n.at.y)); (id, x - at.0 as f64, y - at.1 as f64) })
        };
        let Some((id, x, y)) = found else { return self.go_over(None, 0.0, 0.0) };
        if self.seat.over != Some(id) { return self.go_over(Some(id), x, y); }
        if self.seat.at == (x, y) || self.out.is_slow() { return; }
        self.seat.at = (x, y);
        self.tell_pointers(|out, id, _| out.tell(id, 2, &[U(time), F(x), F(y)]));
        self.end_frame();
    }

    pub fn mouse_happened(&mut self, root: Id, what: u32, w: usize, l: isize) {
        let (time, (x, y)) = (unsafe { GetMessageTime() } as u32, (l as i16 as i32, (l >> 16) as i16 as i32));
        let window = self.windows.get(&root).map_or(0, |w| w.window);
        match what {
            WM_MOUSEMOVE => {
                if has_mouse() {
                    const TELLS_LEAVING: u32 = 2;
                    unsafe { TrackMouseEvent(&mut Track { size: size_of::<Track>() as u32, what: TELLS_LEAVING, window, time: 0 }) };
                }
                self.moved(root, x, y);
            }
            WM_MOUSELEAVE => if self.seat.held.is_empty() && self.seat.over.is_some_and(|over| self.root(over) == root) { self.go_over(None, 0.0, 0.0); },
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                let (axis, steps) = ((what == WM_MOUSEHWHEEL) as usize, (w >> 16) as i16 as i32);
                // Windows counts upwards, and Linux downwards.
                let steps = if axis == 0 { -steps } else { steps };
                if self.seat.over.is_none() { return; }
                const ONE: i32 = 120;
                self.seat.wheel[axis] += steps;
                let whole = self.seat.wheel[axis] / ONE;
                self.seat.wheel[axis] -= whole * ONE;
                self.tell_pointers(|out, id, version| {
                    if version >= 5 { out.tell(id, 6, &[U(0)]); }
                    if version >= 8 { out.tell(id, 9, &[U(axis as u32), I(steps)]); } else if version >= 5 && whole != 0 { out.tell(id, 8, &[U(axis as u32), I(whole)]); }
                    out.tell(id, 4, &[U(time), U(axis as u32), F(steps as f64 * 15.0 / ONE as f64)]);
                });
                self.end_frame();
            }
            WM_CAPTURECHANGED => if l != window && !self.seat.held.is_empty() { self.release_all(time); },
            WM_INPUT => self.raw_move(l),
            _ => {
                let (button, is_down) = match what { 0x201 | 0x203 => (LEFT, true), 0x202 => (LEFT, false), 0x204 | 0x206 => (LEFT + 1, true), 0x205 => (LEFT + 1, false), 0x207 | 0x209 => (LEFT + 2, true), 0x208 => (LEFT + 2, false), 0x20b | 0x20d => (LEFT + 2 + (w >> 16) as u32, true), 0x20c => (LEFT + 2 + (w >> 16) as u32, false), _ => return };
                self.moved(root, x, y);
                if is_down {
                    if self.seat.held.is_empty() { unsafe { SetCapture(window) }; }
                    if !self.seat.held.contains(&button) { self.seat.held.push(button); }
                } else {
                    let Some(at) = self.seat.held.iter().position(|&b| b == button) else { return };
                    self.seat.held.remove(at);
                    if self.exchange.is_dragging() { self.seat.held.clear(); self.drop_dragged(); }
                }
                // With a menu open, a click where nothing of the program is closes it.
                if is_down && self.seat.over.is_none() { self.dismiss_menus(); }
                self.tell_button(button, is_down, time);
                if self.seat.held.is_empty() && !is_down {
                    unsafe { ReleaseCapture() };
                    self.update_holds();
                    self.moved(root, x, y);
                }
            }
        }
    }

    fn tell_button(&mut self, button: u32, is_down: bool, time: u32) {
        if self.seat.over.is_none() { return; }
        let serial = self.next_serial();
        self.tell_pointers(|out, id, _| out.tell(id, 3, &[U(serial), U(time), U(button), U(is_down as u32)]));
        self.end_frame();
    }

    fn release_all(&mut self, time: u32) { for button in std::mem::take(&mut self.seat.held) { self.tell_button(button, false, time); } }

    pub fn is_pressed(&self) -> bool { !self.seat.held.is_empty() }
    /// Windows takes over what the mouse does until its button goes up.
    pub fn end_press(&mut self) {
        self.seat.held.clear();
        self.go_over(None, 0.0, 0.0);
        unsafe { ReleaseCapture() };
    }

    /// The same for something that is dragged.
    pub fn start_press_over(&mut self) { self.go_over(None, 0.0, 0.0); }

    fn set_cursor(&mut self, cursor: Handle) {
        self.cursor = cursor;
        for window in self.windows.values() { window.look.cursor.set(cursor); }
        if self.seat.over.is_some() { unsafe { SetCursor(cursor) }; }
        if self.seat.own_cursor != 0 && self.seat.own_cursor != cursor { unsafe { DestroyIcon(std::mem::take(&mut self.seat.own_cursor)) }; }
    }

    /// Makes the mouse pointer that the program drew.
    pub fn make_cursor(&mut self) {
        let Some(surface) = self.seat.cursor_of.and_then(|id| self.surfaces.get(&id)) else { return };
        let Role::Cursor { x, y } = surface.role else { return };
        if surface.picture.dots.is_empty() { return self.set_cursor(0); }
        let scale = self.seat.over.and_then(|id| self.windows.get(&self.root(id))).map_or(self.scale, |w| w.scale);
        let (size, to) = (surface.size(), |n: i32| (n as f64 * scale).round() as i32);
        let (w, h) = (to(size.0).max(1), to(size.1).max(1));
        let hot = Some((to(x), to(y)));
        let cursor = if (w, h) == (surface.picture.w, surface.picture.h) { to_icon(&surface.picture, hot) } else { to_icon(&surface.picture.scaled(w, h), hot) };
        self.set_cursor(cursor);
        self.seat.own_cursor = cursor;
    }

    // A mouse that only moves

    fn listen_to_mouse(&mut self) {
        const ENDS: u32 = 1;
        let window = self.seat.over.and_then(|id| self.windows.get(&self.root(id))).map_or(0, |w| w.window);
        let wants = !self.seat.relatives.is_empty() && window != 0;
        unsafe { RegisterRawInputDevices(&RawDevice { page: 1, usage: 2, flags: if wants { 0 } else { ENDS }, window: if wants { window } else { 0 } }, 1, size_of::<RawDevice>() as u32) };
    }

    fn raw_move(&mut self, which: isize) {
        const READ: u32 = 0x1000_0003;
        const HEAD: u32 = 24;
        let (mut mouse, mut size) = (RawMouse::default(), size_of::<RawMouse>() as u32);
        if unsafe { GetRawInputData(which, READ, (&mut mouse as *mut RawMouse).cast(), &mut size, HEAD) } == u32::MAX { return; }
        const SAYS_PLACE: u16 = 1;
        if mouse.kind != 0 || mouse.flags & SAYS_PLACE != 0 || (mouse.x, mouse.y) == (0, 0) || self.seat.over.is_none() { return; }
        let mut now = [0u64; 2];
        unsafe { crate::calls::clock(1, now.as_mut_ptr() as u64) };
        let micros = now[0] * 1_000_000 + now[1] / 1000;
        for relative in self.seat.relatives.clone() {
            let (x, y) = (mouse.x as f64, mouse.y as f64);
            self.out.tell(relative, 0, &[U((micros >> 32) as u32), U(micros as u32), F(x), F(y), F(x), F(y)]);
        }
        self.end_frame();
    }

    /// Holds the mouse while it's over the surface that wanted it, and lets it go otherwise.
    fn update_holds(&mut self) {
        self.listen_to_mouse();
        let has_keys = |all: &Display, on: Id| all.seat.window == Some(all.root(on));
        for at in 0..self.seat.holds.len() {
            let hold = self.seat.holds[at];
            let should = self.seat.over == Some(hold.on) && has_keys(self, hold.on);
            if hold.is_on == should { continue; }
            if !should { self.let_loose(at); continue; }
            let Some(window) = self.windows.get(&self.root(hold.on)).map(|w| w.window) else { continue };
            self.seat.holds[at].is_on = true;
            let (mut edges, mut corner, mut now) = (Edges::default(), Point::default(), Point::default());
            unsafe { GetClientRect(window, &mut edges); ClientToScreen(window, &mut corner); GetCursorPos(&mut now); }
            let inside = if hold.is_locked { Edges { left: now.x, top: now.y, right: now.x + 1, bottom: now.y + 1 } } else { Edges { left: corner.x, top: corner.y, right: corner.x + edges.right, bottom: corner.y + edges.bottom } };
            unsafe { ClipCursor(&inside) };
            self.out.tell(hold.me, 0, &[]);
        }
    }

    fn let_loose(&mut self, at: usize) {
        let hold = self.seat.holds[at];
        if !hold.is_on { return; }
        self.seat.holds[at].is_on = false;
        unsafe { ClipCursor(std::ptr::null()) };
        if let (Some((x, y)), Some(window)) = (hold.hint, self.windows.get(&self.root(hold.on))) {
            let corner = self.corner(self.root(hold.on));
            let mut to = Point { x: ((x - corner.0) * window.scale) as i32, y: ((y - corner.1) * window.scale) as i32 };
            unsafe { ClientToScreen(window.window, &mut to); SetCursorPos(to.x, to.y); }
        }
        self.out.tell(hold.me, 1, &[]);
        // It was for once only, so nothing turns it on again.
        if !hold.lasts { self.seat.holds[at].on = 0; }
    }

    // The keyboard

    fn make_keymap(&mut self) {
        let layout = unsafe { GetKeyboardLayout(0) };
        if self.seat.keymap.is_none() || self.seat.layout != layout { self.write_keymap(layout); }
    }

    /// Gives each of these characters a key that no keyboard has.
    /// Which spare key has each of these characters, of which there are at most as many as such keys. Programs may need
    /// long to read a new table, so characters keep their keys until others need them.
    pub fn spare_keys(&mut self, characters: &[char]) -> (Vec<u32>, bool) {
        self.seat.spare_turn += 1;
        let (turn, all, mut is_new) = (self.seat.spare_turn, &mut self.seat.spare, false);
        for spare in all.iter_mut().filter(|s| characters.contains(&s.0)) { spare.1 = turn; }
        for &c in characters {
            if all.iter().any(|s| s.0 == c) { continue; }
            is_new = true;
            if all.len() < keys::SPARE.count() { all.push((c, turn)); } else if let Some(oldest) = all.iter_mut().min_by_key(|s| s.1) { *oldest = (c, turn); }
        }
        if is_new {
            self.write_keymap(self.seat.layout);
            for (id, _) in self.seat.keyboards.clone() { self.tell_keymap(id); }
        }
        (characters.iter().filter_map(|c| Some(keys::SPARE.start() + self.seat.spare.iter().position(|s| s.0 == *c)? as u32)).collect(), is_new)
    }

    fn write_keymap(&mut self, layout: Handle) {
        let keys::Layout { text, has_third } = keys::describe(layout, &self.seat.spare.iter().map(|s| s.0).collect::<Vec<_>>());
        let bytes = [text.as_bytes(), b"\0"].concat();
        (self.seat.layout, self.seat.has_third) = (layout, has_third);
        self.seat.keymap = crate::files::with_text(&bytes).map(|open| (open, bytes.len() as u32));
    }

    fn tell_keymap(&mut self, keyboard: Id) { if let Some((open, size)) = &self.seat.keymap { self.out.tell(keyboard, 0, &[U(1), File(open), U(*size)]); } }

    fn add_keyboard(&mut self, new: Id, version: u32) {
        self.make_keymap();
        self.tell_keymap(new);
        if version >= 4 {
            let (mut delay, mut speed) = (1u32, 31u32);
            const DELAY: u32 = 0x16;
            const SPEED: u32 = 0xa;
            unsafe { SystemParametersInfoW(DELAY, 0, (&mut delay as *mut u32).cast(), 0); SystemParametersInfoW(SPEED, 0, (&mut speed as *mut u32).cast(), 0); }
            // From two and a half a second up to thirty, and after a quarter of a second up to a whole one.
            self.out.tell(new, 5, &[I((2.5 + speed.min(31) as f64 * 27.5 / 31.0).round() as i32), I((delay.min(3) as i32 + 1) * 250)]);
        }
        self.seat.keyboards.push((new, version));
        if let Some(focus) = self.seat.focus {
            let serial = self.next_serial();
            self.out.tell(new, 1, &[U(serial), U(focus), B(&[])]);
            self.tell_modifiers(true);
        }
    }

    fn tell_modifiers(&mut self, always: bool) {
        let (is_down, is_locked) = (|key: i32| unsafe { GetKeyState(key) } < 0, |key: i32| unsafe { GetKeyState(key) } & 1 != 0);
        let mut held = keys::held(&self.seat.keys, self.seat.has_third);
        // One of them may have been pressed before the window was there to hear of it.
        for (key, bit) in [(0x10, keys::SHIFT), (0xa2, if self.seat.has_third && is_down(0xa5) { 0 } else { keys::CONTROL }), (0xa3, keys::CONTROL), (0xa4, keys::ALT)] { if is_down(key) { held |= bit; } }
        let locked = if is_locked(0x14) { keys::CAPITALS } else { 0 } | if is_locked(0x90) { keys::NUMBERS } else { 0 };
        let new = [held, 0, locked];
        if !always && self.seat.told == new { return; }
        self.seat.told = new;
        let serial = self.next_serial();
        for (id, _) in self.seat.keyboards.clone() { self.out.tell(id, 4, &[U(serial), U(held), U(0), U(locked), U(0)]); }
    }

    /// Menus get the keys while they are open, and otherwise the window itself.
    pub fn update_focus(&mut self) {
        let of_menu = |all: &Display| all.menus.iter().rev().copied().find(|menu| all.windows.get(menu).is_some_and(|w| w.window != 0));
        let wanted = self.seat.window.map(|window| of_menu(self).unwrap_or(window)).filter(|id| self.surfaces.contains_key(id));
        if wanted == self.seat.focus { return; }
        if let Some(old) = self.seat.focus.take() {
            let serial = self.next_serial();
            for (id, _) in self.seat.keyboards.clone() { self.out.tell(id, 2, &[U(serial), U(old)]); }
            self.text_leaves(old);
        }
        if let Some(new) = wanted {
            self.seat.focus = Some(new);
            self.offer_clipboard();
            let serial = self.next_serial();
            for (id, _) in self.seat.keyboards.clone() { self.out.tell(id, 1, &[U(serial), U(new), B(&[])]); }
            self.tell_modifiers(true);
            self.text_enters(new);
        }
    }

    pub fn key_happened(&mut self, root: Id, what: u32, w: usize, l: isize) {
        match what {
            WM_SETFOCUS => { self.seat.window = Some(root); self.seat.keys.clear(); self.update_focus(); self.update_holds(); }
            WM_KILLFOCUS => if self.seat.window == Some(root) { self.write_gathered(); self.seat.window = None; self.seat.keys.clear(); self.update_focus(); self.update_holds(); },
            WM_INPUTLANGCHANGE => {
                let before = self.seat.layout;
                self.make_keymap();
                if before != self.seat.layout { for (id, _) in self.seat.keyboards.clone() { self.tell_keymap(id); } }
            }
            _ => {
                let (is_down, mut scan, is_extended) = (matches!(what, WM_KEYDOWN | WM_SYSKEYDOWN), (l >> 16 & 0xff) as u32, l >> 24 & 1 != 0);
                // The input method has taken this one, or there is only a character, which comes next.
                const TAKEN: usize = 0xe5;
                const ONLY_TEXT: usize = 0xe7;
                if matches!(w & 0xffff, TAKEN | ONLY_TEXT) { return; }
                // On some keyboards, Windows makes a control key up for each one for third meanings.
                if w == 0x11 && !is_extended && self.seat.has_third && comes_with_alt() { return; }
                if scan == 0 { const TO_SCAN: u32 = 0; scan = unsafe { MapVirtualKeyExW(w as u32, TO_SCAN, self.seat.layout) }; }
                let key = keys::number(scan, is_extended);
                let at = self.seat.keys.iter().position(|&k| k == key);
                // Programs repeat keys by themselves.
                if key == 0 || is_down == at.is_some() || self.seat.focus.is_none() { return; }
                match at { Some(at) => { self.seat.keys.remove(at); } None => self.seat.keys.push(key) }
                self.press_after_text(key, is_down);
            }
        }
    }

    pub fn press(&mut self, key: u32, is_down: bool) {
        self.tell_key(key, is_down);
        self.tell_modifiers(false);
    }

    pub fn tell_key(&mut self, key: u32, is_down: bool) {
        let (serial, time) = (self.next_serial(), unsafe { GetMessageTime() } as u32);
        for (id, _) in self.seat.keyboards.clone() { self.out.tell(id, 3, &[U(serial), U(time), U(key), U(is_down as u32)]); }
    }

    /// The window goes away, and with it what the mouse and the keys had to do with it.
    pub fn leave_window(&mut self, root: Id) {
        if self.seat.over.is_some_and(|over| self.root(over) == root) { self.seat.held.clear(); self.go_over(None, 0.0, 0.0); }
        if self.seat.window == Some(root) { self.seat.window = None; self.seat.keys.clear(); }
        self.update_focus();
    }

    pub fn lose_surface(&mut self, id: Id) {
        if self.seat.over == Some(id) { self.seat.held.clear(); self.go_over(None, 0.0, 0.0); }
        if self.seat.cursor_of == Some(id) { self.seat.cursor_of = None; }
        if self.seat.focus == Some(id) { self.update_focus(); }
        for at in 0..self.seat.holds.len() { if self.seat.holds[at].on == id { self.let_loose(at); self.seat.holds[at].on = 0; } }
    }

    /// Where the program's own text is being written, in dots of the window.
    pub fn to_window(&self, id: Id, at: Rect) -> Option<(Window, Rect)> {
        let root = self.root(id);
        let (window, corner) = (self.windows.get(&root)?, self.corner(root));
        let node = self.nodes(root).into_iter().find(|n| n.id == id)?.at;
        let to = |n: i32, from: f64| ((n as f64 - from) * window.scale).round() as i32;
        Some((window.window, Rect::new(to(node.x + at.x, corner.0), to(node.y + at.y, corner.1), to(at.w, 0.0), to(at.h, 0.0))))
    }
}

/// Whether the key beside the space bar that gives third meanings went down or up at the same moment.
fn comes_with_alt() -> bool {
    let (mut next, mut time) = (Message::default(), 0);
    unsafe { time += GetMessageTime(); PeekMessageW(&mut next, 0, WM_KEYDOWN, WM_SYSKEYUP, 0) != 0 && next.w == 0x12 && next.l >> 24 & 1 != 0 && next.time == time as u32 }
}

/// Whether the mouse is anywhere near. Windows can be on a desktop that isn't shown.
fn has_mouse() -> bool {
    thread_local! { static HAS: bool = {
        const GETS_INPUT: i32 = 6;
        let mut answer = 0i32;
        unsafe { GetUserObjectInformationW(GetThreadDesktop(GetCurrentThreadId()), GETS_INPUT, (&mut answer as *mut i32).cast(), 4, std::ptr::null_mut()) == 0 || answer != 0 }
    } }
    HAS.with(|has| *has)
}
