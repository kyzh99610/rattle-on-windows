//! What programs give to each other: the clipboard, and things that are dragged with the mouse.
//!
//! On Wayland, whoever offers something says in which forms, and writes it into a pipe once somebody wants it. Windows'
//! clipboard has the content itself. So this fetches what a program copies, and gives programs what Windows has.

use super::desk::*;
use super::picture::Canvas;
use super::surface::{Id, Role};
use super::window::Kind;
use super::{Display, FETCHED, Thing, wire::Arg::*, wire::Request};
use crate::events;
use crate::files::{self, Open, What};
use crate::pipes;
use crate::win::*;
use std::collections::HashMap;
use std::sync::mpsc;

const TEXT: [&str; 5] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain", "STRING", "TEXT"];
const HTML: &str = "text/html";
const PNG: &str = "image/png";
const BMP: &str = "image/bmp";
const FILES: &str = "text/uri-list";

const UNICODE_TEXT: u32 = 13;
const PICTURE: u32 = 8;
const FILE_LIST: u32 = 15;

#[derive(Default)]
struct Source { forms: Vec<String>, actions: u32 }

/// Where what was offered comes from.
#[derive(Clone)]
enum From { Source(Id), Windows, Files(String) }

struct Offer { from: From, actions: u32, is_dragged: bool }

struct Drag { source: Id, icon: Id, over: Option<(Id, Id)>, has_taker: bool, action: u32, window: Window }

#[derive(Default)]
pub struct Exchange {
    devices: Vec<(Id, u32, bool)>,
    sources: HashMap<Id, Source>,
    offers: HashMap<Id, Offer>,
    last_offer: u32,
    /// What is in the clipboard, and what was marked last.
    copied: Option<From>,
    marked: Option<From>,
    drag: Option<Drag>,
    /// The contents that are on their way to Windows, and for which time of copying.
    fetched: Option<(mpsc::Receiver<(u32, String, Vec<u8>)>, mpsc::Sender<(u32, String, Vec<u8>)>)>,
    round: u32,
    waits_for: usize,
    contents: Vec<(String, Vec<u8>)>,
}

impl Exchange { pub fn is_dragging(&self) -> bool { self.drag.is_some() } }

fn format_named(name: &str) -> u32 { unsafe { RegisterClipboardFormatW(wide(name).as_ptr()) } }

impl Display {
    pub fn exchange_request(&mut self, me: Id, version: u32, is_primary: bool, code: u16, a: &mut Request) {
        // Both have the same requests, in another order.
        match (self.things.get(&me).map(|t| &t.0), code, is_primary) {
            (Some(Thing::Exchange { .. }), 0, _) => { let new = a.number(); self.exchange.sources.insert(new, Source::default()); self.add(new, Thing::Source { is_primary }, version); }
            (Some(Thing::Exchange { .. }), 1, _) => {
                let (new, _) = (a.number(), a.number());
                self.add(new, Thing::Device { is_primary }, version);
                self.exchange.devices.push((new, version, is_primary));
                if self.seat.focus.is_some() { self.offer_to(new, is_primary); }
            }
            (Some(Thing::Exchange { .. }), 2, _) => self.forget(me),
            (Some(Thing::Source { .. }), 0, _) => { if let (Some(form), Some(source)) = (a.text(), self.exchange.sources.get_mut(&me)) { source.forms.push(form); } }
            (Some(Thing::Source { .. }), 1, _) => {
                self.exchange.sources.remove(&me);
                for place in [&mut self.exchange.copied, &mut self.exchange.marked] { if matches!(place, Some(From::Source(id)) if *id == me) { *place = None; } }
                if self.exchange.drag.as_ref().is_some_and(|drag| drag.source == me) { self.end_drag(); }
                self.forget(me);
            }
            (Some(Thing::Source { .. }), 2, false) => { let actions = a.number(); if let Some(source) = self.exchange.sources.get_mut(&me) { source.actions = actions; } }
            (Some(Thing::Device { .. }), 0, false) => { let (source, origin, icon, _) = (a.number(), a.number(), a.number(), a.number()); self.start_drag(source, origin, icon); }
            (Some(Thing::Device { .. }), 1, false) | (Some(Thing::Device { .. }), 0, true) => { let (source, _) = (a.number(), a.number()); self.copy(source, is_primary); }
            (Some(Thing::Device { .. }), 2, false) | (Some(Thing::Device { .. }), 1, true) => { self.exchange.devices.retain(|d| d.0 != me); self.forget(me); }
            (Some(Thing::Offer { .. }), 0, false) => {
                let (_, form) = (a.number(), a.text());
                let source = match self.exchange.offers.get(&me) { Some(Offer { from: From::Source(id), is_dragged: true, .. }) => *id, _ => return };
                if let Some(drag) = &mut self.exchange.drag { drag.has_taker = form.is_some(); }
                // No text at all stands for none.
                self.out.tell(source, 0, &[match &form { Some(form) => T(form), None => U(0) }]);
            }
            (Some(Thing::Offer { .. }), 1, false) | (Some(Thing::Offer { .. }), 0, true) => {
                let (Some(form), Some(to)) = (a.text(), a.file()) else { return };
                let Some(from) = self.exchange.offers.get(&me).map(|o| o.from.clone()) else { return };
                match from {
                    From::Source(id) => self.out.tell(id, if is_primary { 0 } else { 1 }, &[T(&form), File(&to)]),
                    From::Files(list) => write_to(to, list.into_bytes()),
                    From::Windows => write_to(to, self.from_windows(&form).unwrap_or_default()),
                }
            }
            (Some(Thing::Offer { .. }), 2, false) | (Some(Thing::Offer { .. }), 1, true) => { self.exchange.offers.remove(&me); self.forget(me); }
            (Some(Thing::Offer { .. }), 3, false) => if let Some(Offer { from: From::Source(source), is_dragged: true, .. }) = self.exchange.offers.get(&me) { let source = *source; if self.version_of(source) >= 3 { self.out.tell(source, 4, &[]); } },
            (Some(Thing::Offer { .. }), 4, false) => { let (actions, best) = (a.number(), a.number()); self.choose_action(me, actions, best); }
            _ => a.is_bad = true,
        }
    }

    fn version_of(&self, id: Id) -> u32 { self.things.get(&id).map_or(0, |t| t.1) }

    // The clipboard

    fn new_offer(&mut self, device: Id, version: u32, is_primary: bool, from: From, is_dragged: bool) -> Id {
        const FIRST: u32 = 0xff00_0000;
        let forms = self.forms_of(&from);
        let id = FIRST + self.exchange.last_offer;
        self.exchange.last_offer = (self.exchange.last_offer + 1) % 0xff_0000;
        self.exchange.offers.insert(id, Offer { from, actions: 0, is_dragged });
        self.add(id, Thing::Offer { is_primary }, version);
        self.out.tell(device, 0, &[U(id)]);
        for form in forms { self.out.tell(id, 0, &[T(&form)]); }
        id
    }

    fn forms_of(&self, from: &From) -> Vec<String> {
        let own = |forms: &[&str]| forms.iter().map(|f| f.to_string()).collect::<Vec<_>>();
        match from {
            From::Source(id) => self.exchange.sources.get(id).map_or(vec![], |s| s.forms.clone()),
            From::Files(_) => own(&[FILES, TEXT[0], TEXT[2]]),
            From::Windows => {
                let has = |format: u32| unsafe { IsClipboardFormatAvailable(format) != 0 };
                let mut all = vec![];
                if has(FILE_LIST) { all.extend(own(&[FILES, "x-special/gnome-copied-files"])); }
                if has(UNICODE_TEXT) || has(FILE_LIST) { all.extend(own(&TEXT)); }
                if has(format_named("HTML Format")) { all.extend(own(&[HTML])); }
                if has(format_named("PNG")) { all.extend(own(&[PNG])); }
                if has(PICTURE) { all.extend(own(&[BMP])); if !has(format_named("PNG")) { all.extend(own(&[PNG])); } }
                all
            }
        }
    }

    /// A program hears of the clipboard when it gets the keys.
    pub fn offer_clipboard(&mut self) { for (device, _, is_primary) in self.exchange.devices.clone() { self.offer_to(device, is_primary); } }

    fn offer_to(&mut self, device: Id, is_primary: bool) {
        let from = if is_primary { self.exchange.marked.clone() } else { self.exchange.copied.clone().or(Some(From::Windows)) };
        let from = from.filter(|from| !self.forms_of(from).is_empty());
        let version = self.version_of(device);
        let offer = from.map_or(0, |from| self.new_offer(device, version, is_primary, from, false));
        self.out.tell(device, if is_primary { 1 } else { 5 }, &[U(offer)]);
    }

    fn copy(&mut self, source: Id, is_primary: bool) {
        let place = if is_primary { &mut self.exchange.marked } else { &mut self.exchange.copied };
        let old = std::mem::replace(place, (source != 0).then_some(From::Source(source)));
        if let Some(From::Source(old)) = old.filter(|old| !matches!(old, From::Source(id) if *id == source)) { self.out.tell(old, if is_primary { 1 } else { 2 }, &[]); }
        for (device, _, primary) in self.exchange.devices.clone() { if primary == is_primary && self.seat.focus.is_some() { self.offer_to(device, is_primary); } }
        if is_primary || source == 0 { return; }

        // Windows gets everything at once, as soon as all of it is here.
        let forms = self.exchange.sources.get(&source).map_or(vec![], |s| s.forms.clone());
        let has = |form: &&str| forms.iter().any(|f| f == form);
        let wanted: Vec<&str> = TEXT.iter().copied().find(|f| has(&f)).into_iter().chain([HTML, PNG, BMP, FILES].into_iter().filter(has)).collect();
        self.exchange.round += 1;
        (self.exchange.waits_for, self.exchange.contents) = (wanted.len(), vec![]);
        let (round, hub) = (self.exchange.round, self.hub);
        let sender = self.exchange.fetched.get_or_insert_with(|| { let (to, from) = mpsc::channel(); (from, to) }).1.clone();
        for form in wanted {
            let (reader, writer) = pipes::pipe(false);
            self.out.tell(source, 1, &[T(form), File(&files::new_open(What::Object(Box::new(writer)), 1))]);
            let (sender, form) = (sender.clone(), form.to_string());
            std::thread::spawn(move || {
                const MOST: usize = 1 << 28;
                let (mut all, mut buffer) = (vec![], vec![0u8; 1 << 16]);
                while let size @ 1.. = events::read(&reader, &mut buffer, true) { all.extend(&buffer[..size as usize]); if all.len() > MOST { all.clear(); break; } }
                let _ = sender.send((round, form, all));
                unsafe { PostMessageW(hub, FETCHED, 0, 0) };
            });
        }
    }

    pub fn fetched(&mut self) {
        let Some((from, _)) = &self.exchange.fetched else { return };
        while let Ok((round, form, content)) = from.try_recv() {
            if round == self.exchange.round { self.exchange.waits_for -= 1; self.exchange.contents.push((form, content)); }
        }
        if self.exchange.waits_for > 0 || self.exchange.contents.is_empty() { return; }
        let contents = std::mem::take(&mut self.exchange.contents);
        if !open_clipboard(self.hub) { return; }
        unsafe { EmptyClipboard() };
        for (form, content) in contents {
            if content.is_empty() { continue; }
            match form.as_str() {
                HTML => put(format_named("HTML Format"), for_html(&String::from_utf8_lossy(&content)).as_bytes()),
                PNG => put(format_named("PNG"), &content),
                BMP => if let Some(picture) = content.get(14..).filter(|_| content.starts_with(b"BM")) { put(PICTURE, picture) },
                FILES => if let Some(list) = for_files(&String::from_utf8_lossy(&content)) { put(FILE_LIST, &list) },
                _ => put_text(&String::from_utf8_lossy(&content)),
            }
        }
        unsafe { CloseClipboard() };
    }

    pub fn clipboard_changed(&mut self) {
        // This one did it itself, for the program.
        if unsafe { GetClipboardOwner() } == self.hub { return; }
        if let Some(From::Source(old)) = self.exchange.copied.replace(From::Windows) { self.out.tell(old, 2, &[]); }
        self.exchange.round += 1;
        if self.seat.focus.is_none() { return; }
        for (device, _, is_primary) in self.exchange.devices.clone() { if !is_primary { self.offer_to(device, false); } }
    }

    fn from_windows(&self, form: &str) -> Option<Vec<u8>> {
        if !open_clipboard(self.hub) { return None; }
        let text = || get(UNICODE_TEXT).map(|bytes| {
            let all: Vec<u16> = bytes.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).take_while(|&c| c != 0).collect();
            String::from_utf16_lossy(&all).replace("\r\n", "\n").into_bytes()
        });
        let list = |ending: &str| get_files().map(|all| all.iter().map(|name| format!("{}{ending}", address_of(name))).collect::<String>());
        let content = match form {
            HTML => get(format_named("HTML Format")).map(|bytes| from_html(&bytes)),
            PNG => get(format_named("PNG")).or_else(|| get(PICTURE).and_then(|p| to_png(&p))),
            BMP => get(PICTURE).map(|p| to_bmp(&p)),
            FILES => list("\r\n").map(String::into_bytes),
            "x-special/gnome-copied-files" => list("\n").map(|all| format!("copy\n{}", all.trim_end()).into_bytes()),
            _ => text().or_else(|| get_files().map(|all| all.iter().map(|n| files::linux_name(n)).collect::<Vec<_>>().join("\n").into_bytes())),
        };
        unsafe { CloseClipboard() };
        content
    }

    // Dragging

    fn start_drag(&mut self, source: Id, origin: Id, icon: Id) {
        if !self.is_pressed() || self.exchange.drag.is_some() { if source != 0 { self.out.tell(source, 2, &[]); } return; }
        let _ = origin;
        if let Some(surface) = self.surface(icon) { surface.role = Role::Dragged; }
        self.exchange.drag = Some(Drag { source, icon, over: None, has_taker: false, action: 0, window: 0 });
        self.start_press_over();
        self.move_dragged();
    }

    /// The window of the program that is at this place of the screen, and the place in there.
    fn window_at(&self, at: Point) -> Option<(Id, f64, f64)> {
        let window = unsafe { WindowFromPoint(at) };
        let (&root, _) = self.windows.iter().find(|(_, w)| w.window == window && window != 0)?;
        let mut inside = at;
        unsafe { ScreenToClient(window, &mut inside) };
        let (x, y) = self.from_window(root, inside.x, inside.y);
        Some((root, x, y))
    }

    pub fn drag_over(&mut self, root: Id, x: f64, y: f64) {
        let Some(shown) = self.windows.get(&root) else { return };
        let corner = self.corner(root);
        let mut at = Point { x: ((x - corner.0) * shown.scale) as i32, y: ((y - corner.1) * shown.scale) as i32 };
        unsafe { ClientToScreen(shown.window, &mut at) };
        let found = self.window_at(at).and_then(|(root, x, y)| self.surface_at(root, x, y));
        self.show_dragged(at);
        let time = unsafe { GetMessageTime() } as u32;
        let Some(drag) = &self.exchange.drag else { return };
        let (source, over) = (drag.source, drag.over);
        let devices: Vec<(Id, u32)> = self.exchange.devices.iter().filter(|d| !d.2).map(|d| (d.0, d.1)).collect();
        if over.map(|o| o.0) == found.map(|f| f.0) {
            if let Some((_, x, y)) = found { for (device, _) in devices { self.out.tell(device, 3, &[U(time), F(x), F(y)]); } }
            return;
        }
        if over.is_some() { for (device, _) in &devices { self.out.tell(*device, 2, &[]); } }
        let mut entered = None;
        if let Some((surface, x, y)) = found {
            for (device, version) in devices {
                let offer = if source == 0 { 0 } else { self.new_offer(device, version, false, From::Source(source), true) };
                let (actions, serial) = (self.exchange.sources.get(&source).map_or(0, |s| s.actions), self.next_serial());
                if offer != 0 && version >= 3 { self.out.tell(offer, 1, &[U(actions)]); }
                self.out.tell(device, 1, &[U(serial), U(surface), F(x), F(y), U(offer)]);
                entered = Some((surface, offer));
            }
        }
        if let Some(drag) = &mut self.exchange.drag { (drag.over, drag.has_taker, drag.action) = (entered, false, 0); }
    }

    fn choose_action(&mut self, offer: Id, wanted: u32, best: u32) {
        let Some(Offer { from, actions, .. }) = self.exchange.offers.get_mut(&offer) else { return };
        *actions = wanted;
        let From::Source(source) = *from else { return self.out.tell(offer, 2, &[U(wanted & 1)]) };
        let both = wanted & self.exchange.sources.get(&source).map_or(0, |s| s.actions);
        // Copying, moving, asking, in this order, unless the program likes another one best.
        let action = if both & best != 0 { best } else { both & both.wrapping_neg() };
        if let Some(drag) = self.exchange.drag.as_mut().filter(|d| d.source == source) { drag.action = action; }
        self.out.tell(offer, 2, &[U(action)]);
        if self.version_of(source) >= 3 { self.out.tell(source, 5, &[U(action)]); }
    }

    pub fn drop_dragged(&mut self) {
        let Some(drag) = self.exchange.drag.take() else { return };
        let devices: Vec<Id> = self.exchange.devices.iter().filter(|d| !d.2).map(|d| d.0).collect();
        let version = self.version_of(drag.source);
        let is_taken = drag.over.is_some() && (drag.source == 0 || drag.has_taker && (drag.action != 0 || version < 3));
        for device in devices { if drag.over.is_some() { self.out.tell(device, if is_taken { 4 } else { 2 }, &[]); } }
        if drag.source != 0 { if !is_taken { self.out.tell(drag.source, 2, &[]); } else if version >= 3 { self.out.tell(drag.source, 3, &[]); } }
        if drag.window != 0 { unsafe { DestroyWindow(drag.window) }; }
    }

    fn end_drag(&mut self) { if let Some(drag) = self.exchange.drag.take() && drag.window != 0 { unsafe { DestroyWindow(drag.window) }; } }

    /// Draws what follows the mouse.
    pub fn move_dragged(&mut self) {
        let mut at = Point::default();
        unsafe { GetCursorPos(&mut at) };
        self.show_dragged(at);
    }

    fn show_dragged(&mut self, at: Point) {
        let Some(icon) = self.exchange.drag.as_ref().map(|d| d.icon) else { return };
        let scale = self.scale;
        let Some(surface) = self.surfaces.get(&icon).filter(|s| !s.picture.dots.is_empty()) else { return };
        let (size, seen, place) = (surface.size(), surface.seen(), surface.place);
        let to = |n: i32| (n as f64 * scale).round() as i32;
        let Some(mut canvas) = Canvas::new(to(size.0), to(size.1)) else { return };
        let (all, width) = (canvas.all(), canvas.w);
        super::picture::draw(canvas.dots(), width, all, &surface.picture, seen, all, true);
        let Some(drag) = &mut self.exchange.drag else { return };
        if drag.window == 0 { drag.window = super::window::make_dragged(); }
        super::window::show_layer(drag.window, &canvas, at.x + to(place.0), at.y + to(place.1));
    }

    /// Files from one of Windows' own programs were dropped on a window.
    pub fn files_dropped(&mut self, root: Id, drop: Handle) {
        let mut at = Point::default();
        unsafe { DragQueryPoint(drop, &mut at) };
        let list: String = names_in(drop).iter().map(|name| address_of(name) + "\r\n").collect();
        unsafe { DragFinish(drop) };
        let (x, y) = self.from_window(root, at.x, at.y);
        let (Some((surface, x, y)), time) = (self.surface_at(root, x, y), unsafe { GetMessageTime() } as u32) else { return };
        if !matches!(self.windows.get(&root), Some(w) if w.kind == Kind::Top) { return; }
        for (device, version, _) in self.exchange.devices.clone().into_iter().filter(|d| !d.2) {
            let (offer, serial) = (self.new_offer(device, version, false, From::Files(list.clone()), true), self.next_serial());
            if version >= 3 { self.out.tell(offer, 1, &[U(1)]); self.out.tell(offer, 2, &[U(1)]); }
            self.out.tell(device, 1, &[U(serial), U(surface), F(x), F(y), U(offer)]);
            self.out.tell(device, 3, &[U(time), F(x), F(y)]);
            self.out.tell(device, 4, &[]);
        }
    }
}

// Contents

/// Somebody else may have it open for a moment.
fn open_clipboard(hub: Window) -> bool { (0..20).any(|n| { if n > 0 { unsafe { Sleep(5) }; } unsafe { OpenClipboard(hub) != 0 } }) }

fn get(format: u32) -> Option<Vec<u8>> {
    unsafe {
        let handle = GetClipboardData(format);
        let (size, at) = (GlobalSize(handle), if handle == 0 { std::ptr::null_mut() } else { GlobalLock(handle) });
        if at.is_null() { return None; }
        let bytes = std::slice::from_raw_parts(at.cast::<u8>(), size).to_vec();
        GlobalUnlock(handle);
        Some(bytes)
    }
}

fn put(format: u32, bytes: &[u8]) {
    const MOVABLE: u32 = 2;
    unsafe {
        let handle = GlobalAlloc(MOVABLE, bytes.len());
        let at = GlobalLock(handle);
        if at.is_null() { return; }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), at.cast(), bytes.len());
        GlobalUnlock(handle);
        SetClipboardData(format, handle);
    }
}

fn put_text(text: &str) { put(UNICODE_TEXT, &text.replace("\r\n", "\n").replace('\n', "\r\n").encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect::<Vec<u8>>()); }

fn names_in(drop: Handle) -> Vec<String> {
    const COUNT: u32 = u32::MAX;
    let mut name = [0u16; 32768];
    unsafe { (0..DragQueryFileW(drop, COUNT, std::ptr::null_mut(), 0)).map(|n| { let size = DragQueryFileW(drop, n, name.as_mut_ptr(), name.len() as u32); String::from_utf16_lossy(&name[..size as usize]) }).collect() }
}

fn get_files() -> Option<Vec<String>> { let handle = unsafe { GetClipboardData(FILE_LIST) }; (handle != 0).then(|| names_in(handle)) }

/// The address of a file in the form that Linux's programs give them.
fn address_of(name: &str) -> String {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"/-_.~!$&'()*+,;=:@".contains(&b);
    format!("file://{}", files::linux_name(name).bytes().map(|b| if plain(b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect::<String>())
}

/// The files of such a list, as Windows' programs want to hear of them.
fn for_files(list: &str) -> Option<Vec<u8>> {
    let names: Vec<String> = list.lines().filter_map(|line| {
        let name = line.trim().strip_prefix("file://")?;
        let name = &name[name.find('/')?..];
        let (mut bytes, mut rest) = (vec![], name.as_bytes());
        while let [first, more @ ..] = rest {
            let coded = (*first == b'%').then(|| more.get(..2)).flatten().and_then(|hex| u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok());
            bytes.push(coded.unwrap_or(*first));
            rest = if coded.is_some() { &more[2..] } else { more };
        }
        files::resolve(std::str::from_utf8(&bytes).ok()?).ok().map(|path| path.to_string_lossy().trim_start_matches(r"\\?\").to_string())
    }).collect();
    if names.is_empty() { return None; }
    // Twenty bytes say where the names begin, where they were dropped, and that they are in UTF-16.
    let mut bytes: Vec<u8> = [20u32, 0, 0, 0, 1].iter().flat_map(|n| n.to_le_bytes()).collect();
    bytes.extend(names.iter().flat_map(|name| name.encode_utf16().chain([0])).chain([0]).flat_map(u16::to_le_bytes));
    Some(bytes)
}

/// Windows wants to know where the page and the copied part of it begin and end.
fn for_html(page: &str) -> String {
    const HEAD: usize = 105;
    let (start, end) = ("<html><body>\r\n<!--StartFragment-->", "<!--EndFragment-->\r\n</body></html>");
    let fragment = HEAD + start.len();
    format!("Version:0.9\r\nStartHTML:{HEAD:010}\r\nEndHTML:{:010}\r\nStartFragment:{fragment:010}\r\nEndFragment:{:010}\r\n{start}{page}{end}", fragment + page.len() + end.len(), fragment + page.len())
}

fn from_html(bytes: &[u8]) -> Vec<u8> {
    let text = String::from_utf8_lossy(bytes);
    let at = |name: &str| text.lines().take(10).find_map(|line| line.strip_prefix(name)?.trim().parse::<usize>().ok());
    let (from, to) = (at("StartFragment:").unwrap_or(0), at("EndFragment:").unwrap_or(bytes.len()));
    bytes.get(from..to.min(bytes.len())).unwrap_or_default().to_vec()
}

/// A picture of Windows' clipboard with what a file of it has in front.
fn to_bmp(picture: &[u8]) -> Vec<u8> {
    let mut file = b"BM".to_vec();
    file.extend((picture.len() as u32 + 14).to_le_bytes());
    file.extend([0; 4]);
    file.extend((14 + start_of_dots(picture) as u32).to_le_bytes());
    file.extend(picture);
    file
}

fn start_of_dots(picture: &[u8]) -> usize {
    let number = |at: usize| picture.get(at..at + 4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap_or_default())) as usize;
    let (head, bits, compression, colors) = (number(0), number(14) & 0xffff, number(16), number(32));
    const MASKS: usize = 3;
    head + if compression == MASKS && head == 40 { 12 } else { 0 } + 4 * if colors == 0 && bits <= 8 { 1 << bits } else { colors }
}

/// The usual kinds of such a picture as a PNG file. It isn't made any smaller.
fn to_png(picture: &[u8]) -> Option<Vec<u8>> {
    let number = |at: usize| Some(i32::from_le_bytes(picture.get(at..at + 4)?.try_into().ok()?));
    let (w, h, bits) = (number(4)?, number(8)?, number(14)? & 0xffff);
    if w <= 0 || h == 0 || !matches!(bits, 24 | 32) { return None; }
    let (wide, high, size) = (w as usize, h.unsigned_abs() as usize, bits as usize / 8);
    let (stride, dots) = ((wide * size).next_multiple_of(4), picture.get(start_of_dots(picture)..)?);
    if dots.len() < stride * high { return None; }
    let mut rows = Vec::with_capacity((wide * 3 + 1) * high);
    for y in 0..high {
        rows.push(0);
        let row = &dots[stride * if h > 0 { high - 1 - y } else { y }..][..wide * size];
        for dot in row.chunks_exact(size) { rows.extend([dot[2], dot[1], dot[0]]); }
    }
    let mut packed = vec![0x78, 1];
    let count = rows.chunks(65535).count();
    for (n, part) in rows.chunks(65535).enumerate() {
        packed.push((n + 1 == count) as u8);
        packed.extend((part.len() as u16).to_le_bytes());
        packed.extend((!(part.len() as u16)).to_le_bytes());
        packed.extend(part);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for part in rows.chunks(5000) { for &byte in part { a += byte as u32; b += a; } (a, b) = (a % 65521, b % 65521); }
    packed.extend((b << 16 | a).to_be_bytes());
    let mut file = b"\x89PNG\r\n\x1a\n".to_vec();
    let head = [&(w as u32).to_be_bytes()[..], &(high as u32).to_be_bytes(), &[8, 2, 0, 0, 0]].concat();
    for (name, content) in [(b"IHDR", &head), (b"IDAT", &packed), (b"IEND", &vec![])] {
        file.extend((content.len() as u32).to_be_bytes());
        let named = [&name[..], content].concat();
        file.extend(&named);
        file.extend(checksum(&named).to_be_bytes());
    }
    Some(file)
}

fn checksum(bytes: &[u8]) -> u32 {
    let table: Vec<u32> = (0..256u32).map(|n| (0..8).fold(n, |n, _| if n & 1 != 0 { n >> 1 ^ 0xedb8_8320 } else { n >> 1 })).collect();
    !bytes.iter().fold(u32::MAX, |sum, &byte| table[((sum ^ byte as u32) & 255) as usize] ^ sum >> 8)
}

/// Writes into what the program gave for it, without making it wait.
fn write_to(to: Open, content: Vec<u8>) {
    std::thread::spawn(move || match &to.what {
        What::Object(object) => { events::write(&**object, &content, true); }
        What::File(handle) => { let mut done = 0; for part in content.chunks(1 << 20) { unsafe { WriteFile(*handle, part.as_ptr(), part.len() as u32, &mut done, std::ptr::null_mut()) }; } }
        _ => {}
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contents_change_their_form() {
        let page = for_html("<b>ä</b>");
        assert_eq!(from_html(page.as_bytes()), "<b>ä</b>".as_bytes());
        assert!(page[105..].starts_with("<html>"));
        assert_eq!(checksum(b"123456789"), 0xcbf4_3926);
        // Two dots beside each other, from a file that starts at the bottom.
        let mut picture: Vec<u8> = [40u32, 2, 1, 1 | 24 << 16, 0, 0, 0, 0, 0, 0].iter().flat_map(|n| n.to_le_bytes()).collect();
        picture.extend([1, 2, 3, 4, 5, 6, 0, 0]);
        let png = to_png(&picture).unwrap();
        assert_eq!(png[16..26], [0, 0, 0, 2, 0, 0, 0, 1, 8, 2]);
        assert!(png.windows(7).any(|w| w == [0, 3, 2, 1, 6, 5, 4]));
        assert_eq!(to_bmp(&picture)[10], 54);
    }
}
