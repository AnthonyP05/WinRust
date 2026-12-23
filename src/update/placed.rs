//! Which WinRust version put each installed program in place: `placed.txt` next to `version.txt`, one line per file
//! (`v0.8.8 C:\Program Files\topbar\topbar.exe`). A hash only says that two builds differ, not which one is newer, so the
//! updater goes by this: a program is replaced only by a strictly higher version, whoever put it there (a release, an
//! `install` or `update` by hand). Builds of one version never replace each other. Tested through tests/update_engine.rs.
use std::{
    fs,
    path::{Path, PathBuf},
};

use super::manifest::ver;

/// The rule. `placed` = the version that put the program there. Without a readable record `all` counts, the version whose
/// programs were all brought along (plugins.txt). With neither, the program is from a release that wrote neither file: replaced.
pub(crate) fn replaces(new: &[u64], placed: Option<&[u64]>, all: Option<&[u64]>) -> bool {
    placed.or(all).is_none_or(|old| new > old)
}

pub(crate) struct Placed {
    lines: Vec<(String, PathBuf)>, // (version, program)
    all: Option<Vec<u64>>,
}

fn same(a: &Path, b: &Path) -> bool {
    a.as_os_str().eq_ignore_ascii_case(b.as_os_str())
}

impl Placed {
    /// A missing file is no records, a damaged line is no record of that program.
    pub(crate) fn load(home: &Path) -> Self {
        let text = fs::read(home.join("placed.txt")).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
        let lines = text.lines().filter_map(|l| l.trim().split_once(' ')).filter(|(v, _)| ver(v).is_some()).map(|(v, p)| (v.to_string(), PathBuf::from(p))).collect();
        Self { lines, all: fs::read_to_string(home.join("plugins.txt")).ok().and_then(|s| ver(s.trim())) }
    }

    /// Whether version `new` may replace the program at `target`.
    pub(crate) fn replaced_by(&self, target: &Path, new: &[u64]) -> bool {
        let placed = self.lines.iter().find(|(_, p)| same(p, target)).and_then(|(v, _)| ver(v));
        replaces(new, placed.as_deref(), self.all.as_deref())
    }
}

/// Writes down that `version` has just put `programs` in place. Programs that are gone lose their line.
pub(crate) fn note(home: &Path, version: &str, programs: &[PathBuf]) -> Result<(), String> {
    if programs.is_empty() {
        return Ok(());
    }
    let mut lines = Placed::load(home).lines;
    lines.retain(|(_, p)| p.is_file() && !programs.iter().any(|new| same(new, p)));
    lines.extend(programs.iter().map(|p| (version.to_string(), p.clone())));
    let text: String = lines.iter().map(|(v, p)| format!("{v} {}\r\n", p.display())).collect();
    // moved in with one rename: a power cut leaves the old records or the new ones, not half a file
    let (file, tmp) = (home.join("placed.txt"), home.join("placed.txt.new"));
    fs::create_dir_all(home).and_then(|_| fs::write(&tmp, text)).and_then(|_| fs::rename(&tmp, &file)).map_err(|e| format!("{}: {e}", file.display()))
}

/// The same after an install or update by hand: of the programs unpacked in `dir`, those that are now in place.
/// By content, not by what the install reported: one that failed later on has still replaced the file.
pub(crate) fn note_unpacked(home: &Path, version: &str, dir: &Path, names: &[&str], resolve_targets: &impl Fn(&str) -> Vec<PathBuf>) -> Result<(), String> {
    let mut placed = vec![];
    for name in names {
        let Ok(unpacked) = fs::read(dir.join(name)) else { continue };
        placed.extend(resolve_targets(name).into_iter().filter(|t| fs::read(t).is_ok_and(|b| b == unpacked)));
    }
    note(home, version, &placed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_strictly_higher_version_replaces() {
        let (v8, v9, v10) = (ver("v0.8.8").unwrap(), ver("v0.8.9").unwrap(), ver("v0.8.10").unwrap());
        assert!(replaces(&v9, Some(&v8), None) && replaces(&v10, Some(&v9), None));
        assert!(!replaces(&v8, Some(&v8), None), "another build of the same version");
        assert!(!replaces(&v8, Some(&v9), None));
        // the program's own record goes before plugins.txt, in both directions
        assert!(!replaces(&v9, Some(&v9), Some(&v8)));
        assert!(replaces(&v9, Some(&v8), Some(&v9)));
        assert!(!replaces(&v8, None, Some(&v8)) && replaces(&v9, None, Some(&v8)));
        assert!(replaces(&v8, None, None), "a release that kept no records was just upgraded");
    }
}
