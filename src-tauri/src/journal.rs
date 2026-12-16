//! Journal: your private entries, like Day One. Each entry is kept here in the app's database and, when sync is on,
//! as its own small file in the sync folder (Journal/entries/<id>.json) with its photos beside it
//! (Journal/photos/). Every device writes the entries it changes and reads the others; for each entry the newest
//! change wins. Deleting an entry leaves a small "deleted" file so the other devices drop it too.
//! Nothing here is sent anywhere else.

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Photo {
    /// file name in the photos folder, like 3f2a….jpg
    pub name: String,
    #[serde(default)]
    pub w: u32,
    #[serde(default)]
    pub h: u32,
    /// someone else's photo (Flickr's photo of the day): its title, who took it and its page, to credit them
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credit: Option<Credit>,
}

/// A voice recording in an entry (David, Dec 2), with what was said, as the device heard it
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Audio {
    /// file name in the audio folder, like 3f2a….m4a
    pub name: String,
    /// how long, in seconds
    #[serde(default)]
    pub secs: f64,
    /// the words, turned into text on the device ("" until then, or if nothing could be made out)
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    /// it's been through speech recognition (so an empty text means nothing was said)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub heard: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Credit {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub by: String,
    #[serde(default)]
    pub url: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Entry {
    pub id: String,
    /// which journal ("" is the first one, named Journal)
    #[serde(default)]
    pub journal: String,
    /// when it's about: ISO 8601, like 2026-11-30T21:15:00-05:00
    pub date: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub starred: bool,
    /// { name, label, lat, lon }
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<Value>,
    /// { temp_c, code, high_c, low_c, desc }
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weather: Option<Value>,
    #[serde(default)]
    pub photos: Vec<Photo>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub audio: Vec<Audio>,
    /// when it last changed (UTC ISO); the newest change wins between devices
    #[serde(default)]
    pub modified: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deleted: bool,
    /// "dayone" for entries brought over from Day One
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source: String,
}

pub fn ensure(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS journal (id TEXT PRIMARY KEY, modified TEXT NOT NULL, deleted INTEGER NOT NULL DEFAULT 0, data TEXT NOT NULL);",
    )
}

pub fn all(conn: &Connection) -> rusqlite::Result<Vec<Entry>> {
    ensure(conn)?;
    let mut st = conn.prepare("SELECT data FROM journal WHERE deleted = 0")?;
    let rows = st.query_map([], |r| r.get::<_, String>(0))?;
    let mut out = Vec::new();
    for r in rows {
        if let Ok(e) = serde_json::from_str::<Entry>(&r?) {
            out.push(e);
        }
    }
    out.sort_by(|a, b| b.date.cmp(&a.date));
    Ok(out)
}

/// Every entry, deleted ones too (for writing the sync folder)
fn every(conn: &Connection) -> rusqlite::Result<Vec<Entry>> {
    ensure(conn)?;
    let mut st = conn.prepare("SELECT data FROM journal")?;
    let rows = st.query_map([], |r| r.get::<_, String>(0))?;
    Ok(rows.filter_map(|r| r.ok()).filter_map(|t| serde_json::from_str::<Entry>(&t).ok()).collect())
}

pub fn get(conn: &Connection, id: &str) -> rusqlite::Result<Option<Entry>> {
    ensure(conn)?;
    let t: Option<String> = conn.query_row("SELECT data FROM journal WHERE id = ?1", [id], |r| r.get(0)).optional()?;
    Ok(t.and_then(|t| serde_json::from_str(&t).ok()))
}

pub fn put(conn: &Connection, e: &Entry) -> rusqlite::Result<()> {
    ensure(conn)?;
    let data = serde_json::to_string(e).unwrap_or_default();
    conn.execute(
        "INSERT INTO journal (id, modified, deleted, data) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(id) DO UPDATE SET modified = excluded.modified, deleted = excluded.deleted, data = excluded.data",
        params![e.id, e.modified, e.deleted as i64, data],
    )?;
    Ok(())
}

/// Keep `e` if it's newer than what's here. True when something changed.
pub fn merge(conn: &Connection, e: &Entry) -> rusqlite::Result<bool> {
    ensure(conn)?;
    let have: Option<String> = conn.query_row("SELECT modified FROM journal WHERE id = ?1", [&e.id], |r| r.get(0)).optional()?;
    if have.as_deref().is_some_and(|m| m >= e.modified.as_str()) {
        return Ok(false);
    }
    put(conn, e)?;
    Ok(true)
}

// ---- files

pub fn entries_dir(sync: &Path) -> PathBuf {
    sync.join("Journal").join("entries")
}
pub fn audio_dir(sync: &Path) -> PathBuf {
    sync.join("Journal").join("audio")
}
pub fn photos_dir(sync: &Path) -> PathBuf {
    sync.join("Journal").join("photos")
}

/// Write a file all at once (a temporary file, then renamed), so another device never reads half of it.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = path.with_extension("part");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

fn safe_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 80 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}
pub fn safe_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 100 && !name.starts_with('.') && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
}

pub fn write_entry_file(sync: &Path, e: &Entry) -> std::io::Result<()> {
    if !safe_id(&e.id) {
        return Ok(());
    }
    let text = serde_json::to_vec_pretty(e).unwrap_or_default();
    write_atomic(&entries_dir(sync).join(format!("{}.json", e.id)), &text)
}

#[derive(Default, Debug, Serialize)]
pub struct Synced {
    /// entries that came in from other devices (new, changed or deleted)
    pub got: usize,
    /// entries this device wrote to the folder
    pub sent: usize,
}

/// Read the other devices' entries from the sync folder, keep the newer of each, and write any entry the folder
/// doesn't have yet (or has an older copy of). Photos travel one way here (local to the folder); a photo that's
/// only in the folder is copied down the first time it's shown.
pub fn sync(db: &Mutex<Connection>, sync: &Path, local_photos: &Path, local_audio: &Path) -> Result<Synced, String> {
    let dir = entries_dir(sync);
    std::fs::create_dir_all(&dir).map_err(|_| "Couldn't make the Journal folder in your sync folder.".to_string())?;
    let mut out = Synced::default();
    // Read the folder's files first, without holding the database: an entry that's only in iCloud is downloaded
    // when it's read, and with hundreds of those that takes minutes. Holding the database all that time kept the
    // feed check stuck at "0 of 118" and stories from opening (David, Dec 15).
    let mut read: Vec<Entry> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for f in rd.flatten() {
            let p = f.path();
            if p.extension().and_then(|x| x.to_str()) != Some("json") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&p) else { continue };
            let Ok(e) = serde_json::from_str::<Entry>(&text) else { continue };
            if safe_id(&e.id) {
                read.push(e);
            }
        }
    }
    let lock = || db.lock().unwrap_or_else(|p| p.into_inner());
    let mut in_folder: HashMap<String, String> = HashMap::new();
    // then take the changes in, a few at a time, letting go of the database in between
    for chunk in read.chunks(50) {
        let conn = lock();
        for e in chunk {
            in_folder.insert(e.id.clone(), e.modified.clone());
            if merge(&conn, e).map_err(|e| e.to_string())? {
                out.got += 1;
            }
        }
    }
    let mine = every(&lock()).map_err(|e| e.to_string())?;
    // and write this device's newer entries to the folder without the database
    for e in mine {
        let newer = match in_folder.get(&e.id) {
            Some(m) => m.as_str() < e.modified.as_str(),
            None => true,
        };
        if newer && write_entry_file(sync, &e).is_ok() {
            out.sent += 1;
        }
    }
    // photos and recordings made on this device that the folder doesn't have yet
    for (local, dir) in [(local_photos, photos_dir(sync)), (local_audio, audio_dir(sync))] {
        let Ok(rd) = std::fs::read_dir(local) else { continue };
        for f in rd.flatten() {
            let p = f.path();
            let Some(name) = p.file_name().and_then(|n| n.to_str()) else { continue };
            if !p.is_file() || !safe_name(name) || name.ends_with(".part") {
                continue;
            }
            let to = dir.join(name);
            if !to.exists() {
                if let Ok(b) = std::fs::read(&p) {
                    let _ = write_atomic(&to, &b);
                }
            }
        }
    }
    Ok(out)
}

// ---- Day One

/// What came over from a Day One export
#[derive(Default, Debug, Serialize)]
pub struct Imported {
    pub entries: usize,
    /// entries brought in before that now have the place or weather they were missing (David, Dec 2)
    #[serde(default)]
    pub filled: usize,
    pub photos: usize,
    pub journals: Vec<String>,
    /// videos, audio and PDFs, which the journal doesn't keep yet
    pub skipped: usize,
}

/// Day One writes its text as Markdown with punctuation escaped (`1\. `, `\- `, `\!`); undo that, and take out the
/// links that stand for photos, videos and audio (the journal shows photos above the text).
pub fn dayone_text(t: &str) -> String {
    let moment = regex::Regex::new(r"!\[[^\]]*\]\(dayone-moment:[^)]*\)\n?").expect("static regex");
    let t = moment.replace_all(t, "");
    let esc = regex::Regex::new(r"\\([\\`*_{}\[\]()#+\-.!>~|])").expect("static regex");
    let t = esc.replace_all(&t, "$1");
    let blank = regex::Regex::new(r"\n{3,}").expect("static regex");
    blank.replace_all(t.trim(), "\n\n").into_owned()
}

fn num(v: &Value, k: &str) -> Option<f64> {
    v.get(k).and_then(|x| x.as_f64())
}
fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("")
}

/// One Day One entry as a journal entry. `journal` is the Day One journal's name. Photos are named by their md5,
/// as in the export's photos folder.
pub fn dayone_entry(v: &Value, journal: &str, now: &str) -> Option<Entry> {
    let uuid = s(v, "uuid");
    let date = s(v, "creationDate");
    if uuid.is_empty() || date.is_empty() {
        return None;
    }
    let id: String = format!("do-{}", uuid.to_lowercase()).chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
    let place = v.get("location").and_then(|l| {
        let (lat, lon) = (num(l, "latitude")?, num(l, "longitude")?);
        let parts: Vec<&str> = [s(l, "placeName"), s(l, "localityName"), s(l, "administrativeArea"), s(l, "country")]
            .into_iter()
            .filter(|x| !x.is_empty())
            .collect();
        let mut seen: Vec<&str> = Vec::new();
        for p in parts {
            if !seen.contains(&p) {
                seen.push(p);
            }
        }
        let name = if !s(l, "localityName").is_empty() { s(l, "localityName") } else { seen.first().copied().unwrap_or("") };
        Some(serde_json::json!({ "name": name, "label": seen.join(", "), "lat": lat, "lon": lon }))
    });
    let weather = v.get("weather").and_then(|w| {
        let t = num(w, "temperatureCelsius").or_else(|| num(w, "temperatureFahrenheit").map(|f| (f - 32.0) * 5.0 / 9.0))?;
        let desc = s(w, "conditionsDescription");
        Some(serde_json::json!({ "temp_c": t, "desc": desc, "code": dayone_code(s(w, "weatherCode")) }))
    });
    let photos = v
        .get("photos")
        .and_then(|p| p.as_array())
        .map(|a| {
            let mut a: Vec<&Value> = a.iter().collect();
            a.sort_by_key(|p| p.get("orderInEntry").and_then(|x| x.as_i64()).unwrap_or(0));
            a.into_iter()
                .filter_map(|p| {
                    let md5 = s(p, "md5");
                    if md5.is_empty() {
                        return None;
                    }
                    let ty = match s(p, "type") {
                        "" => "jpeg",
                        t => t,
                    };
                    Some(Photo { name: format!("{md5}.{ty}"), w: num(p, "width").unwrap_or(0.0) as u32, h: num(p, "height").unwrap_or(0.0) as u32, credit: None })
                })
                .collect()
        })
        .unwrap_or_default();
    let tags = v
        .get("tags")
        .and_then(|t| t.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str()).map(str::to_string).collect())
        .unwrap_or_default();
    let modified = match s(v, "modifiedDate") {
        "" => now.to_string(),
        m => m.to_string(),
    };
    Some(Entry {
        id,
        journal: if journal == "Journal" { String::new() } else { journal.to_string() },
        date: date.to_string(),
        text: dayone_text(s(v, "text")),
        tags,
        starred: v.get("starred").and_then(|x| x.as_bool()).unwrap_or(false),
        place,
        weather,
        photos,
        audio: Vec::new(),
        modified,
        deleted: false,
        source: "dayone".into(),
    })
}

/// Day One's weather names as the WMO codes the app's weather uses (for the little picture)
fn dayone_code(c: &str) -> i64 {
    let c = c.to_lowercase();
    if c.contains("thunder") || c.contains("storm") {
        95
    } else if c.contains("snow") || c.contains("sleet") || c.contains("flurr") {
        73
    } else if c.contains("rain") || c.contains("shower") {
        63
    } else if c.contains("drizzle") {
        53
    } else if c.contains("fog") || c.contains("haz") || c.contains("mist") {
        45
    } else if c.contains("partly") || c.contains("mostly-sunny") {
        2
    } else if c.contains("cloud") || c.contains("overcast") {
        3
    } else if c.contains("clear") || c.contains("sun") {
        0
    } else {
        -1
    }
}

/// Read a Day One export: the .zip Day One makes (one .json per journal, and a photos folder), or one of its .json
/// files on its own. Entries keep their Day One id, so bringing the same export in twice doesn't double anything.
pub fn import_dayone(conn: &Connection, file: &Path, local_photos: &Path, sync: Option<&Path>, now: &str) -> Result<Imported, String> {
    let mut out = Imported::default();
    let add = |conn: &Connection, journal: &str, text: &str, out: &mut Imported| -> Result<(), String> {
        let v: Value = serde_json::from_str(text).map_err(|_| "That doesn't look like a Day One export (its JSON couldn't be read).".to_string())?;
        let Some(list) = v.get("entries").and_then(|e| e.as_array()) else {
            return Err("That doesn't look like a Day One export (no entries in it).".into());
        };
        for x in list {
            for k in ["videos", "audios", "pdfAttachments"] {
                out.skipped += x.get(k).and_then(|a| a.as_array()).map(|a| a.len()).unwrap_or(0);
            }
            if let Some(e) = dayone_entry(x, journal, now) {
                // an entry you've changed here since bringing it in is kept as it is; only a place or weather it's
                // missing is filled in from the export
                match get(conn, &e.id).map_err(|e| e.to_string())? {
                    None => {
                        put(conn, &e).map_err(|e| e.to_string())?;
                        if let Some(d) = sync {
                            let _ = write_entry_file(d, &e);
                        }
                        out.entries += 1;
                    }
                    Some(mut old) if !old.deleted && ((old.weather.is_none() && e.weather.is_some()) || (old.place.is_none() && e.place.is_some())) => {
                        if old.weather.is_none() {
                            old.weather = e.weather.clone();
                        }
                        if old.place.is_none() {
                            old.place = e.place.clone();
                        }
                        old.modified = now.to_string();
                        put(conn, &old).map_err(|e| e.to_string())?;
                        if let Some(d) = sync {
                            let _ = write_entry_file(d, &old);
                        }
                        out.filled += 1;
                    }
                    Some(_) => {}
                }
            }
        }
        if !out.journals.iter().any(|j| j == journal) {
            out.journals.push(journal.to_string());
        }
        Ok(())
    };
    let ext = file.extension().and_then(|x| x.to_str()).unwrap_or("").to_lowercase();
    if ext == "json" {
        let text = std::fs::read_to_string(file).map_err(|_| "Couldn't read that file.".to_string())?;
        let name = file.file_stem().and_then(|x| x.to_str()).unwrap_or("Journal").to_string();
        add(conn, &name, &text, &mut out)?;
        return Ok(out);
    }
    let f = std::fs::File::open(file).map_err(|_| "Couldn't open that file.".to_string())?;
    let mut zip = zip::ZipArchive::new(f).map_err(|_| "That isn't a .zip file Day One made. In Day One, choose Export › JSON, then pick the .zip it saves.".to_string())?;
    std::fs::create_dir_all(local_photos).map_err(|_| "Couldn't make the photos folder.".to_string())?;
    let mut saw_json = false;
    for i in 0..zip.len() {
        let mut z = zip.by_index(i).map_err(|_| "Part of that .zip couldn't be read.".to_string())?;
        if z.is_dir() {
            continue;
        }
        let path = z.enclosed_name().map(|p| p.to_path_buf()).unwrap_or_default();
        let parts: Vec<String> = path.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
        if parts.iter().any(|p| p.starts_with("__MACOSX")) {
            continue;
        }
        let name = parts.last().cloned().unwrap_or_default();
        let folder = if parts.len() >= 2 { parts[parts.len() - 2].to_lowercase() } else { String::new() };
        if name.to_lowercase().ends_with(".json") && folder != "photos" {
            let mut text = String::new();
            z.read_to_string(&mut text).map_err(|_| format!("Couldn't read {name} in the export."))?;
            let journal = name.trim_end_matches(".json").trim_end_matches(".JSON").to_string();
            add(conn, &journal, &text, &mut out)?;
            saw_json = true;
        } else if folder == "photos" && safe_name(&name) {
            let to = local_photos.join(&name);
            if !to.exists() {
                let mut b = Vec::with_capacity(z.size() as usize);
                z.read_to_end(&mut b).map_err(|_| format!("Couldn't read the photo {name}."))?;
                write_atomic(&to, &b).map_err(|_| "Couldn't save a photo.".to_string())?;
                if let Some(d) = sync {
                    let _ = write_atomic(&photos_dir(d).join(&name), &b);
                }
                out.photos += 1;
            }
        }
    }
    if !saw_json {
        return Err("No journal was found in that .zip. In Day One, choose Export › JSON, then pick the .zip it saves.".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        ensure(&c).unwrap();
        c
    }
    fn entry(id: &str, modified: &str, text: &str) -> Entry {
        Entry { id: id.into(), date: "2026-11-30T08:00:00-05:00".into(), text: text.into(), modified: modified.into(), ..Default::default() }
    }

    #[test]
    fn dayone_import_fills_missing_weather() {
        let tmp = std::env::temp_dir().join(format!("rr-dayone-fill-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let c = db();
        let with = r#"{"entries":[{"uuid":"ABC","creationDate":"2024-03-05T14:22:10Z","text":"Hi","location":{"latitude":35.0,"longitude":-80.9,"localityName":"Fort Mill"},"weather":{"temperatureCelsius":12.5,"conditionsDescription":"Partly Cloudy","weatherCode":"partly-cloudy"}}]}"#;
        // brought in before without its weather and place
        let mut old = dayone_entry(&serde_json::from_str::<Value>(with).unwrap()["entries"][0], "Journal", "2026-12-01T00:00:00Z").unwrap();
        old.weather = None;
        old.place = None;
        old.text = "Changed here".into();
        put(&c, &old).unwrap();
        let f = tmp.join("Journal.json");
        std::fs::write(&f, with).unwrap();
        let r = import_dayone(&c, &f, &tmp.join("photos"), None, "2026-12-02T00:00:00Z").unwrap();
        assert_eq!((r.entries, r.filled), (0, 1));
        let e = get(&c, "do-abc").unwrap().unwrap();
        assert_eq!(e.text, "Changed here");
        assert_eq!(e.weather.unwrap()["temp_c"], 12.5);
        assert_eq!(e.place.unwrap()["name"], "Fort Mill");
        // a second time there's nothing more to fill
        assert_eq!(import_dayone(&c, &f, &tmp.join("photos"), None, "2026-12-02T00:00:00Z").unwrap().filled, 0);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn photo_credit_is_kept() {
        let c = db();
        let mut e = entry("p", "2026-12-02T10:00:00Z", "");
        e.photos = vec![Photo { name: "a.jpg".into(), w: 1024, h: 683, credit: Some(Credit { title: "Fog".into(), by: "Ana".into(), url: "https://www.flickr.com/photos/x/1/".into() }) }];
        assert!(merge(&c, &e).unwrap());
        assert_eq!(get(&c, "p").unwrap().unwrap().photos[0].credit.as_ref().unwrap().by, "Ana");
        // a photo of your own has no credit, and its saved file doesn't mention one
        let own: Photo = serde_json::from_str(r#"{"name":"b.jpg","w":1,"h":1}"#).unwrap();
        assert!(own.credit.is_none() && !serde_json::to_string(&own).unwrap().contains("credit"));
    }

    #[test]
    fn newest_change_wins() {
        let c = db();
        assert!(merge(&c, &entry("a", "2026-12-01T10:00:00Z", "first")).unwrap());
        assert!(!merge(&c, &entry("a", "2026-12-01T09:00:00Z", "older")).unwrap());
        assert!(merge(&c, &entry("a", "2026-12-01T11:00:00Z", "newer")).unwrap());
        assert_eq!(get(&c, "a").unwrap().unwrap().text, "newer");
        let mut d = entry("a", "2026-12-01T12:00:00Z", "");
        d.deleted = true;
        assert!(merge(&c, &d).unwrap());
        assert!(all(&c).unwrap().is_empty());
    }

    #[test]
    fn syncs_through_a_folder() {
        let tmp = std::env::temp_dir().join(format!("rr-journal-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let (folder, ph1, ph2) = (tmp.join("sync"), tmp.join("p1"), tmp.join("p2"));
        std::fs::create_dir_all(&ph1).unwrap();
        std::fs::write(ph1.join("abc.jpg"), b"jpeg").unwrap();
        let (au1, au2) = (tmp.join("a1"), tmp.join("a2"));
        std::fs::create_dir_all(&au1).unwrap();
        std::fs::write(au1.join("rec.m4a"), b"m4a").unwrap();
        let (mac, phone) = (Mutex::new(db()), Mutex::new(db()));
        let mut e = entry("e1", "2026-12-01T10:00:00Z", "from the Mac");
        e.audio = vec![Audio { name: "rec.m4a".into(), secs: 3.5, text: "hello".into(), heard: true }];
        put(&mac.lock().unwrap(), &e).unwrap();
        let r = sync(&mac, &folder, &ph1, &au1).unwrap();
        assert_eq!((r.got, r.sent), (0, 1));
        assert!(photos_dir(&folder).join("abc.jpg").exists());
        assert!(audio_dir(&folder).join("rec.m4a").exists());
        let r = sync(&phone, &folder, &ph2, &au2).unwrap();
        assert_eq!(r.got, 1);
        assert_eq!(all(&phone.lock().unwrap()).unwrap()[0].text, "from the Mac");
        assert_eq!(all(&phone.lock().unwrap()).unwrap()[0].audio[0].text, "hello");
        // the phone changes it; the Mac picks that up
        put(&phone.lock().unwrap(), &entry("e1", "2026-12-01T11:00:00Z", "edited on the phone")).unwrap();
        sync(&phone, &folder, &ph2, &au2).unwrap();
        let r = sync(&mac, &folder, &ph1, &au1).unwrap();
        assert_eq!(r.got, 1);
        assert_eq!(all(&mac.lock().unwrap()).unwrap()[0].text, "edited on the phone");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn reads_day_one_entries() {
        let v: Value = serde_json::from_str(r##"{
          "uuid": "ABC123", "creationDate": "2025-03-04T13:05:00Z", "modifiedDate": "2025-03-05T01:00:00Z",
          "text": "# A day\n\n![](dayone-moment://XYZ)\n\n1\\. First\\. Then \\- more\\!\n\n\n\nEnd",
          "tags": ["work", "family"], "starred": true,
          "location": {"localityName": "Fort Mill", "administrativeArea": "SC", "country": "United States", "latitude": 35.0, "longitude": -80.9, "placeName": "Home"},
          "weather": {"temperatureCelsius": 21.5, "conditionsDescription": "Partly Cloudy", "weatherCode": "partly-cloudy-day"},
          "photos": [{"identifier": "XYZ", "md5": "d41d8cd9", "type": "jpeg", "width": 800, "height": 600, "orderInEntry": 0}]
        }"##).unwrap();
        let e = dayone_entry(&v, "Journal", "now").unwrap();
        assert_eq!(e.id, "do-abc123");
        assert_eq!(e.journal, "");
        assert_eq!(e.text, "# A day\n\n1. First. Then - more!\n\nEnd");
        assert_eq!(e.tags, vec!["work", "family"]);
        assert!(e.starred);
        assert_eq!(e.photos[0].name, "d41d8cd9.jpeg");
        let p = e.place.unwrap();
        assert_eq!(p["name"], "Fort Mill");
        assert_eq!(p["label"], "Home, Fort Mill, SC, United States");
        assert_eq!(e.weather.unwrap()["code"], 2);
        let w = dayone_entry(&v, "Work", "now").unwrap();
        assert_eq!(w.journal, "Work");
    }

    #[test]
    fn imports_a_day_one_zip() {
        use std::io::Write;
        let tmp = std::env::temp_dir().join(format!("rr-dayone-photos-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let zpath = tmp.join("export.zip");
        {
            let f = std::fs::File::create(&zpath).unwrap();
            let mut z = zip::ZipWriter::new(f);
            let o = zip::write::SimpleFileOptions::default();
            z.start_file("Journal.json", o).unwrap();
            z.write_all(br#"{"metadata":{"version":"1.0"},"entries":[{"uuid":"U1","creationDate":"2025-01-01T12:00:00Z","text":"Hello","photos":[{"md5":"aa11","type":"jpeg"}],"videos":[{"md5":"v"}]}]}"#).unwrap();
            z.start_file("photos/aa11.jpeg", o).unwrap();
            z.write_all(b"img").unwrap();
            z.finish().unwrap();
        }
        let c = db();
        let r = import_dayone(&c, &zpath, &tmp.join("photos"), None, "now").unwrap();
        assert_eq!((r.entries, r.photos, r.skipped), (1, 1, 1));
        assert!(tmp.join("photos/aa11.jpeg").exists());
        // twice: nothing new
        let r = import_dayone(&c, &zpath, &tmp.join("photos"), None, "now").unwrap();
        assert_eq!(r.entries, 0);
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
