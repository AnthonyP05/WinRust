//! Shared DirectWrite + Direct2D text rendering onto GDI device contexts.
//!
//! Callers keep their existing `HFONT` selection (`SelectObject(dc, f)`); `draw_text`,
//! `draw_text_clipped`, and `measure_text` read the active `LOGFONTW` from `dc`, render via
//! `ID2D1DCRenderTarget` + `IDWriteFactory`, and fall back cleanly to GDI `DrawTextW` if
//! Direct2D/DirectWrite is unavailable or fails.
//!
//! Text is rendered once, by the CPU (a GPU target on a GDI context costs a round trip to the graphics card per string),
//! and kept as its *ink*: what it adds to each pixel and how much of the background it leaves. Drawing the same string
//! again, which an animation does on every frame, only blends the ink. See `Ink` and `Cache`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::null_mut;
use std::sync::OnceLock;

use windows::Win32::Foundation::RECT as WRECT;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE, D2D1_ALPHA_MODE_IGNORE, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F,
    D2D1_PIXEL_FORMAT, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_ALIASED, D2D1_DRAW_TEXT_OPTIONS, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory,
    ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_ITALIC,
    DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT, DWRITE_MEASURING_MODE_NATURAL,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_FAR,
    DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_METRICS, DWRITE_TRIMMING,
    DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP,
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::HDC as WHDC;
use windows::core::{PCWSTR, w};
use windows_sys::Win32::Foundation::{POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    BITMAPINFO, BITMAPINFOHEADER, BitBlt, COMPLEXREGION, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DIBSECTION,
    DT_CALCRECT, DeleteDC, DeleteObject, DrawTextW, GdiFlush, GetClipBox, GetCurrentObject, GetObjectW, HBITMAP, HDC, LOGFONTW,
    LPtoDP, NULLREGION, OBJ_BITMAP, OBJ_FONT, PtVisible, SRCCOPY, SelectObject, SetTextColor,
};
use windows_sys::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};

const MAX_CACHED_FORMATS: usize = 128;
/// Bytes of kept ink per thread, in two halves (see `Cache`). A full settings page needs about 0.3 MB.
const INK_CACHE: usize = 2 << 20;
/// Kept text sizes per thread.
const SIZE_CACHE: usize = 1024;
/// Text whose ink spreads over more pixels than this is drawn without being kept.
const MAX_INK_AREA: i64 = 256 * 1024;
/// The scratch picture is freed after a call that made it larger than this many pixels.
const MAX_SCRATCH: i32 = 512 * 1024;

// Win32 DT_* bit values used for flag parsing (kept as constants so pure tests stay platform-neutral).
const FLAG_CENTER: u32 = 0x0001;
const FLAG_RIGHT: u32 = 0x0002;
const FLAG_VCENTER: u32 = 0x0004;
const FLAG_BOTTOM: u32 = 0x0008;
const FLAG_WORDBREAK: u32 = 0x0010;
const FLAG_SINGLELINE: u32 = 0x0020;
const FLAG_NOCLIP: u32 = 0x0100;
const FLAG_END_ELLIPSIS: u32 = 0x8000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ParsedFlags {
    pub(crate) h_align: u8,
    pub(crate) v_align: u8,
    pub(crate) word_break: bool,
    pub(crate) ellipsis: bool,
    pub(crate) no_clip: bool,
}

pub(crate) fn parse_flags(flags: u32) -> ParsedFlags {
    let h_align = match flags & (FLAG_CENTER | FLAG_RIGHT) {
        FLAG_CENTER => 1,
        FLAG_RIGHT => 2,
        _ => 0,
    };
    let single = flags & FLAG_SINGLELINE != 0;
    // Matches GDI DrawTextW: DT_VCENTER and DT_BOTTOM apply only with DT_SINGLELINE.
    let v_align = if single {
        match flags & (FLAG_VCENTER | FLAG_BOTTOM) {
            FLAG_VCENTER => 1,
            FLAG_BOTTOM => 2,
            _ => 0,
        }
    } else {
        0
    };
    let word_break = !single && (flags & FLAG_WORDBREAK != 0);
    ParsedFlags {
        h_align,
        v_align,
        word_break,
        ellipsis: flags & FLAG_END_ELLIPSIS != 0,
        no_clip: flags & FLAG_NOCLIP != 0,
    }
}

/// Maps `Segoe UI Variable` to its Display optical sub-family at large sizes (`>= 24` px).
pub fn optical_face(face: &str, px: i32) -> &str {
    if px >= 24 && (face == "Segoe UI Variable Text" || face == "Segoe UI Variable") {
        "Segoe UI Variable Display"
    } else {
        face
    }
}

/// Converts a Win32 `COLORREF` (`0x00BBGGRR`) to normalized `(r, g, b)` channels.
pub(crate) fn colorref_to_rgb(color: u32) -> (f32, f32, f32) {
    (
        (color & 0xFF) as f32 / 255.0,
        ((color >> 8) & 0xFF) as f32 / 255.0,
        ((color >> 16) & 0xFF) as f32 / 255.0,
    )
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct FontSpec {
    face: String,
    px: i32,
    weight: i32,
    italic: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct FormatKey {
    spec: FontSpec,
    h_align: u8,
    v_align: u8,
    word_break: bool,
    ellipsis: bool,
}

impl FormatKey {
    fn new(spec: FontSpec, flags: ParsedFlags) -> Self {
        let face = optical_face(&spec.face, spec.px).to_string();
        Self {
            spec: FontSpec { face, ..spec },
            h_align: flags.h_align,
            v_align: flags.v_align,
            word_break: flags.word_break,
            ellipsis: flags.ellipsis,
        }
    }
}

fn dwrite_dlls_present() -> bool {
    static OK: OnceLock<bool> = OnceLock::new();
    *OK.get_or_init(|| {
        let has = |dll: &str| {
            let w: Vec<u16> = dll.encode_utf16().chain([0]).collect();
            !unsafe { LoadLibraryExW(w.as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) }.is_null()
        };
        has("d2d1.dll") && has("dwrite.dll")
    })
}

/// Two generations: what is used moves to the young one, and when that is full the old one goes. No scan, no clock.
struct Cache<K, V> {
    young: HashMap<K, V>,
    old: HashMap<K, V>,
    cost: usize,
    limit: usize,
}

impl<K: std::hash::Hash + Eq, V> Cache<K, V> {
    /// `limit`: the most both generations hold together, in whatever unit `put` counts.
    fn new(limit: usize) -> Self {
        Cache { young: HashMap::new(), old: HashMap::new(), cost: 0, limit: limit / 2 }
    }

    fn put(&mut self, k: K, v: V, cost: usize) -> &V {
        if self.cost + cost > self.limit {
            self.old = std::mem::take(&mut self.young);
            self.cost = 0;
        }
        self.cost += cost;
        self.young.entry(k).insert_entry(v).into_mut()
    }

    fn get(&mut self, k: &K, cost: impl Fn(&V) -> usize) -> Option<&V> {
        if !self.young.contains_key(k) {
            let (k, v) = self.old.remove_entry(k)?;
            let c = cost(&v);
            return Some(self.put(k, v, c));
        }
        self.young.get(k)
    }
}

#[derive(PartialEq, Eq, Hash)]
struct InkKey {
    fmt: FormatKey,
    text: String,
    w: i32, // the text's box: alignment, wrapping and the ellipsis depend on it
    h: i32,
    color: u32,
    mode: Mode,
    no_clip: bool,
}

/// A run of drawn pixels in one row, relative to the text's box.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Span {
    x: i32,
    y: i32,
    len: u32,
}

/// How a text is rendered.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Mode {
    /// ClearType on a solid background, whose alpha byte stays as it is.
    Solid,
    /// Colour emoji and the icon font's symbols on a solid background, without ClearType: emoji have none, and a symbol's
    /// thin lines get red and blue edges from it. One picture tells all of it.
    Picture,
    /// Grey smoothing on a see-through surface with premultiplied alpha (`premultiplied_scope`).
    SeeThrough,
}

impl Mode {
    fn of(text: &str, premul: bool) -> Mode {
        // the flags (U+1F1E6...) are plain letters on Windows
        let picture = |c: char| matches!(c, '\u{1F300}'..='\u{1FAFF}' | '\u{200D}' | '\u{FE0F}' | '\u{E000}'..='\u{F8FF}');
        match premul {
            true => Mode::SeeThrough,
            false if text.chars().all(picture) => Mode::Picture,
            false => Mode::Solid,
        }
    }
}

/// A rendered text: for every pixel it touches, what it adds and the share (0..=255) of the background that stays:
/// `out = add + dst * keep / 255`, per channel, which is exactly how ClearType and colour emoji blend.
#[derive(Default)]
struct Ink {
    spans: Vec<Span>,
    /// `Mode::Solid`: blue, green, red added; blue, green, red kept.
    solid: Vec<[u8; 6]>,
    /// The other modes: premultiplied blue, green, red, alpha. 255 - alpha of the background stays.
    grey: Vec<[u8; 4]>,
}

/// Pixels to draw into: rows of 32-bit pixels, the first one at `bits`.
#[derive(Clone, Copy)]
struct Pixels {
    bits: *mut u8,
    stride: isize,
}

fn over(add: u8, dst: u8, keep: u8) -> u8 {
    let t = dst as u32 * keep as u32 + 128;
    add.saturating_add(((t + (t >> 8)) >> 8) as u8)
}

impl Ink {
    fn bytes(&self) -> usize {
        self.spans.len() * size_of::<Span>() + self.solid.len() * 6 + self.grey.len() * 4 + 160
    }

    /// Reads the ink back from a picture: the text over nothing, or for `Mode::Solid` over black in the upper `h` rows and
    /// over white in the `h` rows below. `(ox, oy)` is the picture's corner in the text's box.
    fn read(px: &[u32], stride: usize, w: usize, h: usize, (ox, oy): (i32, i32), mode: Mode) -> Ink {
        let grey = mode != Mode::Solid;
        let mut ink = Ink::default();
        for y in 0..h {
            let on_black = &px[y * stride..][..w];
            let on_white = if grey { on_black } else { &px[(h + y) * stride..][..w] };
            let empty = |x: usize| if grey { on_black[x] == 0 } else { on_black[x] & 0xFF_FFFF == 0 && on_white[x] & 0xFF_FFFF == 0xFF_FFFF };
            let mut x = 0;
            while x < w {
                if empty(x) {
                    x += 1;
                    continue;
                }
                let from = x;
                while x < w && !empty(x) {
                    let b = on_black[x].to_le_bytes();
                    if grey {
                        ink.grey.push(b);
                    } else {
                        let l = on_white[x].to_le_bytes();
                        ink.solid.push([b[0], b[1], b[2], l[0].saturating_sub(b[0]), l[1].saturating_sub(b[1]), l[2].saturating_sub(b[2])]);
                    }
                    x += 1;
                }
                ink.spans.push(Span { x: ox + from as i32, y: oy + y as i32, len: (x - from) as u32 });
            }
        }
        ink.spans.shrink_to_fit();
        ink.solid.shrink_to_fit();
        ink.grey.shrink_to_fit();
        ink
    }

    /// Blends the ink into `to`, its box's corner at `(ox, oy)`, only inside `clip` (both in the pixels of `to`).
    /// Only `Mode::SeeThrough` changes the alpha byte.
    ///
    /// # Safety
    /// Every pixel of `clip` must exist in `to`.
    unsafe fn blend(&self, to: Pixels, (ox, oy): (i32, i32), clip: RECT, mode: Mode) {
        let mut at = 0;
        for s in &self.spans {
            let first = at;
            at += s.len as usize;
            let y = oy + s.y;
            let (x0, x1) = ((ox + s.x).max(clip.left), (ox + s.x + s.len as i32).min(clip.right));
            if y < clip.top || y >= clip.bottom || x0 >= x1 {
                continue;
            }
            let from = first + (x0 - ox - s.x) as usize;
            let n = (x1 - x0) as usize;
            let row = unsafe { std::slice::from_raw_parts_mut(to.bits.offset(y as isize * to.stride + x0 as isize * 4) as *mut [u8; 4], n) };
            if mode == Mode::Solid {
                for (d, i) in row.iter_mut().zip(&self.solid[from..from + n]) {
                    *d = [over(i[0], d[0], i[3]), over(i[1], d[1], i[4]), over(i[2], d[2], i[5]), d[3]];
                }
            } else {
                for (d, i) in row.iter_mut().zip(&self.grey[from..from + n]) {
                    let keep = 255 - i[3];
                    let alpha = if mode == Mode::SeeThrough { over(i[3], d[3], keep) } else { d[3] };
                    *d = [over(i[0], d[0], keep), over(i[1], d[1], keep), over(i[2], d[2], keep), alpha];
                }
            }
        }
    }
}

/// A memory picture of our own, top row first.
struct Scratch {
    dc: HDC,
    bmp: HBITMAP,
    bits: *mut u32,
    w: i32,
    h: i32,
}

impl Scratch {
    const NONE: Scratch = Scratch { dc: null_mut(), bmp: null_mut(), bits: null_mut(), w: 0, h: 0 };

    /// Makes it at least `w` wide and `h` high. What it showed is lost when it grows.
    unsafe fn fit(&mut self, w: i32, h: i32) -> bool {
        if self.w >= w && self.h >= h {
            return true;
        }
        let (w, h) = (w.max(self.w), h.max(self.h));
        *self = Scratch::NONE;
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            let mut bi: BITMAPINFO = zeroed();
            bi.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..zeroed() };
            let mut bits = null_mut();
            let bmp = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if dc.is_null() || bmp.is_null() {
                DeleteObject(bmp as _);
                DeleteDC(dc);
                return false;
            }
            SelectObject(dc, bmp as _);
            *self = Scratch { dc, bmp, bits: bits as *mut u32, w, h };
        }
        true
    }

    /// The first `h` rows, each `self.w` pixels long.
    fn rows(&mut self, h: i32) -> &mut [u32] {
        debug_assert!(h <= self.h);
        unsafe { std::slice::from_raw_parts_mut(self.bits, (self.w * h) as usize) }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if !self.dc.is_null() {
            unsafe {
                DeleteDC(self.dc); // the picture is no longer selected into anything
                DeleteObject(self.bmp as _);
            }
        }
    }
}

struct Engine {
    rt_opaque: ID2D1DCRenderTarget,
    brush_opaque: ID2D1SolidColorBrush,
    rt_alpha: Option<ID2D1DCRenderTarget>,
    brush_alpha: Option<ID2D1SolidColorBrush>,
    dw: IDWriteFactory,
    formats: HashMap<FormatKey, IDWriteTextFormat>,
    inks: Cache<InkKey, Ink>,
    sizes: Cache<(FormatKey, String, i32), (i32, i32)>,
    scratch: Scratch,
}

impl Engine {
    unsafe fn create_rt(
        factory: &ID2D1Factory,
        alpha_mode: D2D1_ALPHA_MODE,
        grayscale: bool,
    ) -> Option<(ID2D1DCRenderTarget, ID2D1SolidColorBrush)> {
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: alpha_mode,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        };
        let rt = unsafe { factory.CreateDCRenderTarget(&props) }.ok()?;
        unsafe {
            rt.SetTextAntialiasMode(if grayscale {
                D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE
            } else {
                D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE
            });
        }
        let brush = unsafe {
            rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 1.0 }, None)
        }
        .ok()?;
        Some((rt, brush))
    }

    unsafe fn new() -> Option<Self> {
        if !dwrite_dlls_present() {
            return None;
        }
        let factory: ID2D1Factory =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) }.ok()?;
        let (rt_opaque, brush_opaque) =
            unsafe { Self::create_rt(&factory, D2D1_ALPHA_MODE_IGNORE, false) }?;
        let (rt_alpha, brush_alpha) =
            unsafe { Self::create_rt(&factory, D2D1_ALPHA_MODE_PREMULTIPLIED, true) }.unzip();
        let dw: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }.ok()?;
        Some(Self {
            rt_opaque,
            brush_opaque,
            rt_alpha,
            brush_alpha,
            dw,
            formats: HashMap::new(),
            inks: Cache::new(INK_CACHE),
            sizes: Cache::new(SIZE_CACHE),
            scratch: Scratch::NONE,
        })
    }

    /// Renders the part `area` of the text's box and reads the ink back.
    unsafe fn render(&mut self, k: &InkKey, fmt: &IDWriteTextFormat, area: RECT) -> Option<Ink> {
        let (rt, brush, passes) = if k.mode == Mode::Solid {
            (&self.rt_opaque, &self.brush_opaque, 2) // over black, over white
        } else {
            // Never fall back to opaque ClearType on translucent surfaces (avoids opaque halo).
            (self.rt_alpha.as_ref()?, self.brush_alpha.as_ref()?, 1)
        };
        let (w, h) = (area.right - area.left, area.bottom - area.top);
        if !unsafe { self.scratch.fit(w, h * passes) } {
            return None;
        }
        let stride = self.scratch.w as usize;
        for (y, row) in self.scratch.rows(h * passes).chunks_exact_mut(stride).enumerate() {
            row[..w as usize].fill(if y < h as usize { 0 } else { 0xFF_FFFF });
        }
        let utf16: Vec<u16> = k.text.encode_utf16().collect();
        let (r, g, b) = colorref_to_rgb(k.color);
        unsafe {
            rt.BindDC(WHDC(self.scratch.dc as _), &WRECT { left: 0, top: 0, right: w, bottom: h * passes }).ok()?;
            rt.BeginDraw();
            brush.SetColor(&D2D1_COLOR_F { r, g, b, a: 1.0 });
            for pass in 0..passes {
                let half = D2D_RECT_F { left: 0.0, top: (pass * h) as f32, right: w as f32, bottom: (pass * h + h) as f32 };
                rt.PushAxisAlignedClip(&half, D2D1_ANTIALIAS_MODE_ALIASED);
                let (x, y) = (-area.left, pass * h - area.top);
                let to = D2D_RECT_F { left: x as f32, top: y as f32, right: (x + k.w) as f32, bottom: (y + k.h) as f32 };
                rt.DrawText(&utf16, fmt, &to, brush, draw_options(k.no_clip), DWRITE_MEASURING_MODE_NATURAL);
                rt.PopAxisAlignedClip();
            }
            rt.EndDraw(None, None).ok()?;
            GdiFlush();
        }
        Some(Ink::read(self.scratch.rows(h * passes), stride, w as usize, h as usize, (area.left, area.top), k.mode))
    }

    /// Where `text` puts ink, relative to its box of `w` x `h`: the box DirectWrite reports, with room for smoothing.
    unsafe fn ink_box(&self, k: &InkKey, fmt: &IDWriteTextFormat) -> Option<RECT> {
        let utf16: Vec<u16> = k.text.encode_utf16().collect();
        let o = unsafe { self.dw.CreateTextLayout(&utf16, fmt, k.w as f32, k.h as f32).ok()?.GetOverhangMetrics() }.ok()?;
        let pad = 2 + k.fmt.spec.px / 8;
        let near = |v: f32| (-v).floor().clamp(-1e6, 1e6) as i32 - pad;
        let far = |size: i32, v: f32| (size as f32 + v).ceil().clamp(-1e6, 1e6) as i32 + pad;
        let b = RECT { left: near(o.left), top: near(o.top), right: far(k.w, o.right), bottom: far(k.h, o.bottom) };
        Some(if k.no_clip { b } else { meet(b, RECT { left: 0, top: 0, right: k.w, bottom: k.h }) })
    }

    unsafe fn format(&mut self, key: FormatKey) -> Option<&IDWriteTextFormat> {
        if self.formats.contains_key(&key) {
            return self.formats.get(&key);
        }
        if self.formats.len() >= MAX_CACHED_FORMATS {
            self.formats.clear();
        }
        let face_w: Vec<u16> = key.spec.face.encode_utf16().chain([0]).collect();
        let style = if key.spec.italic { DWRITE_FONT_STYLE_ITALIC } else { DWRITE_FONT_STYLE_NORMAL };
        let fmt = unsafe {
            self.dw.CreateTextFormat(
                PCWSTR(face_w.as_ptr()),
                None,
                DWRITE_FONT_WEIGHT(key.spec.weight),
                style,
                DWRITE_FONT_STRETCH_NORMAL,
                key.spec.px as f32,
                w!(""),
            )
        }
        .ok()?;
        let _ = unsafe {
            fmt.SetTextAlignment(match key.h_align {
                1 => DWRITE_TEXT_ALIGNMENT_CENTER,
                2 => DWRITE_TEXT_ALIGNMENT_TRAILING,
                _ => DWRITE_TEXT_ALIGNMENT_LEADING,
            })
        };
        let _ = unsafe {
            fmt.SetParagraphAlignment(match key.v_align {
                1 => DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                2 => DWRITE_PARAGRAPH_ALIGNMENT_FAR,
                _ => DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
            })
        };
        let _ = unsafe {
            fmt.SetWordWrapping(if key.word_break {
                DWRITE_WORD_WRAPPING_WRAP
            } else {
                DWRITE_WORD_WRAPPING_NO_WRAP
            })
        };
        if key.ellipsis {
            if let Ok(sign) = unsafe { self.dw.CreateEllipsisTrimmingSign(&fmt) } {
                let trim = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    delimiter: 0,
                    delimiterCount: 0,
                };
                let _ = unsafe { fmt.SetTrimming(&trim, &sign) };
            }
        }
        Some(self.formats.entry(key).or_insert(fmt))
    }
}

/// A thread that drew text keeps its Direct2D objects when it ends. Thread-local values are dropped under the loader lock, and
/// some display drivers (AMD's) stop their own threads while the last Direct3D device goes: each waits for the other for ever.
struct Kept(Option<Engine>);

impl Drop for Kept {
    fn drop(&mut self) {
        std::mem::forget(self.0.take());
    }
}

thread_local! {
    static ENGINE: RefCell<Kept> = const { RefCell::new(Kept(None)) };
    static PREMULTIPLIED: Cell<bool> = const { Cell::new(false) };
}

fn with_engine<R>(f: impl FnOnce(&mut Option<Engine>) -> R) -> R {
    ENGINE.with_borrow_mut(|kept| {
        let slot = &mut kept.0;
        if slot.is_none() {
            *slot = unsafe { Engine::new() };
        }
        let r = f(slot);
        if let Some(e) = slot {
            if e.scratch.w.saturating_mul(e.scratch.h) > MAX_SCRATCH {
                e.scratch = Scratch::NONE;
            }
        }
        r
    })
}

/// RAII guard that switches `draw_text` to premultiplied grayscale alpha for translucent surfaces.
pub struct PremultipliedGuard(bool);

impl Drop for PremultipliedGuard {
    fn drop(&mut self) {
        PREMULTIPLIED.set(self.0);
    }
}

/// Enables or disables premultiplied-alpha grayscale DirectWrite rendering on the current thread
/// until the returned guard is dropped.
pub fn premultiplied_scope(enabled: bool) -> PremultipliedGuard {
    PremultipliedGuard(PREMULTIPLIED.replace(enabled))
}

unsafe fn active_font(dc: HDC) -> Option<FontSpec> {
    let hfont = unsafe { GetCurrentObject(dc, OBJ_FONT as u32) };
    if hfont.is_null() {
        return None;
    }
    let mut lf: LOGFONTW = unsafe { zeroed() };
    let got = unsafe { GetObjectW(hfont, size_of::<LOGFONTW>() as i32, &mut lf as *mut _ as *mut c_void) };
    if got < size_of::<LOGFONTW>() as i32 {
        return None;
    }
    let end = lf.lfFaceName.iter().position(|&c| c == 0).unwrap_or(lf.lfFaceName.len());
    let face = String::from_utf16_lossy(&lf.lfFaceName[..end]);
    if face.is_empty() {
        return None;
    }
    let px = lf.lfHeight.unsigned_abs() as i32;
    let px = if px == 0 { 13 } else { px };
    let weight = if lf.lfWeight <= 0 { 400 } else { lf.lfWeight.clamp(1, 999) };
    Some(FontSpec { face, px, weight, italic: lf.lfItalic != 0 })
}

fn draw_options(no_clip: bool) -> D2D1_DRAW_TEXT_OPTIONS {
    let base = D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT;
    if no_clip { base } else { base | D2D1_DRAW_TEXT_OPTIONS_CLIP }
}

fn meet(a: RECT, b: RECT) -> RECT {
    RECT { left: a.left.max(b.left), top: a.top.max(b.top), right: a.right.min(b.right), bottom: a.bottom.min(b.bottom) }
}

fn moved(r: RECT, (dx, dy): (i32, i32)) -> RECT {
    RECT { left: r.left + dx, top: r.top + dy, right: r.right + dx, bottom: r.bottom + dy }
}

fn empty(r: RECT) -> bool {
    r.left >= r.right || r.top >= r.bottom
}

/// What a text is drawn over.
#[derive(Clone, Copy)]
struct Under {
    px: Pixels,
    /// How far the coordinates of the device context are moved in `px`.
    by: (i32, i32),
    /// The part that may be drawn to, in pixels.
    seen: RECT,
    /// `px` is a copy in the scratch picture and has to be put back.
    copy: bool,
}

impl Under {
    /// The part `area` of `dc`: its own pixels, or a copy when it is a window or a device bitmap.
    unsafe fn of(dc: HDC, area: RECT, scratch: &mut Scratch) -> Option<Under> {
        if let Some(own) = unsafe { dib_pixels(dc, area) } {
            return Some(own);
        }
        let (w, h) = (area.right - area.left, area.bottom - area.top);
        unsafe {
            if !scratch.fit(w, h) || BitBlt(scratch.dc, 0, 0, w, h, dc, area.left, area.top, SRCCOPY) == 0 {
                return None;
            }
            GdiFlush();
        }
        let px = Pixels { bits: scratch.bits as *mut u8, stride: scratch.w as isize * 4 };
        Some(Under { px, by: (-area.left, -area.top), seen: RECT { left: 0, top: 0, right: w, bottom: h }, copy: true })
    }

    /// The colour a text in `r` with the DT_ flags `format` stands on, as `style::ink_at` finds it. None: nothing of it shows.
    unsafe fn behind(&self, dc: HDC, r: RECT, format: u32) -> Option<u32> {
        let mut seen = meet(moved(self.seen, (-self.by.0, -self.by.1)), r);
        let mut kind = 0;
        if self.copy {
            let mut clip = RECT::default();
            kind = unsafe { GetClipBox(dc, &mut clip) };
            seen = meet(seen, clip);
        }
        let (x, y) = crate::style::spot(seen, format);
        if empty(seen) || kind == COMPLEXREGION && unsafe { PtVisible(dc, x, y) } == 0 {
            return None;
        }
        let at = (y + self.by.1) as isize * self.px.stride + (x + self.by.0) as isize * 4;
        let [b, g, r, _] = unsafe { self.px.bits.offset(at).cast::<[u8; 4]>().read() };
        Some(u32::from_le_bytes([r, g, b, 0]))
    }
}

/// The pixels behind `dc` when a 32-bit DIB section, drawn without scaling, is selected into it.
unsafe fn dib_pixels(dc: HDC, area: RECT) -> Option<Under> {
    unsafe {
        let mut d: DIBSECTION = zeroed();
        let n = GetObjectW(GetCurrentObject(dc, OBJ_BITMAP as u32), size_of::<DIBSECTION>() as i32, &mut d as *mut _ as *mut c_void);
        // a positive height: the bottom row comes first
        if n != size_of::<DIBSECTION>() as i32 || d.dsBm.bmBits.is_null() || d.dsBm.bmBitsPixel != 32 || d.dsBmih.biHeight >= 0 {
            return None;
        }
        let mut clip: RECT = zeroed();
        let kind = GetClipBox(dc, &mut clip);
        if kind == COMPLEXREGION {
            return None;
        }
        let area = if kind == NULLREGION { RECT { right: area.left, ..area } } else { meet(area, clip) };
        let mut p = [POINT { x: area.left, y: area.top }, POINT { x: area.right, y: area.bottom }];
        LPtoDP(dc, p.as_mut_ptr(), 2);
        let by = (p[0].x - area.left, p[0].y - area.top);
        if (p[1].x - area.right, p[1].y - area.bottom) != by {
            return None; // scaled or mirrored
        }
        GdiFlush(); // what GDI still has to draw here comes first
        let seen = meet(moved(area, by), RECT { left: 0, top: 0, right: d.dsBm.bmWidth, bottom: d.dsBm.bmHeight });
        Some(Under { px: Pixels { bits: d.dsBm.bmBits as *mut u8, stride: d.dsBm.bmWidthBytes as isize }, by, seen, copy: false })
    }
}

/// Blends `ink`, its box's corner at `at`, into the part `area` of `dc`. `under` is that part, when it is at hand.
unsafe fn put_ink(ink: &Ink, mode: Mode, scratch: &mut Scratch, dc: HDC, at: (i32, i32), area: RECT, under: Option<Under>) -> bool {
    if empty(area) || ink.spans.is_empty() {
        return true;
    }
    unsafe {
        let Some(u) = under.or_else(|| Under::of(dc, area, scratch)) else { return false };
        ink.blend(u.px, (at.0 + u.by.0, at.1 + u.by.1), u.seen, mode);
        !u.copy || BitBlt(dc, area.left, area.top, area.right - area.left, area.bottom - area.top, scratch.dc, 0, 0, SRCCOPY) != 0
    }
}

unsafe fn gdi_fallback(dc: HDC, text: &str, mut r: RECT, color: u32, flags: u32) {
    let w: Vec<u16> = text.encode_utf16().chain([0]).collect();
    unsafe {
        SetTextColor(dc, color);
        DrawTextW(dc, w.as_ptr(), -1, &mut r, flags);
    }
}

/// Draws `text` into `r` on `dc` using the `HFONT` currently selected in `dc`, rendered with DirectWrite.
/// Falls back to GDI `DrawTextW` if Direct2D/DirectWrite is unavailable or fails.
///
/// # Safety
/// `dc` must be a valid Win32 device context for the duration of the call.
pub unsafe fn draw_text(dc: HDC, text: &str, r: RECT, color: u32, flags: u32) -> bool {
    unsafe { draw_text_clipped(dc, text, r, r, color, flags) }
}

/// Draws `text` into `r`, only inside `clip` (needed when `r` extends outside a scrolled input field).
/// The clip region of `dc` applies too.
///
/// # Safety
/// `dc` must be a valid Win32 device context for the duration of the call.
pub unsafe fn draw_text_clipped(
    dc: HDC,
    text: &str,
    r: RECT,
    clip: RECT,
    color: u32,
    flags: u32,
) -> bool {
    if text.is_empty() || empty(r) || empty(clip) {
        return true;
    }
    let by_gdi = || unsafe { gdi_fallback(dc, text, r, crate::style::ink_at(dc, meet(r, clip), flags, color), flags) };
    let Some(spec) = (unsafe { active_font(dc) }) else {
        by_gdi();
        return false;
    };
    let parsed = parse_flags(flags);
    let ok = with_engine(|slot| {
        let Some(eng) = slot.as_mut() else {
            return false;
        };
        let done = unsafe { eng.draw(dc, text, FormatKey::new(spec, parsed), r, clip, color, flags) };
        if done.is_none() {
            *slot = None; // start over with new objects next time
        }
        done.unwrap_or(false)
    });

    if !ok {
        by_gdi();
    }
    ok
}

impl Engine {
    /// None: Direct2D failed. Some(false): it works, but `dc` could not be drawn to.
    #[allow(clippy::too_many_arguments)]
    unsafe fn draw(&mut self, dc: HDC, text: &str, key: FormatKey, r: RECT, clip: RECT, mut color: u32, flags: u32) -> Option<bool> {
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let at = (r.left, r.top);
        let no_clip = parse_flags(flags).no_clip;
        let clip = if no_clip { clip } else { meet(clip, r) };
        // `style::ink_at` with the pixels the text is blended with: a window takes as long to tell one of them as all
        let mut under = None;
        if let Some((p, light)) = crate::style::unlit().filter(|_| !empty(clip)) {
            under = unsafe { Under::of(dc, clip, &mut self.scratch) };
            if let Some(behind) = under.and_then(|u| unsafe { u.behind(dc, r, flags) }) {
                color = crate::style::lit(color, behind, p, light);
            }
        }
        let mode = Mode::of(text, PREMULTIPLIED.get());
        let k = InkKey { fmt: key, text: text.to_string(), w, h, color, mode, no_clip };
        if let Some(ink) = self.inks.get(&k, Ink::bytes) {
            return Some(unsafe { put_ink(ink, mode, &mut self.scratch, dc, at, clip, under) });
        }
        let fmt = unsafe { self.format(k.fmt.clone()) }?.clone();
        let full = unsafe { self.ink_box(&k, &fmt) }?;
        let keep = (full.right - full.left) as i64 * (full.bottom - full.top) as i64 <= MAX_INK_AREA;
        // text larger than that is rendered only where it shows, and not kept
        let area = if keep { full } else { meet(full, moved(clip, (-at.0, -at.1))) };
        let ink = if empty(area) {
            Ink::default() // only spaces
        } else {
            unsafe { self.render(&k, &fmt, area) }?
        };
        let under = under.filter(|u| !u.copy); // the ink was rendered in the scratch picture
        let done = unsafe { put_ink(&ink, mode, &mut self.scratch, dc, at, clip, under) };
        if keep {
            let bytes = ink.bytes() + 2 * text.len();
            self.inks.put(k, ink, bytes);
        }
        Some(done)
    }
}

/// Draws a batch of strings of one font without selecting it into `dc` (e.g. emoji grids), only inside `bounds`.
/// Each item is `(text, rect, px, colorref)`.
///
/// # Safety
/// `dc` must be a valid Win32 device context for the duration of the call.
pub unsafe fn draw_text_batch(
    dc: HDC,
    bounds: RECT,
    face: &str,
    weight: i32,
    flags: u32,
    draws: &[(&str, RECT, i32, u32)],
) -> bool {
    let parsed = parse_flags(flags);
    with_engine(|slot| {
        let Some(eng) = slot.as_mut() else {
            return false;
        };
        for &(text, at, px, color) in draws {
            if text.is_empty() || empty(at) || empty(bounds) {
                continue;
            }
            let spec = FontSpec { face: face.to_string(), px: px.max(1), weight, italic: false };
            match unsafe { eng.draw(dc, text, FormatKey::new(spec, parsed), at, bounds, color, flags) } {
                Some(true) => {}
                Some(false) => return false,
                None => {
                    *slot = None;
                    return false;
                }
            }
        }
        true
    })
}

/// Measures `text` using the `HFONT` currently selected in `dc` via DirectWrite `IDWriteTextLayout`.
/// Pass `max_w > 0` with `DT_WORDBREAK` for wrapped height measurement, or `0` for single-line width.
///
/// # Safety
/// `dc` must be a valid Win32 device context for the duration of the call.
pub unsafe fn measure_text(dc: HDC, text: &str, max_w: i32, flags: u32) -> (i32, i32) {
    if text.is_empty() {
        return (0, 0);
    }
    let parsed = parse_flags(flags);
    let measured = unsafe { active_font(dc) }.and_then(|spec| {
        let mw = if max_w > 0 && parsed.word_break { max_w } else { 100_000 };
        let key = (FormatKey::new(spec, parsed), text.to_string(), mw);
        with_engine(|slot| {
            let eng = slot.as_mut()?;
            if let Some(&sz) = eng.sizes.get(&key, |_| 1) {
                return Some(sz);
            }
            let utf16: Vec<u16> = text.encode_utf16().collect();
            let fmt = unsafe { eng.format(key.0.clone()) }?.clone();
            let layout = unsafe { eng.dw.CreateTextLayout(&utf16, &fmt, mw as f32, 100_000.0) }.ok()?;
            let mut m = DWRITE_TEXT_METRICS::default();
            unsafe { layout.GetMetrics(&mut m) }.ok()?;
            Some(*eng.sizes.put(key, (m.widthIncludingTrailingWhitespace.ceil() as i32, m.height.ceil() as i32), 1))
        })
    });

    if let Some(sz) = measured {
        return sz;
    }

    // GDI fallback when DirectWrite is unavailable.
    let w: Vec<u16> = text.encode_utf16().chain([0]).collect();
    let mut r = RECT { left: 0, top: 0, right: max_w.max(0), bottom: 0 };
    unsafe { DrawTextW(dc, w.as_ptr(), -1, &mut r, flags | DT_CALCRECT) };
    (r.right, r.bottom)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn optical_face_switches_to_display_at_large_sizes() {
        assert_eq!(optical_face("Segoe UI Variable Text", 13), "Segoe UI Variable Text");
        assert_eq!(optical_face("Segoe UI Variable Text", 23), "Segoe UI Variable Text");
        assert_eq!(optical_face("Segoe UI Variable Text", 24), "Segoe UI Variable Display");
        assert_eq!(optical_face("Segoe UI Variable", 34), "Segoe UI Variable Display");
        assert_eq!(optical_face("Segoe UI", 34), "Segoe UI");
        assert_eq!(optical_face("Consolas", 28), "Consolas");
    }

    #[test]
    fn parse_flags_decodes_alignment_wrap_and_ellipsis() {
        let f = parse_flags(FLAG_CENTER | FLAG_VCENTER | FLAG_SINGLELINE | FLAG_END_ELLIPSIS);
        assert_eq!(f.h_align, 1);
        assert_eq!(f.v_align, 1);
        assert!(!f.word_break);
        assert!(f.ellipsis);
        assert!(!f.no_clip);

        let w = parse_flags(FLAG_RIGHT | FLAG_VCENTER | FLAG_WORDBREAK | FLAG_NOCLIP);
        assert_eq!(w.h_align, 2);
        assert_eq!(w.v_align, 0); // DT_VCENTER ignored without DT_SINGLELINE
        assert!(w.word_break);
        assert!(!w.ellipsis);
        assert!(w.no_clip);
    }

    #[test]
    fn singleline_overrides_wordbreak() {
        let f = parse_flags(FLAG_SINGLELINE | FLAG_WORDBREAK);
        assert!(!f.word_break);
    }

    #[test]
    fn colorref_splits_bgr_channels() {
        let (r, g, b) = colorref_to_rgb(0x00FF_8000);
        assert!(r.abs() < 1e-6);
        assert!((g - 128.0 / 255.0).abs() < 1e-6);
        assert!((b - 1.0).abs() < 1e-6);
    }

    #[test]
    fn cache_keeps_what_is_used_and_drops_the_rest() {
        let mut c: Cache<u32, u32> = Cache::new(20); // two halves of 10
        for i in 0..8 {
            c.put(i, i * 10, 1);
        }
        assert_eq!(c.get(&3, |_| 1), Some(&30));
        for i in 100..108 {
            assert_eq!(c.get(&3, |_| 1), Some(&30)); // used all the time: survives every turn
            c.put(i, 0, 1);
        }
        for i in 200..208 {
            assert_eq!(c.get(&3, |_| 1), Some(&30));
            c.put(i, 0, 1);
        }
        assert_eq!(c.get(&5, |_| 1), None);
        assert!(c.young.len() + c.old.len() <= 21);
    }

    #[test]
    fn ink_is_read_back_and_blended_exactly() {
        // 4x1: background, half covered white text, full text, background; above over black, below over white
        let px = [0u32, 0x80_8080, 0xFF_FFFF, 0, 0xFF_FFFF, 0xFF_FFFF, 0xFF_FFFF, 0xFF_FFFF];
        let mut black_text = px;
        black_text[1] = 0;
        black_text[5] = 0x7F_7F7F; // black text, half covered: only the white picture shows it
        black_text[2] = 0;
        black_text[6] = 0;
        let white = Ink::read(&px, 4, 4, 1, (10, 5), Mode::Solid);
        assert_eq!(white.spans, [Span { x: 11, y: 5, len: 2 }]);
        assert_eq!(white.solid, [[128, 128, 128, 127, 127, 127], [255, 255, 255, 0, 0, 0]]);
        let black = Ink::read(&black_text, 4, 4, 1, (0, 0), Mode::Solid);
        assert_eq!(black.solid, [[0, 0, 0, 127, 127, 127], [0; 6]]);

        let mut to = [0x4064_6464u32; 16]; // a 16x1 picture, alpha 0x40
        let p = Pixels { bits: to.as_mut_ptr() as *mut u8, stride: 64 };
        unsafe { white.blend(p, (-8, -5), RECT { left: 0, top: 0, right: 16, bottom: 1 }, Mode::Solid) };
        let half = 128 + (100 * 127 + 127) / 255;
        assert_eq!(to[3], 0x4000_0000 | half << 16 | half << 8 | half); // the alpha byte stays
        assert_eq!(to[4], 0x40FF_FFFF);
        assert_eq!((to[2], to[5]), (0x4064_6464, 0x4064_6464));

        let before = to;
        let p = Pixels { bits: to.as_mut_ptr() as *mut u8, stride: 64 };
        unsafe {
            white.blend(p, (0, -5), RECT { left: 0, top: 0, right: 11, bottom: 1 }, Mode::Solid); // left of the ink
            white.blend(p, (-20, -5), RECT { left: 0, top: 0, right: 16, bottom: 1 }, Mode::Solid); // outside
            white.blend(p, (0, 0), RECT { left: 0, top: 0, right: 16, bottom: 1 }, Mode::Solid); // another row
        }
        assert_eq!(to, before);
    }

    #[test]
    fn see_through_ink_changes_alpha_and_emoji_do_not() {
        let px = [0u32, 0x8040_2010];
        for (mode, alpha) in [(Mode::SeeThrough, 0x80 + 0x40 * 127 / 255 + 1), (Mode::Picture, 0x40)] {
            let ink = Ink::read(&px, 2, 2, 1, (0, 0), mode);
            assert_eq!(ink.spans, [Span { x: 1, y: 0, len: 1 }]);
            let mut to = [0x4000_0000u32; 2];
            unsafe { ink.blend(Pixels { bits: to.as_mut_ptr() as *mut u8, stride: 8 }, (0, 0), RECT { left: 0, top: 0, right: 2, bottom: 1 }, mode) };
            assert_eq!(to, [0x4000_0000, alpha << 24 | 0x40_2010]);
        }
    }

    #[test]
    fn colour_emoji_and_symbols_take_the_one_picture_way() {
        assert_eq!(Mode::of("\u{1F600}", false), Mode::Picture);
        assert_eq!(Mode::of("\u{1F469}\u{200D}\u{1F4BB}", false), Mode::Picture);
        assert_eq!(Mode::of("\u{E721}", false), Mode::Picture); // the icon font's magnifier
        assert_eq!(Mode::of("a\u{1F600}", false), Mode::Solid);
        assert_eq!(Mode::of("\u{2192}", false), Mode::Solid); // an arrow
        assert_eq!(Mode::of("\u{1F600}", true), Mode::SeeThrough);
    }

    /// The colour behind a text, from the pixels at hand, is the one `GetPixel` tells: from a DIB's own pixels and from a
    /// copy, with a moved origin and a clip region.
    #[test]
    fn the_colour_behind_is_the_one_the_device_tells() {
        use windows_sys::Win32::Graphics::Gdi::{CreateCompatibleBitmap, ExcludeClipRect, GetDC, GetPixel, IntersectClipRect, ReleaseDC, SetWindowOrgEx};
        const W: i32 = 40;
        const H: i32 = 12;
        unsafe {
            let desk = GetDC(null_mut());
            let (mut dib, mut scratch) = (Scratch::NONE, Scratch::NONE);
            assert!(dib.fit(W, H));
            dib.rows(H).iter_mut().enumerate().for_each(|(i, p)| *p = 0x5500_0000 | (i as u32 * 0x1_0305));
            let (dc, ddb) = (CreateCompatibleDC(desk), CreateCompatibleBitmap(desk, W, H));
            SelectObject(dc, ddb as _);
            BitBlt(dc, 0, 0, W, H, dib.dc, 0, 0, SRCCOPY);
            for (dc, own) in [(dib.dc, true), (dc, false)] {
                for step in 0..3 {
                    SetWindowOrgEx(dc, 7, 7, null_mut());
                    match step {
                        1 => _ = IntersectClipRect(dc, 13, 9, 30, 16),
                        2 => _ = ExcludeClipRect(dc, 20, 11, 23, 14), // a hole in the middle
                        _ => {}
                    }
                    let r = RECT { left: 10, top: 8, right: 41, bottom: 18 };
                    let mut under = vec![Under::of(dc, r, &mut scratch).unwrap()];
                    let mut clip = zeroed();
                    GetClipBox(dc, &mut clip);
                    if own && step < 2 { // never with a hole
                        let px = Pixels { bits: dib.bits as *mut u8, stride: W as isize * 4 };
                        under.push(Under { px, by: (-7, -7), seen: moved(meet(r, clip), (-7, -7)), copy: false });
                    }
                    for (u, format) in under.iter().flat_map(|u| [0, FLAG_CENTER, FLAG_RIGHT].map(|f| (u, f))) {
                        let (x, y) = crate::style::spot(meet(r, clip), format);
                        assert_eq!(u.behind(dc, r, format).unwrap_or(u32::MAX), GetPixel(dc, x, y), "copy {}, step {step}, {format}", u.copy);
                    }
                }
                let gone = RECT { left: 60, top: 8, right: 70, bottom: 18 };
                assert_eq!(Under::of(dc, gone, &mut scratch).and_then(|u| u.behind(dc, gone, 0)), None);
            }
            DeleteDC(dc);
            DeleteObject(ddb as _);
            ReleaseDC(null_mut(), desk);
        }
    }

    /// Off screen: the kept ink gives the same pixels as the first drawing, moved origins and clip regions work, and a device
    /// bitmap (which has no pixels to write to) looks like a DIB.
    #[test]
    fn text_is_the_same_kept_moved_and_clipped() {
        use windows_sys::Win32::Graphics::Gdi::{CreateCompatibleBitmap, CreateFontW, GetDC, IntersectClipRect, ReleaseDC, SetWindowOrgEx};
        const W: i32 = 160;
        const H: i32 = 40;
        unsafe {
            let font = CreateFontW(-16, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, [0x53u16, 0x65, 0x67, 0x6F, 0x65, 0x20, 0x55, 0x49, 0].as_ptr());
            let draw = |origin: i32, clip: bool, screen: bool| -> Vec<u32> {
                let mut to = Scratch::NONE;
                assert!(to.fit(W, H));
                to.rows(H).fill(0x5530_2010);
                let mut dc = to.dc;
                let desk = GetDC(null_mut());
                let ddb = CreateCompatibleBitmap(desk, W, H);
                if screen {
                    dc = CreateCompatibleDC(desk);
                    SelectObject(dc, ddb as _);
                    BitBlt(dc, 0, 0, W, H, to.dc, 0, 0, SRCCOPY);
                }
                let old = SelectObject(dc, font as _);
                SetWindowOrgEx(dc, origin, origin, null_mut());
                if clip {
                    IntersectClipRect(dc, 40 + origin, 10 + origin, 60 + origin, 30 + origin);
                }
                let r = RECT { left: 10 + origin, top: 4 + origin, right: 150 + origin, bottom: 36 + origin };
                assert!(draw_text(dc, "Settings 12:45", r, 0xFFFFFF, FLAG_SINGLELINE | FLAG_VCENTER));
                SelectObject(dc, old);
                SetWindowOrgEx(dc, 0, 0, null_mut());
                if screen {
                    BitBlt(to.dc, 0, 0, W, H, dc, 0, 0, SRCCOPY);
                    DeleteDC(dc);
                }
                DeleteObject(ddb as _);
                ReleaseDC(null_mut(), desk);
                GdiFlush();
                to.rows(H).to_vec()
            };
            let rgb = |v: &[u32]| v.iter().map(|p| p & 0xFF_FFFF).collect::<Vec<_>>();
            let first = draw(0, false, false);
            assert!(first.iter().filter(|&&p| p != 0x5530_2010).count() > 100, "no text");
            assert!(first.iter().all(|p| p >> 24 == 0x55), "the alpha byte changed");
            assert_eq!(draw(0, false, false), first);
            assert_eq!(draw(-7, false, false), first);
            assert_eq!(rgb(&draw(0, false, true)), rgb(&first));
            for screen in [false, true] {
                let clipped = draw(3, true, screen);
                for (i, (c, f)) in rgb(&clipped).iter().zip(rgb(&first)).enumerate() {
                    let (x, y) = (i as i32 % W, i as i32 / W);
                    let inside = (40..60).contains(&x) && (10..30).contains(&y);
                    assert_eq!(*c, if inside { f } else { 0x30_2010 }, "at {x},{y}");
                }
            }
            DeleteObject(font as _);
        }
    }
}
