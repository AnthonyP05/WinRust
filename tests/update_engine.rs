#[allow(dead_code)]
#[path = "../src/update/manifest.rs"]
mod manifest;
#[allow(dead_code)]
#[path = "../src/update/placed.rs"]
mod placed;
#[allow(dead_code)]
#[path = "../src/update/swap.rs"]
mod swap;
#[allow(dead_code)]
#[path = "../src/update/engine.rs"]
mod engine;

use ed25519_dalek::{Signer, SigningKey};
use engine::{ReleaseConfig, ReleaseTransport, check_release, combine_outcomes, available_version, needs_update};
use manifest::{hex, sha256_hex};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};

struct FakeTransport {
    files: HashMap<String, Vec<u8>>,
}

impl ReleaseTransport for FakeTransport {
    fn fetch(&self, url: &str, dst: &Path) -> Result<(), String> {
        let bytes = self.files.get(url).ok_or_else(|| format!("missing mock url: {url}"))?;
        fs::write(dst, bytes).map_err(|e| e.to_string())
    }
}

fn temp_root(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("winrust-engine-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn build_release(base: &str, version: &str, assets: &[(&str, &[u8])]) -> (FakeTransport, String) {
    let key = SigningKey::from_bytes(&[11; 32]);
    let mut manifest_text = format!("winrust-manifest 1\nversion {version}\n");
    let mut files = HashMap::new();
    for &(name, body) in assets {
        manifest_text.push_str(&format!("{} {name}\n", sha256_hex(body)));
        files.insert(format!("{base}/download/{version}/{}", name.replace(' ', ".")), body.to_vec());
    }
    let sig = hex(&key.sign(manifest_text.as_bytes()).to_bytes());
    files.insert(format!("{base}/latest/download/manifest.txt"), manifest_text.into_bytes());
    files.insert(format!("{base}/latest/download/manifest.sig"), sig.into_bytes());
    (FakeTransport { files }, hex(key.verifying_key().as_bytes()))
}

fn copy_place(src: &Path, dst: &Path) -> Result<(), String> {
    fs::copy(src, dst).map(|_| ()).map_err(|e| e.to_string())
}

#[test]
fn swaps_outdated_exe_installs_companion_and_records_version() {
    let root = temp_root("ok");
    let (work, home, bar) = (root.join("work"), root.join("home"), root.join("topbar"));
    fs::create_dir_all(&work).unwrap();
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&bar).unwrap();
    fs::write(home.join("version.txt"), "v0.8.6").unwrap();
    fs::write(bar.join("topbar.exe"), b"old-topbar").unwrap();

    let base = "https://example.test/releases";
    let (transport, pubkey) = build_release(base, "v0.8.7", &[
        ("topbar.exe", b"new-topbar"),
        ("oxid-settings.exe", b"new-oxid"),
        ("purge.exe", b"not-installed"),
    ]);
    let resolve = |name: &str| match name {
        "topbar.exe" | "oxid-settings.exe" => vec![bar.join(name)],
        "purge.exe" => vec![root.join("purge").join(name)],
        _ => vec![],
    };

    let cfg = ReleaseConfig { base, work: &work, home: &home, running_own: None, key: &pubkey, approved: None };
    let msg = check_release(&cfg, &transport, &resolve, &copy_place).unwrap();
    assert!(msg.contains("topbar.exe") && msg.contains("oxid-settings.exe"));
    assert!(!msg.contains("purge.exe"));
    assert_eq!(fs::read(bar.join("topbar.exe")).unwrap(), b"new-topbar");
    assert_eq!(fs::read(bar.join("oxid-settings.exe")).unwrap(), b"new-oxid");
    assert!(!root.join("purge").join("purge.exe").exists());
    assert_eq!(fs::read_to_string(home.join("version.txt")).unwrap(), "v0.8.7");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn refuses_rollback_and_hash_mismatch_without_advancing_version_marker() {
    let root = temp_root("guards");
    let (work, home, bar) = (root.join("work"), root.join("home"), root.join("topbar"));
    fs::create_dir_all(&work).unwrap();
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&bar).unwrap();
    fs::write(home.join("version.txt"), "v0.8.7").unwrap();
    fs::write(bar.join("topbar.exe"), b"current").unwrap();

    let base = "https://example.test/releases";
    let (old_transport, pubkey) = build_release(base, "v0.8.6", &[("topbar.exe", b"downgrade")]);
    let resolve = |name: &str| if name == "topbar.exe" { vec![bar.join(name)] } else { vec![] };
    let cfg = ReleaseConfig { base, work: &work, home: &home, running_own: None, key: &pubkey, approved: None };
    assert!(check_release(&cfg, &old_transport, &resolve, &copy_place).is_err());
    assert_eq!(fs::read(bar.join("topbar.exe")).unwrap(), b"current");

    // Tampered asset fails SHA-256 check and must not advance version.txt
    let (mut bad_transport, pubkey) = build_release(base, "v0.8.8", &[("topbar.exe", b"good")]);
    bad_transport.files.insert(format!("{base}/download/v0.8.8/topbar.exe"), b"tampered".to_vec());
    let cfg = ReleaseConfig { base, work: &work, home: &home, running_own: None, key: &pubkey, approved: None };
    assert!(check_release(&cfg, &bad_transport, &resolve, &copy_place).is_err());
    assert_eq!(fs::read(bar.join("topbar.exe")).unwrap(), b"current");
    assert_eq!(fs::read_to_string(home.join("version.txt")).unwrap(), "v0.8.7");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn available_version_only_reports_strictly_newer_releases() {
    let root = temp_root("vercheck");
    let base = "https://example.test/releases";
    let (transport, pubkey) = build_release(base, "v0.8.8", &[]);
    assert_eq!(available_version(base, &root, &pubkey, "v0.8.7", &transport).unwrap().as_deref(), Some("v0.8.8"));
    assert_eq!(available_version(base, &root, &pubkey, "v0.8.8", &transport).unwrap(), None);
    assert_eq!(available_version(base, &root, &pubkey, "v0.8.9", &transport).unwrap(), None);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn unreadable_target_returns_error_and_does_not_advance_version_marker() {
    let root = temp_root("readerr");
    let (work, home, bar) = (root.join("work"), root.join("home"), root.join("topbar"));
    fs::create_dir_all(&work).unwrap();
    fs::create_dir_all(&home).unwrap();
    // A directory at the target path triggers a non-NotFound read error in fs::read
    fs::create_dir_all(bar.join("topbar.exe")).unwrap();
    fs::write(home.join("version.txt"), "v0.8.7").unwrap();

    assert!(needs_update("topbar.exe", &bar.join("topbar.exe"), &sha256_hex(b"new")).is_err());

    let base = "https://example.test/releases";
    let (transport, pubkey) = build_release(base, "v0.8.8", &[("topbar.exe", b"new")]);
    let resolve = |name: &str| if name == "topbar.exe" { vec![bar.join(name)] } else { vec![] };
    let cfg = ReleaseConfig { base, work: &work, home: &home, running_own: None, key: &pubkey, approved: None };
    assert!(check_release(&cfg, &transport, &resolve, &copy_place).is_err());
    assert_eq!(fs::read_to_string(home.join("version.txt")).unwrap(), "v0.8.7");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn combine_outcomes_preserves_stage1_message_and_surfaces_stage2_errors() {
    assert_eq!(combine_outcomes(Ok("v0.8.8: updated WinRust.exe".into()), Ok(String::new())), Ok("v0.8.8: updated WinRust.exe".into()));
    assert_eq!(combine_outcomes(Ok("v0.8.8: updated WinRust.exe".into()), Ok("v0.8.8: updated topbar.exe".into())), Ok("v0.8.8: updated WinRust.exe; v0.8.8: updated topbar.exe".into()));
    assert_eq!(combine_outcomes(Ok(String::new()), Ok("v0.8.8: updated topbar.exe".into())), Ok("v0.8.8: updated topbar.exe".into()));
    assert_eq!(combine_outcomes(Ok("v0.8.8: updated WinRust.exe".into()), Err("topbar.exe: busy".into())), Err("v0.8.8: updated WinRust.exe; topbar.exe: busy".into()));
    assert_eq!(combine_outcomes(Err("curl failed".into()), Ok(String::new())), Err("curl failed".into()));
}

#[test]
fn manual_check_requires_consent_and_pins_the_version() {
    let work = temp_root("manual");
    let base = "https://example.test/releases";
    let (transport, key) = build_release(base, "v0.8.8", &[]);
    let check = |current| engine::available_version(base, &work, &key, current, &transport);
    let never = |_: &str| -> Result<String, String> { panic!("unexpected installation") };
    assert!(engine::manual_update(check("v0.8.7"), |_| false, never).unwrap().is_none());
    assert!(engine::manual_update(check("v0.8.8"), |_| panic!(), never).unwrap().is_none());
    assert!(engine::manual_update(Err("offline".into()), |_| panic!(), never).is_err());
    assert_eq!(engine::manual_update(check("v0.8.7"), |_| true, |v| Ok(v.into())).unwrap().as_deref(), Some("v0.8.8"));
    let cfg = ReleaseConfig { base, work: &work, home: &work, running_own: None, key: &key, approved: Some("v0.8.9") };
    assert!(check_release(&cfg, &transport, &|_| panic!(), &copy_place).is_err());
    assert!(!work.join("version.txt").exists());
    fs::remove_dir_all(work).unwrap();
}

// ---------- carry_along: the programs an installed WinRust.exe carries ----------

/// A PC in a folder: Program Files\WinRust, the taskbar's folder, and what the installed WinRust.exe carries.
struct Pc {
    root: PathBuf,
}

impl Pc {
    fn new(tag: &str) -> Self {
        let root = temp_root(tag);
        for d in ["work", "WinRust", "topbar", "staged"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        Self { root }
    }
    fn home(&self) -> PathBuf {
        self.root.join("WinRust")
    }
    fn targets(&self, name: &str) -> Vec<PathBuf> {
        match name {
            "topbar.exe" | "reshell.exe" | "oxid-settings.exe" => vec![self.root.join("topbar").join(name)],
            _ => vec![],
        }
    }
    fn marker(&self, name: &str, text: &str) {
        fs::write(self.home().join(name), text).unwrap();
    }
    fn installed(&self, name: &str) -> String {
        fs::read_to_string(self.root.join("topbar").join(name)).unwrap()
    }
    /// `install` or `update` by hand from a launcher of `version`: the program and version.txt (`enable`).
    fn by_hand(&self, version: &str, name: &str, build: &str) {
        fs::write(self.root.join("staged").join(name), build).unwrap();
        copy_place(&self.root.join("staged").join(name), &self.targets(name)[0]).unwrap();
        placed::note_unpacked(&self.home(), version, &self.root.join("staged"), &[name], &|n| self.targets(n)).unwrap();
        self.marker("version.txt", version);
    }
    /// A program put there by a WinRust that kept no records.
    fn unrecorded(&self, name: &str, build: &str) {
        fs::write(&self.targets(name)[0], build).unwrap();
    }
    fn records(&self) -> String {
        fs::read_to_string(self.home().join("placed.txt")).unwrap_or_default()
    }
    /// The scheduled task's pass with an installed WinRust.exe of `version`.
    fn pass(&self, version: &str, carried: &[(&str, &[u8])]) -> Result<Option<String>, String> {
        engine::carry_along(version, carried, &self.home(), &self.root.join("work"), &|n| self.targets(n), &copy_place)
    }
}

impl Drop for Pc {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn a_build_updated_by_hand_is_not_put_back_by_a_carried_one_of_the_same_version() {
    let pc = Pc::new("revert");
    pc.by_hand("v0.8.8", "topbar.exe", "monday");
    pc.by_hand("v0.8.8", "topbar.exe", "tuesday");
    pc.pass("v0.8.8", &[("topbar.exe", b"monday")]).unwrap();
    assert_eq!(pc.installed("topbar.exe"), "tuesday");
}

#[test]
fn a_higher_version_replaces_what_was_updated_by_hand_and_a_lower_one_never_does() {
    let pc = Pc::new("versions");
    pc.by_hand("v0.8.9", "topbar.exe", "mine");
    pc.marker("version.txt", "v0.8.8");
    pc.pass("v0.8.8", &[("topbar.exe", b"old")]).unwrap();
    assert_eq!(pc.installed("topbar.exe"), "mine");

    pc.marker("version.txt", "v0.8.10"); // by number, not by letter
    let msg = pc.pass("v0.8.10", &[("topbar.exe", b"new")]).unwrap().unwrap();
    assert!(msg.contains("topbar.exe"), "{msg}");
    assert_eq!(pc.installed("topbar.exe"), "new");
    assert!(pc.records().starts_with("v0.8.10 "), "{}", pc.records());
}

#[test]
fn an_installer_run_by_hand_for_one_program_still_brings_the_others_along() {
    let pc = Pc::new("others");
    pc.by_hand("v0.8.8", "topbar.exe", "topbar 8");
    pc.by_hand("v0.8.8", "reshell.exe", "reshell 8");
    pc.marker("plugins.txt", "v0.8.8");
    pc.by_hand("v0.8.9", "topbar.exe", "my topbar 9");
    pc.pass("v0.8.9", &[("topbar.exe", b"topbar 9"), ("reshell.exe", b"reshell 9")]).unwrap();
    assert_eq!((pc.installed("topbar.exe").as_str(), pc.installed("reshell.exe").as_str()), ("my topbar 9", "reshell 9"));
}

#[test]
fn without_records_the_version_in_plugins_txt_counts() {
    let pc = Pc::new("norecord");
    pc.unrecorded("topbar.exe", "mine");
    pc.marker("version.txt", "v0.8.8");
    pc.marker("plugins.txt", "v0.8.8");
    assert_eq!(pc.pass("v0.8.8", &[("topbar.exe", b"carried")]).unwrap(), None);
    assert_eq!(pc.installed("topbar.exe"), "mine");
    // the marker of a higher version is not taken back by a lower one either
    pc.marker("plugins.txt", "v0.8.9");
    assert_eq!(pc.pass("v0.8.8", &[("topbar.exe", b"carried")]).unwrap(), None);
    assert_eq!(fs::read_to_string(pc.home().join("plugins.txt")).unwrap(), "v0.8.9");

    pc.marker("version.txt", "v0.8.10");
    pc.pass("v0.8.10", &[("topbar.exe", b"new")]).unwrap();
    assert_eq!(pc.installed("topbar.exe"), "new");
}

#[test]
fn a_release_that_kept_no_records_gets_its_programs_and_companions() {
    for old_marker in [None, Some("v0.8.4")] {
        let pc = Pc::new(if old_marker.is_some() { "old-marker" } else { "old-none" });
        pc.unrecorded("topbar.exe", "topbar 4");
        pc.marker("version.txt", "v0.8.9"); // the old updater has just put WinRust.exe in
        if let Some(v) = old_marker {
            pc.marker("plugins.txt", v);
        }
        let carried: &[(&str, &[u8])] = &[("topbar.exe", b"topbar 9"), ("reshell.exe", b"not installed"), ("oxid-settings.exe", b"oxid 9")];
        pc.pass("v0.8.9", carried).unwrap();
        assert_eq!((pc.installed("topbar.exe").as_str(), pc.installed("oxid-settings.exe").as_str()), ("topbar 9", "oxid 9"));
        assert!(!pc.targets("reshell.exe")[0].exists(), "nothing new is installed");
        assert_eq!(fs::read_to_string(pc.home().join("plugins.txt")).unwrap(), "v0.8.9");
        assert_eq!(pc.pass("v0.8.9", carried).unwrap(), None, "once per version");
    }
}

#[test]
fn a_damaged_record_falls_back_and_leaves_the_others_readable() {
    let pc = Pc::new("damaged");
    pc.by_hand("v0.8.9", "topbar.exe", "my topbar");
    pc.by_hand("v0.8.9", "reshell.exe", "my reshell");
    let mut bytes = pc.records().into_bytes();
    let line = bytes.iter().position(|&b| b == b'\n').unwrap();
    bytes[0] = 0xFF; // topbar's line
    bytes.splice(line + 1..line + 1, *b"\r\n\0garbage\r\n");
    fs::write(pc.home().join("placed.txt"), bytes).unwrap();
    let carried: &[(&str, &[u8])] = &[("topbar.exe", b"carried topbar"), ("reshell.exe", b"carried reshell")];
    // plugins.txt of a higher version: nothing at all
    pc.marker("plugins.txt", "v0.8.9");
    assert_eq!(pc.pass("v0.8.9", carried).unwrap(), None);
    assert_eq!(pc.installed("topbar.exe"), "my topbar");
    // plugins.txt of a lower one: only the program whose record is gone is taken for that old
    pc.marker("plugins.txt", "v0.8.8");
    pc.pass("v0.8.9", carried).unwrap();
    assert_eq!((pc.installed("topbar.exe").as_str(), pc.installed("reshell.exe").as_str()), ("carried topbar", "my reshell"));
}

#[test]
fn a_failed_program_is_retried_and_a_build_installed_meanwhile_stays() {
    let pc = Pc::new("retry");
    pc.by_hand("v0.8.8", "topbar.exe", "topbar 8");
    fs::create_dir_all(&pc.targets("reshell.exe")[0]).unwrap(); // cannot be read: a folder
    pc.marker("plugins.txt", "v0.8.8");
    pc.marker("version.txt", "v0.8.9");
    let carried: &[(&str, &[u8])] = &[("topbar.exe", b"topbar 9"), ("reshell.exe", b"reshell 9")];
    let e = pc.pass("v0.8.9", carried).unwrap_err();
    assert!(e.contains("topbar.exe") && e.contains("reshell.exe"), "{e}");
    assert_eq!(pc.installed("topbar.exe"), "topbar 9");
    assert_eq!(fs::read_to_string(pc.home().join("plugins.txt")).unwrap(), "v0.8.8", "not finished");

    pc.by_hand("v0.8.9", "topbar.exe", "my topbar 9");
    fs::remove_dir(&pc.targets("reshell.exe")[0]).unwrap();
    pc.unrecorded("reshell.exe", "reshell 8");
    pc.pass("v0.8.9", carried).unwrap();
    assert_eq!((pc.installed("topbar.exe").as_str(), pc.installed("reshell.exe").as_str()), ("my topbar 9", "reshell 9"));
    assert_eq!(fs::read_to_string(pc.home().join("plugins.txt")).unwrap(), "v0.8.9");
}

#[test]
fn a_removed_program_stays_removed_and_its_record_goes() {
    let pc = Pc::new("removed");
    pc.by_hand("v0.8.8", "topbar.exe", "topbar 8");
    pc.by_hand("v0.8.8", "oxid-settings.exe", "oxid 8");
    for name in ["topbar.exe", "oxid-settings.exe"] {
        fs::remove_file(&pc.targets(name)[0]).unwrap();
    }
    pc.marker("version.txt", "v0.8.9");
    pc.pass("v0.8.9", &[("topbar.exe", b"topbar 9"), ("oxid-settings.exe", b"oxid 9")]).unwrap();
    assert!(!pc.targets("topbar.exe")[0].exists() && !pc.targets("oxid-settings.exe")[0].exists());
    pc.by_hand("v0.8.9", "reshell.exe", "reshell 9");
    assert_eq!(pc.records().lines().count(), 1, "{}", pc.records());
    // a lost companion of an installed program comes back whatever its record says
    pc.by_hand("v0.8.10", "topbar.exe", "topbar 10");
    pc.by_hand("v0.8.10", "oxid-settings.exe", "oxid 10");
    fs::remove_file(&pc.targets("oxid-settings.exe")[0]).unwrap();
    pc.pass("v0.8.10", &[("topbar.exe", b"carried"), ("oxid-settings.exe", b"carried")]).unwrap();
    assert_eq!((pc.installed("topbar.exe").as_str(), pc.installed("oxid-settings.exe").as_str()), ("topbar 10", "carried"));
}

#[test]
fn records_that_cannot_be_written_are_reported_and_do_not_repeat_the_pass() {
    let pc = Pc::new("unwritable");
    pc.unrecorded("topbar.exe", "topbar 8");
    pc.marker("version.txt", "v0.8.9");
    fs::create_dir_all(pc.home().join("placed.txt.new")).unwrap(); // a folder where the new records are written
    let msg = pc.pass("v0.8.9", &[("topbar.exe", b"topbar 9")]).unwrap().unwrap();
    assert!(msg.contains("placed.txt"), "{msg}");
    assert_eq!(pc.installed("topbar.exe"), "topbar 9");
    assert_eq!(pc.pass("v0.8.9", &[("topbar.exe", b"topbar 9")]).unwrap(), None);
}

#[test]
fn only_what_was_put_in_place_is_recorded() {
    let pc = Pc::new("in-place");
    pc.unrecorded("reshell.exe", "another build");
    for name in ["topbar.exe", "reshell.exe"] {
        fs::write(pc.root.join("staged").join(name), "unpacked").unwrap();
    }
    let note = || placed::note_unpacked(&pc.home(), "v0.8.9", &pc.root.join("staged"), &["topbar.exe", "reshell.exe", "gone.exe"], &|n| pc.targets(n)).unwrap();
    note(); // a trial, a removal: nothing copied
    assert_eq!(pc.records(), "");
    pc.unrecorded("topbar.exe", "unpacked");
    note();
    assert_eq!(pc.records(), format!("v0.8.9 {}\r\n", pc.targets("topbar.exe")[0].display()));
}

/// Both stages of a real update: the signed release ships WinRust.exe alone, the new copy brings the programs along.
#[test]
fn a_signed_release_updates_everything_and_a_local_build_of_it_stays() {
    let pc = Pc::new("release");
    let base = "https://example.test/releases";
    let resolve = |name: &str| if name == "WinRust.exe" { vec![pc.home().join(name)] } else { pc.targets(name) };
    pc.by_hand("v0.8.8", "topbar.exe", "my topbar 8");
    pc.by_hand("v0.8.8", "reshell.exe", "my reshell 8");
    fs::write(pc.home().join("WinRust.exe"), "WinRust 8").unwrap();
    placed::note(&pc.home(), "v0.8.8", &[pc.home().join("WinRust.exe")]).unwrap();
    pc.marker("plugins.txt", "v0.8.8");
    let work = pc.root.join("work");
    let home = pc.home();

    // stage 1 with a download that fails: WinRust.exe is in, reshell.exe is not
    let (mut transport, key) = build_release(base, "v0.8.9", &[("WinRust.exe", b"WinRust 9"), ("reshell.exe", b"reshell 9")]);
    let asset = transport.files.remove(&format!("{base}/download/v0.8.9/reshell.exe")).unwrap();
    let own = [0, 8, 8];
    let cfg = ReleaseConfig { base, work: &work, home: &home, running_own: Some(&own), key: &key, approved: None };
    assert!(check_release(&cfg, &transport, &resolve, &copy_place).is_err());
    assert_eq!(fs::read_to_string(home.join("WinRust.exe")).unwrap(), "WinRust 9");
    assert_eq!(pc.installed("reshell.exe"), "my reshell 8");

    // the retry gets the missing one
    transport.files.insert(format!("{base}/download/v0.8.9/reshell.exe"), asset);
    let msg = check_release(&cfg, &transport, &resolve, &copy_place).unwrap();
    assert!(msg.contains("reshell.exe") && !msg.contains("WinRust.exe"), "{msg}");
    assert_eq!(fs::read_to_string(home.join("version.txt")).unwrap(), "v0.8.9");

    // stage 2: `autoupdate apply` of the new copy
    pc.pass("v0.8.9", &[("topbar.exe", b"topbar 9"), ("reshell.exe", b"reshell 9")]).unwrap();
    assert_eq!((pc.installed("topbar.exe").as_str(), pc.installed("reshell.exe").as_str()), ("topbar 9", "reshell 9"));

    // a program from a higher version than the release is left alone, also when version.txt does not know of it
    pc.by_hand("v0.9.1", "topbar.exe", "my topbar 9.1");
    pc.marker("version.txt", "v0.8.9");
    let (transport, key) = build_release(base, "v0.9.0", &[("topbar.exe", b"topbar 9.0"), ("reshell.exe", b"reshell 9.0")]);
    let cfg = ReleaseConfig { base, work: &work, home: &home, running_own: None, key: &key, approved: None };
    check_release(&cfg, &transport, &resolve, &copy_place).unwrap();
    assert_eq!((pc.installed("topbar.exe").as_str(), pc.installed("reshell.exe").as_str()), ("my topbar 9.1", "reshell 9.0"));
}
