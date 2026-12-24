//! topbar: window events and the keyboard hook helpers.
//! (split out of main.rs; shares its items through `super::*`).

use super::*;

thread_local! {
    pub(super) static APP_FG: Cell<HWND> = const { Cell::new(null_mut()) }; // last foreground window that is not ours: the language button acts on it
}

/// The app window the user is typing in: the foreground window, or, while our own bar / panel / menu holds the
/// foreground (after a right click, a closed Start...), the last app window that had it.
pub(super) unsafe fn app_window() -> HWND {
    let fg = GetForegroundWindow();
    let mut pid = 0u32;
    GetWindowThreadProcessId(fg, &mut pid);
    if !fg.is_null() && pid != std::process::id() {
        APP_FG.set(fg);
        return fg;
    }
    let last = APP_FG.get();
    if IsWindow(last) != 0 { last } else { fg }
}

thread_local! {
    static SURE: Cell<bool> = const { Cell::new(false) }; // something about a window on a button has changed
    static MAYBE: RefCell<Vec<HWND>> = const { RefCell::new(Vec::new()) }; // windows that came up: on a button, if they are apps' windows
    static LOOKED: Cell<u64> = const { Cell::new(0) }; // when the buttons were last made again after an event, ms
}

/// How long after a window event the bar looks, `since` ms after its last look: soon, for what one action brings with it to
/// be looked at together; during a storm of events (a build, a title that counts) five times a second.
fn look_delay(since: u64) -> u32 {
    200u64.saturating_sub(since).max(30) as u32
}

#[cfg(test)]
#[test]
fn a_storm_of_window_events_is_looked_at_five_times_a_second() {
    assert_eq!(look_delay(u64::MAX), 30); // the first in a while
    assert_eq!(look_delay(180), 30);
    assert_eq!(look_delay(100), 100);
    assert_eq!(look_delay(0), 200);
}

/// The buttons may be out of date: because of `maybe`, if that is a window for a button at all, or in any case.
pub(super) unsafe fn windows_changed(bar: HWND, maybe: Option<HWND>) {
    match maybe {
        Some(w) => MAYBE.with_borrow_mut(|m| if !m.contains(&w) { m.push(w) }),
        None => SURE.set(true),
    }
    if !WIN_DIRTY.replace(true) {
        SetTimer(bar, 8, look_delay(now_ms().saturating_sub(LOOKED.get())), None);
    }
}

/// Timer 8: whether what happened since the last look can have changed a button. Menus, tooltips and the windows programs
/// open for themselves come and go all the time, and making the buttons again asks every window on the desktop.
pub(super) unsafe fn worth_a_look() -> bool {
    let (sure, maybe) = (SURE.replace(false), MAYBE.take());
    let worth = sure || maybe.into_iter().any(|w| listed(w));
    if worth {
        LOOKED.set(now_ms());
    }
    worth
}

/// Repaints (GDI+, the costly part) only when something shown changed; `tick`: every 10th tick anyway as a safety net.
pub(super) unsafe fn repaint_if_changed(hwnd: HWND, tick: bool) {
    if tick && mac_dock() {
        mac::tick(hwnd);
    } else if tick {
        mac::corner_hide();
    }
    if unseen() {
        return; // it is drawn when it comes back
    }
    let (last, quiet) = SIG.get();
    let s = view_sig();
    if s != last || (tick && quiet >= 10) {
        SIG.set((s, 0));
        InvalidateRect(hwnd, null(), 0);
        second::invalidate();
    } else if tick {
        SIG.set((s, quiet + 1));
    }
}

/// Centers Windows' `OpenWith.exe` dialog once when it opens (it can spawn off-screen without Explorer as the shell).
/// If the user later drags the dialog, it stays where they put it until closed and reopened.
unsafe fn center_open_with_once(ev: u32, w: HWND) {
    use std::sync::atomic::AtomicUsize;
    static LAST_HWND: AtomicUsize = AtomicUsize::new(0);
    let key = w as usize;
    if ev == 0x8001 {
        if LAST_HWND.load(Relaxed) == key {
            LAST_HWND.store(0, Relaxed);
        }
        return;
    }
    if !matches!(ev, 0x0003 | 0x8002 | 0x8018) || LAST_HWND.load(Relaxed) == key || GetAncestor(w, GA_PARENT) != GetDesktopWindow() {
        return;
    }
    let mut pid = 0;
    GetWindowThreadProcessId(w, &mut pid);
    if pid != 0 && i18n::proc::exe_name(pid).is_some_and(|n| n.eq_ignore_ascii_case("openwith.exe")) && i18n::place::reposition_dialog(w as _, true) {
        LAST_HWND.store(key, Relaxed);
    }
}

/// Window events (WINEVENT_OUTOFCONTEXT: delivered on the bar's thread inside GetMessageW). Instead of enumerating every
/// window twice a second, the bar looks again ~30 ms after something that can change a button happened.
pub(super) unsafe extern "system" fn win_event(_: windows_sys::Win32::UI::Accessibility::HWINEVENTHOOK, ev: u32, w: HWND, id: i32, child: i32, _: u32, _: u32) {
    if id != 0 || child != 0 || w.is_null() {
        return; // only whole windows (not carets, cursors, parts of controls)
    }
    center_open_with_once(ev, w);
    if ev == 0x8002 {
        white_menus::shown(w);
    }
    if ev == 0x8001 || (ev == 0x8003 && IsWindowVisible(w) == 0) {
        snap_group::remove_window(w);
        sw_remove_window(w); // EVENT_OBJECT_DESTROY / HIDE (including apps that close to the tray)
        drop_target::note_window(w, false); // gone or hidden: a drag can bring it no more
        if ev == 0x8001 {
            progress::forget(w);
        }
    }
    let bar = BAR.load(Relaxed) as HWND;
    if bar.is_null() {
        return;
    }
    let known = || BTNS.with_borrow(|b| b.iter().any(|b| b.wins.contains(&w)));
    let new = || IsWindowVisible(w) != 0 && GetAncestor(w, GA_PARENT) == GetDesktopWindow();
    match ev {
        0x0003 => {
            let mut pid = 0;
            GetWindowThreadProcessId(w, &mut pid);
            if w == GetForegroundWindow() {
                tray_foreground_changed(w, pid);
                update_remote_fg(w);
                touchpad::foreground(w); // Explorer's own switcher during a three-finger swipe that opened ours
                drop_target::note_window(w, true); // the activation history a drag's bring picks from
            }
            if pid == windows_sys::Win32::System::Threading::GetCurrentProcessId() { return; }
            if crate::run::suppressing_stock_start() && crate::run::is_stock_start(w) {
                let launcher = crate::run::launcher_hwnd();
                let prev = APP_FG.get();
                let valid_prev = !prev.is_null() && IsWindow(prev) != 0 && IsWindowVisible(prev) != 0 && !crate::run::is_stock_start(prev);
                let target = fly::current_hwnd()
                    .or_else(|| (!launcher.is_null() && IsWindowVisible(launcher) != 0).then_some(launcher))
                    .or_else(|| valid_prev.then_some(prev));
                if let Some(target) = target.filter(|&t| t != w) {
                    crate::run::allow_fg(target);
                    force_fg(target);
                }
            } else {
                APP_FG.set(w);
            }
            island::wake(); // back on top of the newly active app at once
            shelf::update(); // the dot under the app in front
            fs_update(bar); // EVENT_SYSTEM_FOREGROUND: the active button and fullscreen may change
            poll_lang(bar); // each window has its own layout
            repaint_if_changed(bar, false); // the active button at once, not with the next look at all of them
            windows_changed(bar, None);
        }
        0x800C if known() => if uncombine() { windows_changed(bar, None) }, // title set: only labels show it
        _ if known() => windows_changed(bar, None), // destroyed, hidden, cloaked, minimized, restored
        0x8002 | 0x8018 | 0x800C if new() => windows_changed(bar, Some(w)), // shown, uncloaked, or it has a title now
        _ => {}
    }
}

/// Hash of the window buttons, tray icons and system status.
pub(super) unsafe fn view_sig() -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    crate::devbat::list().hash(&mut h);
    BTNS.with_borrow(|b| b.iter().for_each(|b| (b.pin, b.icon as usize, &b.title, b.wins.iter().map(|&w| (w as usize, IsIconic(w))).collect::<Vec<_>>()).hash(&mut h)));
    let fg = GetForegroundWindow();
    let active = BTNS.with_borrow(|b| b.iter().position(|b| b.wins.contains(&fg))); // which window without a button is in front shows nowhere
    (uncombine(), active, BAT.get(), CHARGING.load(Relaxed), VOL.get(), WIFI.get(), INET.get(), EXPLORER_UP.load(Relaxed), clock_texts(), i18n::style::glass_cfg(), i18n::style::icon_size(), i18n::style::custom_colors()).hash(&mut h);
    PINS.with_borrow(|pins| pins.iter().for_each(|p| (p.icon as usize, p.file_manager).hash(&mut h)));
    TAPPS.with_borrow(|t| t.iter().for_each(|x| (x.hwnd as usize, x.uid, x.icon as usize, x.hidden, &x.tip).hash(&mut h)));
    h.finish()
}

/// Presses the keys in order, releases them in reverse (e.g. Win+A).
pub(super) unsafe fn keys(vks: &[u16]) {
    let send = |vk: u16, up: bool| {
        let mut i: INPUT = zeroed();
        i.r#type = INPUT_KEYBOARD;
        i.Anonymous.ki.wVk = vk;
        i.Anonymous.ki.dwFlags = if up { KEYEVENTF_KEYUP } else { 0 };
        SendInput(1, &i, size_of::<INPUT>() as i32);
    };
    vks.iter().for_each(|&v| send(v, false));
    vks.iter().rev().for_each(|&v| send(v, true));
}
