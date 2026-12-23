//! "Send to" of the short menu: what lies in the user's SendTo folder, then the drives Windows lists below it. The folder is
//! read when the submenu opens, so the menu itself shows at once. Running an entry = dropping the files on it (sh::send_to).
#![allow(unsafe_op_in_unsafe_fn)]

use super::*;
use windows_sys::Win32::Graphics::Gdi::{DeleteObject, HBITMAP};

const BASE: u32 = 0x9200;
const MAX: usize = 0x100;

struct Target { path: PathBuf, name: String, icon: i32 } // icon: in the system image list, -1 = none

struct Open { sub: HMENU, filled: bool, targets: Vec<PathBuf>, icons: Vec<HBITMAP> }

thread_local! { static OPEN: RefCell<Option<Open>> = const { RefCell::new(None) }; }

fn label() -> &'static str { t!("Отправить", "Send to", ja: "送る", pt: "Enviar para", zh: "发送到", cs: "Odeslat", es: "Enviar a", de: "Senden an", fr: "Envoyer vers", tr: "Gönder", tw: "傳送到", ko: "보내기") }

/// The submenu, still empty. `close` has to follow once the menu is gone.
pub(super) unsafe fn append_submenu(m: HMENU) {
    let sub = CreatePopupMenu();
    menu::submenu(m, "\u{E724}", label(), sub);
    OPEN.set(Some(Open { sub, filled: false, targets: vec![], icons: vec![] }));
}

/// WM_INITMENUPOPUP: fills the submenu the first time it opens. false: `m` is another menu.
pub(super) unsafe fn opening(m: HMENU) -> bool {
    match OPEN.with_borrow_mut(|o| o.as_mut().filter(|o| o.sub == m).map(|o| std::mem::replace(&mut o.filled, true))) {
        None => return false,
        Some(true) => return true,
        Some(false) => {}
    }
    let mut found = sh::known_dir(&windows::Win32::UI::Shell::FOLDERID_SendTo).map_or(vec![], |d| in_folder(&d));
    let files = found.len();
    found.extend(ui::drives_to_send_to().into_iter().map(|(root, name, icon)| Target { path: root.into(), name, icon }));
    found.truncate(MAX);
    let mut icons = vec![];
    for (i, t) in found.iter().enumerate() {
        if i == files && i > 0 { menu::sep(m); }
        let icon = ImageList_GetIcon(ui::small_icons(), t.icon, 0);
        let bitmap = openwith::hicon_bitmap(icon);
        if !icon.is_null() { DestroyIcon(icon); }
        let id = BASE as usize + i;
        if bitmap.is_null() { menu::item(m, id, "\u{E8A5}", &t.name, false); } else { menu::item_icon(m, id, &t.name, bitmap); icons.push(bitmap); }
    }
    if found.is_empty() { menu::item_off(m, 0, "", t!("(пусто)", "(empty)", ja: "(なし)", pt: "(vazio)", zh: "(空)", cs: "(prázdné)", es: "(vacío)", de: "(leer)", fr: "(vide)", tr: "(boş)", tw: "(空白)", ko: "(비어 있음)")); }
    OPEN.with_borrow_mut(|o| if let Some(o) = o { o.targets = found.into_iter().map(|t| t.path).collect(); o.icons = icons; });
    true
}

/// The menu is gone: what was picked in "Send to", if anything was.
pub(super) fn close(id: u32) -> Option<PathBuf> {
    let o = OPEN.take()?;
    for b in o.icons { unsafe { DeleteObject(b as _); } }
    o.targets.into_iter().nth(id.checked_sub(BASE)? as usize)
}

/// Windows' ZIP entry stays out, there is "Compress to ZIP" (as in the long menu, see sh::strip_system_zip).
fn listed(name: &str, attributes: u32) -> bool {
    attributes & FILE_ATTRIBUTE_HIDDEN == 0 && !has_ext(Path::new(name), &["zfsendtotarget"])
}

const FILE_ATTRIBUTE_HIDDEN: u32 = 2;

fn has_ext(p: &Path, any: &[&str]) -> bool { p.extension().is_some_and(|e| any.iter().any(|x| e.eq_ignore_ascii_case(x))) }

/// The entries of the folder with the names and icons Windows gives them, by name.
fn in_folder(dir: &Path) -> Vec<Target> {
    let mut v: Vec<Target> = fs::read_dir(dir).into_iter().flatten().flatten()
        .filter(|e| listed(&e.file_name().to_string_lossy(), e.metadata().map_or(0, |m| m.file_attributes())))
        .map(|e| {
            let path = e.path();
            let mut fi: SHFILEINFOW = unsafe { std::mem::zeroed() };
            let ok = unsafe { SHGetFileInfoW(w(&path.to_string_lossy()).as_ptr(), 0, &mut fi, size_of::<SHFILEINFOW>() as u32, SHGFI_DISPLAYNAME | SHGFI_SYSICONINDEX | SHGFI_SMALLICON) } != 0;
            let mut name = if ok { wstr(fi.szDisplayName.as_ptr()) } else { String::new() };
            if name.is_empty() { name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned(); }
            Target { path, name, icon: if ok { fi.iIcon } else { -1 } }
        })
        .collect();
    v.sort_by_cached_key(|t| listing::name_key(&t.name));
    v
}

/// Files may be copied by sending them there, which Ctrl+Z cannot take back. A program only opens them; a shortcut on the desktop
/// and a mail leave them alone. What is not known counts as a change.
fn changes_files(target: &Path) -> bool {
    if has_ext(target, &["lnk"]) { return link_target(target).is_none_or(|t| t.is_dir()); }
    !has_ext(target, &["desklink", "mapimail", "exe", "com", "bat", "cmd"]) || target.is_dir()
}

pub(super) fn send(h: HWND, target: PathBuf, paths: &[PathBuf]) {
    if changes_files(&target) { record_unsupported(); }
    sh::send_to(h, target, paths.to_vec());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_folder_is_listed_without_hidden_files_and_windows_own_zip() {
        let d = env::temp_dir().join(format!("rx-sendto-{}", std::process::id()));
        fs::create_dir_all(d.join("Folder 10")).unwrap();
        for f in ["Folder 9.txt", "a.DeskLink", "Zip.ZFSendToTarget", "desktop.ini"] { fs::write(d.join(f), "").unwrap(); }
        unsafe { windows_sys::Win32::Storage::FileSystem::SetFileAttributesW(w(&d.join("desktop.ini").to_string_lossy()).as_ptr(), FILE_ATTRIBUTE_HIDDEN) };
        let files: Vec<String> = in_folder(&d).iter().map(|t| t.path.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(files, ["a.DeskLink", "Folder 9.txt", "Folder 10"], "by name, numbers as numbers");
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn only_what_can_change_files_ends_the_undo_history() {
        for (f, changes) in [("Mail Recipient.MAPIMail", false), ("Desktop (create shortcut).DeskLink", false), (r"C:\tools\x.exe", false), ("Documents.mydocs", true), (r"F:\", true), ("missing.lnk", true)] {
            assert_eq!(changes_files(Path::new(f)), changes, "{f}");
        }
        let d = env::temp_dir().join(format!("rx-sendto-links-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        sh::init();
        let program = sh::create_shortcut(&env::current_exe().unwrap(), &d).unwrap();
        let folder = sh::create_shortcut(&d, &d).unwrap();
        assert!(!changes_files(&program));
        assert!(changes_files(&folder), "the files are copied into it");
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn a_pick_is_the_entry_that_was_shown_at_its_place() {
        let open = |n: usize| OPEN.set(Some(Open { sub: ptr::null_mut(), filled: true, targets: (0..n).map(|i| format!("{i}").into()).collect(), icons: vec![] }));
        open(3);
        assert_eq!(close(BASE + 2), Some("2".into()));
        assert_eq!(close(BASE + 2), None, "the menu is gone");
        open(3);
        assert_eq!(close(BASE + 3), None);
        open(3);
        assert_eq!(close(MENU_OPEN), None);
        assert!(!share::is_share_id(BASE) && share::is_share_id(BASE - 1));
    }
}
