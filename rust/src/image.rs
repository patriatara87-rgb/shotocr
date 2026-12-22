//! Capture layar (GDI), clipboard DIB, encode PNG, decode ikon PNG.
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::DataExchange::*;
use windows_sys::Win32::System::Memory::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;

#[derive(Clone)]
pub struct Shot {
    pub w: i32,
    pub h: i32,
    /// BGRA top-down, stride = w*4
    pub bgra: Vec<u8>,
}

impl Shot {
    pub fn crop(&self, x: i32, y: i32, w: i32, h: i32) -> Shot {
        let x = x.clamp(0, self.w);
        let y = y.clamp(0, self.h);
        let w = w.min(self.w - x).max(1);
        let h = h.min(self.h - y).max(1);
        let mut out = vec![0u8; (w * h * 4) as usize];
        for row in 0..h {
            let src = ((y + row) * self.w * 4 + x * 4) as usize;
            let dst = (row * w * 4) as usize;
            out[dst..dst + (w * 4) as usize].copy_from_slice(&self.bgra[src..src + (w * 4) as usize]);
        }
        Shot { w, h, bgra: out }
    }
}

pub fn make_bmi(w: i32, h: i32, top_down: bool) -> BITMAPINFO {
    BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: if top_down { -h } else { h },
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        },
        bmiColors: [RGBQUAD { rgbBlue: 0, rgbGreen: 0, rgbRed: 0, rgbReserved: 0 }; 1],
    }
}

pub fn capture_screen(vx: i32, vy: i32, vw: i32, vh: i32) -> Option<Shot> {
    if vw <= 0 || vh <= 0 {
        return None;
    }
    unsafe {
        let hdc = GetDC(null_mut());
        if hdc.is_null() {
            return None;
        }
        let mem = CreateCompatibleDC(hdc);
        let bmi = make_bmi(vw, vh, true);
        let mut bits: *mut c_void = null_mut();
        let bmp = CreateDIBSection(mem, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if bmp.is_null() || bits.is_null() {
            DeleteDC(mem);
            ReleaseDC(null_mut(), hdc);
            return None;
        }
        let old = SelectObject(mem, bmp);
        let ok = BitBlt(mem, 0, 0, vw, vh, hdc, vx, vy, SRCCOPY | 0x4000_0000 /* CAPTUREBLT */);
        let len = (vw as usize) * (vh as usize) * 4;
        let out = if ok != 0 {
            Some(Shot { w: vw, h: vh, bgra: std::slice::from_raw_parts(bits as *const u8, len).to_vec() })
        } else {
            None
        };
        SelectObject(mem, old);
        DeleteObject(bmp);
        DeleteDC(mem);
        ReleaseDC(null_mut(), hdc);
        out
    }
}

pub fn put_clipboard_dib(shot: &Shot) {
    let mut data: Vec<u8> = Vec::with_capacity(40 + (shot.w * shot.h * 4) as usize);
    let hdr = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: shot.w,
        biHeight: shot.h,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        biSizeImage: (shot.w * shot.h * 4) as u32,
        biXPelsPerMeter: 0,
        biYPelsPerMeter: 0,
        biClrUsed: 0,
        biClrImportant: 0,
    };
    data.extend_from_slice(unsafe {
        std::slice::from_raw_parts(&hdr as *const _ as *const u8, size_of::<BITMAPINFOHEADER>())
    });
    for y in (0..shot.h).rev() {
        let row = (y * shot.w * 4) as usize;
        let start = data.len();
        data.extend_from_slice(&shot.bgra[row..row + (shot.w * 4) as usize]);
        // set alpha 255 supaya aplikasi lain menganggap gambar opaque
        let mut i = start + 3;
        while i < data.len() {
            data[i] = 255;
            i += 4;
        }
    }
    unsafe {
        if OpenClipboard(null_mut()) != 0 {
            EmptyClipboard();
            let h = GlobalAlloc(GMEM_MOVEABLE, data.len());
            if !h.is_null() {
                let p = GlobalLock(h) as *mut u8;
                if !p.is_null() {
                    std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
                }
                GlobalUnlock(h);
                SetClipboardData(CF_DIB, h);
            }
            CloseClipboard();
        }
    }
}

pub fn put_clipboard_text(text: &str) {
    let mut w: Vec<u16> = text.encode_utf16().collect();
    w.push(0);
    let bytes = w.len() * 2;
    unsafe {
        if OpenClipboard(null_mut()) != 0 {
            EmptyClipboard();
            let h = GlobalAlloc(GMEM_MOVEABLE, bytes);
            if !h.is_null() {
                let p = GlobalLock(h) as *mut u16;
                if !p.is_null() {
                    std::ptr::copy_nonoverlapping(w.as_ptr(), p, w.len());
                }
                GlobalUnlock(h);
                SetClipboardData(CF_UNICODETEXT, h);
            }
            CloseClipboard();
        }
    }
}

pub fn encode_png(shot: &Shot) -> Option<Vec<u8>> {
    let mut rgba = vec![0u8; (shot.w as usize) * (shot.h as usize) * 4];
    for (i, px) in shot.bgra.chunks_exact(4).enumerate() {
        rgba[i * 4] = px[2];
        rgba[i * 4 + 1] = px[1];
        rgba[i * 4 + 2] = px[0];
        rgba[i * 4 + 3] = 255;
    }
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, shot.w as u32, shot.h as u32);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut wr = enc.write_header().ok()?;
        wr.write_image_data(&rgba).ok()?;
    }
    Some(out)
}

fn decode_png_rgba(data: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let mut dec = png::Decoder::new(std::io::Cursor::new(data));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = dec.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    buf.truncate(info.buffer_size());
    let (w, h) = (info.width as usize, info.height as usize);
    let n = w * h;
    let rgba: Vec<u8> = match info.color_type {
        png::ColorType::Rgba => buf,
        png::ColorType::Rgb => {
            let mut o = Vec::with_capacity(n * 4);
            for px in buf.chunks_exact(3) {
                o.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
            o
        }
        png::ColorType::Grayscale => {
            let mut o = Vec::with_capacity(n * 4);
            for &g in buf.iter() {
                o.extend_from_slice(&[g, g, g, 255]);
            }
            o
        }
        png::ColorType::GrayscaleAlpha => {
            let mut o = Vec::with_capacity(n * 4);
            for px in buf.chunks_exact(2) {
                o.extend_from_slice(&[px[0], px[0], px[0], px[1]]);
            }
            o
        }
        png::ColorType::Indexed => return None,
    };
    if rgba.len() < n * 4 {
        return None;
    }
    Some((info.width, info.height, rgba))
}

pub fn shot_from_png(data: &[u8]) -> Option<Shot> {
    let (w, h, rgba) = decode_png_rgba(data)?;
    let mut bgra = vec![0u8; (w * h * 4) as usize];
    for i in 0..(w * h) as usize {
        bgra[i * 4] = rgba[i * 4 + 2];
        bgra[i * 4 + 1] = rgba[i * 4 + 1];
        bgra[i * 4 + 2] = rgba[i * 4];
        bgra[i * 4 + 3] = rgba[i * 4 + 3];
    }
    Some(Shot { w: w as i32, h: h as i32, bgra })
}

/// Bikin HICON dari PNG (RGBA) untuk ikon tray/jendela.
pub fn make_hicon_from_png(png_bytes: &[u8]) -> HICON {
    unsafe {
        let (w, h, rgba) = match decode_png_rgba(png_bytes) {
            Some(v) => v,
            None => return null_mut(),
        };
        let mut bgra = vec![0u8; (w * h * 4) as usize];
        for i in 0..(w * h) as usize {
            bgra[i * 4] = rgba[i * 4 + 2];
            bgra[i * 4 + 1] = rgba[i * 4 + 1];
            bgra[i * 4 + 2] = rgba[i * 4];
            bgra[i * 4 + 3] = rgba[i * 4 + 3];
        }
        let bmi = make_bmi(w as i32, h as i32, true);
        let mut bits: *mut c_void = null_mut();
        let color = CreateDIBSection(null_mut(), &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if color.is_null() || bits.is_null() {
            return null_mut();
        }
        std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits as *mut u8, bgra.len());
        let mask = CreateBitmap(w as i32, h as i32, 1, 1, null());
        let mut ii = ICONINFO {
            fIcon: 1,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask,
            hbmColor: color,
        };
        let icon = CreateIconIndirect(&mut ii);
        DeleteObject(color);
        DeleteObject(mask);
        icon
    }
}
