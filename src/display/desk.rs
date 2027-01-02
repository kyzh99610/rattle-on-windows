//! The functions of Windows that have to do with windows, keys and pictures. Most programs never need one, so Windows
//! loads these libraries only when the first of them is called.

#![allow(non_snake_case)]
use crate::win::Handle;
use std::ffi::c_void;

pub type Window = Handle;
pub type Run = unsafe extern "system" fn(Window, u32, usize, isize) -> isize;

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Point { pub x: i32, pub y: i32 }

/// Windows' rectangles say where they end, and not how large they are.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Edges { pub left: i32, pub top: i32, pub right: i32, pub bottom: i32 }

impl Edges {
    pub fn width(&self) -> i32 { self.right - self.left }
    pub fn height(&self) -> i32 { self.bottom - self.top }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Message { pub window: Window, pub what: u32, pub w: usize, pub l: isize, pub time: u32, pub at: Point, pub own: u32 }

#[repr(C)]
pub struct Class { pub size: u32, pub style: u32, pub run: Run, pub more: [i32; 2], pub program: Handle, pub icon: Handle, pub cursor: Handle, pub brush: Handle, pub menu: usize, pub name: *const u16, pub small_icon: Handle }

#[repr(C)]
pub struct Painting { pub dc: Handle, pub erases: i32, pub at: Edges, pub rest: [u32; 10] }

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MinMax { pub reserved: Point, pub max_size: Point, pub max_position: Point, pub min_track: Point, pub max_track: Point }

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Placement { pub length: u32, pub flags: u32, pub shows: u32, pub min: Point, pub max: Point, pub normal: Edges }

#[repr(C)]
pub struct Monitor { pub size: u32, pub all: Edges, pub work: Edges, pub flags: u32, pub name: [u16; 32] }

#[repr(C)]
pub struct Mode { pub name: [u16; 32], pub versions: [u16; 2], pub size: u16, pub extra: u16, pub fields: u32, pub place: [u32; 4], pub more: [u16; 5], pub form: [u16; 32], pub pixels: u16, pub bits: u32, pub width: u32, pub height: u32, pub flags: u32, pub rate: u32, pub rest: [u32; 8] }

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct BitmapInfo { pub size: u32, pub width: i32, pub height: i32, pub planes: u16, pub bits: u16, pub compression: u32, pub bytes: u32, pub per_meter: [i32; 2], pub colors: [u32; 2], pub table: [u32; 1] }

#[repr(C)]
pub struct Blend { pub how: u8, pub flags: u8, pub alpha: u8, pub format: u8 }

#[repr(C)]
pub struct IconInfo { pub is_icon: i32, pub x: u32, pub y: u32, pub mask: Handle, pub color: Handle }

#[repr(C)]
pub struct Track { pub size: u32, pub what: u32, pub window: Window, pub time: u32 }

#[repr(C)]
pub struct BlurBehind { pub flags: u32, pub is_on: i32, pub region: Handle, pub on_maximized: i32 }

#[repr(C)]
pub struct InputForm { pub style: u32, pub at: Point, pub area: Edges }
#[repr(C)]
pub struct CandidateForm { pub index: u32, pub style: u32, pub at: Point, pub area: Edges }

#[repr(C)]
pub struct RawDevice { pub page: u16, pub usage: u16, pub flags: u32, pub window: Window }

/// What a mouse says about a movement. The head has the kind, the size, the device and another number.
#[repr(C)]
#[derive(Default)]
pub struct RawMouse { pub kind: u32, pub size: u32, pub device: Handle, pub with: usize, pub flags: u16, pub buttons: u32, pub raw_buttons: u32, pub x: i32, pub y: i32, pub extra: u32 }

#[repr(C)]
pub struct Flash { pub size: u32, pub window: Window, pub flags: u32, pub count: u32, pub time: u32 }

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    pub fn RegisterClassExW(class: *const Class) -> u16;
    pub fn CreateWindowExW(more: u32, class: *const u16, title: *const u16, style: u32, x: i32, y: i32, width: i32, height: i32, parent: Window, menu: Handle, program: Handle, with: *const c_void) -> Window;
    pub fn DestroyWindow(w: Window) -> i32;
    pub fn DefWindowProcW(w: Window, what: u32, wp: usize, lp: isize) -> isize;
    pub fn ShowWindow(w: Window, how: i32) -> i32;
    pub fn SetWindowPos(w: Window, after: Window, x: i32, y: i32, width: i32, height: i32, flags: u32) -> i32;
    pub fn GetWindowRect(w: Window, to: *mut Edges) -> i32;
    pub fn GetClientRect(w: Window, to: *mut Edges) -> i32;
    pub fn GetWindowPlacement(w: Window, to: *mut Placement) -> i32;
    pub fn SetWindowPlacement(w: Window, from: *const Placement) -> i32;
    pub fn AdjustWindowRectExForDpi(rect: *mut Edges, style: u32, menu: i32, more: u32, dpi: u32) -> i32;
    pub fn GetMessageW(to: *mut Message, w: Window, first: u32, last: u32) -> i32;
    pub fn PeekMessageW(to: *mut Message, w: Window, first: u32, last: u32, removes: u32) -> i32;
    pub fn TranslateMessage(m: *const Message) -> i32;
    pub fn DispatchMessageW(m: *const Message) -> isize;
    pub fn PostMessageW(w: Window, what: u32, wp: usize, lp: isize) -> i32;
    pub fn GetMessageTime() -> i32;
    pub fn SetCapture(w: Window) -> Window;
    pub fn ReleaseCapture() -> i32;
    pub fn SetCursor(cursor: Handle) -> Handle;
    pub fn LoadCursorW(program: Handle, name: usize) -> Handle;
    pub fn CreateIconIndirect(info: *const IconInfo) -> Handle;
    pub fn CreateIconFromResourceEx(from: *const u8, size: u32, is_icon: i32, version: u32, width: i32, height: i32, flags: u32) -> Handle;
    pub fn DestroyIcon(icon: Handle) -> i32;
    pub fn GetDC(w: Window) -> Handle;
    pub fn ReleaseDC(w: Window, dc: Handle) -> i32;
    pub fn BeginPaint(w: Window, to: *mut Painting) -> Handle;
    pub fn EndPaint(w: Window, from: *const Painting) -> i32;
    pub fn UpdateLayeredWindow(w: Window, screen: Handle, to: *const Point, size: *const Point, dc: Handle, from: *const Point, key: u32, blend: *const Blend, flags: u32) -> i32;
    pub fn TrackMouseEvent(what: *mut Track) -> i32;
    pub fn SetWindowTextW(w: Window, text: *const u16) -> i32;
    pub fn MonitorFromWindow(w: Window, or: u32) -> Handle;
    pub fn MonitorFromPoint(at: Point, or: u32) -> Handle;
    pub fn GetMonitorInfoW(monitor: Handle, to: *mut Monitor) -> i32;
    pub fn EnumDisplayMonitors(dc: Handle, clip: *const Edges, run: unsafe extern "system" fn(Handle, Handle, *mut Edges, *mut c_void) -> i32, with: *mut c_void) -> i32;
    pub fn EnumDisplaySettingsW(name: *const u16, which: u32, to: *mut Mode) -> i32;
    pub fn GetDpiForWindow(w: Window) -> u32;
    pub fn GetWindow(w: Window, which: u32) -> Window;
    pub fn GetActiveWindow() -> Window;
    pub fn SetActiveWindow(w: Window) -> Window;
    pub fn SetPropW(w: Window, name: *const u16, value: Handle) -> i32;
    pub fn GetPropW(w: Window, name: *const u16) -> Handle;
    pub fn FindWindowExW(parent: Window, after: Window, class: *const u16, title: *const u16) -> Window;
    pub fn SetThreadDpiAwarenessContext(how: isize) -> isize;
    pub fn GetKeyboardLayout(thread: u32) -> Handle;
    pub fn ToUnicodeEx(key: u32, scan: u32, state: *const u8, to: *mut u16, room: i32, flags: u32, layout: Handle) -> i32;
    pub fn MapVirtualKeyExW(code: u32, how: u32, layout: Handle) -> u32;
    pub fn GetKeyState(key: i32) -> i16;
    pub fn SystemParametersInfoW(what: u32, with: u32, to: *mut c_void, flags: u32) -> i32;
    pub fn GetSystemMetricsForDpi(which: i32, dpi: u32) -> i32;
    pub fn OpenClipboard(w: Window) -> i32;
    pub fn CloseClipboard() -> i32;
    pub fn EmptyClipboard() -> i32;
    pub fn SetClipboardData(format: u32, data: Handle) -> Handle;
    pub fn GetClipboardData(format: u32) -> Handle;
    pub fn GetClipboardOwner() -> Window;
    pub fn IsClipboardFormatAvailable(format: u32) -> i32;
    pub fn RegisterClipboardFormatW(name: *const u16) -> u32;
    pub fn AddClipboardFormatListener(w: Window) -> i32;
    pub fn SetForegroundWindow(w: Window) -> i32;
    pub fn ClientToScreen(w: Window, at: *mut Point) -> i32;
    pub fn ScreenToClient(w: Window, at: *mut Point) -> i32;
    pub fn WindowFromPoint(at: Point) -> Window;
    pub fn ClipCursor(to: *const Edges) -> i32;
    pub fn GetCursorPos(to: *mut Point) -> i32;
    pub fn SetCursorPos(x: i32, y: i32) -> i32;
    pub fn RegisterRawInputDevices(all: *const RawDevice, count: u32, size: u32) -> i32;
    pub fn GetRawInputData(which: isize, what: u32, to: *mut c_void, size: *mut u32, head: u32) -> u32;
    pub fn SendMessageW(w: Window, what: u32, wp: usize, lp: isize) -> isize;
    pub fn SetWindowLongPtrW(w: Window, which: i32, value: isize) -> isize;
    pub fn GetWindowLongPtrW(w: Window, which: i32) -> isize;
    pub fn GetThreadDesktop(thread: u32) -> Handle;
    pub fn GetUserObjectInformationW(of: Handle, what: i32, to: *mut c_void, size: u32, needed: *mut u32) -> i32;
    pub fn FlashWindowEx(how: *const Flash) -> i32;
    pub fn SetTimer(w: Window, id: usize, ms: u32, run: usize) -> usize;
    pub fn KillTimer(w: Window, id: usize) -> i32;
    pub fn IsIconic(w: Window) -> i32;
    pub fn IsZoomed(w: Window) -> i32;
}

#[link(name = "gdi32", kind = "raw-dylib")]
unsafe extern "system" {
    pub fn CreateCompatibleDC(like: Handle) -> Handle;
    pub fn DeleteDC(dc: Handle) -> i32;
    pub fn CreateDIBSection(dc: Handle, info: *const BitmapInfo, usage: u32, bits: *mut *mut u32, section: Handle, offset: u32) -> Handle;
    pub fn SelectObject(dc: Handle, what: Handle) -> Handle;
    pub fn DeleteObject(what: Handle) -> i32;
    pub fn BitBlt(to: Handle, x: i32, y: i32, width: i32, height: i32, from: Handle, from_x: i32, from_y: i32, how: u32) -> i32;
    pub fn CreateBitmap(width: i32, height: i32, planes: u32, bits: u32, from: *const c_void) -> Handle;
    pub fn CreateRectRgn(left: i32, top: i32, right: i32, bottom: i32) -> Handle;
    pub fn GdiFlush() -> i32;
}

#[link(name = "dwmapi", kind = "raw-dylib")]
unsafe extern "system" {
    pub fn DwmFlush() -> i32;
    pub fn DwmEnableBlurBehindWindow(w: Window, how: *const BlurBehind) -> i32;
    pub fn DwmSetWindowAttribute(w: Window, which: u32, from: *const c_void, size: u32) -> i32;
}

#[link(name = "imm32", kind = "raw-dylib")]
unsafe extern "system" {
    pub fn ImmGetContext(w: Window) -> Handle;
    pub fn ImmReleaseContext(w: Window, context: Handle) -> i32;
    pub fn ImmAssociateContextEx(w: Window, context: Handle, flags: u32) -> i32;
    pub fn ImmGetCompositionStringW(context: Handle, what: u32, to: *mut c_void, size: u32) -> i32;
    pub fn ImmSetCompositionWindow(context: Handle, form: *const InputForm) -> i32;
    pub fn ImmSetCandidateWindow(context: Handle, form: *const CandidateForm) -> i32;
}

#[link(name = "shell32", kind = "raw-dylib")]
unsafe extern "system" {
    pub fn DragAcceptFiles(w: Window, accepts: i32);
    pub fn DragQueryFileW(drop: Handle, which: u32, to: *mut u16, size: u32) -> u32;
    pub fn DragQueryPoint(drop: Handle, to: *mut Point) -> i32;
    pub fn DragFinish(drop: Handle);
    pub fn SetCurrentProcessExplicitAppUserModelID(id: *const u16) -> i32;
}

#[link(name = "shcore", kind = "raw-dylib")]
unsafe extern "system" {
    pub fn GetDpiForMonitor(monitor: Handle, kind: i32, x: *mut u32, y: *mut u32) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    pub fn GlobalAlloc(flags: u32, size: usize) -> Handle;
    pub fn GlobalLock(h: Handle) -> *mut c_void;
    pub fn GlobalUnlock(h: Handle) -> i32;
    pub fn GlobalSize(h: Handle) -> usize;
    pub fn SetThreadExecutionState(what: u32) -> u32;
}

