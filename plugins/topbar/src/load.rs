//! topbar: what the bar's repeated work costs, measured on this desktop without starting a bar. Prints the processor time
//! of one call and what that makes of one core at the rate the running bar calls it. By hand, on a release build:
//! `cargo test --release -p topbar --bin topbar load_ -- --ignored --nocapture --test-threads 1`

use super::*;
use windows_sys::Win32::System::Threading::{GetCurrentThread, Sleep};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn QueryThreadCycleTime(thread: HANDLE, cycles: *mut u64) -> i32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn PrintWindow(window: HWND, dc: HDC, flags: u32) -> i32;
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
        // whole fades at 240 pictures a second, from one button to the next, as another active app starts them: both ways to draw them
        for whole in [true, false] {
            let (mut n, c) = (0, cycles());
            for hot in [2, 3, 2, 3, 2, 3] {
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

/// The bar as it is drawn, with the buttons' symbols on Auto and at every size offered, as .bmp files in the folder TOPBAR_PIC.
#[test]
#[ignore = "by hand, to look at"]
fn pictures_of_the_bar() {
    unsafe {
        let to = std::env::var("TOPBAR_PIC").unwrap();
        let bar = stand_in();
        refresh_status_values();
        SetWindowPos(bar, null_mut(), -32000, -32000, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW);
        for px in std::iter::once(0).chain(APP_ICON_SIZES) {
            opt_vals()[Opt::NavigationIconPx as usize].store(px, Relaxed);
            InvalidateRect(bar, null(), 0);
            paint(bar);
            let (dots, w, h) = paint::last_frame();
            picture(&format!("{to}\\bar-{px}.bmp"), dots.as_ptr(), w, h);
        }
        winrust_common::pace::stop(bar, 4);
        DestroyWindow(bar);
    }
}

unsafe fn refresh_status_values() {
    read_volume();
    read_wifi();
}

unsafe fn picture(file: &str, bits: *const u32, w: i32, h: i32) {
    let px = std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize);
    let mut out = b"BM".to_vec();
    for v in [54 + px.len() as u32, 0, 54, 40, w as u32, -h as u32, 1 | 32 << 16, 0, px.len() as u32, 0, 0, 0, 0] {
        out.extend(v.to_le_bytes());
    }
    out.extend(px);
    std::fs::write(file, out).unwrap();
}

/// What window `hw` shows after `ms` of its own messages, as a .bmp file; its pixels and its width.
unsafe fn window_picture(hw: HWND, ms: u64, file: &str) -> (Vec<u32>, i32) {
    let end = now_ms() + ms;
    let mut msg: MSG = zeroed();
    while now_ms() < end {
        while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        Sleep(5);
    }
    let mut r: RECT = zeroed();
    GetClientRect(hw, &mut r);
    let scr = GetDC(null_mut());
    let dc = CreateCompatibleDC(scr);
    let (bmp, bits) = mac::dib(scr, r.right, r.bottom);
    let old = SelectObject(dc, bmp);
    PrintWindow(hw, dc, 3); // the client area, as the desktop has it
    picture(file, bits, r.right, r.bottom);
    let px = std::slice::from_raw_parts(bits, (r.right * r.bottom) as usize).to_vec();
    SelectObject(dc, old);
    DeleteObject(bmp);
    DeleteDC(dc);
    ReleaseDC(null_mut(), scr);
    (px, r.right)
}

/// Quick settings, the Wi-Fi list, Start and the settings' page of the buttons, on the screen for a moment each, as .bmp
/// files in the folder TOPBAR_PIC. No option is stored.
#[test]
#[ignore = "puts windows on the screen; by hand"]
fn pictures_of_the_panels() {
    unsafe {
        let to = std::env::var("TOPBAR_PIC").unwrap();
        stand_in();
        winrust_common::style::load_private_fonts();
        fly::init(GetModuleHandleW(null()));
        fly::PREVIEW.store(true, Relaxed);
        let _ = liquid::PICTURE.set(format!("{to}\\glass.bmp").into()); // the panels take neither the keyboard nor clicks
        SHELL_EXPLORER.store(false, Relaxed);
        EXPLORER_UP.store(false, Relaxed);
        fly::load_apps();
        let set = |o: Opt, v| opt_vals()[o as usize].store(v, Relaxed);
        for (name, k, gear, bat) in [("quick", fly::Kind::Quick, 0, -1), ("quick-gear", fly::Kind::Quick, 1, 80), ("wifi", fly::Kind::Wifi, 0, -1), ("start", fly::Kind::Start, 0, -1)] {
            set(Opt::QuickGear, gear);
            set(Opt::NoToasts, gear);
            BAT.set((bat, false));
            fly::toggle(k);
            let hw = fly::current_hwnd().unwrap();
            if k == fly::Kind::Wifi {
                for i in 0..6 {
                    window_picture(hw, 40, &format!("{to}\\{name}-{i}.bmp"));
                }
            }
            window_picture(hw, 900, &format!("{to}\\{name}.bmp"));
            let _ = std::fs::rename(format!("{to}\\glass.bmp"), format!("{to}\\{name}.bmp")); // the glass is drawn there, not in the window
            fly::close_now();
        }
        cost("the input language's name", rate(), 1.0, || drop(app_language()));
        for (i, scroll) in [0, 520, 1000].into_iter().enumerate() {
            window_picture(settings::look_at(3, scroll), 500, &format!("{to}\\settings-{i}.bmp"));
        }
    }
}

/// An app's right-click menu in Start and a menu of the bar with the same rows, the second one lit: the same picture, dot
/// for dot (a gradient may round by one step), in every style but the glass (the bar's menu is glass there, one on the glass of Start is not). WINRUST_STYLE
/// picks the style; the pictures go to the folder TOPBAR_PIC.
#[test]
#[ignore = "puts windows on the screen; by hand"]
fn the_menu_of_start_looks_like_the_bars() {
    unsafe {
        let to = std::env::var("TOPBAR_PIC").unwrap();
        stand_in();
        winrust_common::style::load_private_fonts();
        fly::init(GetModuleHandleW(null()));
        fly::PREVIEW.store(true, Relaxed);
        let glass = format!("{to}\\glass-{}.bmp", std::process::id());
        let _ = liquid::PICTURE.set(glass.clone().into());
        fly::load_apps();
        let name = |what: &str| format!("{to}\\{}-{what}.bmp", style().name());
        fly::toggle(fly::Kind::Start);
        let hw = fly::current_hwnd().unwrap();
        window_picture(hw, 300, &name("start"));
        let (x, y) = (sc(100), sc(if mac() { 310 } else { 144 }));
        SendMessageW(hw, WM_RBUTTONUP, 0, (y << 16 | x) as LPARAM);
        for _ in 0..2 {
            SendMessageW(hw, WM_KEYDOWN, VK_DOWN as usize, 0);
        }
        let rows = fly::menus::ctx_copy();
        assert!(!rows.is_empty() && !rows[1].off);
        let (start, sw) = window_picture(hw, 500, &name("start"));
        let _ = std::fs::rename(&glass, name("start"));
        fly::close_now();
        fly::menu(sc(900), None, rows, |_| {});
        let hw = fly::current_hwnd().unwrap();
        window_picture(hw, 300, &name("bar"));
        SendMessageW(hw, WM_MOUSEMOVE, 0, (sc(6 + fly::menu_row_h() * 3 / 2) << 16 | sc(60)) as LPARAM);
        let (bar, bw) = window_picture(hw, 500, &name("bar"));
        let _ = std::fs::rename(&glass, name("bar"));
        fly::close_now();
        if !mac() {
            let h = bar.len() as i32 / bw;
            // all but the rounded corners, where what is behind shows
            let differ = (0..h).flat_map(|j| (0..bw).map(move |i| (i, j)))
                .filter(|&(i, j)| (sc(8)..h - sc(8)).contains(&j) || (sc(8)..bw - sc(8)).contains(&i))
                .filter(|&(i, j)| {
                    let (a, b) = (bar[(j * bw + i) as usize], start[((y + j) * sw + x + i) as usize]);
                    [0, 8, 16].iter().any(|k| (a >> k & 255).abs_diff(b >> k & 255) > 1)
                })
                .count();
            println!("{}: {differ} of {} dots differ", style().name(), bar.len());
            assert_eq!(differ, 0);
        }
    }
}

/// The screenshot's notice, drawn 20 times a second for as long as it is up. TOPBAR_SHOT: a picture file to show in it,
/// TOPBAR_PIC: where the drawn notice goes, as .bmp files, to look at.
#[test]
#[ignore = "a measurement; by hand"]
fn load_of_the_notice() {
    unsafe {
        stand_in();
        let r = rate();
        let shot = std::env::var("TOPBAR_SHOT").unwrap_or_default();
        for (name, files, video) in [("one", vec![shot.as_str()], false), ("three", vec![shot.as_str(); 3], false), ("video", vec!["C:\\Videos\\2026-12-22 13-05-11.mp4"], true)] {
            shot::hold(&files, video);
            let scr = GetDC(null_mut());
            let dc = CreateCompatibleDC(scr);
            let f = tip_font();
            let of = SelectObject(dc, f);
            let geo = popups::notice_geo(dc);
            SelectObject(dc, of);
            DeleteObject(f);
            let (w, h) = (geo.w, geo.h);
            let (bmp, bits) = mac::dib(scr, w, h);
            let old = SelectObject(dc, bmp);
            let all = RECT { left: 0, top: 0, right: w, bottom: h };
            cost(&format!("notice, {name} ({w}x{h})"), r, 20.0, || popups::paint_notice_bar(dc, all));
            if let Ok(to) = std::env::var("TOPBAR_PIC") {
                picture(&format!("{to}-{name}.bmp"), bits, w, h);
            }
            SelectObject(dc, old);
            DeleteObject(bmp);
            DeleteDC(dc);
            ReleaseDC(null_mut(), scr);
        }
    }
}
