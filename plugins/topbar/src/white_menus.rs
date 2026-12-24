//! topbar: the menus of other programs open at once, with all their rows.
//!
//! Windows fades its menus in, and can forget to have the rows of a fading one drawn (docs/agents/gotchas.md, "Popup menus
//! that stay white"). Our own menus go without the fade, and so do those that programs like Discord and Claude draw
//! themselves: of the icons beside each other in the tray one menu was there at once and the next came fading.
//! The bar hears of every window that comes up anyway. It ends the fade of a menu among them and has it painted once more
//! by its own program. Nothing runs while no menu opens.
use super::*;

const LOOK_MS: u64 = 15; // a fade that could not be ended (about 0.15 s): is it over?
const LONG_MS: u64 = 1000; // no fade takes that long

#[derive(Debug, PartialEq)]
enum Next { Wait, Paint, Forget }

fn next(visible: bool, fading: bool, age: u64) -> Next {
    match (visible, fading && age < LONG_MS) {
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
    // not on the bar's thread: Windows asks the program about the new style, and one that hangs would hold up the bar
    let w = w as usize;
    std::thread::spawn(move || {
        let (w, since) = (w as HWND, now_ms());
        SetWindowLongW(w, GWL_EXSTYLE, GetWindowLongW(w, GWL_EXSTYLE) & !(WS_EX_LAYERED as i32));
        while !done(w, now_ms() - since) {
            std::thread::sleep(std::time::Duration::from_millis(LOOK_MS));
        }
    });
}

/// The menu is layered while it fades in. One that its program made see-through is so too, but tells how much.
unsafe fn fading(w: HWND) -> bool {
    GetWindowLongW(w, GWL_EXSTYLE) as u32 & WS_EX_LAYERED != 0 && GetLayeredWindowAttributes(w, null_mut(), null_mut(), null_mut()) == 0
}

/// false: `w` is still fading in, and what is drawn now is gone when that ends. Only asks for the painting. Without
/// RDW_ERASE: rows that are there already do not blink.
unsafe fn done(w: HWND, age: u64) -> bool {
    match next(IsWindowVisible(w) != 0, fading(w), age) {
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
        assert_eq!(next(true, true, LONG_MS), Next::Paint, "no fade after all");
    }

    const ROWS: usize = 6;
    const RED: u32 = rgb(255, 0, 0);
    thread_local! { static SEEN: Cell<(HWND, usize)> = const { Cell::new((null_mut(), 0)) }; }

    /// Owner of a menu with red rows. After a while it counts those on the screen, there in full, and closes the menu.
    unsafe extern "system" fn owner(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            WM_MEASUREITEM => {
                let m = &mut *(lp as *mut MEASUREITEMSTRUCT);
                (m.itemWidth, m.itemHeight) = (200, 34);
                return 1;
            }
            WM_DRAWITEM => {
                let d = &*(lp as *const DRAWITEMSTRUCT);
                let red = CreateSolidBrush(RED);
                FillRect(d.hDC, &d.rcItem, red);
                DeleteObject(red);
                return 1;
            }
            WM_ENTERIDLE => SEEN.set((lp as HWND, 0)),
            WM_TIMER => {
                let menu = SEEN.get().0;
                let (mut r, mut at): (RECT, POINT) = (zeroed(), zeroed());
                GetClientRect(menu, &mut r);
                ClientToScreen(menu, &mut at);
                let (screen, row) = (GetDC(null_mut()), r.bottom / ROWS as i32);
                let there = (0..ROWS as i32).filter(|i| GetPixel(screen, at.x + r.right / 2, at.y + row * i + row / 2) == RED).count();
                ReleaseDC(null_mut(), screen);
                SEEN.set((menu, there));
                KillTimer(h, wp);
                EndMenu();
            }
            _ => {}
        }
        DefWindowProcW(h, msg, wp, lp)
    }

    /// Opens a menu that fades in, on a thread of its own; how many of its rows are on the screen `ms` later.
    unsafe fn rows_there(repair: bool, ms: u32) -> usize {
        unsafe extern "system" fn on_show(_: HWINEVENTHOOK, _: u32, w: HWND, id: i32, _: i32, _: u32, _: u32) {
            if id == 0 {
                shown(w);
            }
        }
        let hook = if repair { SetWinEventHook(0x8002, 0x8002, null_mut(), Some(on_show), std::process::id(), 0, 0) } else { null_mut() };
        let menu = std::thread::spawn(move || {
            let class = wide("topbar_white_menu_test");
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(owner), lpszClassName: class.as_ptr(), ..zeroed() });
            let h = CreateWindowExW(WS_EX_TOOLWINDOW, class.as_ptr(), null(), WS_POPUP | WS_VISIBLE, 0, 0, 1, 1, null_mut(), null_mut(), null_mut(), null());
            let m = CreatePopupMenu();
            for i in 1..=ROWS {
                AppendMenuW(m, MF_OWNERDRAW, i, null());
            }
            SetTimer(h, 1, ms, None);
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

    /// A fade is not over after 0.1 s, a menu whose fade was ended is there by then and stays. Without the repair it prints
    /// what Windows does by itself, or the bar that is running.
    #[test]
    #[ignore = "by hand: opens six menus in the corner of the screen"]
    fn menus_are_there_at_once() {
        unsafe {
            init_dpi_awareness();
            for ms in [100, 100, 500] {
                let (without, with) = (rows_there(false, ms), rows_there(true, ms));
                println!("after {ms} ms: without the repair {without} of {ROWS} rows, with it {with}");
                assert_eq!(with, ROWS);
            }
        }
    }
}
