//! Progress on an app's button: what programs report with `ITaskbarList3::SetProgressValue` and `SetProgressState` (a
//! download, a build, a copy). It takes the place of the running-app mark, as a line along the button.
//! Drawn again only when the line gets visibly longer, and "busy, no idea how long" stands still: an animation for as long as
//! a program works would cost more than all the rest of the bar.

use super::*;

/// The task band's messages for them: the window, and how far (0 to 0xFFFE) or a TBPFLAG.
pub(crate) const VALUE: u32 = WM_USER + 64;
pub(crate) const STATE: u32 = WM_USER + 65;

/// The weakest first: a button of several windows shows the strongest of theirs.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) enum State { Busy, Normal, Paused, Error }

const STEPS: u8 = 64;
type Entry = (isize, State, u8); // the window, and how far in STEPS

thread_local! { static ENTRIES: RefCell<Vec<Entry>> = const { RefCell::new(Vec::new()) }; }

/// Takes over a message; true when it changes what is drawn.
fn take(list: &mut Vec<Entry>, msg: u32, w: isize, lp: isize) -> bool {
    let at = list.iter().position(|e| e.0 == w);
    let (state, steps) = at.map_or((None, 0), |i| (Some(list[i].1), list[i].2));
    let new = if msg == VALUE {
        // a value ends "busy" and "nothing", but not "paused" or "error"
        let state = state.filter(|s| *s > State::Busy).unwrap_or(State::Normal);
        Some((state, (lp.clamp(0, 0xFFFE) * STEPS as isize / 0xFFFE) as u8))
    } else {
        match lp {
            1 => Some((State::Busy, steps)),
            2 => Some((State::Normal, steps)),
            4 => Some((State::Error, steps)),
            8 => Some((State::Paused, steps)),
            _ => None,
        }
    };
    let old = at.map(|i| (list[i].1, list[i].2));
    if old == new {
        return false;
    }
    if let Some(i) = at {
        list.remove(i);
    }
    if let Some((state, steps)) = new {
        list.push((w, state, steps));
    }
    true
}

/// What the button of `wins` shows: the strongest state, and of several windows in it the one with the longest way to go.
fn strongest(list: &[Entry], wins: impl Fn(isize) -> bool) -> Option<(State, u8)> {
    list.iter().filter(|e| wins(e.0)).map(|e| (e.1, e.2)).max_by_key(|&(state, steps)| (state, u8::MAX - steps))
}

/// The coloured part of a line `len` long, from .. to. One that stands for "error" or "paused" before any value came is whole.
fn part(state: State, steps: u8, len: i32) -> (i32, i32) {
    match state {
        State::Busy => (len / 3, len - len / 3),
        State::Error | State::Paused if steps == 0 => (0, len),
        _ => (0, len * steps as i32 / STEPS as i32),
    }
}

/// A message for the task band. Any program can send it: only windows count, and not endlessly many.
pub(crate) unsafe fn message(msg: u32, w: HWND, lp: LPARAM) {
    if IsWindow(w) == 0 {
        return;
    }
    let changed = ENTRIES.with_borrow_mut(|list| {
        if list.len() >= 256 {
            list.retain(|e| IsWindow(e.0 as HWND) != 0);
        }
        (list.len() < 512 || list.iter().any(|e| e.0 == w as isize)) && take(list, msg, w as isize, lp)
    });
    if changed {
        show(w);
    }
}

/// The window is gone: its number may come back for another one.
pub(crate) fn forget(w: HWND) {
    ENTRIES.with_borrow_mut(|list| list.retain(|e| e.0 != w as isize));
}

/// Draws the button of `w` again, and nothing else.
unsafe fn show(w: HWND) {
    let bar = BAR.load(Relaxed) as HWND;
    let Some(i) = BTNS.with_borrow(|b| b.iter().position(|b| b.wins.contains(&w))) else { return };
    second::invalidate();
    if bar.is_null() || unseen() {
        return;
    }
    if vert() || mac_dock() {
        InvalidateRect(bar, null(), 0);
        return;
    }
    let l = bar_layout(bar);
    let x = l.btn_pos(i as i32);
    InvalidateRect(bar, &RECT { left: x, top: 0, right: x + l.btn_width(i as i32), bottom: i16::MAX as i32 }, 0);
}

/// Draws the progress of `wins` in place of the running-app mark `r`, on a button `along` long. False: there is none.
pub(crate) unsafe fn draw(dc: HDC, r: RECT, along: i32, wins: &[HWND], vertical: bool) -> bool {
    let Some((state, steps)) = ENTRIES.with_borrow(|list| if list.is_empty() { None } else { strongest(list, |w| wins.contains(&(w as HWND))) }) else {
        return false;
    };
    let len = (along - sc(10)).max(1);
    let (from, to) = part(state, steps, len);
    let col = match state {
        State::Error => BAD,
        State::Paused => WARN,
        _ => pal().accent,
    };
    let line = |from: i32, to: i32| {
        if vertical {
            let end = (r.top + r.bottom) / 2 - len / 2 + len; // it grows upwards
            RECT { top: end - to, bottom: end - from, ..r }
        } else {
            let start = (r.left + r.right) / 2 - len / 2;
            RECT { left: start + from, right: start + to, ..r }
        }
    };
    fill(dc, line(0, len), mix(pal().bg, pal().text, 0.25), sc(3));
    if to > from {
        fill(dc, line(from, to.max(from + sc(3))), col, sc(3));
    }
    true
}

/// Windows says to each window that its button is there, and programs wait for that before they report progress or put a badge
/// on it. Nobody says so while Explorer's taskbar is not running.
pub(crate) unsafe fn greet(wins: &[HWND]) {
    thread_local! { static TOLD: RefCell<Vec<HWND>> = const { RefCell::new(Vec::new()) }; }
    if HOST.get().is_null() || !find_other("Shell_TrayWnd").is_null() {
        return; // they are told when it is up to us
    }
    let new: Vec<HWND> = TOLD.with_borrow_mut(|told| {
        let new = wins.iter().copied().filter(|w| !told.contains(w)).collect();
        told.clear();
        told.extend_from_slice(wins);
        new
    });
    if new.is_empty() {
        return;
    }
    let msg = RegisterWindowMessageW(wide("TaskbarButtonCreated").as_ptr());
    for w in new {
        PostMessageW(w, msg, 0, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_reports_how_far_it_is() {
        let mut l = Vec::new();
        let shown = |l: &[Entry]| strongest(l, |w| w == 7);
        assert!(take(&mut l, VALUE, 7, 0x7FFF)); // half, as Windows sends 50 of 100
        assert_eq!(shown(&l), Some((State::Normal, 32)));
        assert!(!take(&mut l, VALUE, 7, 0x8000), "too little to be seen");
        assert!(take(&mut l, STATE, 7, 8)); // paused where it is
        assert!(take(&mut l, VALUE, 7, 0xFFFE)); // and still paused with a new value
        assert_eq!(shown(&l), Some((State::Paused, 64)));
        assert!(take(&mut l, STATE, 7, 0)); // done
        assert_eq!(shown(&l), None);
        assert!(!take(&mut l, STATE, 7, 0));
        assert!(take(&mut l, STATE, 7, 1)); // no idea how long
        assert!(take(&mut l, VALUE, 7, 0)); // now it knows
        assert_eq!(shown(&l), Some((State::Normal, 0)));
        assert!(take(&mut l, VALUE, 7, isize::MAX) && take(&mut l, VALUE, 7, isize::MIN)); // nonsense
        assert_eq!(shown(&l), Some((State::Normal, 0)));
    }

    #[test]
    fn a_button_of_several_windows_shows_what_matters_most() {
        let l = [(1, State::Normal, 60), (2, State::Normal, 10), (3, State::Busy, 0), (4, State::Error, 50)];
        assert_eq!(strongest(&l, |w| w <= 3), Some((State::Normal, 10)));
        assert_eq!(strongest(&l, |_| true), Some((State::Error, 50)));
        assert_eq!(strongest(&l, |w| w == 9), None);
    }

    #[test]
    fn the_line_is_as_long_as_the_work_done() {
        assert_eq!(part(State::Normal, 0, 40), (0, 0));
        assert_eq!(part(State::Normal, 32, 40), (0, 20));
        assert_eq!(part(State::Normal, STEPS, 40), (0, 40));
        assert_eq!(part(State::Error, 0, 40), (0, 40));
        assert_eq!(part(State::Busy, 10, 39), (13, 26));
    }
}
