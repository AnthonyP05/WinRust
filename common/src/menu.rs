//! A right-click menu in the colours of the WinRust style. Windows still runs it (mouse, arrow keys, Esc, first letters,
//! screen readers); only the drawing is ours, and nothing runs while no menu is open.
//! One call shows it: the window procedure of the program needs no code for it.
//! For plain lists of commands. rust-explorer and wintools have icons, ticks and submenus and draw their own menus.
use crate::style::{menu_pal as pal, style, ui_face};
use std::{cell::Cell, mem::zeroed, ptr::{null, null_mut}};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::{Dwm::DwmSetWindowAttribute, Gdi::*, GdiPlus::*},
    System::Threading::GetCurrentThreadId,
    UI::{
        Controls::{DRAWITEMSTRUCT, MEASUREITEMSTRUCT, ODS_SELECTED, ODT_MENU},
        WindowsAndMessaging::*,
    },
};

/// The menu this thread shows now. Windows sends the drawing of its rows to `owner`, its edge is drawn by `popup` itself.
#[derive(Clone, Copy)]
struct Open {
    owner_proc: isize,
    popup: isize,
    popup_proc: isize,
    font: isize,
    dpi: i32,
}

thread_local! { static OPEN: Cell<Option<Open>> = const { Cell::new(None) }; }

/// Shows `items` (command, text) at a point of the screen and returns the picked command, 0 when none was. `dpi` is the
/// owner's. Rounded corners need GDI+ started (GdiplusStartup) by the program.
///
/// # Safety
/// `owner` must be a window of the calling thread.
pub unsafe fn popup(owner: HWND, at: POINT, dpi: i32, items: &[(usize, &str)]) -> i32 {
    if OPEN.get().is_some() {
        return 0; // one menu at a time
    }
    let labels: Vec<Vec<u16>> = items.iter().map(|(_, s)| wide(s)).collect(); // the rows point at them until the menu is gone
    unsafe {
        let font = CreateFontW(-(14 * dpi / 96), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, wide(ui_face()).as_ptr());
        let back = CreateSolidBrush(pal().bg);
        let m = CreatePopupMenu();
        SetMenuInfo(m, &MENUINFO { cbSize: size_of::<MENUINFO>() as u32, fMask: MIM_BACKGROUND, hbrBack: back, ..zeroed() });
        for ((id, _), label) in items.iter().zip(&labels) {
            add(m, *id, label);
        }
        let owner_proc = SetWindowLongPtrW(owner, GWLP_WNDPROC, on_owner as *const () as isize);
        OPEN.set(Some(Open { owner_proc, popup: 0, popup_proc: 0, font: font as isize, dpi }));
        let cmd = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NOANIMATION, at.x, at.y, 0, owner, null());
        SetWindowLongPtrW(owner, GWLP_WNDPROC, owner_proc);
        OPEN.set(None);
        DestroyMenu(m);
        DeleteObject(back);
        DeleteObject(font);
        cmd
    }
}

/// Which menu of this thread still waits to be painted, see `paint_opened`.
#[derive(Clone, Copy)]
struct Opened { shown: bool, fresh: bool }

impl Opened {
    /// true: the menu that just came up faded in: a submenu, or one of a menu bar.
    fn step(&mut self, msg: u32, wp: WPARAM) -> bool {
        match msg {
            WM_ENTERMENULOOP => self.shown = wp != 0, // by TrackPopupMenu, so without the fade
            WM_INITMENUPOPUP => self.fresh = true,
            WM_ENTERIDLE if std::mem::take(&mut self.fresh) => return !std::mem::take(&mut self.shown),
            _ => {}
        }
        false
    }
}

/// For the window procedure of a program with submenus or a menu bar: hand it every message. Windows fades menus in,
/// and it can end up in a state where it never has the rows of a fading menu drawn: every program's menus stay white then,
/// but for the rows the pointer passes. So we show menus with TPM_NOANIMATION (also less work). A submenu and the menus of a
/// bar fade in all the same: they are painted once more as soon as they wait for the pointer.
///
/// # Safety
/// The arguments must be those of a message Windows sent.
pub unsafe fn paint_opened(msg: u32, wp: WPARAM, lp: LPARAM) {
    thread_local! { static OPENED: Cell<Opened> = const { Cell::new(Opened { shown: false, fresh: false }) }; }
    if !matches!(msg, WM_ENTERMENULOOP | WM_INITMENUPOPUP | WM_ENTERIDLE) || msg == WM_ENTERIDLE && wp != MSGF_MENU as usize {
        return;
    }
    let mut o = OPENED.get();
    let faded = o.step(msg, wp);
    OPENED.set(o);
    if faded {
        unsafe { RedrawWindow(lp as HWND, null(), null_mut(), RDW_INVALIDATE | RDW_ERASE | RDW_FRAME) };
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// The row carries its text twice: for our drawing, and as an ordinary menu text that screen readers ask Windows for.
unsafe fn add(m: HMENU, id: usize, label: &Vec<u16>) {
    unsafe {
        let mut mi: MENUITEMINFOW = zeroed();
        mi.cbSize = size_of::<MENUITEMINFOW>() as u32;
        mi.fMask = MIIM_FTYPE | MIIM_ID | MIIM_DATA | MIIM_STRING;
        mi.fType = MFT_OWNERDRAW;
        mi.wID = id as u32;
        mi.dwItemData = label as *const Vec<u16> as usize;
        mi.dwTypeData = label.as_ptr().cast_mut();
        InsertMenuItemW(m, GetMenuItemCount(m) as u32, 1, &mi);
    }
}

unsafe extern "system" fn on_owner(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let Some(o) = OPEN.get() else { return DefWindowProcW(h, msg, wp, lp) };
        match msg {
            WM_INITMENUPOPUP => dress(o),
            WM_MEASUREITEM if (*(lp as *const MEASUREITEMSTRUCT)).CtlType == ODT_MENU => {
                measure(h, o, &mut *(lp as *mut MEASUREITEMSTRUCT));
                return 1;
            }
            WM_DRAWITEM if (*(lp as *const DRAWITEMSTRUCT)).CtlType == ODT_MENU => {
                draw(o, &*(lp as *const DRAWITEMSTRUCT));
                return 1;
            }
            WM_MENUCHAR => return pressed(lp as HMENU, wp as u16),
            _ if msg == crate::style::msg() => drop(EndMenu()), // its colours are the old ones now
            _ => {}
        }
        CallWindowProcW(std::mem::transmute::<isize, WNDPROC>(o.owner_proc), h, msg, wp, lp)
    }
}

/// The window of the menu exists by now but was not drawn yet: from here on we paint its edge, in Windows' stead.
unsafe fn dress(mut o: Open) {
    unsafe extern "system" fn find(h: HWND, lp: LPARAM) -> i32 {
        let mut class = [0u16; 8];
        let n = unsafe { GetClassNameW(h, class.as_mut_ptr(), class.len() as i32) };
        if String::from_utf16_lossy(&class[..n.max(0) as usize]) != "#32768" {
            return 1;
        }
        unsafe { *(lp as *mut HWND) = h };
        0
    }
    unsafe {
        let mut h: HWND = null_mut();
        EnumThreadWindows(GetCurrentThreadId(), Some(find), &mut h as *mut HWND as LPARAM);
        if h.is_null() || o.popup != 0 {
            return;
        }
        // 34 border colour, 33 corners: 1 square, 2 round (Windows 11 only, ignored elsewhere)
        for (attr, value) in [(34, pal().line), (33, if style().square() { 1 } else { 2 })] {
            DwmSetWindowAttribute(h, attr, (&value as *const u32).cast(), 4);
        }
        (o.popup, o.popup_proc) = (h as isize, GetWindowLongPtrW(h, GWLP_WNDPROC));
        OPEN.set(Some(o)); // before the first message can come in
        SetWindowLongPtrW(h, GWLP_WNDPROC, on_popup as *const () as isize);
    }
}

unsafe extern "system" fn on_popup(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let Some(o) = OPEN.get().filter(|o| o.popup == h as isize) else { return DefWindowProcW(h, msg, wp, lp) };
        if msg == WM_NCPAINT {
            let dc = GetWindowDC(h);
            edge(h, dc);
            ReleaseDC(h, dc);
            return 0;
        }
        let r = CallWindowProcW(std::mem::transmute::<isize, WNDPROC>(o.popup_proc), h, msg, wp, lp);
        if msg == WM_PRINT && lp & PRF_NONCLIENT as isize != 0 {
            edge(h, wp as HDC); // the pictures of the fade
        }
        r
    }
}

/// What lies around the rows. The line at the very edge is DWM's where it rounds the corners (Windows 11).
unsafe fn edge(h: HWND, dc: HDC) {
    unsafe {
        let (mut w, mut c): (RECT, RECT) = (zeroed(), zeroed());
        GetWindowRect(h, &mut w);
        GetClientRect(h, &mut c);
        let mut at = POINT { x: 0, y: 0 };
        ClientToScreen(h, &mut at);
        let (x, y) = (at.x - w.left, at.y - w.top);
        let all = RECT { left: 0, top: 0, right: w.right - w.left, bottom: w.bottom - w.top };
        let saved = SaveDC(dc);
        ExcludeClipRect(dc, x, y, x + c.right, y + c.bottom);
        if crate::win11() && !style().square() {
            fill(dc, all, pal().bg, 0);
        } else {
            fill(dc, all, pal().line, 0);
            fill(dc, RECT { left: 1, top: 1, right: all.right - 1, bottom: all.bottom - 1 }, pal().bg, 0);
        }
        RestoreDC(dc, saved);
    }
}

unsafe fn measure(h: HWND, o: Open, mi: &mut MEASUREITEMSTRUCT) {
    unsafe {
        let label = &*(mi.itemData as *const Vec<u16>);
        let dc = GetDC(h);
        let old = SelectObject(dc, o.font as HFONT);
        let mut r: RECT = zeroed();
        DrawTextW(dc, label.as_ptr(), -1, &mut r, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
        SelectObject(dc, old);
        ReleaseDC(h, dc);
        (mi.itemWidth, mi.itemHeight) = ((r.right + 32 * o.dpi / 96) as u32, (34 * o.dpi / 96) as u32);
    }
}

/// One row, put together beside the screen: under a moving pointer it would else blink without its text.
unsafe fn draw(o: Open, d: &DRAWITEMSTRUCT) {
    unsafe {
        let (p, sc) = (pal(), |v: i32| v * o.dpi / 96);
        let (w, h) = (d.rcItem.right - d.rcItem.left, d.rcItem.bottom - d.rcItem.top);
        let r = RECT { left: 0, top: 0, right: w, bottom: h };
        let mut bi: BITMAPINFO = zeroed();
        bi.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..zeroed() };
        let dc = CreateCompatibleDC(d.hDC);
        let bmp = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut null_mut(), null_mut(), 0);
        let (old, old_font) = (SelectObject(dc, bmp), SelectObject(dc, o.font as HFONT));
        fill(dc, r, p.bg, 0);
        if d.itemState & ODS_SELECTED != 0 {
            fill(dc, RECT { left: sc(2), top: sc(1), right: w - sc(2), bottom: h - sc(1) }, p.hover, if style().square() { 0 } else { sc(8) });
        }
        let label = &*(d.itemData as *const Vec<u16>);
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, p.text);
        let mut t = RECT { left: sc(14), right: w - sc(14), ..r };
        DrawTextW(dc, label.as_ptr(), -1, &mut t, DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX);
        BitBlt(d.hDC, d.rcItem.left, d.rcItem.top, w, h, dc, 0, 0, SRCCOPY);
        SelectObject(dc, old_font);
        SelectObject(dc, old);
        DeleteObject(bmp);
        DeleteDC(dc);
    }
}

/// Fills `r`; `d` is the diameter of its corners.
unsafe fn fill(dc: HDC, r: RECT, colour: u32, d: i32) {
    unsafe {
        let mut g: *mut GpGraphics = null_mut();
        if d <= 0 || GdipCreateFromHDC(dc, &mut g) != 0 {
            let b = CreateSolidBrush(colour);
            FillRect(dc, &r, b);
            DeleteObject(b);
            return;
        }
        GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
        GdipSetPixelOffsetMode(g, PixelOffsetModeHalf);
        let (x, y, w, h, d) = (r.left as f32, r.top as f32, (r.right - r.left) as f32, (r.bottom - r.top) as f32, d as f32);
        let mut path: *mut GpPath = null_mut();
        GdipCreatePath(FillModeAlternate, &mut path);
        for (x, y, from) in [(x, y, 180.0), (x + w - d, y, 270.0), (x + w - d, y + h - d, 0.0), (x, y + h - d, 90.0)] {
            GdipAddPathArc(path, x, y, d, d, from, 90.0);
        }
        GdipClosePathFigure(path);
        let mut b: *mut GpSolidFill = null_mut();
        GdipCreateSolidFill(0xFF00_0000 | (colour & 255) << 16 | (colour & 0xFF00) | (colour >> 16 & 255), &mut b);
        GdipFillPath(g, b as *mut GpBrush, path);
        GdipDeleteBrush(b as *mut GpBrush);
        GdipDeletePath(path);
        GdipDeleteGraphics(g);
    }
}

/// A letter key. Windows looks for the first letters itself only in menus it draws.
unsafe fn pressed(m: HMENU, key: u16) -> LRESULT {
    unsafe {
        let (mut firsts, mut lit) = (vec![], None);
        for pos in 0..GetMenuItemCount(m).max(0) {
            let mut mi: MENUITEMINFOW = zeroed();
            mi.cbSize = size_of::<MENUITEMINFOW>() as u32;
            mi.fMask = MIIM_DATA | MIIM_STATE;
            GetMenuItemInfoW(m, pos as u32, 1, &mut mi);
            if mi.fState & MFS_HILITE != 0 {
                lit = Some(pos as usize);
            }
            firsts.push((mi.dwItemData as *const Vec<u16>).as_ref().map_or(0, |l| l[0]));
        }
        match by_letter(&firsts, lit, key) {
            Some((pos, only)) => (pos as u32 | (if only { MNC_EXECUTE } else { MNC_SELECT }) << 16) as LRESULT,
            None => 0,
        }
    }
}

/// The row a letter key means, and whether it is the only one that starts so (then it is run, else only picked, the
/// next one after the row picked now).
fn by_letter(firsts: &[u16], lit: Option<usize>, key: u16) -> Option<(usize, bool)> {
    let low = |c: u16| char::from_u32(c as u32).and_then(|c| c.to_lowercase().next());
    let hits: Vec<usize> = (0..firsts.len()).filter(|&i| low(firsts[i]).is_some() && low(firsts[i]) == low(key)).collect();
    let next = hits.iter().find(|&&i| lit.is_none_or(|l| i > l)).or(hits.first())?;
    Some((*next, hits.len() == 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_letter_runs_the_only_row_and_walks_through_several() {
        let rows: Vec<u16> = "cdRd".encode_utf16().collect();
        let key = |c: char| c as u16;
        assert_eq!(by_letter(&rows, None, key('r')), Some((2, true)));
        assert_eq!(by_letter(&rows, None, key('D')), Some((1, false)));
        assert_eq!(by_letter(&rows, Some(1), key('d')), Some((3, false)));
        assert_eq!(by_letter(&rows, Some(3), key('d')), Some((1, false)));
        assert_eq!(by_letter(&rows, Some(0), key('x')), None);
        assert_eq!(by_letter(&[0xD83D, key('a')], None, 0xDE00), None); // half of a surrogate pair is no letter
        assert_eq!(by_letter(&"Уо".encode_utf16().collect::<Vec<_>>(), None, key('О')), Some((1, true)));
    }

    #[test]
    fn only_a_menu_that_fades_in_is_painted_again() {
        let mut o = Opened { shown: false, fresh: false };
        let mut go = |wp: WPARAM, msgs: &[u32]| msgs.iter().map(|&m| o.step(m, wp)).collect::<Vec<_>>();
        assert_eq!(go(1, &[WM_ENTERMENULOOP, WM_INITMENUPOPUP, WM_ENTERIDLE, WM_ENTERIDLE]), [false; 4], "the menu itself");
        assert_eq!(go(1, &[WM_INITMENUPOPUP, WM_ENTERIDLE, WM_ENTERIDLE]), [false, true, false], "its submenu, once");
        assert_eq!(go(1, &[WM_INITMENUPOPUP, WM_ENTERIDLE]), [false, true], "opened a second time");
        assert_eq!(go(1, &[WM_ENTERMENULOOP, WM_INITMENUPOPUP, WM_ENTERIDLE]), [false; 3], "the next menu");
        assert_eq!(go(0, &[WM_ENTERMENULOOP, WM_INITMENUPOPUP, WM_ENTERIDLE]), [false, false, true], "a menu bar");
    }

    #[test]
    fn rows_keep_their_text_for_screen_readers() {
        unsafe {
            let m = CreatePopupMenu();
            let labels = [wide("Подключить"), wide("ネットワークを削除")];
            for (i, l) in labels.iter().enumerate() {
                add(m, i + 1, l);
            }
            for (i, l) in labels.iter().enumerate() {
                let mut b = [0u16; 32];
                let n = GetMenuStringW(m, i as u32, b.as_mut_ptr(), 32, MF_BYPOSITION);
                assert_eq!(&b[..=n as usize], &l[..]);
                assert_eq!(GetMenuItemID(m, i as i32), i as u32 + 1);
            }
            DestroyMenu(m);
        }
    }
}
