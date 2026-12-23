//! The notifications under the calendar (#126): Windows keeps them, UserNotificationListener reads and dismisses them.
//! The calls wait, so they run in a thread; the flyout paints the last answer.
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering::Relaxed},
};
use windows::UI::Notifications::{KnownNotificationBindings, Management::UserNotificationListener, Management::UserNotificationListenerAccessStatus, NotificationKinds, UserNotification};

#[derive(Clone)]
pub struct Note {
    pub id: u32,
    pub app: String,
    pub text: String,
}

/// How many the panel shows.
pub const ROWS: usize = 3;

/// None: not read yet or Windows does not let us.
pub static LIST: Mutex<Option<Vec<Note>>> = Mutex::new(None);
static BUSY: AtomicBool = AtomicBool::new(false);

/// One line out of a toast's text elements.
fn one_line(parts: &[String]) -> String {
    parts.iter().flat_map(|p| p.split_whitespace()).collect::<Vec<_>>().join(" ")
}

fn note(n: &UserNotification) -> windows::core::Result<Note> {
    let texts = n.Notification()?.Visual()?.GetBinding(&KnownNotificationBindings::ToastGeneric()?)?.GetTextElements()?;
    let parts: Vec<String> = texts.into_iter().filter_map(|t| t.Text().ok().map(|s| s.to_string())).collect();
    let app = n.AppInfo().and_then(|a| a.DisplayInfo()).and_then(|d| d.DisplayName()).map(|s| s.to_string()).unwrap_or_default();
    Ok(Note { id: n.Id()?, app, text: one_line(&parts) })
}

pub(crate) fn read() -> windows::core::Result<Option<Vec<Note>>> {
    let l = UserNotificationListener::Current()?;
    if l.GetAccessStatus()? != UserNotificationListenerAccessStatus::Allowed {
        return Ok(None);
    }
    let all = l.GetNotificationsAsync(NotificationKinds::Toast)?.join()?;
    let mut v: Vec<Note> = all.into_iter().filter_map(|n| note(&n).ok()).collect();
    v.reverse(); // newest first
    Ok(Some(v))
}

/// Runs `f` on the listener (if given), then reads the list again. One thread at a time.
fn run(f: Option<Box<dyn FnOnce(&UserNotificationListener) + Send>>) {
    if BUSY.swap(true, Relaxed) && f.is_none() {
        return;
    }
    std::thread::spawn(move || {
        unsafe { let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED); }
        if let (Some(f), Ok(l)) = (f, UserNotificationListener::Current()) {
            f(&l);
        }
        *LIST.lock().unwrap() = read().ok().flatten();
        BUSY.store(false, Relaxed);
    });
}

pub fn refresh() {
    run(None);
}

/// Notifications that came since the last look, for the bar's pop-up.
pub static FRESH: Mutex<Vec<Note>> = Mutex::new(Vec::new());
static SEEN: Mutex<Option<Vec<u32>>> = Mutex::new(None);

/// What is new in `now`; the first look only remembers.
fn fresh(seen: &mut Option<Vec<u32>>, now: &[Note]) -> Vec<Note> {
    let old = seen.replace(now.iter().map(|n| n.id).collect());
    old.map(|o| now.iter().filter(|n| !o.contains(&n.id)).cloned().collect()).unwrap_or_default()
}

/// The state of Windows' notification store: the header of the store's SQLite index, which every change rewrites. Reading
/// these 48 bytes takes a fraction of a millisecond, asking for the list some 14 ms of processor time. None: not readable.
pub(crate) fn store_state() -> Option<[u8; 48]> {
    use std::io::Read;
    let file = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join(r"Microsoft\Windows\Notifications\wpndatabase.db-shm");
    let mut b = [0; 48];
    std::fs::File::open(file).ok()?.read_exact(&mut b).ok()?;
    Some(b)
}

/// Which looks are worth asking Windows for the list.
struct Looks {
    state: Option<[u8; 48]>,
    same: u32, // looks since `state` last changed
}

impl Looks {
    /// `now` is the store's state at this look. Asked when it changed and once more after that (the list may follow the
    /// store by a moment); otherwise once in five minutes, should the store not tell. A store that cannot be read: always.
    fn ask(&mut self, now: Option<[u8; 48]>) -> bool {
        if now.is_none() || now != self.state {
            (self.state, self.same) = (now, 0);
            return true;
        }
        self.same += 1;
        self.same == 1 || self.same.is_multiple_of(75)
    }
}

static LOOKS: Mutex<Looks> = Mutex::new(Looks { state: None, same: 0 });

/// The pop-ups start anew: the next look only remembers what is there.
pub(crate) fn skip_missed() {
    *SEEN.lock().unwrap() = None;
    LOOKS.lock().unwrap().state = None;
}

/// Looks for new notifications and tells the bar; nothing pops up over a game, a presentation or in quiet hours.
// shortcut: called every 4 s; Windows gives its own event only to packaged apps
pub fn poll() {
    if BUSY.swap(true, Relaxed) {
        return;
    }
    std::thread::spawn(|| {
        if !LOOKS.lock().unwrap().ask(store_state()) {
            BUSY.store(false, Relaxed);
            return;
        }
        unsafe { let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED); }
        if let Ok(Some(v)) = read() {
            let new = fresh(&mut SEEN.lock().unwrap(), &v);
            *LIST.lock().unwrap() = Some(v);
            let mut quns = 0;
            // QUNS_ACCEPTS_NOTIFICATIONS, or QUNS_BUSY: also said for a maximized window, so the bar looks for itself
            let free = unsafe { windows_sys::Win32::UI::Shell::SHQueryUserNotificationState(&mut quns) } < 0 || matches!(quns, 5 | 2);
            if !new.is_empty() && free {
                FRESH.lock().unwrap().extend(new.into_iter().take(ROWS));
                unsafe { windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(super::BAR.load(Relaxed) as _, super::TOAST, 0, 0) };
            }
        }
        BUSY.store(false, Relaxed);
    });
}

/// The row has room for one line: the whole text in a box (#339).
pub fn open(id: u32) {
    let Some(n) = LIST.lock().unwrap().iter().flatten().find(|n| n.id == id).cloned() else { return };
    std::thread::spawn(move || {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MB_SETFOREGROUND, MB_TOPMOST, MessageBoxW};
        let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
        unsafe { MessageBoxW(std::ptr::null_mut(), wide(&n.text).as_ptr(), wide(&n.app).as_ptr(), MB_TOPMOST | MB_SETFOREGROUND) };
    });
}

pub fn dismiss(id: u32) {
    if let Some(v) = LIST.lock().unwrap().as_mut() {
        v.retain(|n| n.id != id); // the row goes at once; the read after corrects it
    }
    run(Some(Box::new(move |l| _ = l.RemoveNotification(id))));
}

pub fn clear() {
    let ids: Vec<u32> = LIST.lock().unwrap().as_mut().map(|v| v.drain(..).map(|n| n.id).collect()).unwrap_or_default();
    run(Some(Box::new(move |l| {
        let _ = l.ClearNotifications(); // fails for an unpackaged app like this one: they came back on the next look (#315)
        for id in ids {
            let _ = l.RemoveNotification(id);
        }
    })));
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_what_came_since_the_last_look_is_fresh() {
        let n = |id| super::Note { id, app: String::new(), text: String::new() };
        let ids = |v: Vec<super::Note>| v.iter().map(|n| n.id).collect::<Vec<_>>();
        let mut seen = None;
        assert!(super::fresh(&mut seen, &[n(1), n(2)]).is_empty()); // the bar just started
        assert_eq!(ids(super::fresh(&mut seen, &[n(3), n(2)])), [3]);
        assert!(super::fresh(&mut seen, &[n(2)]).is_empty());
    }

    #[test]
    fn windows_is_asked_when_the_store_changed_and_now_and_then() {
        let mut l = super::Looks { state: None, same: 0 };
        let (a, b) = (Some([1; 48]), Some([2; 48]));
        assert!(l.ask(a)); // the bar just started
        assert!(l.ask(a)); // once more after a change
        assert!((2..75).all(|_| !l.ask(a)));
        assert!(l.ask(a)); // five minutes without a change
        assert!(!l.ask(a));
        assert!(l.ask(b));
        assert!(l.ask(b));
        assert!(!l.ask(b));
        assert!(l.ask(None) && l.ask(None) && l.ask(None)); // unreadable: as often as before
        assert!(l.ask(b));
    }

    #[test]
    fn toast_lines_become_one() {
        assert_eq!(super::one_line(&["Title".into(), "two\r\n lines".into(), String::new()]), "Title two lines");
    }
}
