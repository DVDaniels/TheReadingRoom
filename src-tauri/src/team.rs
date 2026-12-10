//! My Day's team notebook (David, Dec 10, 2026): Notes pages shared with other people through a folder
//! in iCloud Drive that the owner shares with them (Finder or Files › Share › Collaborate).
//!
//! Each page is its own small file, `page-<id>.json`, so two people writing in different pages never touch
//! the same file. `team.json` holds the notebook's name. Nothing goes anywhere but the shared folder.
//! iCloud sometimes keeps both sides of a clash as "page-x 2.json"; when reading, the newest copy of each page wins.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Page {
    pub id: String,
    /// title
    #[serde(default)]
    pub t: String,
    /// the page itself
    #[serde(default)]
    pub b: String,
    /// the day it was started, YYYY-MM-DD
    #[serde(default)]
    pub at: String,
    /// last changed, ms since 1970
    #[serde(default)]
    pub up: i64,
    /// who changed it last
    #[serde(default)]
    pub by: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct TeamFile {
    #[serde(default)]
    pub name: String,
}

pub const MAX_PAGE: usize = 40_000;

/// Page ids come from the app ("n" + time + random), but a shared folder is written by other people's copies
/// too, so only plain letters, digits and dashes make it into a file name.
pub fn safe_id(id: &str) -> Option<String> {
    let ok = !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    ok.then(|| id.to_string())
}

fn page_file(id: &str) -> String {
    format!("page-{id}.json")
}

/// Every page in the folder, newest change first. Placeholders for files iCloud hasn't brought down yet
/// are skipped (the caller asks iCloud to download them).
pub fn read_pages(dir: &Path) -> Vec<Page> {
    let mut best: HashMap<String, Page> = HashMap::new();
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if !name.starts_with("page-") || !name.ends_with(".json") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(e.path()) else { continue };
        let Ok(p) = serde_json::from_str::<Page>(&text) else { continue }; // half-written
        if safe_id(&p.id).is_none() {
            continue;
        }
        match best.get(&p.id) {
            Some(had) if had.up >= p.up => {}
            _ => {
                best.insert(p.id.clone(), p);
            }
        }
    }
    let mut out: Vec<Page> = best.into_values().collect();
    out.sort_by(|a, b| b.up.cmp(&a.up).then_with(|| a.id.cmp(&b.id)));
    out
}

/// Write one page (through a temporary file, so nobody reads half of it). Clears iCloud's
/// "page-x 2.json" leftovers of the same page, which this copy replaces.
pub fn write_page(dir: &Path, p: &Page) -> Result<(), String> {
    let id = safe_id(&p.id).ok_or("That page can't be saved.")?;
    if p.t.len() + p.b.len() > MAX_PAGE {
        return Err("That page is too long to share. Split it into two pages.".into());
    }
    let tmp = dir.join(format!(".page-{id}.writing"));
    let body = serde_json::to_vec_pretty(p).map_err(|e| e.to_string())?;
    std::fs::write(&tmp, body).map_err(|_| "Couldn't write to the team folder. Check that iCloud Drive is on and the folder is still shared with you.".to_string())?;
    std::fs::rename(&tmp, dir.join(page_file(&id))).map_err(|e| e.to_string())?;
    remove_copies(dir, &id, false);
    Ok(())
}

/// Tear a page out for everyone.
pub fn delete_page(dir: &Path, id: &str) -> Result<(), String> {
    let id = safe_id(id).ok_or("That page can't be removed.")?;
    remove_copies(dir, &id, true);
    Ok(())
}

/// "page-<id>.json" itself (when `main`), and iCloud's numbered copies of it ("page-<id> 2.json").
fn remove_copies(dir: &Path, id: &str, main: bool) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let base = format!("page-{id}");
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let Some(rest) = name.strip_prefix(&base).and_then(|r| r.strip_suffix(".json")) else { continue };
        let copy = rest.starts_with(' ') && rest[1..].chars().all(|c| c.is_ascii_digit()) && rest.len() > 1;
        if copy || (main && rest.is_empty()) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

pub fn read_team(dir: &Path) -> TeamFile {
    std::fs::read_to_string(dir.join("team.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

pub fn write_team(dir: &Path, t: &TeamFile) -> Result<(), String> {
    let tmp = dir.join(".team.writing");
    std::fs::write(&tmp, serde_json::to_vec_pretty(t).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, dir.join("team.json")).map_err(|e| e.to_string())
}

/// The notebook's name: what's in team.json, else the folder's own name.
pub fn team_name(dir: &Path) -> String {
    let t = read_team(dir).name.trim().to_string();
    if !t.is_empty() {
        return t;
    }
    dir.file_name().map(|n| n.to_string_lossy().to_string()).filter(|n| !n.is_empty()).unwrap_or_else(|| "Team".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("team-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }
    fn page(id: &str, b: &str, up: i64) -> Page {
        Page { id: id.into(), t: "T".into(), b: b.into(), at: "2026-12-10".into(), up, by: "Maria".into() }
    }

    #[test]
    fn pages_round_trip_newest_first() {
        let d = dir("rt");
        write_page(&d, &page("n1", "one", 10)).unwrap();
        write_page(&d, &page("n2", "two", 20)).unwrap();
        let got = read_pages(&d);
        assert_eq!(got.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), vec!["n2", "n1"]);
        assert_eq!(got[1].by, "Maria");
    }

    #[test]
    fn icloud_copies_newest_wins_and_get_cleared() {
        let d = dir("copies");
        write_page(&d, &page("n1", "old", 10)).unwrap();
        std::fs::write(d.join("page-n1 2.json"), serde_json::to_vec(&page("n1", "newer", 30)).unwrap()).unwrap();
        assert_eq!(read_pages(&d)[0].b, "newer");
        write_page(&d, &page("n1", "mine", 40)).unwrap();
        assert!(!d.join("page-n1 2.json").exists());
        assert_eq!(read_pages(&d).len(), 1);
        delete_page(&d, "n1").unwrap();
        assert!(read_pages(&d).is_empty());
    }

    #[test]
    fn odd_ids_and_files_are_ignored() {
        let d = dir("odd");
        assert!(write_page(&d, &page("../x", "no", 1)).is_err());
        std::fs::write(d.join("page-bad.json"), "{half").unwrap();
        std::fs::write(d.join("notes.txt"), "hi").unwrap();
        std::fs::write(d.join("page-x.json"), r#"{"id":"a/b","up":1}"#).unwrap();
        assert!(read_pages(&d).is_empty());
        assert!(write_page(&d, &page("big", &"x".repeat(MAX_PAGE + 1), 1)).is_err());
    }

    #[test]
    fn team_name_from_file_or_folder() {
        let d = dir("name");
        assert!(team_name(&d).starts_with("team-test-name"));
        write_team(&d, &TeamFile { name: "Store team".into() }).unwrap();
        assert_eq!(team_name(&d), "Store team");
    }
}
