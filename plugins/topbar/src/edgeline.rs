//! topbar: the thin line a hidden bar leaves at its edge of the screen, as Windows' own taskbar does.
//!
//! With auto-hide nothing is reserved, so a maximized window is as big as the screen. If nothing at all lies over it,
//! Windows may stop mixing the screen and hand that window's picture straight to the display. Where the desktop runs
//! below the display's own resolution (the graphics card scales it up) the pointer then jumps and changes its size.
//! Two black rows on top of the window keep the screen mixed. A fullscreen app gets the whole screen, without the line.
use super::*;
use i18n::style::Side;

const THICK: i32 = 2; // px of the screen, at every scale

thread_local! {
    static LINES: RefCell<Vec<(HWND, [i32; 4])>> = const { RefCell::new(Vec::new()) }; // the lines on screen and where they are
}

/// The line along the `side` edge of the monitor `[left, top, right, bottom]`.
fn along([l, t, r, b]: [i32; 4], side: Side) -> [i32; 4] {
    match side {
        Side::Top => [l, t, r, t + THICK],
        Side::Left => [l, t, l + THICK, b],
        Side::Right => [r - THICK, t, r, b],
        _ => [l, b - THICK, r, b],
    }
}

/// The main bar's line is there while the bar is all the way out (`p` 0): not under a fullscreen app, and not where the
/// macOS dock leaves its notch, which is something on top already.
fn wanted(p: f32, fullscreen: bool, notch: bool) -> bool {
    p <= 0.0 && !fullscreen && !notch
}

/// Puts up and takes away the lines for where the bars are now. Costs next to nothing while nothing changes.
pub(crate) unsafe fn update() {
    let flat = if at_top() { Side::Top } else { Side::Bottom };
    let mut want: Vec<[i32; 4]> = second::away().into_iter().map(|m| along(m, flat)).collect(); // (never on a side: see second.rs)
    if wanted(BAR_P.get(), FULLSCREEN.load(Relaxed), shelf::on()) {
        want.push(along(barmon::rect(), if vert() { i18n::style::side() } else { flat }));
    }
    // the list is never borrowed across a window call: those can run the bar's own window procedure, which may end up here
    let gone: Vec<HWND> = LINES.with_borrow_mut(|l| {
        let gone = l.iter().filter(|(_, at)| !want.contains(at)).map(|x| x.0).collect();
        l.retain(|(_, at)| want.contains(at));
        gone
    });
    for w in gone {
        DestroyWindow(w);
    }
    for at in want {
        if !LINES.with_borrow(|l| l.iter().any(|x| x.1 == at)) {
            put(at);
        }
    }
}

unsafe fn put(at: [i32; 4]) {
    let hi = GetModuleHandleW(null());
    let class = wide("topbar_edgeline");
    // black: it looks like the screen's rim, and an OLED screen has nothing to burn in
    RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(DefWindowProcW), hInstance: hi, hCursor: LoadCursorW(null_mut(), IDC_ARROW), hbrBackground: GetStockObject(BLACK_BRUSH) as _, lpszClassName: class.as_ptr(), ..zeroed() });
    let [l, t, r, b] = at;
    let w = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE, class.as_ptr(), null(), WS_POPUP, l, t, r - l, b - t, null_mut(), null_mut(), hi, null());
    if w.is_null() {
        return;
    }
    LINES.with_borrow_mut(|x| x.push((w, at)));
    SetWindowPos(w, HWND_TOPMOST, l, t, r - l, b - t, SWP_NOACTIVATE | SWP_SHOWWINDOW);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_lies_along_the_bars_edge() {
        let m = [1920, 0, 4480, 1440];
        assert_eq!(along(m, Side::Bottom), [1920, 1438, 4480, 1440]);
        assert_eq!(along(m, Side::Top), [1920, 0, 4480, 2]);
        assert_eq!(along(m, Side::Left), [1920, 0, 1922, 1440]);
        assert_eq!(along(m, Side::Right), [4478, 0, 4480, 1440]);
    }

    #[test]
    fn the_line_is_there_only_while_the_bar_is_away() {
        assert!(wanted(0.0, false, false));
        assert!(!wanted(0.01, false, false)); // sliding in or out
        assert!(!wanted(1.0, false, false));
        assert!(!wanted(0.0, true, false)); // a game or a video has the whole screen
        assert!(!wanted(0.0, false, true)); // the notch is there
    }

    // the real window, on the screen for a moment: cargo test -p topbar edgeline_ -- --ignored
    #[test]
    #[ignore]
    fn edgeline_comes_and_goes() {
        unsafe {
            let find = || FindWindowExW(null_mut(), null_mut(), wide("topbar_edgeline").as_ptr(), null());
            let front = GetForegroundWindow();
            BAR_P.set(0.0);
            FULLSCREEN.store(false, Relaxed);
            update();
            let w = LINES.with_borrow(|l| l[0].0);
            let mut r: RECT = zeroed();
            GetWindowRect(w, &mut r);
            assert_eq!(rect_to_arr(r), along(barmon::rect(), if vert() { i18n::style::side() } else if at_top() { Side::Top } else { Side::Bottom }));
            assert!(IsWindowVisible(w) != 0 && GetWindowLongW(w, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST != 0);
            assert_eq!(GetForegroundWindow(), front); // it never takes the focus
            update();
            assert_eq!(LINES.with_borrow(|l| (l.len(), l[0].0)), (1, w)); // the same one stays
            FULLSCREEN.store(true, Relaxed);
            update();
            assert!(IsWindow(w) == 0 && find().is_null());
            FULLSCREEN.store(false, Relaxed);
            BAR_P.set(1.0);
            update();
            assert!(find().is_null());
        }
    }
}
