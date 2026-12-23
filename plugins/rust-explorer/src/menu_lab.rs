//! By-hand measurements of Windows' own long menu (ignored tests, they need the real shell and its add-ons).
//! `cargo test --release -p rust-explorer menu_lab -- --ignored --nocapture --test-threads 1`

use super::*;
use std::time::Instant;
use windows::{core::*, Win32::{System::Com::*, UI::{Shell::{CMF_NORMAL, IContextMenu, IShellExtInit}, WindowsAndMessaging::{CreatePopupMenu, DestroyMenu, GetMenuItemCount}}}};

fn lab_files(n: usize) -> (PathBuf, PathBuf, Vec<PathBuf>) {
    let d = env::temp_dir().join(format!("rx-menu-lab-{}", std::process::id()));
    let dir = d.join("folder");
    fs::create_dir_all(&dir).unwrap();
    let files: Vec<PathBuf> = (1..=n).map(|i| d.join(format!("rxlab {i}.txt"))).collect();
    for f in &files { fs::write(f, "x").unwrap(); }
    (d, dir, files)
}

fn ms(t: Instant) -> f64 { t.elapsed().as_secs_f64() * 1000.0 }

fn on_menu_thread<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::spawn(move || { sh::init(); let r = f(); unsafe { windows::Win32::System::Ole::OleUninitialize() }; r }).join().unwrap()
}

/// How long the parts of `sh::show` take before the menu is there: finding the files, then asking the add-ons.
#[test]
#[ignore]
fn how_long_the_long_menu_takes() {
    let (d, dir, files) = lab_files(2000);
    for round in 1..=2 {
        for paths in [vec![dir.clone()], files[..1].to_vec(), files[..100].to_vec(), files.clone()] {
            let what = format!("{} {}", paths.len(), if paths[0] == dir { "folder" } else { "files" });
            let line = on_menu_thread(move || unsafe {
                let t = Instant::now();
                let cm: IContextMenu = sh::lab_ui(&paths);
                let found = ms(t);
                let menu = CreatePopupMenu().unwrap();
                let t = Instant::now();
                let r = cm.QueryContextMenu(menu, 0, 1, 0x7FFF, CMF_NORMAL);
                let asked = ms(t);
                let n = GetMenuItemCount(Some(menu));
                let _ = DestroyMenu(menu);
                format!("found {found:7.1} ms, asked {asked:7.1} ms, {n} rows, {r:?}")
            });
            println!("round {round} {what:10} {line}");
        }
    }
    let _ = fs::remove_dir_all(d);
}

/// Every registered add-on alone, in the order Windows lists them.
#[test]
#[ignore]
fn how_long_each_add_on_takes() {
    let (d, dir, files) = lab_files(1);
    for (kind, path) in [("*", files[0].clone()), ("AllFilesystemObjects", files[0].clone()), ("Directory", dir.clone()), ("Folder", dir)] {
        let root = format!(r"HKCR\{kind}\shellex\ContextMenuHandlers");
        for name in winrust_common::reg::subkeys(&root) {
            let id = if name.starts_with('{') { name.clone() } else { winrust_common::reg::get_text(&format!(r"{root}\{name}"), "").unwrap_or_default() };
            let path = path.clone();
            let line = on_menu_thread(move || unsafe {
                let Ok(clsid) = CLSIDFromString(&HSTRING::from(id.as_str())) else { return "no class id".into() };
                let t = Instant::now();
                let ext: std::result::Result<IShellExtInit, _> = CoCreateInstance(&clsid, None, CLSCTX_INPROC_SERVER);
                let load = ms(t);
                let ext = match ext { Ok(e) => e, Err(e) => return format!("load {load:.1} ms: {e}") };
                let data = sh::data_object_for(ptr::null_mut(), std::slice::from_ref(&path)).unwrap();
                let t = Instant::now();
                let r = ext.Initialize(None, &data, None);
                let init = ms(t);
                let Ok(cm) = ext.cast::<IContextMenu>() else { return format!("load {load:.1}, init {init:.1}: no menu") };
                let menu = CreatePopupMenu().unwrap();
                let t = Instant::now();
                let q = cm.QueryContextMenu(menu, 0, 1, 0x7FFF, CMF_NORMAL);
                let query = ms(t);
                let n = GetMenuItemCount(Some(menu));
                let _ = DestroyMenu(menu);
                format!("load {load:7.1}, init {init:7.1} ({}), query {query:7.1} ms, {n} rows, {q:?}", r.is_ok())
            });
            println!("{kind:22} {name:40} {line}");
        }
    }
    let _ = fs::remove_dir_all(d);
}
