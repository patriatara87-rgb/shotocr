//! ShotOCR 2.0 - screenshot ala LightShot, Rust + Win32 API (ringan, kecil).
//! PrtSc -> pilih area -> gambar OTOMATIS masuk clipboard -> tombol Simpan / OCR + Terjemah.
#![windows_subsystem = "windows"]

mod image;
mod ocr;

use image::{capture_screen, encode_png, make_hicon_from_png, put_clipboard_dib, put_clipboard_text, Shot};
use ocr::OcrOutcome;
use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetSaveFileNameW, OFN_HIDEREADONLY, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST,
    OPENFILENAMEW,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_ESCAPE, VK_SNAPSHOT,
};
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

// ---------------------------------------------------------------- konstanta
const WM_APP: u32 = 0x8000;
const MSG_CAPTURE: u32 = WM_APP + 1;
const MSG_TRAY: u32 = WM_APP + 2;
const MSG_OCR_DONE: u32 = WM_APP + 3;

const WM_CTLCOLORSTATIC: u32 = 0x0138;
const ES_MULTILINE: u32 = 4;
const ES_AUTOVSCROLL: u32 = 0x40;
const ES_READONLY: u32 = 0x800;
const BS_PUSHBUTTON: u32 = 0;

const BORDER: i32 = 0;

fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}
const BG: u32 = 0x1F1F1F; // BGR -> rgb(31,31,31)
const FG: u32 = 0x00F2_F2F2;
const FG_DIM: u32 = 0x00A8_A8A8;
const ACCENT: u32 = 0x00EB_6325; // rgb(37,99,235)
const ACCENT_HOVER: u32 = 0x00D8_4E1D; // rgb(29,78,216)
const ACCENT_PRESS: u32 = 0x00AF_401E; // rgb(30,64,175)
const BTN_BG: u32 = 0x0033_3333;
const BTN_HOVER: u32 = 0x004A_4A4A;
const BTN_PRESS: u32 = 0x0040_4040;
const EDIT_BG: u32 = 0x0014_1414;

static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);
static OCR_RESULT: Mutex<Option<OcrOutcome>> = Mutex::new(None);

// ---------------------------------------------------------------- state
fn zrc() -> RECT {
    RECT { left: 0, top: 0, right: 0, bottom: 0 }
}

#[derive(Clone, Copy)]
struct EditorLayout {
    preview: RECT,
    save: RECT,
    ocr: RECT,
    close: RECT,
    info_y: i32,
    status_y: i32,
    width: i32,
    height: i32,
}

impl Default for EditorLayout {
    fn default() -> Self {
        EditorLayout {
            preview: zrc(),
            save: zrc(),
            ocr: zrc(),
            close: zrc(),
            info_y: 0,
            status_y: 0,
            width: 0,
            height: 0,
        }
    }
}

struct State {
    main: HWND,
    icon: HICON,
    overlay: HWND,
    editor: HWND,
    result: HWND,
    editor_hidden: bool,
    shot: Option<Shot>,
    crop: Option<Shot>,
    drag: bool,
    start: (i32, i32),
    cur: (i32, i32),
    layout: EditorLayout,
    hover: i32,
    pressed: i32,
    ocr_busy: bool,
    status: String,
    font: HFONT,
    font_bold: HFONT,
    font_small: HFONT,
    brush_bg: HBRUSH,
    brush_edit: HBRUSH,
    ocr_text: String,
    trans_text: String,
    result_model: String,
    ocr_edit: HWND,
    trans_edit: HWND,
    hook: HHOOK,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn st<R>(f: impl FnOnce(&mut State) -> R) -> R {
    STATE.with(|c| {
        let mut b = c.borrow_mut();
        let s = b.as_mut().expect("state belum init");
        f(s)
    })
}

// ---------------------------------------------------------------- util
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn hinst() -> HINSTANCE {
    unsafe { GetModuleHandleW(null()) }
}

fn loword(wp: WPARAM) -> usize {
    (wp & 0xFFFF) as usize
}

fn lparam_xy(lp: LPARAM) -> (i32, i32) {
    let x = (lp & 0xFFFF) as i16 as i32;
    let y = ((lp >> 16) & 0xFFFF) as i16 as i32;
    (x, y)
}

fn ctrl_down() -> bool {
    unsafe { (GetKeyState(0x11) as u16 & 0x8000) != 0 }
}

fn utf16_buf_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

fn local_time() -> (u16, u16, u16, u16, u16, u16) {
    unsafe {
        let mut t: SYSTEMTIME = zeroed();
        GetLocalTime(&mut t);
        (t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
    }
}

fn make_font(height: i32, weight: i32) -> HFONT {
    unsafe {
        let face = wide("Segoe UI");
        CreateFontW(
            height, 0, 0, 0, weight, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr(),
        )
    }
}

unsafe fn dpi_aware() {
    let u = GetModuleHandleW(wide("user32").as_ptr());
    if u.is_null() {
        return;
    }
    if let Some(p) = GetProcAddress(u, b"SetProcessDpiAwarenessContext\0".as_ptr()) {
        let f: unsafe extern "system" fn(isize) -> i32 = std::mem::transmute(p);
        f(-4); // PER_MONITOR_AWARE_V2
        return;
    }
    if let Some(p) = GetProcAddress(u, b"SetProcessDPIAware\0".as_ptr()) {
        let f: unsafe extern "system" fn() -> i32 = std::mem::transmute(p);
        f();
    }
}

// ---------------------------------------------------------------- hitung layout editor
fn editor_layout(cw: i32, ch: i32) -> EditorLayout {
    let pad = 12;
    let scale = f64::min(1.0, f64::min(900.0 / cw as f64, 480.0 / ch as f64));
    let pw = ((cw as f64 * scale) as i32).max(1);
    let ph = ((ch as f64 * scale) as i32).max(1);
    let width = (pw + pad * 2).max(480);
    let info_y = pad + ph + 8;
    let bar_y = info_y + 22 + 8;
    let height = bar_y + 40 + 28 + pad;
    let save = RECT { left: pad, top: bar_y, right: pad + 104, bottom: bar_y + 40 };
    let ocr = RECT { left: save.right + 8, top: bar_y, right: save.right + 8 + 168, bottom: bar_y + 40 };
    let close = RECT { left: width - pad - 96, top: bar_y, right: width - pad, bottom: bar_y + 40 };
    EditorLayout {
        preview: RECT { left: pad, top: pad, right: pad + pw, bottom: pad + ph },
        save,
        ocr,
        close,
        info_y,
        status_y: bar_y + 46,
        width,
        height,
    }
}

fn in_rect(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

fn hit_button(x: i32, y: i32) -> i32 {
    st(|s| {
        if in_rect(&s.layout.save, x, y) {
            1
        } else if in_rect(&s.layout.ocr, x, y) {
            2
        } else if in_rect(&s.layout.close, x, y) {
            3
        } else {
            0
        }
    })
}

// ---------------------------------------------------------------- capture + overlay
fn trigger_capture() {
    let m = MAIN_HWND.load(Ordering::Relaxed);
    if m != 0 {
        unsafe {
            PostMessageW(m as HWND, MSG_CAPTURE, 0, 0);
        }
    }
}

unsafe fn start_capture() {
    if !st(|s| s.overlay.is_null()) {
        return;
    }
    st(|s| {
        if !s.editor.is_null() && !s.editor_hidden {
            ShowWindow(s.editor, SW_HIDE);
            s.editor_hidden = true;
        }
    });
    std::thread::sleep(Duration::from_millis(120));
    let vx = GetSystemMetrics(76);
    let vy = GetSystemMetrics(77);
    let vw = GetSystemMetrics(78);
    let vh = GetSystemMetrics(79);
    let shot = match capture_screen(vx, vy, vw, vh) {
        Some(s) => s,
        None => return,
    };
    st(|s| {
        s.shot = Some(shot);
        s.drag = false;
        s.start = (0, 0);
        s.cur = (0, 0);
    });
    let hwnd = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
        wide("ShotOCROverlay").as_ptr(),
        wide("").as_ptr(),
        WS_POPUP | WS_VISIBLE,
        vx,
        vy,
        vw,
        vh,
        null_mut(),
        null_mut(),
        hinst(),
        null(),
    );
    if hwnd.is_null() {
        return;
    }
    st(|s| s.overlay = hwnd);
    ShowWindow(hwnd, SW_SHOW);
    SetForegroundWindow(hwnd);
    SetFocus(hwnd);
}

unsafe fn close_overlay(restore_editor: bool) {
    let ov = st(|s| {
        let o = s.overlay;
        s.overlay = null_mut();
        s.drag = false;
        o
    });
    if !ov.is_null() {
        DestroyWindow(ov);
    }
    if restore_editor {
        st(|s| {
            if !s.editor.is_null() && s.editor_hidden {
                ShowWindow(s.editor, SW_SHOW);
                SetForegroundWindow(s.editor);
                s.editor_hidden = false;
            }
        });
    }
}

unsafe fn finish_selection(hwnd: HWND) {
    let (drag, start, cur) = st(|s| (s.drag, s.start, s.cur));
    if !drag {
        return;
    }
    let mut rc: RECT = zeroed();
    GetClientRect(hwnd, &mut rc);
    let (w, h) = (rc.right, rc.bottom);
    let x0 = start.0.min(cur.0).clamp(0, w);
    let x1 = start.0.max(cur.0).clamp(0, w);
    let y0 = start.1.min(cur.1).clamp(0, h);
    let y1 = start.1.max(cur.1).clamp(0, h);
    if x1 - x0 < 6 || y1 - y0 < 6 {
        close_overlay(true);
        return;
    }
    let crop = match st(|s| s.shot.as_ref().map(|sh| sh.crop(x0, y0, x1 - x0, y1 - y0))) {
        Some(c) => c,
        None => {
            close_overlay(true);
            return;
        }
    };
    // gambar langsung masuk clipboard, tanpa perlu klik Copy
    put_clipboard_dib(&crop);
    st(|s| {
        s.crop = Some(crop);
        s.drag = false;
    });
    close_overlay(false);
    open_editor();
}

fn draw_text_in(hdc: HDC, text: &str, rect: &RECT, color: u32, font: HFONT, flags: u32) {
    unsafe {
        SetBkMode(hdc, TRANSPARENT as i32);
        SetTextColor(hdc, color);
        let old = SelectObject(hdc, font);
        let mut w = wide(text);
        DrawTextW(hdc, w.as_mut_ptr(), -1, rect as *const RECT as *mut RECT, flags);
        SelectObject(hdc, old);
    }
}

unsafe fn paint_overlay(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = zeroed();
    let wdc = BeginPaint(hwnd, &mut ps);
    let mut rc: RECT = zeroed();
    GetClientRect(hwnd, &mut rc);
    let (w, h) = (rc.right, rc.bottom);
    if w <= 0 || h <= 0 {
        EndPaint(hwnd, &ps);
        return;
    }
    let mem = CreateCompatibleDC(wdc);
    let bmi = image::make_bmi(w, h, true);
    let mut bits: *mut c_void = null_mut();
    let bmp = CreateDIBSection(mem, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    let old = SelectObject(mem, bmp);
    // salin screenshot ke back buffer
    st(|s| {
        if let Some(sh) = &s.shot {
            let n = ((sh.w * sh.h * 4) as usize).min((w * h * 4) as usize);
            std::ptr::copy_nonoverlapping(sh.bgra.as_ptr(), bits as *mut u8, n);
        }
    });
    let (drag, start, cur) = st(|s| (s.drag, s.start, s.cur));
    let sel = if drag {
        let x0 = start.0.min(cur.0).clamp(0, w);
        let x1 = start.0.max(cur.0).clamp(0, w);
        let y0 = start.1.min(cur.1).clamp(0, h);
        let y1 = start.1.max(cur.1).clamp(0, h);
        Some((x0, y0, x1, y1))
    } else {
        None
    };

    // redupkan area di luar seleksi pakai AlphaBlend 1x1 hitam
    let bdc = CreateCompatibleDC(wdc);
    let black_px: [u8; 4] = [0, 0, 0, 0];
    let bmp1 = CreateBitmap(1, 1, 1, 32, black_px.as_ptr() as *const c_void);
    let old1 = SelectObject(bdc, bmp1);
    let blend = BLENDFUNCTION {
        BlendOp: 0,
        BlendFlags: 0,
        SourceConstantAlpha: 135,
        AlphaFormat: 0,
    };
    let rects: [(i32, i32, i32, i32); 4] = match sel {
        Some((x0, y0, x1, y1)) => [(0, 0, w, y0), (0, y1, w, h), (0, y0, x0, y1), (x1, y0, w, y1)],
        None => [(0, 0, w, h), (0, 0, 0, 0), (0, 0, 0, 0), (0, 0, 0, 0)],
    };
    for (a, b, c, d) in rects {
        if c > a && d > b {
            AlphaBlend(mem, a, b, c - a, d - b, bdc, 0, 0, 1, 1, blend);
        }
    }
    SelectObject(bdc, old1);
    DeleteObject(bmp1);
    DeleteDC(bdc);

    if let Some((x0, y0, x1, y1)) = sel {
        let pen = CreatePen(PS_SOLID, 2, ACCENT);
        let oldp = SelectObject(mem, pen);
        let oldb = SelectObject(mem, GetStockObject(NULL_BRUSH));
        Rectangle(mem, x0, y0, x1, y1);
        SelectObject(mem, oldb);
        SelectObject(mem, oldp);
        DeleteObject(pen);

        let label = format!("{} x {}", x1 - x0, y1 - y0);
        let lw = (label.chars().count() as i32) * 7 + 14;
        let ly = if y1 + 26 < h { y1 + 6 } else { (y0 - 26).max(2) };
        let lx = (x0 + 4).min(w - lw - 2).max(2);
        let lrect = RECT { left: lx, top: ly, right: lx + lw, bottom: ly + 20 };
        let bg = CreateSolidBrush(rgb(0, 0, 0));
        FillRect(mem, &lrect, bg);
        DeleteObject(bg);
        let fsmall = st(|s| s.font_small);
        draw_text_in(mem, &label, &lrect, rgb(255, 255, 255), fsmall, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
    } else {
        let hint = "Tarik untuk memilih area   ·   Esc / klik kanan = batal";
        let hrect = RECT { left: 0, top: 46, right: w, bottom: 46 + 28 };
        let bg = CreateSolidBrush(rgb(10, 10, 10));
        let brect = RECT { left: w / 2 - 190, top: 44, right: w / 2 + 190, bottom: 44 + 32 };
        FillRect(mem, &brect, bg);
        DeleteObject(bg);
        let fsmall = st(|s| s.font_small);
        draw_text_in(mem, hint, &hrect, rgb(255, 255, 255), fsmall, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
    }

    BitBlt(wdc, 0, 0, w, h, mem, 0, 0, SRCCOPY);
    SelectObject(mem, old);
    DeleteObject(bmp);
    DeleteDC(mem);
    EndPaint(hwnd, &ps);
}

unsafe extern "system" fn overlay_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint_overlay(hwnd);
            0
        }
        WM_LBUTTONDOWN => {
            let (x, y) = lparam_xy(lp);
            st(|s| {
                s.drag = true;
                s.start = (x, y);
                s.cur = (x, y);
            });
            SetCapture(hwnd);
            InvalidateRect(hwnd, null(), 0);
            0
        }
        WM_MOUSEMOVE => {
            let (x, y) = lparam_xy(lp);
            let drag = st(|s| {
                if s.drag {
                    s.cur = (x, y);
                    true
                } else {
                    false
                }
            });
            if drag {
                InvalidateRect(hwnd, null(), 0);
            }
            0
        }
        WM_LBUTTONUP => {
            finish_selection(hwnd);
            0
        }
        WM_RBUTTONUP => {
            close_overlay(true);
            0
        }
        WM_KEYDOWN => {
            if wp as u32 == VK_ESCAPE as u32 {
                close_overlay(true);
            }
            0
        }
        WM_SETCURSOR => {
            SetCursor(LoadCursorW(null_mut(), IDC_CROSS));
            1
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

// ---------------------------------------------------------------- editor window
/// Judul jendela (title bar) ikut tema gelap pakai DWM.
unsafe fn dark_titlebar(hwnd: HWND) {
    let lib = LoadLibraryW(wide("dwmapi.dll").as_ptr());
    if lib.is_null() {
        return;
    }
    if let Some(p) = GetProcAddress(lib, b"DwmSetWindowAttribute\0".as_ptr()) {
        let f: unsafe extern "system" fn(HWND, u32, *const c_void, u32) -> i32 = std::mem::transmute(p);
        let on: i32 = 1;
        f(hwnd, 20, &on as *const i32 as *const c_void, 4); // DWMWA_USE_IMMERSIVE_DARK_MODE
        f(hwnd, 19, &on as *const i32 as *const c_void, 4); // fallback Win10 lama
        let caption: u32 = 0x001F1F1F; // BG #1f1f1f
        f(hwnd, 35, &caption as *const u32 as *const c_void, 4); // DWMWA_CAPTION_COLOR
        let text: u32 = 0x00F2F2F2;
        f(hwnd, 36, &text as *const u32 as *const c_void, 4); // DWMWA_TEXT_COLOR
        let border: u32 = 0x003A3A3A;
        f(hwnd, 34, &border as *const u32 as *const c_void, 4); // DWMWA_BORDER_COLOR
    }
}

unsafe fn open_editor() {
    let (cw, ch) = match st(|s| s.crop.as_ref().map(|c| (c.w, c.h))) {
        Some(v) => v,
        None => return,
    };
    let old = st(|s| {
        let e = s.editor;
        s.editor = null_mut();
        s.editor_hidden = false;
        e
    });
    if !old.is_null() {
        DestroyWindow(old);
    }
    let layout = editor_layout(cw, ch);
    let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU;
    let mut wrc = RECT { left: 0, top: 0, right: layout.width, bottom: layout.height };
    AdjustWindowRectEx(&mut wrc, style, 0, 0);
    let (ww, wh) = (wrc.right - wrc.left, wrc.bottom - wrc.top);
    let sw = GetSystemMetrics(0);
    let sh = GetSystemMetrics(1);
    let x = ((sw - ww) / 2).max(0);
    let y = ((sh - wh) / 2).max(0);
    st(|s| {
        s.layout = layout;
        s.hover = 0;
        s.pressed = 0;
        s.ocr_busy = false;
        s.status = "Gambar sudah tersalin ke clipboard".to_string();
    });
    let hwnd = CreateWindowExW(
        0,
        wide("ShotOCREditor").as_ptr(),
        wide("ShotOCR").as_ptr(),
        style | WS_VISIBLE,
        x,
        y,
        ww,
        wh,
        null_mut(),
        null_mut(),
        hinst(),
        null(),
    );
    st(|s| s.editor = hwnd);
    dark_titlebar(hwnd);
    ShowWindow(hwnd, SW_SHOW);
    SetForegroundWindow(hwnd);
    SetFocus(hwnd);
    InvalidateRect(hwnd, null(), 1);
}

unsafe fn draw_button(hdc: HDC, r: &RECT, label: &str, hover: bool, pressed: bool, disabled: bool, accent: bool) {
    let (fill, fg) = if disabled {
        (rgb(64, 64, 64), rgb(150, 150, 150))
    } else if accent {
        (
            if pressed {
                ACCENT_PRESS
            } else if hover {
                ACCENT_HOVER
            } else {
                ACCENT
            },
            rgb(255, 255, 255),
        )
    } else {
        (
            if pressed {
                BTN_PRESS
            } else if hover {
                BTN_HOVER
            } else {
                BTN_BG
            },
            rgb(240, 240, 240),
        )
    };
    let brush = CreateSolidBrush(fill);
    let oldb = SelectObject(hdc, brush);
    let oldp = SelectObject(hdc, GetStockObject(NULL_PEN));
    RoundRect(hdc, r.left, r.top, r.right, r.bottom, 12, 12);
    SelectObject(hdc, oldp);
    SelectObject(hdc, oldb);
    DeleteObject(brush);
    let font = st(|s| if accent { s.font_bold } else { s.font });
    draw_text_in(hdc, label, r, fg, font, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
}

unsafe fn paint_editor(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut rc: RECT = zeroed();
    GetClientRect(hwnd, &mut rc);
    let (w, h) = (rc.right, rc.bottom);
    if w <= 0 || h <= 0 {
        EndPaint(hwnd, &ps);
        return;
    }
    // Double buffer: gambar semuanya ke memory DC dulu, baru BitBlt -> tidak flicker saat hover.
    let mem = CreateCompatibleDC(hdc);
    let bmp = CreateCompatibleBitmap(hdc, w, h);
    let oldbmp = SelectObject(mem, bmp);
    let bg = st(|s| s.brush_bg);
    FillRect(mem, &rc, bg);
    let layout = st(|s| s.layout);
    let dims = st(|s| s.crop.as_ref().map(|c| (c.w, c.h)));
    if let Some((cw, ch)) = dims {
        let pr = layout.preview;
        let pw = pr.right - pr.left;
        let ph = pr.bottom - pr.top;
        let bmi = image::make_bmi(cw, ch, true);
        st(|s| {
            if let Some(c) = &s.crop {
                SetStretchBltMode(mem, HALFTONE);
                SetBrushOrgEx(mem, 0, 0, null_mut());
                StretchDIBits(
                    mem,
                    pr.left,
                    pr.top,
                    pw,
                    ph,
                    0,
                    0,
                    cw,
                    ch,
                    c.bgra.as_ptr() as *const c_void,
                    &bmi,
                    DIB_RGB_COLORS,
                    SRCCOPY,
                );
            }
        });
        let info = format!("{} x {} px", cw, ch);
        let irect = RECT { left: pr.left, top: layout.info_y, right: rc.right, bottom: layout.info_y + 18 };
        let fsmall = st(|s| s.font_small);
        draw_text_in(mem, &info, &irect, FG_DIM, fsmall, DT_LEFT | DT_SINGLELINE);
    }
    let (hover, pressed, busy) = st(|s| (s.hover, s.pressed, s.ocr_busy));
    draw_button(mem, &layout.save, "Simpan", hover == 1, pressed == 1, false, false);
    let ocr_label = if busy { "OCR..." } else { "OCR + Terjemah" };
    draw_button(mem, &layout.ocr, ocr_label, hover == 2, pressed == 2, busy, true);
    draw_button(mem, &layout.close, "Tutup", hover == 3, pressed == 3, false, false);
    let status = st(|s| s.status.clone());
    let srect = RECT { left: 12, top: layout.status_y, right: rc.right - 12, bottom: rc.bottom - 4 };
    let fsmall = st(|s| s.font_small);
    draw_text_in(mem, &status, &srect, FG_DIM, fsmall, DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS);
    BitBlt(hdc, 0, 0, w, h, mem, 0, 0, SRCCOPY);
    SelectObject(mem, oldbmp);
    DeleteObject(bmp);
    DeleteDC(mem);
    EndPaint(hwnd, &ps);
}

unsafe fn editor_save(hwnd: HWND) {
    if st(|s| s.crop.is_none()) {
        return;
    }
    let profile = std::env::var("USERPROFILE").unwrap_or_else(|_| ".".to_string());
    let dir = format!("{}\\Pictures\\Screenshots", profile);
    let _ = std::fs::create_dir_all(&dir);
    let (y, mo, d, h, mi, s) = local_time();
    let fname = format!("Screenshot_{:04}{:02}{:02}_{:02}{:02}{:02}.png", y, mo, d, h, mi, s);
    let dirw = wide(&dir);
    let fname_w: Vec<u16> = fname.encode_utf16().collect();
    let mut filebuf = vec![0u16; 1024];
    filebuf[..fname_w.len()].copy_from_slice(&fname_w);
    let filter = wide("PNG Image (*.png)\0*.png\0\0");
    let title = wide("Simpan screenshot");
    let defext = wide("png");
    let mut ofn: OPENFILENAMEW = zeroed();
    ofn.lStructSize = size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = hwnd;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.nFilterIndex = 1;
    ofn.lpstrFile = filebuf.as_mut_ptr();
    ofn.nMaxFile = filebuf.len() as u32;
    ofn.lpstrInitialDir = dirw.as_ptr();
    ofn.lpstrTitle = title.as_ptr();
    ofn.lpstrDefExt = defext.as_ptr();
    ofn.Flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_HIDEREADONLY | OFN_NOCHANGEDIR;
    if GetSaveFileNameW(&mut ofn) == 0 {
        return;
    }
    let path = utf16_buf_to_string(&filebuf);
    let png = st(|s| s.crop.as_ref().and_then(encode_png));
    if let Some(png) = png {
        match std::fs::write(&path, png) {
            Ok(_) => st(|s| s.status = format!("Tersimpan: {}", path)),
            Err(e) => st(|s| s.status = format!("Gagal simpan: {}", e)),
        }
        InvalidateRect(hwnd, null(), 0);
    }
}

unsafe fn editor_ocr(hwnd: HWND) {
    if st(|s| s.ocr_busy) {
        return;
    }
    let crop = match st(|s| s.crop.clone()) {
        Some(c) => c,
        None => return,
    };
    st(|s| {
        s.ocr_busy = true;
        s.status = "OCR + terjemahan sedang diproses (Ember / DeepSeek opencode free)...".to_string();
    });
    InvalidateRect(hwnd, null(), 0);
    let hw = hwnd as isize;
    std::thread::spawn(move || {
        let out = ocr::run_ocr(&crop);
        {
            let mut g = OCR_RESULT.lock().unwrap();
            *g = Some(out);
        }
        unsafe {
            PostMessageW(hw as HWND, MSG_OCR_DONE, 0, 0);
        }
    });
}

unsafe fn on_ocr_done(hwnd: HWND) {
    let out = {
        let mut g = OCR_RESULT.lock().unwrap();
        g.take()
    };
    let out = match out {
        Some(o) => o,
        None => return,
    };
    st(|s| s.ocr_busy = false);
    if out.ok {
        st(|s| {
            s.ocr_text = out.ocr.clone();
            s.trans_text = out.trans.clone();
            s.status = format!("OCR selesai dalam {:.1} dtk · model: {}", out.secs, out.model);
        });
        InvalidateRect(hwnd, null(), 0);
        open_result(&out);
    } else {
        st(|s| s.status = format!("OCR gagal: {}", out.error));
        InvalidateRect(hwnd, null(), 0);
        let msg = wide(&format!("OCR gagal:\n{}", out.error));
        let cap = wide("ShotOCR");
        MessageBoxW(hwnd, msg.as_ptr(), cap.as_ptr(), MB_OK | MB_ICONERROR);
    }
}

unsafe extern "system" fn editor_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint_editor(hwnd);
            0
        }
        WM_ERASEBKGND => 1,
        WM_MOUSEMOVE => {
            let (x, y) = lparam_xy(lp);
            let hov = hit_button(x, y);
            if hov != st(|s| s.hover) {
                st(|s| s.hover = hov);
                InvalidateRect(hwnd, null(), 0);
            }
            0
        }
        WM_LBUTTONDOWN => {
            let (x, y) = lparam_xy(lp);
            let h = hit_button(x, y);
            if h > 0 && !(h == 2 && st(|s| s.ocr_busy)) {
                st(|s| s.pressed = h);
                SetCapture(hwnd);
                InvalidateRect(hwnd, null(), 0);
            }
            0
        }
        WM_LBUTTONUP => {
            let (x, y) = lparam_xy(lp);
            let h = hit_button(x, y);
            let p = st(|s| {
                let v = s.pressed;
                s.pressed = 0;
                v
            });
            if p > 0 {
                ReleaseCapture();
                InvalidateRect(hwnd, null(), 0);
            }
            if p > 0 && p == h {
                match p {
                    1 => editor_save(hwnd),
                    2 => editor_ocr(hwnd),
                    3 => {
                        DestroyWindow(hwnd);
                    }
                    _ => {}
                }
            }
            0
        }
        WM_KEYDOWN => {
            let vk = wp as u32;
            if vk == VK_ESCAPE as u32 {
                DestroyWindow(hwnd);
            } else if vk == 0x53 && ctrl_down() {
                editor_save(hwnd);
            } else if vk == 0x44 && ctrl_down() {
                editor_ocr(hwnd);
            }
            0
        }
        MSG_OCR_DONE => {
            on_ocr_done(hwnd);
            0
        }
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            st(|s| {
                if s.editor == hwnd {
                    s.editor = null_mut();
                }
            });
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

// ---------------------------------------------------------------- hasil OCR
unsafe fn child(class: &str, text: &str, style: u32, id: usize, parent: HWND, r: RECT, font: HFONT) -> HWND {
    let h = CreateWindowExW(
        0,
        wide(class).as_ptr(),
        wide(text).as_ptr(),
        style,
        r.left,
        r.top,
        r.right - r.left,
        r.bottom - r.top,
        parent,
        id as HMENU,
        hinst(),
        null(),
    );
    SendMessageW(h, WM_SETFONT, font as WPARAM, 1);
    h
}

unsafe fn create_result_children(hwnd: HWND) {
    let mut rc: RECT = zeroed();
    GetClientRect(hwnd, &mut rc);
    let (w, h) = (rc.right, rc.bottom);
    let (font, font_bold, font_small) = st(|s| (s.font, s.font_bold, s.font_small));
    let fix = |t: String| t.replace("\r\n", "\n").replace('\n', "\r\n");
    let (ocr_text, trans_text, footer) = st(|s| {
        (fix(s.ocr_text.clone()), fix(s.trans_text.clone()), s.result_model.clone())
    });
    let lbl_style = WS_CHILD | WS_VISIBLE;
    let edit_style = WS_CHILD | WS_VISIBLE | WS_VSCROLL | ES_MULTILINE | ES_AUTOVSCROLL | ES_READONLY;
    let btn_style = WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_PUSHBUTTON;

    child("STATIC", "OCR (teks asli)", lbl_style, 0, hwnd, RECT { left: 14, top: 12, right: 300, bottom: 34 }, font_bold);
    let e1 = child(
        "EDIT",
        &ocr_text,
        edit_style,
        0,
        hwnd,
        RECT { left: 14, top: 38, right: w - 14, bottom: 236 },
        font,
    );
    child("STATIC", "Terjemahan (Bahasa Indonesia)", lbl_style, 0, hwnd, RECT { left: 14, top: 248, right: 420, bottom: 270 }, font_bold);
    let e2 = child(
        "EDIT",
        &trans_text,
        edit_style,
        0,
        hwnd,
        RECT { left: 14, top: 274, right: w - 14, bottom: h - 88 },
        font,
    );
    child("STATIC", &footer, lbl_style, 0, hwnd, RECT { left: 14, top: h - 78, right: w - 14, bottom: h - 56 }, font_small);
    child(
        "BUTTON",
        "Copy OCR",
        btn_style,
        101,
        hwnd,
        RECT { left: 14, top: h - 46, right: 134, bottom: h - 14 },
        font,
    );
    child(
        "BUTTON",
        "Copy Terjemahan",
        btn_style,
        102,
        hwnd,
        RECT { left: 142, top: h - 46, right: 142 + 170, bottom: h - 14 },
        font,
    );
    child(
        "BUTTON",
        "Tutup",
        btn_style,
        103,
        hwnd,
        RECT { left: w - 114, top: h - 46, right: w - 14, bottom: h - 14 },
        font,
    );
    st(|s| {
        s.ocr_edit = e1;
        s.trans_edit = e2;
    });
}

unsafe fn open_result(out: &OcrOutcome) {
    let old = st(|s| {
        let r = s.result;
        s.result = null_mut();
        r
    });
    if !old.is_null() {
        DestroyWindow(old);
    }
    st(|s| {
        s.ocr_text = out.ocr.clone();
        s.trans_text = out.trans.clone();
        s.result_model = format!("Model: {}  ·  {:.1} dtk", out.model, out.secs);
    });
    let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU;
    let mut wrc = RECT { left: 0, top: 0, right: 740, bottom: 620 };
    AdjustWindowRectEx(&mut wrc, style, 0, 0);
    let (ww, wh) = (wrc.right - wrc.left, wrc.bottom - wrc.top);
    let sw = GetSystemMetrics(0);
    let sh = GetSystemMetrics(1);
    let x = ((sw - ww) / 2).max(0);
    let y = ((sh - wh) / 2).max(0);
    let hwnd = CreateWindowExW(
        0,
        wide("ShotOCRResult").as_ptr(),
        wide("Hasil OCR & Terjemahan - ShotOCR").as_ptr(),
        style | WS_VISIBLE,
        x,
        y,
        ww,
        wh,
        null_mut(),
        null_mut(),
        hinst(),
        null(),
    );
    st(|s| s.result = hwnd);
    dark_titlebar(hwnd);
    ShowWindow(hwnd, SW_SHOW);
    SetForegroundWindow(hwnd);
    SetFocus(hwnd);
    InvalidateRect(hwnd, null(), 1);
}

unsafe extern "system" fn result_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_CREATE => {
            create_result_children(hwnd);
            0
        }
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc: RECT = zeroed();
            GetClientRect(hwnd, &mut rc);
            let bg = st(|s| s.brush_bg);
            FillRect(hdc, &rc, bg);
            EndPaint(hwnd, &ps);
            0
        }
        WM_ERASEBKGND => 1,
        WM_CTLCOLORSTATIC => {
            let hdc = wp as HDC;
            let ctl = lp as HWND;
            let (is_edit, brush_bg, brush_edit) = st(|s| {
                (ctl == s.ocr_edit || ctl == s.trans_edit, s.brush_bg, s.brush_edit)
            });
            if is_edit {
                SetTextColor(hdc, FG);
                SetBkColor(hdc, EDIT_BG);
                brush_edit as LRESULT
            } else {
                SetTextColor(hdc, FG_DIM);
                SetBkColor(hdc, BG);
                brush_bg as LRESULT
            }
        }
        WM_COMMAND => {
            let id = loword(wp);
            match id {
                101 => st(|s| put_clipboard_text(&s.ocr_text)),
                102 => st(|s| put_clipboard_text(&s.trans_text)),
                103 => {
                    DestroyWindow(hwnd);
                }
                _ => {}
            }
            0
        }
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            st(|s| {
                if s.result == hwnd {
                    s.result = null_mut();
                    s.ocr_edit = null_mut();
                    s.trans_edit = null_mut();
                }
            });
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

// ---------------------------------------------------------------- tray + hook
unsafe fn add_tray(hwnd: HWND, icon: HICON) {
    let mut nid: NOTIFYICONDATAW = zeroed();
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = MSG_TRAY;
    nid.hIcon = icon;
    let tip: Vec<u16> = "ShotOCR - tekan PrtSc untuk screenshot".encode_utf16().collect();
    for (i, c) in tip.iter().take(127).enumerate() {
        nid.szTip[i] = *c;
    }
    Shell_NotifyIconW(NIM_ADD, &nid);
}

unsafe fn remove_tray(hwnd: HWND) {
    let mut nid: NOTIFYICONDATAW = zeroed();
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    Shell_NotifyIconW(NIM_DELETE, &nid);
}

unsafe fn tray_menu(hwnd: HWND) {
    let menu = CreatePopupMenu();
    let s1 = wide("Ambil Screenshot (PrtSc)");
    let s2 = wide("Keluar");
    AppendMenuW(menu, MF_STRING, 1, s1.as_ptr());
    AppendMenuW(menu, MF_STRING, 2, s2.as_ptr());
    let mut pt: POINT = zeroed();
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(
        menu,
        TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
        pt.x,
        pt.y,
        0,
        hwnd,
        null(),
    ) as usize;
    PostMessageW(hwnd, WM_NULL, 0, 0);
    DestroyMenu(menu);
    match cmd {
        1 => trigger_capture(),
        2 => {
            DestroyWindow(hwnd);
        }
        _ => {}
    }
}

unsafe extern "system" fn keyboard_hook(ncode: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if ncode == 0 {
        let kb = &*(lp as *const KBDLLHOOKSTRUCT);
        if kb.vkCode == VK_SNAPSHOT as u32 {
            let w = wp as u32;
            if w == 0x0100 || w == 0x0104 {
                trigger_capture();
            }
            return 1; // blokir PrintScreen dari Windows / Snipping Tool
        }
    }
    CallNextHookEx(null_mut(), ncode, wp, lp)
}

unsafe extern "system" fn main_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        MSG_CAPTURE => {
            start_capture();
            0
        }
        MSG_TRAY => {
            let ev = (lp & 0xFFFF) as u32;
            if ev == WM_LBUTTONUP || ev == WM_LBUTTONDBLCLK {
                trigger_capture();
            } else if ev == WM_RBUTTONUP {
                tray_menu(hwnd);
            }
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

unsafe fn register_class(name: &str, proc_: WNDPROC, icon: HICON) {
    let mut wc: WNDCLASSEXW = zeroed();
    wc.cbSize = size_of::<WNDCLASSEXW>() as u32;
    wc.style = CS_HREDRAW | CS_VREDRAW;
    wc.lpfnWndProc = proc_;
    wc.hInstance = hinst();
    wc.hIcon = icon;
    wc.hIconSm = icon;
    wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
    wc.hbrBackground = null_mut();
    let nw = wide(name);
    wc.lpszClassName = nw.as_ptr();
    RegisterClassExW(&wc);
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() >= 3 && args[1] == "--fp-test" {
        let out = match ocr::fp_fetch(&args[2]) {
            Ok(t) => t,
            Err(e) => format!("ERR: {}", e),
        };
        let _ = std::fs::write(&args[3], out);
        return;
    }
    if args.len() >= 4 && args[1] == "--ocr-test" {
        let txt = match std::fs::read(&args[2]).ok().and_then(|d| image::shot_from_png(&d)) {
            Some(shot) => {
                let out = ocr::run_ocr(&shot);
                if out.ok {
                    format!(
                        "OK\nMODEL:{}\nSECS:{:.1}\nOCR:\n{}\n\nTERJEMAHAN:\n{}",
                        out.model, out.secs, out.ocr, out.trans
                    )
                } else {
                    format!("ERR: {}", out.error)
                }
            }
            None => "ERR: decode png gagal".to_string(),
        };
        let _ = std::fs::write(&args[3], txt);
        return;
    }
    let capture_test = args.iter().any(|a| a == "--capture-test");
    unsafe {
        dpi_aware();
        let mutex_name = wide("Global\\ShotOCR_Rust_SingleInstance");
        let _m = CreateMutexW(null(), 1, mutex_name.as_ptr());
        if GetLastError() == 183 {
            return; // sudah ada instance lain
        }
        let icon = make_hicon_from_png(include_bytes!("../assets/icon.png"));
        let font = make_font(-16, 400);
        let font_bold = make_font(-16, 600);
        let font_small = make_font(-13, 400);
        let brush_bg = CreateSolidBrush(BG);
        let brush_edit = CreateSolidBrush(EDIT_BG);

        register_class("ShotOCRMain", Some(main_proc), icon);
        register_class("ShotOCROverlay", Some(overlay_proc), icon);
        register_class("ShotOCREditor", Some(editor_proc), icon);
        register_class("ShotOCRResult", Some(result_proc), icon);

        let main_hwnd = CreateWindowExW(
            0,
            wide("ShotOCRMain").as_ptr(),
            wide("ShotOCR").as_ptr(),
            0,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            hinst(),
            null(),
        );
        STATE.with(|c| {
            *c.borrow_mut() = Some(State {
                main: main_hwnd,
                icon,
                overlay: null_mut(),
                editor: null_mut(),
                result: null_mut(),
                editor_hidden: false,
                shot: None,
                crop: None,
                drag: false,
                start: (0, 0),
                cur: (0, 0),
                layout: EditorLayout::default(),
                hover: 0,
                pressed: 0,
                ocr_busy: false,
                status: String::new(),
                font,
                font_bold,
                font_small,
                brush_bg,
                brush_edit,
                ocr_text: String::new(),
                trans_text: String::new(),
                result_model: String::new(),
                ocr_edit: null_mut(),
                trans_edit: null_mut(),
                hook: null_mut(),
            });
        });
        MAIN_HWND.store(main_hwnd as isize, Ordering::Relaxed);
        add_tray(main_hwnd, icon);
        let hook = SetWindowsHookExW(13 /* WH_KEYBOARD_LL */, Some(keyboard_hook), hinst(), 0);
        st(|s| s.hook = hook);

        if capture_test {
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(1500));
                trigger_capture();
            });
        }
        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if !hook.is_null() {
            UnhookWindowsHookEx(hook);
        }
        remove_tray(main_hwnd);
    }
}
