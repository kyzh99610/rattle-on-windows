//! Text that isn't typed letter by letter, such as Chinese: an input method of Windows writes it. Programs that know of
//! such show what is being written themselves. For all others, each finished character becomes a key that is pressed.

use super::desk::*;
use super::keys::SPARE;
use super::picture::Rect;
use super::surface::Id;
use super::window::{WM_IME_COMPOSITION, WM_IME_START};
use super::{Display, Thing, wire::Arg::*, wire::Request};
use crate::win::Handle;

#[derive(Clone, Copy, Default)]
struct State { is_on: bool, is_secret: bool, at: Option<Rect> }

/// A place of the program that text can go to.
struct Input { id: Id, commits: u32, next: State, now: State }

#[derive(Default)]
pub struct Text { inputs: Vec<Input>, is_writing: bool }

impl Display {
    pub fn text_request(&mut self, me: Id, version: u32, code: u16, a: &mut Request) {
        if matches!(self.things.get(&me), Some((Thing::Texts, _))) {
            match code {
                0 => self.forget(me),
                1 => {
                    let (new, _) = (a.number(), a.number());
                    self.add(new, Thing::Text, version);
                    self.text.inputs.push(Input { id: new, commits: 0, next: State::default(), now: State::default() });
                    if let Some(focus) = self.seat.focus { self.out.tell(new, 0, &[U(focus)]); }
                    self.turn_method();
                }
                _ => a.is_bad = true,
            }
            return;
        }
        let Some(input) = self.text.inputs.iter_mut().find(|i| i.id == me) else { return };
        match code {
            0 => { self.text.inputs.retain(|i| i.id != me); self.forget(me); self.turn_method(); }
            1 => input.next = State { is_on: true, ..State::default() },
            2 => input.next = State::default(),
            3 => { a.text(); a.ints::<2>(); }
            4 => { a.number(); }
            5 => {
                let (hints, purpose) = (a.number(), a.number());
                const IS_SECRET: u32 = 0x40 | 0x80;
                input.next.is_secret = hints & IS_SECRET != 0 || matches!(purpose, 8 | 9);
            }
            6 => { let [x, y, w, h] = a.ints(); input.next.at = Some(Rect { x, y, w, h }); }
            7 => {
                input.commits = input.commits.wrapping_add(1);
                let (was, is) = (input.now.is_on && !input.now.is_secret, input.next.is_on && !input.next.is_secret);
                input.now = input.next;
                if was != is { self.turn_method(); }
                self.place_method();
            }
            _ => a.is_bad = true,
        }
    }

    pub fn text_enters(&mut self, surface: Id) {
        for input in &self.text.inputs { self.out.tell(input.id, 0, &[U(surface)]); }
        self.turn_method();
    }

    pub fn text_leaves(&mut self, surface: Id) {
        for input in &mut self.text.inputs {
            self.out.tell(input.id, 1, &[U(surface)]);
            (input.next, input.now) = (State::default(), State::default());
        }
    }

    fn focused_window(&self) -> Option<&super::Shown> { self.windows.get(&self.seat.window?).filter(|w| w.window != 0) }

    /// Lets the input method have the keys where they write text, and nowhere else.
    fn turn_method(&mut self) {
        const USUAL: u32 = 0x10;
        let knows = !self.text.inputs.is_empty();
        let is_on = !knows || self.text.inputs.iter().any(|i| i.now.is_on && !i.now.is_secret);
        let Some(shown) = self.focused_window() else { return };
        shown.look.writes_itself.set(knows);
        unsafe { ImmAssociateContextEx(shown.window, 0, if is_on { USUAL } else { 0 }) };
    }

    /// Its list of characters opens beside what is being written.
    fn place_method(&mut self) {
        let Some(at) = self.text.inputs.iter().find(|i| i.now.is_on).and_then(|i| i.now.at) else { return };
        let (Some((on, at)), Some(window)) = (self.seat.focus.and_then(|focus| self.to_window(focus, at)), self.focused_window().map(|w| w.window)) else { return };
        // A menu has the keys, but not for Windows.
        let mut corner = Point { x: at.x, y: at.y };
        unsafe { ClientToScreen(on, &mut corner); ScreenToClient(window, &mut corner) };
        let at = Rect::new(corner.x, corner.y, at.w, at.h);
        let (point, area) = (Point { x: at.x, y: at.y }, Edges { left: at.x, top: at.y, right: at.right().max(at.x + 1), bottom: at.bottom().max(at.y + 1) });
        const AT_POINT: u32 = 2;
        const BESIDE: u32 = 0x80;
        with_method(window, |method| unsafe {
            ImmSetCompositionWindow(method, &InputForm { style: AT_POINT, at: point, area });
            ImmSetCandidateWindow(method, &CandidateForm { index: 0, style: BESIDE, at: point, area });
        });
    }

    pub fn text_happened(&mut self, root: Id, what: u32, l: isize) {
        let Some(window) = self.windows.get(&root).map(|w| w.window) else { return };
        const WRITING: u32 = 8;
        const CURSOR: u32 = 0x80;
        const DONE: u32 = 0x800;
        let has = |part: u32| l as u32 & part != 0;
        let read = |what: u32| with_method(window, |method| unsafe {
            let size = ImmGetCompositionStringW(method, what, std::ptr::null_mut(), 0).max(0) as usize;
            let mut text = vec![0u16; size / 2];
            ImmGetCompositionStringW(method, what, text.as_mut_ptr().cast(), size as u32);
            text
        }).unwrap_or_default();
        if what == WM_IME_START { self.place_method(); return; }
        let done = if what == WM_IME_COMPOSITION && has(DONE) { String::from_utf16_lossy(&read(DONE)) } else { String::new() };
        let writing = if what == WM_IME_COMPOSITION && has(WRITING) { read(WRITING) } else { vec![] };
        if self.text.inputs.is_empty() { return self.type_text(&done); }
        let cursor = if has(CURSOR) { with_method(window, |method| unsafe { ImmGetCompositionStringW(method, CURSOR, std::ptr::null_mut(), 0) }).unwrap_or(0).max(0) as usize } else { writing.len() };
        let (before, text) = (String::from_utf16_lossy(&writing[..cursor.min(writing.len())]).len() as i32, String::from_utf16_lossy(&writing));
        if done.is_empty() && text.is_empty() && !self.text.is_writing { return; }
        self.text.is_writing = !text.is_empty();
        for input in self.text.inputs.iter().filter(|i| i.now.is_on) {
            self.out.tell(input.id, 2, &[T(&text), I(before), I(before)]);
            if !done.is_empty() { self.out.tell(input.id, 3, &[T(&done)]); }
            self.out.tell(input.id, 5, &[U(input.commits)]);
        }
    }

    /// Presses a key for each character, after saying which one means what.
    fn type_text(&mut self, text: &str) {
        let all: Vec<char> = text.chars().collect();
        for part in all.chunks(SPARE.count()) {
            self.spare_keys(part);
            for n in 0..part.len() as u32 { for is_down in [true, false] { self.tell_key(SPARE.start() + n, is_down); } }
        }
    }
}

fn with_method<T>(window: Window, run: impl FnOnce(Handle) -> T) -> Option<T> {
    let method = unsafe { ImmGetContext(window) };
    if method == 0 { return None; }
    let result = run(method);
    unsafe { ImmReleaseContext(window, method) };
    Some(result)
}
