//! One clock for every animation: `start(hwnd, id)` sends WM_TIMER `id` to the window once per picture of its display,
//! until `stop`. Use it instead of a 15 ms `SetTimer`, which cannot keep step with any display (Windows rounds it to
//! about 64 a second). Clocks, polls and delays stay with `SetTimer`.
//!
//! - One thread per program waits for the display, only while something is animated. Otherwise it is parked and costs
//!   nothing. The windows of one program share its wait, so several of them never add up.
//! - The rate is that of the window's display, at most `style::frame_rate()` (the user's setting). A window that is
//!   hidden, and every window while Windows' animation effects are off, gets at most 60.
//! - A frame is painted at once after its WM_TIMER. When handling and painting it takes long, the next ones come later,
//!   so that animations use at most about half of the thread's time, but not below 60 a second for that reason.
//!
//! So the handler must move things by the time that has passed, never by a fixed step per tick.
use std::{
    cell::RefCell,
    ptr::{null, null_mut},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering::SeqCst},
    },
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WAIT_FAILED, WPARAM},
    Graphics::{
        Dwm::DwmFlush,
        Gdi::{DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFOEXW, MonitorFromWindow, UpdateWindow},
    },
    System::{
        LibraryLoader::{GetModuleHandleW, GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
        SystemInformation::GetTickCount,
        Threading::{GetCurrentThread, GetCurrentThreadId, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL},
    },
    UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, GA_ROOT, GetAncestor, GetWindowThreadProcessId, HWND_MESSAGE, IsIconic, IsWindow, IsWindowVisible, KillTimer, MSG, PM_REMOVE, PeekMessageW, PostMessageW, RegisterClassW, SendMessageW, SetTimer, TIMERPROC,
        WM_APP, WM_TIMER, WNDCLASSW,
    },
};

const NEVER: u64 = u64::MAX;
/// 60 a second, in microseconds.
const SIXTY: u64 = 16_667;
/// The interval of the plain timer that takes over where the clock cannot run.
const PLAIN_MS: u32 = 15;

/// Microseconds since the first call.
fn now() -> u64 {
    static T0: OnceLock<Instant> = OnceLock::new();
    T0.get_or_init(Instant::now).elapsed().as_micros() as u64
}

/// Milliseconds for the handlers' own reckoning. GetTickCount64 moves on only 64 times a second: frames between two of its
/// steps would show the same picture again. Far from 0, so that a zeroed "last time" is long ago.
pub fn now_ms() -> u64 {
    1_000_000 + now() / 1000
}

// ---------------------------------------------------------------- when the next frame comes (pure)

/// The time between two frames. `hz`: the display's rate (0 and 1 mean "the default one" in Windows); `cap`: the
/// user's limit, 0 = none; `hidden`: for how long the window has not been visible, None = it is.
fn period(hz: u32, cap: u32, animations: bool, hidden: Option<u64>) -> u64 {
    let mut fps = if hz < 2 { 60 } else { hz };
    if cap != 0 {
        fps = fps.min(cap);
    }
    if !animations || hidden.is_some() {
        fps = fps.min(60);
    }
    match hidden {
        Some(10_000_000..) => fps = 1,
        Some(1_000_000..) => fps = 10, // still ends what it started, for next to nothing
        _ => {}
    }
    1_000_000 / fps as u64
}

/// The rhythm of one window's frames.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Beat {
    ideal: u64,
    /// The first tick of the display from here on is taken.
    fire: u64,
}

impl Beat {
    /// The beat after a frame that was handled and painted from `t0` to `t1`.
    fn next(self, period: u64, t0: u64, t1: u64) -> Beat {
        // counted on from the ideal time: 60 on a 144 Hz display is every 2nd or 3rd tick, 60 on average
        let ideal = if self.ideal + period < t0 { t0 + period } else { self.ideal + period };
        // a tick is never exactly on time
        Beat { ideal, fire: ideal - (period / 2).min(2000) }.after(t0, t1)
    }

    /// Not before a pause as long as the work from `t0` to `t1`, but not below 60 a second for that; input and other
    /// windows always get a turn.
    fn after(self, t0: u64, t1: u64) -> Beat {
        let rest = (t1 + (t1 - t0)).min(t0 + SIXTY - 1000).max(t1 + 500);
        Beat { fire: self.fire.max(rest), ..self }
    }
}

// ---------------------------------------------------------------- the clock's thread

/// One thread with animated windows, as the clock sees it.
struct Client {
    window: isize, // message-only, takes WM_FRAME
    due: AtomicU64,
    sent: AtomicBool, // it has not looked at the last WM_FRAME yet: no other one until then
}

const WM_FRAME: u32 = WM_APP;

static CLIENTS: Mutex<Vec<Arc<Client>>> = Mutex::new(Vec::new());
static WORK: Condvar = Condvar::new();

fn clients() -> MutexGuard<'static, Vec<Arc<Client>>> {
    CLIENTS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Starts the clock's thread with the first animation. False: it does not run.
fn clock_runs() -> bool {
    static RUNS: OnceLock<bool> = OnceLock::new();
    *RUNS.get_or_init(|| std::thread::Builder::new().name("frames".into()).stack_size(256 * 1024).spawn(clock).is_ok())
}

fn clock() {
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL) };
    let mut display = Display::new();
    loop {
        let mut list = clients();
        loop {
            let due = list.iter().filter(|c| !c.sent.load(SeqCst)).map(|c| c.due.load(SeqCst)).min().unwrap_or(NEVER);
            let at = now();
            list = if due == NEVER {
                WORK.wait(list).unwrap_or_else(|e| e.into_inner())
            } else if due > at + 40_000 {
                WORK.wait_timeout(list, Duration::from_micros(due - at - 20_000)).unwrap_or_else(|e| e.into_inner()).0
            } else {
                break;
            };
        }
        drop(list);
        display.wait();
        let at = now();
        clients().retain(|c| {
            if c.due.load(SeqCst) <= at && !c.sent.swap(true, SeqCst) && unsafe { PostMessageW(c.window as HWND, WM_FRAME, 0, 0) } == 0 {
                c.sent.store(false, SeqCst); // its queue is full: again with the next tick
                return unsafe { IsWindow(c.window as HWND) } != 0;
            }
            true
        });
    }
}

type WaitForClock = unsafe extern "system" fn(u32, *const *mut core::ffi::c_void, u32) -> u32;

/// Waits for the moment the screen is composed.
struct Display {
    clock: Option<WaitForClock>, // Windows 11
    last: u64,
    short: u32,
}

impl Display {
    fn new() -> Display {
        let name: Vec<u16> = "dcomp.dll\0".encode_utf16().collect();
        let clock = unsafe {
            let dll = LoadLibraryExW(name.as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
            if dll.is_null() { None } else { GetProcAddress(dll, c"DCompositionWaitForCompositorClock".as_ptr().cast()).map(|f| std::mem::transmute::<unsafe extern "system" fn() -> isize, WaitForClock>(f)) }
        };
        Display { clock, last: 0, short: 0 }
    }

    fn wait(&mut self) {
        let ok = match self.clock {
            Some(f) => unsafe { f(0, null(), 100) != WAIT_FAILED },
            None => unsafe { DwmFlush() >= 0 },
        };
        // With no picture to wait for (the display is off, a session without one) the wait may return at once: do not spin.
        self.short = if !ok || now() - self.last < 500 { self.short + 1 } else { 0 };
        if self.short >= 3 {
            std::thread::sleep(Duration::from_millis(15));
        }
        self.last = now();
    }
}

// ---------------------------------------------------------------- the threads with windows

struct Entry {
    hwnd: isize,
    id: usize,
    call: TIMERPROC,
    period: u64,
    beat: Beat,
    hidden: Option<u64>, // since when
}

struct Animated {
    client: Arc<Client>,
    entries: Vec<Entry>,
    rates: Vec<(isize, u32, u64)>, // monitor, its rate, when asked
}

thread_local! {
    static HERE: RefCell<Option<Animated>> = const { RefCell::new(None) };
}

impl Drop for Animated {
    fn drop(&mut self) {
        clients().retain(|c| !Arc::ptr_eq(c, &self.client)); // the thread ends, and its message-only window with it
    }
}

impl Animated {
    fn new() -> Option<Animated> {
        static CLASS: OnceLock<bool> = OnceLock::new();
        let name: Vec<u16> = "WinRustFrames\0".encode_utf16().collect();
        let made = *CLASS.get_or_init(|| {
            let wc = WNDCLASSW { lpfnWndProc: Some(frames_proc), hInstance: unsafe { GetModuleHandleW(null()) }, lpszClassName: name.as_ptr(), ..unsafe { std::mem::zeroed() } };
            unsafe { RegisterClassW(&wc) != 0 }
        });
        if !made || !clock_runs() {
            return None;
        }
        let window = unsafe { CreateWindowExW(0, name.as_ptr(), null(), 0, 0, 0, 0, 0, HWND_MESSAGE, null_mut(), GetModuleHandleW(null()), null()) };
        if window.is_null() {
            return None;
        }
        let client = Arc::new(Client { window: window as isize, due: AtomicU64::new(NEVER), sent: AtomicBool::new(false) });
        clients().push(client.clone());
        Some(Animated { client, entries: vec![], rates: vec![] })
    }

    /// Tells the clock when it is needed next.
    fn publish(&self) {
        let due = self.entries.iter().map(|e| e.beat.fire).min().unwrap_or(NEVER);
        let list = clients(); // under the lock: the clock is parked or has not looked yet, never in between
        self.client.due.store(due, SeqCst);
        drop(list);
        WORK.notify_one();
    }

    fn rate(&mut self, hwnd: HWND, at: u64) -> u32 {
        let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
        if let Some(r) = self.rates.iter().find(|r| r.0 == monitor as isize && at - r.2 < 2_000_000) {
            return r.1;
        }
        let hz = unsafe {
            let mut mi: MONITORINFOEXW = std::mem::zeroed();
            mi.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
            let mut dm: DEVMODEW = std::mem::zeroed();
            dm.dmSize = size_of::<DEVMODEW>() as u16;
            if GetMonitorInfoW(monitor, (&raw mut mi).cast()) != 0 && EnumDisplaySettingsW(mi.szDevice.as_ptr(), ENUM_CURRENT_SETTINGS, &mut dm) != 0 { dm.dmDisplayFrequency } else { 0 }
        };
        self.rates.retain(|r| r.0 != monitor as isize);
        self.rates.push((monitor as isize, hz, at));
        hz
    }

    /// The current frame time of `hwnd`, and since when it is hidden.
    fn period(&mut self, hwnd: HWND, hidden: Option<u64>, at: u64) -> (u64, Option<u64>) {
        // a pane of a minimized window counts as visible: its window has to be asked
        let hidden = if unsafe { IsWindowVisible(hwnd) != 0 && IsIconic(GetAncestor(hwnd, GA_ROOT)) == 0 } { None } else { hidden.or(Some(at)) };
        let hz = self.rate(hwnd, at);
        (period(hz, crate::style::frame_rate() as u32, crate::motion::enabled(), hidden.map(|h| at - h)), hidden)
    }
}

unsafe extern "system" fn frames_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_FRAME {
        frame();
        return 0;
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn frame() {
    let t0 = now();
    // Before a handler runs, the next beats stand: a handler may open a menu, whose own message loop goes on with frames.
    let due: Vec<(isize, usize, TIMERPROC)> = HERE.with_borrow_mut(|here| {
        let Some(a) = here else { return vec![] };
        a.entries.retain(|e| unsafe { IsWindow(e.hwnd as HWND) } != 0);
        let mut due = vec![];
        for i in 0..a.entries.len() {
            let (hwnd, hidden) = (a.entries[i].hwnd as HWND, a.entries[i].hidden);
            if a.entries[i].beat.fire > t0 {
                continue;
            }
            let (period, hidden) = a.period(hwnd, hidden, t0);
            let e = &mut a.entries[i];
            (e.period, e.hidden) = (period, hidden);
            e.beat = e.beat.next(period, t0, t0);
            due.push((e.hwnd, e.id, e.call));
        }
        a.client.sent.store(false, SeqCst);
        a.publish();
        due
    });
    for &(hwnd, id, call) in &due {
        if !running(hwnd as HWND, id) {
            continue; // an earlier handler stopped it
        }
        unsafe {
            match call {
                Some(f) => f(hwnd as HWND, WM_TIMER, id, GetTickCount()),
                None => {
                    SendMessageW(hwnd as HWND, WM_TIMER, id, 0);
                }
            }
            if IsWindow(hwnd as HWND) != 0 {
                UpdateWindow(hwnd as HWND); // now, not after everything else in the queue
            }
        }
    }
    let t1 = now();
    HERE.with_borrow_mut(|here| {
        let Some(a) = here else { return };
        for e in a.entries.iter_mut().filter(|e| due.iter().any(|d| (d.0, d.1) == (e.hwnd, e.id))) {
            e.beat = e.beat.after(t0, t1);
        }
        a.publish();
    });
}

fn running(hwnd: HWND, id: usize) -> bool {
    HERE.with_borrow(|here| here.as_ref().is_some_and(|a| a.entries.iter().any(|e| (e.hwnd, e.id) == (hwnd as isize, id))))
}

fn begin(hwnd: HWND, id: usize, call: TIMERPROC) {
    let at = now();
    if HERE.with_borrow(|here| here.is_none()) {
        let new = Animated::new(); // makes a window: not while HERE is borrowed
        HERE.with_borrow_mut(|here| *here = new);
    }
    let done = HERE.with_borrow_mut(|here| {
        if unsafe { GetWindowThreadProcessId(hwnd, null_mut()) != GetCurrentThreadId() } {
            return false;
        }
        let Some(a) = here else { return false };
        if let Some(i) = a.entries.iter().position(|e| (e.hwnd, e.id) == (hwnd as isize, id)) {
            a.entries[i].call = call;
            // it may have been waiting at the slow pace of a hidden window
            if a.entries[i].hidden.is_some() && a.entries[i].beat.fire > at + SIXTY {
                a.entries[i].beat = Beat { ideal: at, fire: at };
                a.publish();
            }
            return true;
        }
        a.entries.push(Entry { hwnd: hwnd as isize, id, call, period: SIXTY, beat: Beat { ideal: at, fire: at }, hidden: None });
        a.publish();
        true
    });
    if !done {
        unsafe { SetTimer(hwnd, id, PLAIN_MS, call) };
    }
}

/// Sends WM_TIMER `id` to `hwnd` (a window of this thread) with every picture of its display, from the next one on, until
/// `stop` or until the window is gone. Again for a running one: nothing changes.
pub fn start(hwnd: HWND, id: usize) {
    begin(hwnd, id, None);
}

/// `start`, but calls `call` instead of the window's procedure, as `SetTimer` does.
pub fn start_proc(hwnd: HWND, id: usize, call: unsafe extern "system" fn(HWND, u32, usize, u32)) {
    begin(hwnd, id, Some(call));
}

/// The frames that wait for this thread: for a message loop that takes only some kinds of messages (all others get them
/// as they get any message).
pub fn pump() {
    let window = HERE.with_borrow(|here| here.as_ref().map(|a| a.client.window));
    let mut m: MSG = unsafe { std::mem::zeroed() };
    if window.is_some_and(|w| unsafe { PeekMessageW(&mut m, w as HWND, WM_FRAME, WM_FRAME, PM_REMOVE) } != 0) {
        frame();
    }
}

/// Ends `start`, and a plain timer with this id.
pub fn stop(hwnd: HWND, id: usize) {
    HERE.with_borrow_mut(|here| {
        if let Some(a) = here {
            let n = a.entries.len();
            a.entries.retain(|e| (e.hwnd, e.id) != (hwnd as isize, id));
            if a.entries.len() != n {
                a.publish();
            }
        }
    });
    unsafe { KillTimer(hwnd, id) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyWindow, DispatchMessageW, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, QS_ALLINPUT};

    #[test]
    fn the_rate_follows_the_display_and_the_setting() {
        assert_eq!(period(240, 0, true, None), 4166);
        assert_eq!(period(240, 120, true, None), 8333);
        assert_eq!(period(60, 120, true, None), 16_666); // never above the display
        assert_eq!((period(0, 0, true, None), period(1, 0, true, None)), (16_666, 16_666));
        assert_eq!(period(240, 0, false, None), 16_666); // animation effects off
        assert_eq!(period(240, 0, true, Some(0)), 16_666); // hidden
        assert_eq!(period(240, 0, true, Some(1_500_000)), 100_000); // hidden for long
        assert_eq!(period(240, 0, true, Some(60_000_000)), 1_000_000);
        assert_eq!(period(30, 0, true, Some(0)), 33_333);
    }

    /// Frames a second when each of them takes `cost`, on a display with `hz` ticks a second that come up to 0.3 ms late.
    fn fps(hz: u64, period: u64, cost: u64) -> f64 {
        let (mut beat, mut n, mut free) = (Beat { ideal: 0, fire: 0 }, 0, 0);
        let ticks = hz * 4;
        for i in 0..ticks {
            let at = i * 1_000_000 / hz + [0, 300, 100][i as usize % 3];
            if at >= beat.fire && at >= free {
                n += 1;
                free = at + cost;
                beat = beat.next(period, at, free);
            }
        }
        n as f64 / 4.0
    }

    #[test]
    fn frames_keep_the_rate_on_every_display() {
        for (hz, cap, want) in [(240, 0, 240.0), (240, 120, 120.0), (240, 60, 60.0), (144, 60, 60.0), (144, 120, 120.0), (165, 0, 165.0), (60, 0, 60.0), (60, 120, 60.0), (75, 60, 60.0), (500, 0, 500.0)] {
            let got = fps(hz, period(hz as u32, cap, true, None), 300);
            assert!((got - want).abs() <= want * 0.02, "{hz} Hz, limit {cap}: {got}");
        }
        assert_eq!(fps(60, 4166, 300), 60.0); // two displays: the ticks are those of the slower one
    }

    #[test]
    fn slow_frames_come_less_often_and_leave_time() {
        assert_eq!(fps(240, 4166, 1500), 240.0);
        assert_eq!(fps(240, 4166, 3000), 120.0);
        assert_eq!(fps(240, 4166, 5000), 80.0);
        assert_eq!(fps(240, 4166, 9000), 60.0); // the pause gets shorter before the rate falls below 60
        let b = Beat { ideal: 0, fire: 0 }.next(4166, 100_000, 180_000); // a handler that took 80 ms
        assert!(b.fire >= 180_500 && b.fire <= 181_000, "{b:?}");
    }

    #[test]
    fn after_a_break_frames_do_not_catch_up() {
        let b = Beat { ideal: 0, fire: 0 }.next(4166, 500_000, 500_100);
        assert_eq!(b.ideal, 504_166);
    }

    thread_local!(static SEEN: RefCell<Vec<(usize, usize)>> = const { RefCell::new(vec![]) }); // (window, id)

    unsafe extern "system" fn test_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if msg == WM_TIMER {
            SEEN.with_borrow_mut(|s| s.push((h as usize, wp)));
            if wp == 9 {
                stop(h, 9);
            }
            return 0;
        }
        unsafe { DefWindowProcW(h, msg, wp, lp) }
    }

    fn pump(ms: u64) -> Vec<(usize, usize)> {
        SEEN.take();
        let t = Instant::now();
        while t.elapsed() < Duration::from_millis(ms) {
            unsafe {
                let mut m: MSG = std::mem::zeroed();
                while PeekMessageW(&mut m, null_mut(), 0, 0, PM_REMOVE) != 0 {
                    DispatchMessageW(&m);
                }
                MsgWaitForMultipleObjectsEx(0, null(), 10, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
            }
        }
        SEEN.take()
    }

    /// Real windows, never shown: they get ticks until stopped or destroyed, each its own.
    #[test]
    fn windows_get_their_ticks_until_stopped() {
        let class: Vec<u16> = "WinRustFramesTest\0".encode_utf16().collect();
        unsafe {
            let wc = WNDCLASSW { lpfnWndProc: Some(test_proc), hInstance: GetModuleHandleW(null()), lpszClassName: class.as_ptr(), ..std::mem::zeroed() };
            assert_ne!(RegisterClassW(&wc), 0);
            let make = || CreateWindowExW(0, class.as_ptr(), null(), 0, 0, 0, 10, 10, null_mut(), null_mut(), GetModuleHandleW(null()), null());
            let (a, b) = (make(), make());
            for _ in 0..3 {
                start(a, 1); // starting it again changes nothing
            }
            start(b, 9); // its handler stops it at once
            start_proc(b, 2, on_call);
            let got = pump(400);
            let count = |got: &[(usize, usize)], h: HWND, id: usize| got.iter().filter(|g| **g == (h as usize, id)).count();
            assert!((3..=27).contains(&count(&got, a, 1)), "{got:?}"); // 60 a second at most while hidden
            assert_eq!(count(&got, b, 9), 1);
            assert!(count(&got, b, 1002) >= 3, "{got:?}");
            assert_eq!(count(&got, b, 2), 0);
            DestroyWindow(b);
            assert_eq!(count(&pump(100), b, 1002), 0);
            stop(a, 1);
            assert_eq!(pump(100), []);
            HERE.with_borrow(|h| {
                let h = h.as_ref().unwrap();
                assert!(h.entries.is_empty());
                assert_eq!(h.client.due.load(SeqCst), NEVER); // the clock is parked
            });
            DestroyWindow(a);
        }
    }

    unsafe extern "system" fn on_call(h: HWND, _: u32, id: usize, _: u32) {
        SEEN.with_borrow_mut(|s| s.push((h as usize, 1000 + id)));
    }
}
