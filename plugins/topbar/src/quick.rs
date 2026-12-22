//! The quick-settings tiles that have a state of their own: Bluetooth and airplane mode (Windows.Devices.Radios), energy saver
//! (the "best power efficiency" power mode), accessibility (sticky keys, filter keys, and whether Narrator / Magnifier run).
//! Radio calls wait, so they run in a thread; the flyout reads the cached answer when it repaints.
use std::sync::atomic::{AtomicBool, AtomicI8, Ordering::Relaxed};
use windows::Devices::Radios::{Radio, RadioKind, RadioState};
use winrust_common::radios::switch;
use windows_sys::{
    Win32::{
        System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS},
        UI::{Accessibility::*, WindowsAndMessaging::*},
    },
    core::GUID,
};

// -1: no such radio, 0 off, 1 on, -2 not read yet
static WIFI_RADIO: AtomicI8 = AtomicI8::new(-2);
static BT: AtomicI8 = AtomicI8::new(-2);
static AIR: AtomicI8 = AtomicI8::new(-2);
static BUSY: AtomicBool = AtomicBool::new(false);
// Windows refused the last switch: "let apps control device radios" is off, so the radio never moved (#933).
static DENIED: AtomicBool = AtomicBool::new(false);

fn radios() -> Vec<Radio> {
    // the worker threads run WinRT calls: without COM on the thread they fail at once and no radio is ever found
    unsafe { let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED); }
    let _ = Radio::RequestAccessAsync().and_then(|a| a.join());
    Radio::GetRadiosAsync().and_then(|a| a.join()).map(|v| v.into_iter().collect()).unwrap_or_default()
}

/// Reads the radios again (one thread at a time).
pub fn refresh() {
    if BUSY.swap(true, Relaxed) {
        return;
    }
    std::thread::spawn(|| {
        let rs = radios();
        let on = |r: &Radio| r.State().is_ok_and(|s| s == RadioState::On);
        let wifi: Vec<_> = rs.iter().filter(|r| r.Kind().is_ok_and(|k| k == RadioKind::WiFi)).collect();
        WIFI_RADIO.store(if wifi.is_empty() { -1 } else { wifi.iter().any(|r| on(r)) as i8 }, Relaxed);
        let bt: Vec<_> = rs.iter().filter(|r| r.Kind().is_ok_and(|k| k == RadioKind::Bluetooth)).collect();
        BT.store(if bt.is_empty() { -1 } else { bt.iter().any(|r| on(r)) as i8 }, Relaxed);
        AIR.store(if rs.is_empty() { -1 } else { rs.iter().all(|r| !on(r)) as i8 }, Relaxed);
        read_hotspot();
        read_media();
        if !VPN_BUSY.load(Relaxed) {
            read_vpn();
        }
        BUSY.store(false, Relaxed);
        super::fly::radios_changed();
    });
}

/// "Do not disturb": the bar shows no notification pop-ups (the switch of its settings), and does not look for any either.
pub fn dnd() -> bool {
    crate::opt(crate::Opt::NoToasts) != 0
}

pub fn set_dnd(on: bool) {
    if !on {
        crate::notif::skip_missed(); // what came meanwhile is under the calendar, it does not pop up now
    }
    crate::set_opt(crate::Opt::NoToasts, on as u32);
}

/// Whether Windows refused the last radio switch, and forgets it: the panel reports it once. The panel also calls it when it
/// opens, to drop a refusal that arrived while no panel was open to show it.
pub fn take_radio_denied() -> bool {
    DENIED.swap(false, Relaxed)
}

pub fn bluetooth() -> Option<bool> {
    match BT.load(Relaxed) {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

pub fn airplane() -> Option<bool> {
    match AIR.load(Relaxed) {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

pub(crate) fn wifi_available(wlan_iface: Option<bool>, radio_state: i8) -> bool {
    if wlan_iface == Some(true) || radio_state >= 0 {
        return true;
    }
    if wlan_iface == Some(false) && radio_state <= -1 {
        return false;
    }
    radio_state != -1
}

pub(crate) fn bluetooth_available(bt_state: i8) -> bool {
    bt_state != -1
}

pub(crate) fn airplane_available(air_state: i8) -> bool {
    air_state != -1
}

pub(crate) fn hotspot_available(has_wifi: bool, has_bluetooth: bool, hot_state: i8) -> bool {
    has_wifi || has_bluetooth || hot_state >= 0
}

pub fn has_wifi() -> bool {
    wifi_available(crate::wlan_present(), WIFI_RADIO.load(Relaxed))
}

pub fn has_bluetooth() -> bool {
    bluetooth_available(BT.load(Relaxed))
}

pub fn has_airplane() -> bool {
    airplane_available(AIR.load(Relaxed))
}

pub fn has_hotspot() -> bool {
    hotspot_available(has_wifi(), has_bluetooth(), HOT.load(Relaxed))
}

/// Switches Bluetooth, or airplane mode (everything off; back from it Wi-Fi and Bluetooth come on).
pub fn set(air: bool, on: bool) {
    if air {
        AIR.store(on as i8, Relaxed); // the tile follows the click at once; refresh() corrects it
    } else {
        BT.store(on as i8, Relaxed);
    }
    std::thread::spawn(move || {
        let rs = radios();
        let hit = |r: &&Radio| {
            let kind = r.Kind().ok();
            if air { on || matches!(kind, Some(RadioKind::WiFi | RadioKind::Bluetooth)) } else { kind == Some(RadioKind::Bluetooth) }
        };
        let radio_on = if air { !on } else { on }; // airplane mode on: the radios go off
        let state = if radio_on { RadioState::On } else { RadioState::Off };
        // a refusal would otherwise make the tile snap back with nothing said
        DENIED.store(switch(rs.iter().filter(hit), state) == Some(false), Relaxed);
        BUSY.store(false, Relaxed);
        refresh();
        if air { super::fly::wifi_changed(); }
    });
}

/// Switches Wi-Fi through Windows' radio manager, like Settings does: the WLAN API alone cannot turn on a radio that airplane
/// mode or Settings switched off ("Wi-Fi is locked"). `fallback` runs when there is no Wi-Fi radio to ask or it refuses.
pub fn set_wifi(on: bool, fallback: impl FnOnce() + Send + 'static) {
    std::thread::spawn(move || {
        let state = if on { RadioState::On } else { RadioState::Off };
        if switch(radios().iter().filter(|r| r.Kind().is_ok_and(|k| k == RadioKind::WiFi)), state) != Some(true) {
            fallback();
        }
        refresh();
        super::fly::wifi_changed();
    });
}
// ---- energy saver ----

const EFFICIENCY: GUID = GUID::from_u128(0x961cc777_2547_4f9d_8174_7d86181b8a7a);
const BALANCED: GUID = GUID::from_u128(0);

/// An export of powrprof.dll that its import library does not list, so it is looked up at run time.
fn powrprof(name: &[u8]) -> Option<usize> {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    let dll: Vec<u16> = "powrprof.dll".encode_utf16().chain([0]).collect();
    unsafe { GetProcAddress(LoadLibraryW(dll.as_ptr()), name.as_ptr()).map(|f| f as usize) }
}

/// The power mode in force (None where Windows has no such setting).
fn overlay() -> Option<GUID> {
    let f = powrprof(b"PowerGetActualOverlayScheme\0")?;
    let mut g = BALANCED;
    (unsafe { std::mem::transmute::<usize, unsafe extern "system" fn(*mut GUID) -> u32>(f)(&mut g) } == 0).then_some(g)
}

/// On while the power mode is "best power efficiency" or Windows' battery saver is on.
pub fn energy_saver() -> bool {
    let eco = overlay().is_some_and(|g| (g.data1, g.data2, g.data3, g.data4) == (EFFICIENCY.data1, EFFICIENCY.data2, EFFICIENCY.data3, EFFICIENCY.data4));
    let mut s: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
    eco || (unsafe { GetSystemPowerStatus(&mut s) } != 0 && s.SystemStatusFlag == 1)
}

pub fn set_energy_saver(on: bool) {
    if let Some(f) = powrprof(b"PowerSetActiveOverlayScheme\0") {
        unsafe { std::mem::transmute::<usize, unsafe extern "system" fn(GUID) -> u32>(f)(if on { EFFICIENCY } else { BALANCED }) };
    }
}

// ---- accessibility ----

const SKF_ON: u32 = 1; // STICKYKEYS / FILTERKEYS: the feature is on

pub fn sticky_keys() -> bool {
    let mut k = STICKYKEYS { cbSize: size_of::<STICKYKEYS>() as u32, dwFlags: 0 };
    unsafe { SystemParametersInfoW(SPI_GETSTICKYKEYS, k.cbSize, &mut k as *mut _ as _, 0) != 0 && k.dwFlags & SKF_ON != 0 }
}

pub fn filter_keys() -> bool {
    let mut k = FILTERKEYS { cbSize: size_of::<FILTERKEYS>() as u32, dwFlags: 0, iWaitMSec: 0, iDelayMSec: 0, iRepeatMSec: 0, iBounceMSec: 0 };
    unsafe { SystemParametersInfoW(SPI_GETFILTERKEYS, k.cbSize, &mut k as *mut _ as _, 0) != 0 && k.dwFlags & SKF_ON != 0 }
}

/// Switches sticky keys (`filter` false) or filter keys; the setting is kept for the user.
pub fn set_keys(filter: bool, on: bool) {
    unsafe {
        if filter {
            let mut k = FILTERKEYS { cbSize: size_of::<FILTERKEYS>() as u32, dwFlags: 0, iWaitMSec: 0, iDelayMSec: 0, iRepeatMSec: 0, iBounceMSec: 0 };
            SystemParametersInfoW(SPI_GETFILTERKEYS, k.cbSize, &mut k as *mut _ as _, 0);
            k.dwFlags = if on { k.dwFlags | SKF_ON } else { k.dwFlags & !SKF_ON };
            SystemParametersInfoW(SPI_SETFILTERKEYS, k.cbSize, &mut k as *mut _ as _, SPIF_UPDATEINIFILE | SPIF_SENDCHANGE);
        } else {
            let mut k = STICKYKEYS { cbSize: size_of::<STICKYKEYS>() as u32, dwFlags: 0 };
            SystemParametersInfoW(SPI_GETSTICKYKEYS, k.cbSize, &mut k as *mut _ as _, 0);
            k.dwFlags = if on { k.dwFlags | SKF_ON } else { k.dwFlags & !SKF_ON };
            SystemParametersInfoW(SPI_SETSTICKYKEYS, k.cbSize, &mut k as *mut _ as _, SPIF_UPDATEINIFILE | SPIF_SENDCHANGE);
        }
    }
}

/// Whether a program of that exe name is running (Narrator.exe, Magnify.exe).
pub fn running(exe: &str) -> bool {
    use windows_sys::Win32::{Foundation::CloseHandle, System::Diagnostics::ToolHelp::*};
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut found = false;
        let mut ok = Process32FirstW(snap, &mut e) != 0;
        while ok && !found {
            let n = &e.szExeFile[..e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len())];
            found = String::from_utf16_lossy(n).eq_ignore_ascii_case(exe);
            ok = Process32NextW(snap, &mut e) != 0;
        }
        CloseHandle(snap);
        found
    }
}

/// Anything of the accessibility group is on (lights the tile).
pub fn accessibility_on() -> bool {
    sticky_keys() || filter_keys() || running("Narrator.exe") || running("Magnify.exe")
}

// ---- mobile hotspot (#176) ----

// -1: no internet connection to share (or no hotspot), 0 off, 1 on, -2 not read yet
static HOT: AtomicI8 = AtomicI8::new(-2);

fn tethering() -> Option<windows::Networking::NetworkOperators::NetworkOperatorTetheringManager> {
    use windows::Networking::{Connectivity::NetworkInformation, NetworkOperators::NetworkOperatorTetheringManager};
    unsafe { let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED); }
    let p = NetworkInformation::GetInternetConnectionProfile().ok()?;
    NetworkOperatorTetheringManager::CreateFromConnectionProfile(&p).ok()
}

fn read_hotspot() {
    use windows::Networking::NetworkOperators::TetheringOperationalState;
    let s = tethering().and_then(|m| m.TetheringOperationalState().ok());
    HOT.store(match s { Some(TetheringOperationalState::On | TetheringOperationalState::InTransition) => 1, Some(TetheringOperationalState::Off) => 0, _ => -1 }, Relaxed);
}

pub fn hotspot() -> Option<bool> {
    match HOT.load(Relaxed) {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

/// Starts or stops sharing the internet connection over Wi-Fi (the network name and password are the ones set in Windows).
pub fn set_hotspot(on: bool) {
    HOT.store(on as i8, Relaxed);
    std::thread::spawn(move || {
        if let Some(m) = tethering() {
            let _ = if on { m.StartTetheringAsync().and_then(|a| a.join()).map(|_| ()) } else { m.StopTetheringAsync().and_then(|a| a.join()).map(|_| ()) };
        }
        read_hotspot();
    });
}

// ---- night light (#166) ----
// Windows keeps it in a CloudStore blob; byte 18 is 0x15 when on, 0x13 when off, and "on" carries two more bytes (10 00) at 23.
// shortcut: the blob layout is undocumented (the same as the community toggles use); if Windows changes it the tile shows None.

const NL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\CloudStore\Store\DefaultAccount\Current\default$windows.data.bluelightreduction.bluelightreductionstate\windows.data.bluelightreduction.bluelightreductionstate";

fn nl_read() -> Option<Vec<u8>> {
    use windows_sys::Win32::System::Registry::*;
    let (key, val): (Vec<u16>, Vec<u16>) = (NL_KEY.encode_utf16().chain([0]).collect(), "Data".encode_utf16().chain([0]).collect());
    let mut buf = vec![0u8; 256];
    let mut len = buf.len() as u32;
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), val.as_ptr(), RRF_RT_REG_BINARY, std::ptr::null_mut(), buf.as_mut_ptr() as _, &mut len) };
    (r == 0).then(|| {
        buf.truncate(len as usize);
        buf
    })
}

/// The night-light state the blob says (None: no blob or a layout we do not know).
pub fn night_light_of(d: &[u8]) -> Option<bool> {
    match d.get(18)? {
        0x15 => Some(true),
        0x13 => Some(false),
        _ => None,
    }
}

/// The blob switched to `on`, with its change counter bumped so Windows applies it; None when it is already so or unknown.
pub fn night_light_blob(d: &[u8], on: bool) -> Option<Vec<u8>> {
    if night_light_of(d)? == on || d.len() < 25 {
        return None;
    }
    let mut v = d.to_vec();
    v[18] = if on { 0x15 } else { 0x13 };
    if on {
        v.splice(23..23, [0x10, 0x00]);
    } else {
        v.drain(23..25);
    }
    if let Some(b) = v[10..15].iter_mut().find(|b| **b != 0xff) {
        *b += 1;
    }
    Some(v)
}

/// Without Explorer Windows' own night light stops working after sleep (#225): then the tile switches WinRust Settings'
/// filter, the same one as on its Display page.
fn own_filter() -> Option<std::path::PathBuf> {
    // looked for once: the tile's arrow asks on every pointer move over the panel
    static EXE: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    let exe = EXE.get_or_init(crate::winrust_settings);
    exe.clone().filter(|_| !super::EXPLORER_UP.load(std::sync::atomic::Ordering::Relaxed))
}

const NIGHT_KEY: &str = r"HKCU\Software\WinRust\NightLight";

/// The filter's strengths, light to strong: the same as WinRust Settings' Display page.
pub const NIGHT_STEPS: [u32; 5] = [5500, 4800, 4200, 3600, 2500];

/// Whether the tile can pick a strength: only WinRust Settings' own filter has them, Windows' night light has one.
pub fn night_strengths() -> bool {
    own_filter().is_some()
}

/// The own filter's strength in Kelvin, 0 when it is off.
pub fn night_kelvin() -> u32 {
    winrust_common::reg::get_dword(NIGHT_KEY, "Kelvin").unwrap_or(0)
}

/// Turns the own filter on at `k` Kelvin, or off with 0; WinRust Settings remembers it as the strength to come back to.
pub fn set_night_kelvin(k: u32) -> bool {
    if k == 0 {
        return set_night_light(false);
    }
    let Some(exe) = own_filter() else { return false };
    set_windows_night_light(false); // only one filter at a time
    std::process::Command::new(exe).args(["--nightset", &k.to_string()]).status().is_ok()
}

pub fn night_light() -> Option<bool> {
    let windows = nl_read().as_deref().and_then(night_light_of);
    if own_filter().is_none() {
        return windows;
    }
    let own = night_kelvin() > 0;
    Some(own || windows == Some(true))
}

pub fn set_night_light(on: bool) -> bool {
    let Some(exe) = own_filter() else { return set_windows_night_light(on) };
    if !on {
        set_windows_night_light(false); // whichever of the two was on
        // remember the strength in use (Settings writes it too; this covers a strength set before it did)
        if let Some(k) = winrust_common::reg::get_dword(NIGHT_KEY, "Kelvin").filter(|&k| k > 0) {
            winrust_common::reg::set_dword(NIGHT_KEY, "LastKelvin", k);
        }
    }
    // back on at the strength chosen last, not a fixed light one; 4800 K the first time
    let k = if on { winrust_common::reg::get_dword(NIGHT_KEY, "LastKelvin").filter(|&k| k > 0).unwrap_or(4800) } else { 0 };
    std::process::Command::new(exe).args(["--nightset", &k.to_string()]).status().is_ok()
}

fn set_windows_night_light(on: bool) -> bool {
    use windows_sys::Win32::System::Registry::*;
    let Some(v) = nl_read().and_then(|d| night_light_blob(&d, on)) else { return false };
    let (key, val): (Vec<u16>, Vec<u16>) = (NL_KEY.encode_utf16().chain([0]).collect(), "Data".encode_utf16().chain([0]).collect());
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), val.as_ptr(), REG_BINARY, v.as_ptr() as _, v.len() as u32) == 0 }
}

// ---- media (#166): what plays now, through Windows' media sessions (the same source as the volume flyout's player) ----

#[derive(Clone, Default)]
pub struct Media {
    session: Option<Session>,
    pub title: String,
    pub artist: String,
    pub playing: bool,
    pub app_id: String,
    /// Where the track is and how long it is, in ms (0 and 0: the player does not say). `pos` was true at `at`
    /// (ms of wall clock, see wall_ms): a playing track has moved on since.
    pub pos: i64,
    pub len: i64,
    pub at: u64,
}

/// Milliseconds since 1970: the clock the track's position is kept against.
pub fn wall_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

pub static MEDIA: std::sync::Mutex<Option<Media>> = std::sync::Mutex::new(None);

use windows::Media::Control::{GlobalSystemMediaTransportControlsSession as Session, GlobalSystemMediaTransportControlsSessionManager as Manager};

fn choose<T: PartialEq>(current: Option<T>, previous: Option<T>, sessions: impl IntoIterator<Item = T>, playing: impl Fn(&T) -> bool) -> Option<T> {
    if current.as_ref().is_some_and(&playing) {
        return current;
    }
    let mut paused = None;
    for s in sessions {
        if playing(&s) {
            return Some(s);
        }
        if previous.as_ref() == Some(&s) {
            paused = Some(s);
        }
    }
    // Keep the pause button bound to the same player while its session exists.
    paused.or(current)
}

fn displayed_session() -> Option<Session> {
    MEDIA.lock().ok()?.as_ref()?.session.clone()
}

pub(crate) fn preferred_session(manager: &Manager) -> Option<Session> {
    use windows::Media::Control::GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status;
    let sessions = manager.GetSessions().ok();
    let all = sessions.iter().flat_map(|list| (0..list.Size().unwrap_or(0)).filter_map(|i| list.GetAt(i).ok()));
    choose(manager.GetCurrentSession().ok(), displayed_session(), all, |s| {
        s.GetPlaybackInfo().and_then(|i| i.PlaybackStatus()).is_ok_and(|v| v == Status::Playing)
    })
}

/// Windows' media session manager, asked for once and kept: every new one leaves about 5 KB behind, and the Dynamic Island
/// reads the media every 1.5 s. A dead one (the service behind it restarted) is replaced.
fn manager() -> Option<windows::Media::Control::GlobalSystemMediaTransportControlsSessionManager> {
    use windows::Media::Control::GlobalSystemMediaTransportControlsSessionManager as M;
    static KEPT: std::sync::Mutex<Option<M>> = std::sync::Mutex::new(None);
    static MTA: std::sync::Once = std::sync::Once::new();
    // the threads that use it come and go: COM stays up without them
    MTA.call_once(|| unsafe { let _ = windows::Win32::System::Com::CoIncrementMTAUsage(); });
    let mut kept = KEPT.lock().unwrap();
    if kept.as_ref().is_none_or(|m| m.GetSessions().is_err()) {
        *kept = M::RequestAsync().and_then(|a| a.join()).ok();
    }
    kept.clone()
}

fn session() -> Option<Session> {
    preferred_session(&manager()?)
}

pub(crate) fn read_media() {
    use windows::Media::Control::GlobalSystemMediaTransportControlsSessionPlaybackStatus as S;
    let m = session().and_then(|s| {
        let p = s.TryGetMediaPropertiesAsync().ok()?.join().ok()?;
        let playing = s.GetPlaybackInfo().and_then(|i| i.PlaybackStatus()).is_ok_and(|st| st == S::Playing);
        let at = wall_ms();
        let (pos, len) = s
            .GetTimelineProperties()
            .ok()
            .and_then(|t| {
                let (start, end) = (t.StartTime().ok()?.Duration, t.EndTime().ok()?.Duration);
                let mut pos = t.Position().ok()?.Duration - start; // 100 ns units
                if playing {
                    // the player said this a while ago (LastUpdatedTime counts from 1601): the track went on meanwhile
                    let age = (at as i64 + 11_644_473_600_000) * 10_000 - t.LastUpdatedTime().ok()?.UniversalTime;
                    if (0..36_000_000_000).contains(&age) {
                        pos += age;
                    }
                }
                Some((pos.clamp(0, (end - start).max(0)) / 10_000, (end - start).max(0) / 10_000))
            })
            .unwrap_or((0, 0));
        let app_id = s.SourceAppUserModelId().map(|a| a.to_string()).unwrap_or_default();
        Some(Media { session: Some(s), title: p.Title().map(|t| t.to_string()).unwrap_or_default(), artist: p.Artist().map(|t| t.to_string()).unwrap_or_default(), playing, app_id, pos, len, at })
    });
    *MEDIA.lock().unwrap() = m;
}

/// True when an SMTC `SourceAppUserModelId` belongs to the window's executable or AppUserModelID.
pub(crate) fn media_matches_app(app_id: &str, exe_path: &str, win_aumid: &str) -> bool {
    let id = app_id.trim().to_ascii_lowercase();
    if id.is_empty() {
        return false;
    }
    if !win_aumid.is_empty() && win_aumid.eq_ignore_ascii_case(&id) {
        return true;
    }
    let file = exe_path.rsplit(['\\', '/']).next().unwrap_or("").to_ascii_lowercase();
    let stem = file.strip_suffix(".exe").unwrap_or(&file);
    if file.is_empty() || stem.is_empty() {
        return false;
    }
    if id == file || id == stem || id.strip_suffix(".exe") == Some(stem) {
        return true;
    }
    stem.len() >= 3 && id.rsplit_once('!').is_some_and(|(_, app)| app == stem)
}

/// 0 previous, 1 play / pause, 2 next, 3 stop, 4 play, 5 pause.
pub fn media(cmd: u8) {
    if let Some(m) = MEDIA.lock().unwrap().as_mut() {
        match cmd {
            1 => m.playing = !m.playing, // the button follows the click at once
            3 | 5 => m.playing = false,
            4 => m.playing = true,
            _ => {}
        }
    }
    let selected = displayed_session();
    std::thread::spawn(move || {
        unsafe { let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED); }
        if let Some(s) = selected.or_else(session) {
            let _ = match cmd {
                0 => s.TrySkipPreviousAsync().and_then(|a| a.join()),
                2 => s.TrySkipNextAsync().and_then(|a| a.join()),
                3 => s.TryStopAsync().and_then(|a| a.join()),
                4 => s.TryPlayAsync().and_then(|a| a.join()),
                5 => s.TryPauseAsync().and_then(|a| a.join()),
                _ => s.TryTogglePlayPauseAsync().and_then(|a| a.join()),
            };
            std::thread::sleep(std::time::Duration::from_millis(300)); // the player needs a moment to report the new track
        }
        read_media();
    });
}

/// Jumps to this part of the track (0 = its start, 1 = its end), if the player lets us.
pub fn seek(part: f32) {
    let len = {
        let mut m = MEDIA.lock().unwrap();
        let Some(m) = m.as_mut().filter(|m| m.len > 0) else { return };
        (m.pos, m.at) = ((m.len as f32 * part) as i64, wall_ms()); // the line follows the click at once
        m.len
    };
    std::thread::spawn(move || {
        if let Some(s) = session() {
            let start = s.GetTimelineProperties().and_then(|t| t.StartTime()).map_or(0, |t| t.Duration);
            let _ = s.TryChangePlaybackPositionAsync(start + (len as f64 * part as f64) as i64 * 10_000).and_then(|a| a.join());
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
        read_media();
    });
}

// ---- VPN (#340) ----
// The tile is shown only where there is a VPN to switch: Mullvad installed, or a VPN connection set up in Windows.
// Mullvad when it is installed (its own command line client), else the VPN connections set up in Windows (rasdial).
// -1: no VPN to switch, 0 off, 1 on, 2 connecting, -2 not read yet
static VPN: AtomicI8 = AtomicI8::new(-2);
static VPN_BUSY: AtomicBool = AtomicBool::new(false);

fn program_files(rel: &str) -> Option<std::path::PathBuf> {
    let p = std::path::PathBuf::from(std::env::var_os("ProgramFiles")?).join(rel);
    p.is_file().then_some(p)
}

/// Mullvad's command line client, there whenever the app is installed.
fn mullvad() -> Option<std::path::PathBuf> {
    program_files(r"Mullvad VPN\resources\mullvad.exe")
}

fn mullvad_window() -> Option<std::path::PathBuf> {
    program_files(r"Mullvad VPN\Mullvad VPN.exe")
}

/// Mullvad's window, for the tile's corner button. Its service is started first when `close_mullvad` had stopped it: the
/// window waits for it by itself.
pub fn vpn_app() -> Option<std::path::PathBuf> {
    let p = mullvad_window()?;
    if !running(MULLVAD_DAEMON) {
        std::thread::spawn(|| quiet(&system32("net.exe"), &["start", MULLVAD_SERVICE]));
    }
    Some(p)
}

const MULLVAD_SERVICE: &str = "MullvadVPN";
const MULLVAD_DAEMON: &str = "mullvad-daemon.exe";
/// Mullvad still runs (its window's processes or its service) while the VPN is off: the tile offers to close it.
static VPN_LEFT: AtomicBool = AtomicBool::new(false);

pub fn vpn_left_open() -> bool {
    VPN_LEFT.load(Relaxed) && VPN.load(Relaxed) == 0 && !VPN_BUSY.load(Relaxed)
}

/// Stopping the service is safe: the tunnel is down for good ("Disconnecting" and "Blocked" are not) and lockdown mode is
/// off. With lockdown on, Mullvad keeps the internet blocked while disconnected, and only its service can lift that.
fn may_stop_mullvad(status: &str, lockdown: &str) -> bool {
    let first = status.trim_start().lines().next().unwrap_or("").trim().to_lowercase();
    first == "disconnected" && lockdown.trim_end().to_lowercase().ends_with(": off")
}

/// Ends everything Mullvad runs once the VPN is off: the window and its child processes, then the service (about 450 MB
/// together). The bar is elevated, so it may stop the service; the tile and its corner button start it again.
fn close_mullvad(cli: &std::path::Path) {
    if running(MULLVAD_DAEMON) {
        // `disconnect` returns before the tunnel is down
        let off = (0..20).any(|_| {
            let ok = may_stop_mullvad(&quiet(cli, &["status"]).unwrap_or_default(), &quiet(cli, &["lockdown-mode", "get"]).unwrap_or_default());
            if !ok {
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
            ok
        });
        if !off {
            return; // still up, blocked or locked down: leave all of it alone
        }
    }
    if let Some(w) = mullvad_window() {
        winrust_common::proc::kill_exe(&w);
    }
    if running(MULLVAD_DAEMON) {
        quiet(&system32("net.exe"), &["stop", MULLVAD_SERVICE]); // returns once it has stopped
    }
}

/// The tile's cross: closes Mullvad when the VPN was switched off elsewhere (in its own window) or never used.
pub fn quit_vpn() {
    let Some(m) = mullvad() else { return };
    if VPN_BUSY.swap(true, Relaxed) {
        return;
    }
    std::thread::spawn(move || {
        close_mullvad(&m);
        read_vpn();
        VPN_BUSY.store(false, Relaxed);
    });
}

fn system32(exe: &str) -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into())).join("System32").join(exe)
}

/// Runs a console program without a window and returns what it printed.
fn quiet(exe: &std::path::Path, args: &[&str]) -> Option<String> {
    use std::os::windows::process::CommandExt;
    let o = std::process::Command::new(exe).args(args).creation_flags(0x0800_0000).output().ok()?;
    Some(String::from_utf8_lossy(&o.stdout).into_owned())
}

/// `mullvad status`: "Connected to se-got-wg-001…", "Connecting…", "Disconnected", "Blocked…".
pub fn mullvad_state(out: &str) -> i8 {
    let s = out.trim_start().to_lowercase();
    if s.starts_with("connected") {
        1
    } else if s.starts_with("connecting") || s.starts_with("reconnecting") {
        2
    } else {
        0
    }
}

/// The VPN connections set up in Windows: the [sections] of the user's and the machine's phone books.
fn ras_entries() -> Vec<String> {
    let books = [std::env::var_os("APPDATA"), std::env::var_os("ProgramData")];
    let mut out: Vec<String> = vec![];
    for b in books.into_iter().flatten() {
        let p = std::path::PathBuf::from(b).join(r"Microsoft\Network\Connections\Pbk\rasphone.pbk");
        for l in std::fs::read_to_string(p).unwrap_or_default().lines() {
            if let Some(n) = l.trim().strip_prefix('[').and_then(|l| l.strip_suffix(']')).filter(|n| !n.is_empty()) {
                if !out.iter().any(|o| o == n) {
                    out.push(n.to_string());
                }
            }
        }
    }
    out
}

fn rasdial() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into())).join(r"System32\rasdial.exe")
}

/// The names of Windows' VPN connections that are up. Asked of rasapi32, not read from `rasdial`'s text: that comes in
/// the console's code page, so a name with an accent never matched the phone book's (UTF-8). The DLL is loaded on first
/// use only, never at the bar's start: a PC with Mullvad or no VPN set up does not load it at all.
fn ras_up() -> Vec<String> {
    use windows_sys::Win32::NetworkManagement::Rras::RASCONNW;
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
    type EnumConnections = unsafe extern "system" fn(*mut RASCONNW, *mut u32, *mut u32) -> u32;
    static ENUM: std::sync::OnceLock<Option<EnumConnections>> = std::sync::OnceLock::new();
    let found = ENUM.get_or_init(|| {
        let dll: Vec<u16> = "rasapi32.dll".encode_utf16().chain([0]).collect();
        // SAFETY: a system DLL by name, from System32 only; the pointer is RasEnumConnectionsW's, whose signature this is.
        unsafe {
            let m = LoadLibraryExW(dll.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
            if m.is_null() {
                return None;
            }
            GetProcAddress(m, c"RasEnumConnectionsW".as_ptr().cast()).map(|p| std::mem::transmute::<unsafe extern "system" fn() -> isize, EnumConnections>(p))
        }
    });
    let Some(enum_connections) = *found else { return vec![] };
    let size = std::mem::size_of::<RASCONNW>() as u32;
    let mut v = vec![RASCONNW::default(); 2];
    loop {
        v[0].dwSize = size; // the API reads the size from the first entry only
        let (mut bytes, mut n) = (size * v.len() as u32, 0u32);
        // SAFETY: `bytes` is the size of `v` in bytes; the call writes at most that many and `n` entries.
        let r = unsafe { enum_connections(v.as_mut_ptr(), &mut bytes, &mut n) };
        const ERROR_BUFFER_TOO_SMALL: u32 = 603;
        if r == ERROR_BUFFER_TOO_SMALL && (bytes / size) as usize > v.len() {
            v.resize((bytes / size) as usize, RASCONNW::default());
            continue;
        }
        if r != 0 {
            return vec![];
        }
        return v[..(n as usize).min(v.len())].iter().map(|c| String::from_utf16_lossy(&c.szEntryName[..c.szEntryName.iter().position(|&ch| ch == 0).unwrap_or(c.szEntryName.len())])).collect();
    }
}

fn read_vpn() {
    let v = match mullvad() {
        Some(m) => {
            let daemon = running(MULLVAD_DAEMON);
            VPN_LEFT.store(daemon || running("Mullvad VPN.exe"), Relaxed);
            // without its service the client has nothing to ask: off
            if daemon { quiet(&m, &["status"]).map_or(-1, |o| mullvad_state(&o)) } else { 0 }
        }
        None => {
            let e = ras_entries();
            if e.is_empty() { -1 } else { ras_up().iter().any(|n| e.contains(n)) as i8 }
        }
    };
    VPN.store(v, Relaxed);
}

/// The VPN is on (or connecting); None when there is none to switch.
pub fn vpn() -> Option<bool> {
    match VPN.load(Relaxed) {
        0 => Some(false),
        1 | 2 => Some(true),
        _ => None,
    }
}

/// A VPN the tile can switch is there (read by `refresh`; hidden until then).
pub fn has_vpn() -> bool {
    VPN.load(Relaxed) >= 0
}

pub fn vpn_connecting() -> bool {
    VPN.load(Relaxed) == 2
}

/// Connects or disconnects in a thread, then follows the state for a while. False: no VPN to switch (open Settings).
pub fn toggle_vpn() -> bool {
    let on = VPN.load(Relaxed) > 0;
    let m = mullvad();
    let entries = ras_entries();
    if m.is_none() && entries.is_empty() {
        return false;
    }
    if VPN_BUSY.swap(true, Relaxed) {
        return true;
    }
    VPN.store(if on { 0 } else { 2 }, Relaxed); // the tile answers at once
    std::thread::spawn(move || {
        match &m {
            Some(m) if on => {
                quiet(m, &["disconnect"]);
                close_mullvad(m); // not needed any more: nothing of it stays in memory
            }
            Some(m) => {
                if !running(MULLVAD_DAEMON) {
                    quiet(&system32("net.exe"), &["start", MULLVAD_SERVICE]);
                    // started is not ready yet: the client fails until the service answers
                    for _ in 0..40 {
                        if quiet(m, &["status"]).is_some_and(|o| !o.trim().is_empty()) {
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(250));
                    }
                }
                quiet(m, &["connect"]);
            }
            None => {
                match ras_up().iter().find(|n| entries.contains(n)) {
                    Some(name) => _ = quiet(&rasdial(), &[name, "/disconnect"]),
                    None => _ = quiet(&rasdial(), &[&entries[0]]), // with the credentials Windows saved for it
                }
            }
        }
        // Mullvad answers before the tunnel is up: watch it settle
        for _ in 0..15 {
            read_vpn();
            if VPN.load(Relaxed) != 2 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
        VPN_BUSY.store(false, Relaxed);
    });
    true
}

#[cfg(test)]
mod tests {
    #[test]
    fn media_session_matches_app_by_exe_or_aumid() {
        use super::media_matches_app;
        assert!(media_matches_app("Spotify.exe", r"C:\Users\u\AppData\Roaming\Spotify\Spotify.exe", ""));
        assert!(media_matches_app("Chrome", r"C:\Program Files\Google\Chrome\Application\chrome.exe", ""));
        assert!(media_matches_app("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify", r"C:\Windows\System32\ApplicationFrameHost.exe", "spotifyab.spotifymusic_zpdnekdrzrea0!spotify"));
        assert!(media_matches_app("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify", r"C:\Program Files\Spotify\Spotify.exe", ""));
        assert!(!media_matches_app("Spotify.exe", r"C:\Users\u\AppData\Local\Programs\Microsoft VS Code\Code.exe", ""));
        assert!(!media_matches_app("", r"C:\Program Files\Spotify\Spotify.exe", ""));
    }

    #[test]
    fn prefer_playing_session_and_keep_it_when_paused() {
        use super::choose;
        assert_eq!(choose(Some(1), None, [1, 2], |s| *s == 2), Some(2));
        assert_eq!(choose(Some(1), Some(2), [2, 1], |_| true), Some(1));
        assert_eq!(choose(Some(1), Some(2), [1, 2], |_| false), Some(2));
        assert_eq!(choose(Some(1), Some(2), [1], |_| false), Some(1));
        assert_eq!(choose(None, None, [2], |_| true), Some(2));
    }

    #[test]
    fn night_light_blob_round_trip() {
        let mut off = vec![0x43, 0x42, 0x01, 0x00, 0x0A, 0x02, 0x01, 0x00, 0x2A, 0x06, 0x10, 0x20, 0x30, 0x40, 0x50, 0x00, 0x2A, 0x2B, 0x0E, 0x10, 0x43, 0x42, 0x01, 0x00, 0xD0, 0x0A, 0x02, 0xC6, 0x14, 0x00, 0x00];
        off[18] = 0x13;
        assert_eq!(super::night_light_of(&off), Some(false));
        let on = super::night_light_blob(&off, true).unwrap();
        assert_eq!((super::night_light_of(&on), on.len(), &on[23..25], on[10]), (Some(true), off.len() + 2, &[0x10u8, 0x00][..], 0x11));
        assert!(super::night_light_blob(&on, true).is_none()); // already on
        let back = super::night_light_blob(&on, false).unwrap();
        assert_eq!((super::night_light_of(&back), back.len(), back[11]), (Some(false), off.len(), 0x20)); // the counter moved on: [10] is 0x12
        assert_eq!(back[10], 0x12);
        assert_eq!(super::night_light_of(&[0u8; 5]), None);
    }

    #[test]
    fn radio_capability_rules_hide_absent_hardware_only() {
        use super::{airplane_available, bluetooth_available, hotspot_available, wifi_available};
        // Desktop PC without Wi-Fi or Bluetooth hardware: hide all three.
        assert!(!wifi_available(Some(false), -1));
        assert!(!wifi_available(Some(false), -2));
        assert!(!bluetooth_available(-1));
        assert!(!airplane_available(-1));
        assert!(!hotspot_available(false, false, -1));
        // Laptop with Wi-Fi / Bluetooth turned off (0) or on (1): keep tiles visible.
        assert!(wifi_available(Some(true), 0));
        assert!(wifi_available(Some(true), -1));
        assert!(wifi_available(Some(false), 0)); // WlanSvc stopped, WinRT still reports Wi-Fi radio
        assert!(bluetooth_available(0));
        assert!(bluetooth_available(1));
        assert!(airplane_available(0));
        assert!(airplane_available(1));
        assert!(hotspot_available(true, false, -1));
        assert!(hotspot_available(false, true, -1));
        assert!(hotspot_available(false, false, 0));
        // Unread initial state defaults to visible so nothing flashes away before probing.
        assert!(wifi_available(None, -2));
        assert!(bluetooth_available(-2));
        assert!(airplane_available(-2));
    }

    #[test]
    fn vpn_states_are_read_from_the_clients() {
        use super::mullvad_state;
        assert_eq!(mullvad_state("Connected to se-got-wg-001 in Gothenburg, Sweden\n"), 1);
        assert_eq!(mullvad_state("Connecting to se-got-wg-001...\n"), 2);
        assert_eq!(mullvad_state("Reconnecting to se-got-wg-001...\n"), 2);
        assert_eq!(mullvad_state("Disconnected\n"), 0);
        assert_eq!(mullvad_state("Blocked: no relays\n"), 0);
    }

    #[test]
    fn mullvad_is_closed_only_once_the_tunnel_is_down_and_nothing_blocks() {
        use super::may_stop_mullvad as may;
        assert!(may("Disconnected\n", "Block traffic when the VPN is disconnected: off\n"));
        assert!(!may("Disconnected\n", "Block traffic when the VPN is disconnected: on\n"), "lockdown keeps the internet blocked");
        assert!(!may("Disconnecting...\n", "Block traffic when the VPN is disconnected: off\n"));
        assert!(!may("Blocked: no relays\n", "Block traffic when the VPN is disconnected: off\n"));
        assert!(!may("", ""), "no answer: leave it alone");
    }

    #[test]
    fn windows_vpn_connections_are_listed() {
        // nothing is connected on a test machine; the list is read (the DLL loads, the buffer is sized) without failing,
        // twice, as the tile does
        assert!(super::ras_up().iter().all(|n| !n.is_empty()));
        assert!(super::ras_up().iter().all(|n| !n.is_empty()));
    }
}
