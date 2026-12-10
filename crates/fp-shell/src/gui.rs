//! Native Win32 pieces shared by every window: colours, fonts, child controls, the view model the host lays out.
//! Nothing here knows an exam rule; it draws what `ui.rs` specifies.

use crate::brain::{Overlay, ViewId};
use crate::pane::Pane;
use crate::policy::Rules;
use crate::ui::{Slot, Tool, ToolbarSpec, ViewKind, colour};
use fp_session::site_browser::LoadingBarModel;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Instant;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, CreateSolidBrush, DEFAULT_CHARSET,
    DeleteObject, HBRUSH, HFONT, OUT_DEFAULT_PRECIS,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, Result, w};

pub const fn rgb((r, g, b): (u8, u8, u8)) -> COLORREF {
    COLORREF(r as u32 | (g as u32) << 8 | (b as u32) << 16)
}

pub struct Gdi {
    pub window: HBRUSH,
    pub bar: HBRUSH,
    pub blue: HBRUSH,
    pub message: HBRUSH,
    pub error: HBRUSH,
    pub overlay: HBRUSH,
    pub done: HBRUSH,
    pub line: HBRUSH,
    pub font: HFONT,
    pub bold: HFONT,
    pub mono: HFONT,
    pub dpi: u32,
}

pub const OVERLAY_COLOUR: (u8, u8, u8) = (0x3B, 0x46, 0x56);
pub const ERROR_MESSAGE: (u8, u8, u8) = (0xFD, 0xEC, 0xEA);
pub const OK_MESSAGE: (u8, u8, u8) = (0xE8, 0xF5, 0xEE);

impl Gdi {
    pub fn new(dpi: u32) -> Self {
        unsafe {
            let make = |face: PCWSTR, points: i32, weight: i32| {
                CreateFontW(
                    -(points * dpi as i32 / 72),
                    0,
                    0,
                    0,
                    weight,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET,
                    OUT_DEFAULT_PRECIS,
                    CLIP_DEFAULT_PRECIS,
                    CLEARTYPE_QUALITY,
                    0,
                    face,
                )
            };
            Self {
                window: CreateSolidBrush(rgb(colour::WINDOW)),
                bar: CreateSolidBrush(rgb(colour::BAR)),
                blue: CreateSolidBrush(rgb(colour::BLUE)),
                message: CreateSolidBrush(rgb(OK_MESSAGE)),
                error: CreateSolidBrush(rgb(ERROR_MESSAGE)),
                overlay: CreateSolidBrush(rgb(OVERLAY_COLOUR)),
                done: CreateSolidBrush(rgb(colour::DONE)),
                line: CreateSolidBrush(rgb(colour::BAR_LINE)),
                font: make(w!("Segoe UI"), 10, 400),
                bold: make(w!("Segoe UI"), 10, 600),
                mono: make(w!("Consolas"), 12, 400),
                dpi,
            }
        }
    }
}

impl Drop for Gdi {
    fn drop(&mut self) {
        unsafe {
            for brush in [
                self.window,
                self.bar,
                self.blue,
                self.message,
                self.error,
                self.overlay,
                self.done,
                self.line,
            ] {
                let _ = DeleteObject(brush.into());
            }
            for font in [self.font, self.bold, self.mono] {
                let _ = DeleteObject(font.into());
            }
        }
    }
}

/// A scaled value: `v` pixels at 96 dpi.
pub fn scale(v: i32, dpi: u32) -> i32 {
    v * dpi as i32 / 96
}

#[allow(clippy::too_many_arguments)]
pub fn child(
    parent: HWND,
    instance: HINSTANCE,
    class: PCWSTR,
    text: &str,
    style: WINDOW_STYLE,
    ex: WINDOW_EX_STYLE,
    id: u16,
    font: HFONT,
) -> Result<HWND> {
    unsafe {
        let hwnd = CreateWindowExW(
            ex,
            class,
            &HSTRING::from(text),
            WS_CHILD | style,
            0,
            0,
            10,
            10,
            Some(parent),
            Some(HMENU(id as usize as *mut _)),
            Some(instance),
            None,
        )?;
        SendMessageW(
            hwnd,
            WM_SETFONT,
            Some(WPARAM(font.0 as usize)),
            Some(LPARAM(1)),
        );
        Ok(hwnd)
    }
}

pub fn set_text(hwnd: HWND, text: &str) {
    unsafe {
        let _ = SetWindowTextW(hwnd, &HSTRING::from(text));
    }
}

pub fn get_text(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buffer = vec![0u16; len as usize + 1];
        let n = GetWindowTextW(hwnd, &mut buffer);
        String::from_utf16_lossy(&buffer[..n.max(0) as usize])
    }
}

pub fn place(hwnd: HWND, x: i32, y: i32, w: i32, h: i32, show: bool) {
    unsafe {
        let _ = MoveWindow(hwnd, x, y, w.max(0), h.max(0), true);
        let _ = ShowWindow(hwnd, if show { SW_SHOW } else { SW_HIDE });
    }
}

pub fn hide(hwnd: HWND) {
    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
}

pub fn button_width(label: &str, dpi: u32) -> i32 {
    scale(28 + 8 * label.chars().count() as i32, dpi).max(scale(64, dpi))
}

/// What a view keeps besides its controls and panes.
pub struct ViewState {
    pub shown: bool,
    pub overlay: Option<Overlay>,
    pub cover: Option<String>,
    pub message: Option<(String, bool)>,
    pub editing: bool,
    pub full_address: String,
    pub connected: bool,
    pub notice: String,
    pub title: String,
    pub clock: String,
    pub status: String,
    pub bar: LoadingBarModel,
    pub bar_hide: Option<(Instant, i32)>,
    pub parked: bool,
    pub enabled: HashMap<Tool, bool>,
    pub hidden: HashSet<Tool>,
    pub labels: HashMap<Tool, String>,
    pub pending_url: Option<String>,
    pub exam_in_flight: bool,
    pub closing: bool,
    pub toolbar: RECT,
    pub content: RECT,
    pub tab_titles: Vec<String>,
    pub borrowed_private_owner: Option<u32>,
    pub private_profile: Option<String>,
    pub shared_profile: bool,
    pub university_profile: bool,
    /// The view uses the one shared connect profile (site browser, exam lock, its tabs).
    pub connect_profile: bool,
    /// The first view of the profile in this run: personal data left by an earlier run is cleared
    /// before its first page loads.
    pub clear_before_first_page: bool,
}

impl ViewState {
    pub fn new() -> Self {
        Self {
            shown: false,
            overlay: None,
            cover: None,
            message: None,
            editing: false,
            full_address: String::new(),
            connected: false,
            notice: String::new(),
            title: String::new(),
            clock: String::new(),
            status: String::new(),
            bar: LoadingBarModel::new(),
            bar_hide: None,
            parked: false,
            enabled: HashMap::new(),
            hidden: HashSet::new(),
            labels: HashMap::new(),
            pending_url: None,
            exam_in_flight: false,
            closing: false,
            toolbar: RECT::default(),
            content: RECT::default(),
            tab_titles: Vec::new(),
            borrowed_private_owner: None,
            private_profile: None,
            shared_profile: false,
            university_profile: false,
            connect_profile: false,
            clear_before_first_page: false,
        }
    }
}

pub struct View {
    pub key: u32,
    pub brain_id: ViewId,
    pub kind: ViewKind,
    pub spec: ToolbarSpec,
    pub rules: Rules,
    pub buttons: Vec<(Tool, HWND)>,
    pub slots: Vec<(Slot, HWND)>,
    pub address: Option<HWND>,
    pub message: Option<HWND>,
    pub bar: Option<HWND>,
    pub cover: HWND,
    pub tabs: RefCell<Vec<HWND>>,
    pub overlay_controls: RefCell<Vec<(Option<Tool>, HWND)>>,
    pub panes: RefCell<Vec<Rc<Pane>>>,
    pub active: Cell<usize>,
    pub state: RefCell<ViewState>,
    pub closed_controls: Cell<bool>,
    pub tab_count: Rc<Cell<usize>>,
}

impl View {
    pub fn slot(&self, slot: Slot) -> Option<HWND> {
        self.slots.iter().find(|(s, _)| *s == slot).map(|(_, h)| *h)
    }

    pub fn button(&self, tool: Tool) -> Option<HWND> {
        self.buttons
            .iter()
            .find(|(t, _)| *t == tool)
            .map(|(_, h)| *h)
    }

    pub fn active_pane(&self) -> Option<Rc<Pane>> {
        self.panes.borrow().get(self.active.get()).cloned()
    }

    pub fn main_pane(&self) -> Option<Rc<Pane>> {
        self.panes.borrow().first().cloned()
    }

    /// Every native control of the view, for hiding and destroying.
    pub fn all_controls(&self) -> Vec<HWND> {
        let mut all: Vec<HWND> = self.buttons.iter().map(|(_, h)| *h).collect();
        all.extend(self.slots.iter().map(|(_, h)| *h));
        all.extend(self.address);
        all.extend(self.message);
        all.extend(self.bar);
        all.push(self.cover);
        all.extend(self.tabs.borrow().iter().copied());
        all.extend(self.overlay_controls.borrow().iter().map(|(_, h)| *h));
        all
    }

    pub fn destroy_controls(&self) {
        if self.closed_controls.replace(true) {
            return;
        }
        for hwnd in self.all_controls() {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
        }
    }
}
