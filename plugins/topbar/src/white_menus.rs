//! topbar: menus of other programs whose rows Windows forgets to have drawn (docs/agents/gotchas.md, "Popup menus that stay white").
//!
//! The bar hears of every window that comes up anyway. A menu among them is painted once more, by its own program, as soon
//! as it has faded in: what is drawn during the fade is gone when it ends. Nothing runs while no menu opens.
use super::*;

const LOOK_MS: u32 = 15; // while a menu fades in (about 0.15 s): is it done?
const LONG_MS: u64 = 1000; // no fade takes that long: a program that keeps its menus see-through

thread_local! {
    static FADING: RefCell<Vec<(HWND, u64)>> = const { RefCell::new(Vec::new()) }; // the menus and when they came up, ms
}

#[derive(Debug, PartialEq)]
enum Next { Wait, Paint, Forget }

fn next(visible: bool, layered: bool, age: u64) -> Next {
    match (visible, layered && age < LONG_MS) {
        (false, _) => Next::Forget,
        (true, true) => Next::Wait,
        (true, false) => Next::Paint,
    }
}

/// A window has come up (EVENT_OBJECT_SHOW).
pub(super) unsafe fn shown(w: HWND) {
    let mut class = [0u16; 8];
    let n = GetClassNameW(w, class.as_mut_ptr(), class.len() as i32).max(0) as usize;
    if !"#32768".encode_utf16().eq(class[..n].iter().copied()) {
        return;
    }
    let mut effect = 1i32; // "Fade or slide menus into view"
    SystemParametersInfoW(SPI_GETMENUANIMATION, 0, (&raw mut effect).cast(), 0);
    if effect == 0 || done(w, 0) {
        return; // (a submenu does not fade, but its rows are missing as well)
    }
    let first = FADING.with_borrow_mut(|f| {
        f.retain(|x| x.0 != w);
        f.push((w, now_ms()));
        f.len() == 1
    });
    if first {
        SetTimer(null_mut(), 0, LOOK_MS, Some(tick));
    }
}

unsafe extern "system" fn tick(_: HWND, _: u32, timer: usize, _: u32) {
    let now = now_ms();
    FADING.with_borrow_mut(|f| f.retain(|&(w, since)| !done(w, now.saturating_sub(since))));
    if FADING.with_borrow(|f| f.is_empty()) {
        KillTimer(null_mut(), timer);
    }
}

/// false: `w` is still fading in. Only asks for the painting, so a program that hangs does not hold up the bar. Without
/// RDW_ERASE: rows that are there already do not blink.
unsafe fn done(w: HWND, age: u64) -> bool {
    match next(IsWindowVisible(w) != 0, GetWindowLongW(w, GWL_EXSTYLE) as u32 & WS_EX_LAYERED != 0, age) {
        Next::Wait => return false,
        Next::Paint => _ = RedrawWindow(w, null(), null_mut(), RDW_INVALIDATE | RDW_FRAME),
        Next::Forget => {}
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::UI::{Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent}, Controls::{DRAWITEMSTRUCT, MEASUREITEMSTRUCT}};

    #[test]
    fn a_menu_is_painted_when_its_fade_is_over() {
        assert_eq!(next(true, true, 0), Next::Wait);
        assert_eq!(next(true, true, 150), Next::Wait);
        assert_eq!(next(true, false, 165), Next::Paint);
        assert_eq!(next(true, false, 0), Next::Paint, "a submenu, or a menu without the fade");
        assert_eq!(next(false, true, 60), Next::Forget, "closed before it was there");
        assert_eq!(next(true, true, LONG_MS), Next::Paint, "always see-through");
    }

    const ROWS: usize = 6;
    thread_local! { static SEEN: Cell<(HWND, usize)> = const { Cell::new((null_mut(), 0)) }; }

    /// Owner of a menu with black rows. After a while it counts those on the screen and closes the menu.
    unsafe extern "system" fn owner(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            WM_MEASUREITEM => {
                let m = &mut *(lp as *mut MEASUREITEMSTRUCT);
                (m.itemWidth, m.itemHeight) = (200, 34);
                return 1;
            }
            WM_DRAWITEM => {
                let d = &*(lp as *const DRAWITEMSTRUCT);
                FillRect(d.hDC, &d.rcItem, GetStockObject(BLACK_BRUSH) as _);
                return 1;
            }
            WM_ENTERIDLE => SEEN.set((lp as HWND, 0)),
            WM_TIMER => {
                let menu = SEEN.get().0;
                let (mut r, mut at): (RECT, POINT) = (zeroed(), zeroed());
                GetClientRect(menu, &mut r);
                ClientToScreen(menu, &mut at);
                let (screen, row) = (GetDC(null_mut()), r.bottom / ROWS as i32);
                let black = (0..ROWS as i32).filter(|i| GetPixel(screen, at.x + r.right / 2, at.y + row * i + row / 2) == 0).count();
                ReleaseDC(null_mut(), screen);
                SEEN.set((menu, black));
                KillTimer(h, wp);
                EndMenu();
            }
            _ => {}
        }
        DefWindowProcW(h, msg, wp, lp)
    }

    /// Opens a menu that fades in, on a thread of its own; how many of its rows are on the screen after half a second.
    unsafe fn rows_there(repair: bool) -> usize {
        unsafe extern "system" fn on_show(_: HWINEVENTHOOK, _: u32, w: HWND, id: i32, _: i32, _: u32, _: u32) {
            if id == 0 {
                shown(w);
            }
        }
        let hook = if repair { SetWinEventHook(0x8002, 0x8002, null_mut(), Some(on_show), std::process::id(), 0, 0) } else { null_mut() };
        let menu = std::thread::spawn(|| {
            let class = wide("topbar_white_menu_test");
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(owner), lpszClassName: class.as_ptr(), ..zeroed() });
            let h = CreateWindowExW(WS_EX_TOOLWINDOW, class.as_ptr(), null(), WS_POPUP | WS_VISIBLE, 0, 0, 1, 1, null_mut(), null_mut(), null_mut(), null());
            let m = CreatePopupMenu();
            for i in 1..=ROWS {
                AppendMenuW(m, MF_OWNERDRAW, i, null());
            }
            SetTimer(h, 1, 500, None);
            TrackPopupMenu(m, TPM_RETURNCMD, 40, 60, 0, h, null());
            DestroyMenu(m);
            DestroyWindow(h);
            SEEN.get().1
        });
        let mut msg: MSG = zeroed();
        while !menu.is_finished() {
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                DispatchMessageW(&msg);
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        if !hook.is_null() {
            UnhookWinEvent(hook);
        }
        menu.join().unwrap()
    }

    /// Prints 0 to 1 of 6 rows without the repair where Windows is in that state, and 6 where it is not.
    #[test]
    #[ignore = "by hand: opens four menus in the corner of the screen"]
    fn white_menus_are_filled() {
        unsafe {
            init_dpi_awareness();
            for _ in 0..2 {
                println!("without the repair {} of {ROWS} rows", rows_there(false));
                let n = rows_there(true);
                println!("with the repair {n} of {ROWS} rows");
                assert_eq!(n, ROWS);
            }
            assert!(FADING.with_borrow(|f| f.is_empty()));
        }
    }
}
