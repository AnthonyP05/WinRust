//! topbar: what the bar's repeated work costs, measured on this desktop without starting a bar. Prints the processor time
//! of one call and what that makes of one core at the rate the running bar calls it. By hand, on a release build:
//! `cargo test --release -p topbar --bin topbar load_ -- --ignored --nocapture --test-threads 1`

use super::*;
use windows_sys::Win32::System::Threading::{GetCurrentThread, Sleep};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn QueryThreadCycleTime(thread: HANDLE, cycles: *mut u64) -> i32;
}

unsafe fn cycles() -> u64 {
    let mut c = 0;
    QueryThreadCycleTime(GetCurrentThread(), &mut c);
    c
}

/// Cycles per microsecond of a busy thread.
unsafe fn rate() -> f64 {
    let (t, c) = (std::time::Instant::now(), cycles());
    while t.elapsed().as_millis() < 100 {}
    (cycles() - c) as f64 / t.elapsed().as_micros() as f64
}

/// Prints the cost of `f`; `per_s`: how often the bar runs it. Each call comes after a pause, as in the running bar: a
/// processor that slept in between takes several times longer for the same work than it does in a tight loop.
unsafe fn cost(name: &str, rate: f64, per_s: f64, mut f: impl FnMut()) {
    const N: u32 = 25;
    f(); // what is kept from the first call on is not part of the steady cost
    let c = cycles();
    for _ in 0..N {
        Sleep(20);
    }
    let pause = cycles() - c;
    let (mut wall, c) = (0, cycles());
    for _ in 0..N {
        Sleep(20);
        let t = std::time::Instant::now();
        f();
        wall += t.elapsed().as_micros();
    }
    let cpu = (cycles() - c).saturating_sub(pause) as f64 / rate / N as f64;
    println!("{name:<28} {cpu:>9.1} us cpu {:>9.1} us wall   x {per_s:>5.2}/s = {:.3} % of a core", wall as f64 / N as f64, cpu * per_s / 10_000.0);
}

/// A window that stands in for the bar: hidden, of the bar's size, with a procedure of its own.
unsafe fn stand_in() -> HWND {
    let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    init_dpi_awareness();
    barmon::apply();
    apply_main_scale(main_bar_scale());
    let (mut tok, mut inp): (usize, GdiplusStartupInput) = (0, zeroed());
    inp.GdiplusVersion = 1;
    GdiplusStartup(&mut tok, &inp, null_mut());
    load_pins();
    refresh_buttons();
    let (x, w) = bar_x_w();
    let bar = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED, wide("STATIC").as_ptr(), null(), WS_POPUP, x, bar_y(), w, bar_h(), null_mut(), null_mut(), GetModuleHandleW(null()), null());
    BAR.store(bar as isize, Relaxed);
    bar
}

#[test]
#[ignore = "measures on the live desktop"]
fn load_of_the_timers() {
    unsafe {
        let (bar, r) = (stand_in(), rate());
        println!("{} windows on buttons, {} pins", BTNS.with_borrow(|b| b.iter().map(|b| b.wins.len()).sum::<usize>()), PINS.with_borrow(|p| p.len()));
        cost("poll_lang", r, 12.5, || poll_lang(bar));
        fs_update(bar);
        cost("fs_watch", r, 4.0, || fs_watch(bar));
        cost("fs_update", r, 5.0, || fs_update(bar));
        cost("  update_remote_fg", r, 5.0, || update_remote_fg(GetForegroundWindow()));
        cost("  fullscreen_monitors", r, 5.0, || _ = fullscreen_monitors(bar));
        cost("  quns", r, 5.0, || _ = quns_fullscreen());
        cost("  tray_in_use", r, 5.0, || _ = tray_in_use());
        cost("  edgeline", r, 5.0, || edgeline::update());
        cost("read_volume", r, 1.0, || read_volume());
        cost("read_wifi", r, 0.33, || read_wifi());
        cost("find_other", r, 1.0, || _ = find_other("Shell_TrayWnd"));
        cost("follow_hidden", r, 1.0, || second::follow_hidden());
        cost("hide_taskbar_if_shown", r, 1.0, || _ = tray());
        cost("desk_icons::ensure", r, 1.0, || desk_icons::ensure());
        cost("work_area_drifted", r, 1.0, || _ = work_area_drifted());
        cost("argus::poll", r, 1.0, || argus::poll(bar));
        cost("widgets::poll", r, 1.0, || _ = widgets::poll());
        cost("rem::check", r, 1.0, rem::check);
        cost("refresh_discord", r, 1.0, || refresh_discord());
        cost("bar_x_w", r, 1.0, || _ = bar_x_w());
        cost("view_sig", r, 1.0, || _ = view_sig());
        cost("sync_host", r, 1.0, || sync_host());
        edgeline_off();
        DestroyWindow(bar);
    }
}

unsafe fn edgeline_off() {
    BAR_P.set(1.0);
    edgeline::update();
}

#[test]
#[ignore = "measures on the live desktop"]
fn load_of_a_window_event() {
    unsafe {
        let (bar, r) = (stand_in(), rate());
        cost("refresh_buttons", r, 2.0, refresh_buttons);
        let w = GetForegroundWindow();
        cost("a window that is on no button", r, 2.0, || {
            GetAncestor(bar, GA_PARENT);
            listed(bar);
        });
        cost("  listed, an app's window", r, 2.0, || _ = listed(w));
        cost("  EnumWindows + collect", r, 2.0, || {
            let mut wins: Vec<HWND> = Vec::new();
            EnumWindows(Some(collect), &mut wins as *mut _ as LPARAM);
        });
        cost("  build, icons known", r, 2.0, || {
            let wins = BTNS.with_borrow(|b| b.iter().flat_map(|b| b.wins.clone()).collect());
            build_buttons(wins);
        });
        cost("  build, icons asked again", r, 2.0, || {
            META.with_borrow_mut(|m| m.clear());
            let wins = BTNS.with_borrow(|b| b.iter().flat_map(|b| b.wins.clone()).collect());
            build_buttons(wins);
        });
        let wins: Vec<HWND> = BTNS.with_borrow(|b| b.iter().flat_map(|b| b.wins.clone()).collect());
        for w in wins {
            cost(&format!("    {}", exe_of(w).rsplit('\\').next().unwrap_or("")), r, 0.25, || {
                META.with_borrow_mut(|m| m.clear());
                win_meta(w);
            });
        }
        cost("  snap_group::refresh", r, 2.0, || snap_group::refresh());
        cost("refresh_windows", r, 2.0, refresh_windows);
        cost("view_sig", r, 2.0, || _ = view_sig());
        cost("bar_x_w", r, 2.0, || _ = bar_x_w());
        DestroyWindow(bar);
    }
}

#[test]
#[ignore = "measures on the live desktop"]
fn load_of_the_workers() {
    unsafe {
        let _ = CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        let r = rate();
        let c = cycles();
        println!("devbat: {} devices, the first look {:.1} ms", devbat::look().len(), (cycles() - c) as f64 / r / 1000.0);
        cost("devbat::look", r, 1.0 / 30.0, || _ = devbat::look());
        cost("notif::store_state", r, 0.25, || _ = notif::store_state());
        cost("notif::read", r, 1.0 / 32.0, || _ = notif::read());
        cost("a thread", r, 0.25, || _ = thread::spawn(|| {}).join());
        cost("eco::game_on", r, 0.2, || _ = winrust_common::eco::game_on());
        cost("media", r, 0.0, quick::read_media);
    }
}

/// The bar drawn off screen: each picture of a hover, a new active app or a change costs this much.
#[test]
#[ignore = "measures on the live desktop"]
fn load_of_a_picture() {
    unsafe {
        let (bar, r) = (stand_in(), rate());
        refresh_status_values();
        let mut cr: RECT = zeroed();
        GetClientRect(bar, &mut cr);
        println!("{} x {} px, glass {}", cr.right, cr.bottom, style().glass());
        cost("paint", r, 1.0, || paint(bar));
        // a picture of an animation: one button's cell. Windows keeps no update region for a hidden window
        SetWindowPos(bar, null_mut(), -32000, -32000, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW);
        SetLayeredWindowAttributes(bar, 0, 255, LWA_ALPHA); // without it Windows draws it not at all
        let (l, whole) = (bar_layout(bar), paint::PICTURES.get());
        let cell = RECT { left: l.btn_pos(2) - sc(3), top: 0, right: l.btn_pos(2) + l.btn_width(2) + sc(3), bottom: cr.bottom };
        cost("paint, one button", r, 1.0, || {
            InvalidateRect(bar, &cell, 0);
            paint(bar);
        });
        println!("  drawn as a whole: {} of them", paint::PICTURES.get() - whole);
        // a whole fade at 240 pictures a second, as the pointer or another active app starts one: both ways to draw it
        for whole in [true, false] {
            let (mut n, c) = (0, cycles());
            for hot in [2, NONE, 2, NONE, 2, NONE] {
                HOT.set(hot);
                InvalidateRect(bar, null(), 0);
                paint(bar);
                while paint::MOVING.with_borrow(|m| !m.is_empty()) {
                    std::thread::sleep(std::time::Duration::from_millis(4));
                    if whole { InvalidateRect(bar, null(), 0); } else { next_picture(bar) }
                    paint(bar);
                    n += 1;
                }
            }
            println!("a fade, drawn {}: {:.1} ms cpu, {} pictures", if whole { "whole" } else { "in part" }, (cycles() - c) as f64 / r / 6000.0, n / 6);
        }
        cost("motion::enabled", r, 1.0, || _ = winrust_common::motion::enabled());
        cost("bar_layout", r, 1.0, || _ = bar_layout(bar));
        winrust_common::pace::stop(bar, 4);
        DestroyWindow(bar);
    }
}

unsafe fn refresh_status_values() {
    read_volume();
    read_wifi();
}
