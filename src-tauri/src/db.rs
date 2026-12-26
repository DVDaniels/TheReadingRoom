//! Storage: one SQLite file in the app's data folder.
//! The base schema matches the earlier Python version, so its reader.db can be carried over;
//! newer columns and tables are added on open.

use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::path::Path;

pub const KEEP_PER_FEED: i64 = 200;

pub const DEFAULT_FEEDS: &[(&str, &str)] = &[
    ("Adactio: Journal", "https://adactio.com/journal/rss"),
    ("Smashing Magazine", "https://www.smashingmagazine.com/feed/"),
    ("Chris Coyier", "https://chriscoyier.net/feed/"),
    ("Jim Nielsen", "https://blog.jim-nielsen.com/feed.xml"),
    ("David Daniels", "https://daviddaniels.com/feed/"),
    ("New York Post", "https://nypost.com/feed/"),
    // Help Wanted: job boards that still publish feeds (kept apart from your reading)
    ("We Work Remotely", "https://weworkremotely.com/remote-jobs.rss"),
    ("Remotive", "https://remotive.com/remote-jobs/feed"),
    ("Remote OK", "https://remoteok.com/remote-jobs.rss"),
    ("Authentic Jobs", "https://authenticjobs.com/?feed=job_feed"),
    ("Hacker News: Who is hiring?", "https://hnrss.org/whoishiring/jobs"),
];

#[derive(Serialize, serde::Deserialize, Clone, Debug)]
pub struct Folder {
    pub id: i64,
    pub name: String,
    /// The folder it sits in (folders go two levels deep: a folder, and folders inside it)
    pub parent_id: Option<i64>,
}

#[derive(Serialize, Clone, Debug)]
pub struct Feed {
    pub id: i64,
    pub url: String,
    pub title: String,
    pub site: String,
    pub status: String,
    pub error: String,
    pub last_fetched: Option<String>,
    pub folder_id: Option<i64>,
    /// Stories from the last 30 days, to tell people from publications
    pub recent: i64,
    /// The newest story's date (for the feed checkup: feeds that have gone quiet)
    pub latest: Option<String>,
    /// The feed accepts tips (its value tag): JSON {kind, names, address}, or empty
    pub tips: String,
    /// When it stopped answering (empty while it works), for the feed checkup
    pub err_since: Option<String>,
}

#[derive(Serialize, Clone, Debug)]
pub struct Item {
    pub id: String,
    pub feed_id: i64,
    pub title: String,
    pub link: String,
    pub date: String,
    pub summary: String,
    pub image: String,
    pub audio: String,
    pub shares: String,
    pub read: bool,
    pub saved: bool,
    pub read_at: Option<String>,
    /// Who wrote it, once known (an email's sender; an article's byline after it's opened)
    pub byline: String,
    /// The feed marked it as for paying subscribers or members
    pub paid: bool,
    /// The outside pages it links to (space-separated)
    pub links: String,
    /// Comments the post has, when its feed says; -1 when it doesn't
    pub comments: i64,
    /// The post's topics from its feed, tab-separated
    pub tags: String,
    /// YouTube videos the post shows or links to (video ids, space-separated)
    pub videos: String,
    /// Where its replies are, as a feed (source:comments — rss.chat and other source-namespace feeds)
    pub thread: String,
    /// What it answers (source:inReplyTo): the parent's permalink, its feed and the feed's name, tab-separated
    pub reply: String,
    /// The question it asks its readers, near its end; empty if none (Café › Questions)
    pub ask: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct Highlight {
    pub id: i64,
    pub item_id: String,
    pub text: String,
    pub note: String,
    pub start: i64,
    pub created_at: String,
}

pub struct Cached {
    pub html: String,
    pub byline: String,
}

#[derive(Default)]
pub struct NewItem {
    pub id: String,
    pub title: String,
    pub link: String,
    pub date: String,
    pub summary: String,
    pub image: String,
    pub audio: String,
    pub shares: String,
    pub paid: bool,
    pub links: String,
    pub comments: i64,
    pub tags: String,
    pub videos: String,
    pub thread: String,
    pub reply: String,
    pub ask: String,
}

fn has_column(conn: &Connection, table: &str, col: &str) -> rusqlite::Result<bool> {
    let mut st = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let names = st.query_map([], |r| r.get::<_, String>(1))?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(names.iter().any(|n| n == col))
}

pub fn open(path: &Path, seed_defaults: bool) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS feeds (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            url TEXT UNIQUE NOT NULL,
            title TEXT NOT NULL,
            site TEXT DEFAULT '',
            status TEXT DEFAULT 'pending',
            error TEXT DEFAULT '',
            last_fetched TEXT
        );
        CREATE TABLE IF NOT EXISTS items (
            id TEXT PRIMARY KEY,
            feed_id INTEGER NOT NULL,
            title TEXT NOT NULL,
            link TEXT DEFAULT '',
            date TEXT NOT NULL,
            summary TEXT DEFAULT '',
            read INTEGER DEFAULT 0,
            saved INTEGER DEFAULT 0,
            fetched_at TEXT
        );
        CREATE TABLE IF NOT EXISTS folders (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT UNIQUE NOT NULL COLLATE NOCASE
        );
        CREATE TABLE IF NOT EXISTS highlights (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            item_id TEXT NOT NULL,
            text TEXT NOT NULL,
            note TEXT DEFAULT '',
            start INTEGER DEFAULT -1,
            created_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS highlights_item ON highlights(item_id);
        CREATE INDEX IF NOT EXISTS items_feed_date ON items(feed_id, date);
        CREATE INDEX IF NOT EXISTS items_feed_link ON items(feed_id, link);
        CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT);",
    )?;
    // Version 0.2 additions
    if !has_column(&conn, "feeds", "folder_id")? {
        conn.execute("ALTER TABLE feeds ADD COLUMN folder_id INTEGER", [])?;
    }
    if !has_column(&conn, "feeds", "tips")? {
        conn.execute("ALTER TABLE feeds ADD COLUMN tips TEXT DEFAULT ''", [])?;
    }
    if !has_column(&conn, "items", "image")? {
        conn.execute("ALTER TABLE items ADD COLUMN image TEXT DEFAULT ''", [])?;
    }
    if !has_column(&conn, "items", "read_at")? {
        conn.execute("ALTER TABLE items ADD COLUMN read_at TEXT", [])?;
    }
    // Version 0.3 additions: the reader's cached copy of each article
    if !has_column(&conn, "items", "content")? {
        conn.execute("ALTER TABLE items ADD COLUMN content TEXT", [])?;
    }
    if !has_column(&conn, "items", "byline")? {
        conn.execute("ALTER TABLE items ADD COLUMN byline TEXT", [])?;
    }
    // Saved copies of articles that need downloading again, once each (the "article_cache" step):
    // 2 (version 1.0.1) copies with pictures made before lazy-loaded photos were understood;
    // 3 (version 1.2.2) copies that dropped embedded videos (they left an empty <figure>).
    // (Before 1.2.3 these two steps undid each other's mark, so both ran at every launch.)
    let step: u32 = conn
        .query_row("SELECT value FROM meta WHERE key='article_cache'", [], |r| r.get::<_, String>(0))
        .optional()?
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if step < 2 {
        conn.execute("UPDATE items SET content = NULL, byline = NULL WHERE content LIKE '%<img%' AND link NOT LIKE 'email:%'", [])?;
    }
    if step < 3 {
        conn.execute("UPDATE items SET content = NULL, byline = NULL WHERE content LIKE '%<figure%' AND content NOT LIKE '%#rr-video%' AND link NOT LIKE 'email:%'", [])?;
        conn.execute("INSERT OR REPLACE INTO meta(key, value) VALUES ('article_cache', '3')", [])?;
    }
    // Version 1.0.1: whether we've looked for a story's picture on its web page
    // Version 1.2.3: the feed says a post is for paying subscribers
    // Version 1.2.4: the outside pages a post links to (blog-to-blog conversations)
    // Version 1.2.5: comment counts from feeds
    // Version 1.2.5: a post's topics (feed categories)
    if !has_column(&conn, "items", "tags")? {
        conn.execute("ALTER TABLE items ADD COLUMN tags TEXT DEFAULT ''", [])?;
    }
    // Version 1.4: conversations in feeds (source:comments, source:inReplyTo — rss.chat)
    // Version 1.4.2: the question a post asks its readers (Café › Questions)
    for col in ["thread", "reply", "ask"] {
        if !has_column(&conn, "items", col)? {
            conn.execute(&format!("ALTER TABLE items ADD COLUMN {col} TEXT DEFAULT ''"), [])?;
        }
    }
    if !has_column(&conn, "items", "videos")? {
        conn.execute("ALTER TABLE items ADD COLUMN videos TEXT DEFAULT ''", [])?;
    }
    if !has_column(&conn, "items", "comments")? {
        conn.execute("ALTER TABLE items ADD COLUMN comments INTEGER DEFAULT -1", [])?;
    }
    if !has_column(&conn, "items", "links")? {
        conn.execute("ALTER TABLE items ADD COLUMN links TEXT DEFAULT ''", [])?;
    }
    if !has_column(&conn, "items", "paid")? {
        conn.execute("ALTER TABLE items ADD COLUMN paid INTEGER DEFAULT 0", [])?;
    }
    if !has_column(&conn, "items", "shares")? {
        conn.execute("ALTER TABLE items ADD COLUMN shares TEXT DEFAULT ''", [])?;
    }
    if !has_column(&conn, "items", "audio")? {
        conn.execute("ALTER TABLE items ADD COLUMN audio TEXT DEFAULT ''", [])?;
    }
    if !has_column(&conn, "items", "image_checked")? {
        conn.execute("ALTER TABLE items ADD COLUMN image_checked INTEGER DEFAULT 0", [])?;
    }
    // Version 0.5 additions: change tracking for sync between Macs
    for (table, col) in [("folders", "uid"), ("folders", "updated_at"), ("feeds", "updated_at"),
                         ("items", "marks_at"), ("highlights", "uid"), ("highlights", "updated_at")] {
        if !has_column(&conn, table, col)? {
            conn.execute(&format!("ALTER TABLE {table} ADD COLUMN {col} TEXT"), [])?;
            if (table, col) == ("items", "marks_at") {
                // Stories you'd already read or saved count as marked when you read them.
                conn.execute("UPDATE items SET marks_at = COALESCE(read_at, fetched_at) WHERE read = 1 OR saved = 1", [])?;
            }
            if col == "updated_at" && (table == "feeds" || table == "folders") {
                // Anything from before sync counts as yours (only brand-new starter feeds have no time).
                conn.execute(&format!("UPDATE {table} SET updated_at = '2001-01-01T00:00:00.000Z'"), [])?;
            }
            if (table, col) == ("highlights", "updated_at") {
                conn.execute("UPDATE highlights SET updated_at = created_at", [])?;
            }
        }
    }
    // Version 1.2.3: folders inside folders
    if !has_column(&conn, "folders", "parent_id")? {
        conn.execute("ALTER TABLE folders ADD COLUMN parent_id INTEGER", [])?;
    }
    // Version 1.4.6: since when a feed hasn't answered, and the address a feed had before it moved
    for col in ["err_since", "was"] {
        if !has_column(&conn, "feeds", col)? {
            conn.execute(&format!("ALTER TABLE feeds ADD COLUMN {col} TEXT"), [])?;
        }
    }
    // When you followed it: unlike updated_at, putting it in a folder or renaming it doesn't change this, so an unfollow
    // on another device isn't undone by tidying folders here (David, Dec 25: "I unfollowed and it came back")
    if !has_column(&conn, "feeds", "followed_at")? {
        conn.execute("ALTER TABLE feeds ADD COLUMN followed_at TEXT", [])?;
        conn.execute("UPDATE feeds SET followed_at = updated_at", [])?;
    }
    conn.execute_batch(TRACKING)?;
    // Search everything: a light copy (title, link, a bit of the summary) of stories as they're trimmed away
    conn.execute_batch("CREATE TABLE IF NOT EXISTS archive (id TEXT PRIMARY KEY, feed_id INTEGER, title TEXT NOT NULL, link TEXT DEFAULT '',
        date TEXT NOT NULL, summary TEXT DEFAULT '', read INTEGER DEFAULT 0);
        CREATE INDEX IF NOT EXISTS archive_date ON archive(date);")?;
    if seed_defaults {
        // Starter feeds carry no timestamp, so another Mac's choices always win over them.
        set_applying(&conn, true)?;
        for (title, url) in DEFAULT_FEEDS {
            conn.execute("INSERT OR IGNORE INTO feeds(url, title) VALUES (?1, ?2)", params![url, title])?;
        }
        set_applying(&conn, false)?;
    }
    Ok(conn)
}

/// Triggers that stamp every change you make (and remember deletions), so other Macs can catch up.
/// They stay quiet while changes from another Mac are being applied (the `sync_applying` flag).
const TRACKING: &str = "
    CREATE TABLE IF NOT EXISTS tombstones (kind TEXT NOT NULL, key TEXT NOT NULL, at TEXT NOT NULL, PRIMARY KEY (kind, key));
    UPDATE folders SET uid = lower(hex(randomblob(16))) WHERE uid IS NULL;
    UPDATE highlights SET uid = lower(hex(randomblob(16))) WHERE uid IS NULL;
    CREATE INDEX IF NOT EXISTS items_link ON items(link);

    CREATE TRIGGER IF NOT EXISTS t_folders_ins AFTER INSERT ON folders
      WHEN NOT EXISTS (SELECT 1 FROM meta WHERE key = 'sync_applying')
      BEGIN UPDATE folders SET uid = COALESCE(NEW.uid, lower(hex(randomblob(16)))),
                               updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = NEW.id; END;
    DROP TRIGGER IF EXISTS t_folders_upd;
    CREATE TRIGGER t_folders_upd AFTER UPDATE OF name, parent_id ON folders
      WHEN NOT EXISTS (SELECT 1 FROM meta WHERE key = 'sync_applying')
      BEGIN UPDATE folders SET updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = NEW.id; END;
    CREATE TRIGGER IF NOT EXISTS t_folders_del AFTER DELETE ON folders
      WHEN OLD.uid IS NOT NULL AND NOT EXISTS (SELECT 1 FROM meta WHERE key = 'sync_applying')
      BEGIN INSERT OR REPLACE INTO tombstones VALUES ('folder', OLD.uid, strftime('%Y-%m-%dT%H:%M:%fZ', 'now')); END;

    DROP TRIGGER IF EXISTS t_feeds_ins;
    CREATE TRIGGER t_feeds_ins AFTER INSERT ON feeds
      WHEN NOT EXISTS (SELECT 1 FROM meta WHERE key = 'sync_applying')
      BEGIN UPDATE feeds SET updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now'), followed_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = NEW.id;
            DELETE FROM tombstones WHERE kind = 'feed' AND key = NEW.url; END;
    CREATE TRIGGER IF NOT EXISTS t_feeds_upd AFTER UPDATE OF title, folder_id ON feeds
      WHEN NOT EXISTS (SELECT 1 FROM meta WHERE key = 'sync_applying')
       AND (OLD.title IS NOT NEW.title OR OLD.folder_id IS NOT NEW.folder_id)
      BEGIN UPDATE feeds SET updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = NEW.id; END;
    CREATE TRIGGER IF NOT EXISTS t_feeds_del AFTER DELETE ON feeds
      WHEN NOT EXISTS (SELECT 1 FROM meta WHERE key = 'sync_applying')
      BEGIN INSERT OR REPLACE INTO tombstones VALUES ('feed', OLD.url, strftime('%Y-%m-%dT%H:%M:%fZ', 'now')); END;

    CREATE TRIGGER IF NOT EXISTS t_items_marks AFTER UPDATE OF read, saved ON items
      WHEN NOT EXISTS (SELECT 1 FROM meta WHERE key = 'sync_applying')
       AND (OLD.read IS NOT NEW.read OR OLD.saved IS NOT NEW.saved)
      BEGIN UPDATE items SET marks_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = NEW.id; END;

    CREATE TRIGGER IF NOT EXISTS t_hl_ins AFTER INSERT ON highlights
      WHEN NOT EXISTS (SELECT 1 FROM meta WHERE key = 'sync_applying')
      BEGIN UPDATE highlights SET uid = COALESCE(NEW.uid, lower(hex(randomblob(16)))),
                                  updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = NEW.id; END;
    CREATE TRIGGER IF NOT EXISTS t_hl_upd AFTER UPDATE OF note, text ON highlights
      WHEN NOT EXISTS (SELECT 1 FROM meta WHERE key = 'sync_applying')
      BEGIN UPDATE highlights SET updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = NEW.id; END;
    CREATE TRIGGER IF NOT EXISTS t_hl_del AFTER DELETE ON highlights
      WHEN OLD.uid IS NOT NULL AND NOT EXISTS (SELECT 1 FROM meta WHERE key = 'sync_applying')
      BEGIN INSERT OR REPLACE INTO tombstones VALUES ('highlight', OLD.uid, strftime('%Y-%m-%dT%H:%M:%fZ', 'now')); END;
";

/// While true, the tracking triggers don't stamp changes (used when applying another Mac's changes).
pub fn set_applying(conn: &Connection, on: bool) -> rusqlite::Result<()> {
    if on {
        conn.execute("INSERT OR REPLACE INTO meta(key, value) VALUES ('sync_applying', '1')", [])?;
    } else {
        conn.execute("DELETE FROM meta WHERE key = 'sync_applying'", [])?;
    }
    Ok(())
}

pub fn delete_meta(conn: &Connection, key: &str) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM meta WHERE key=?1", [key])?;
    Ok(())
}

// ---------------------------------------------------------------- folders

pub fn folders(conn: &Connection) -> rusqlite::Result<Vec<Folder>> {
    let mut st = conn.prepare("SELECT id, name, parent_id FROM folders ORDER BY name COLLATE NOCASE")?;
    let rows = st.query_map([], |r| Ok(Folder { id: r.get(0)?, name: r.get(1)?, parent_id: r.get(2)? }))?;
    rows.collect()
}

/// The id of the folder with this name, creating it if needed.
pub fn folder_named(conn: &Connection, name: &str) -> rusqlite::Result<i64> {
    if let Some(id) = conn
        .query_row("SELECT id FROM folders WHERE name=?1 COLLATE NOCASE", [name], |r| r.get(0))
        .optional()?
    {
        return Ok(id);
    }
    conn.execute("INSERT INTO folders(name) VALUES (?1)", [name])?;
    Ok(conn.last_insert_rowid())
}

pub fn folder_name_taken(conn: &Connection, name: &str, except: Option<i64>) -> rusqlite::Result<bool> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM folders WHERE name=?1 COLLATE NOCASE AND id<>?2",
            params![name, except.unwrap_or(-1)],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

pub fn rename_folder(conn: &Connection, id: i64, name: &str) -> rusqlite::Result<()> {
    conn.execute("UPDATE folders SET name=?1 WHERE id=?2", params![name, id])?;
    Ok(())
}

/// The id of a folder with this name inside `parent` (or at the top), creating it if needed. A folder
/// that already exists elsewhere moves there, unless that would make it three levels deep.
pub fn folder_named_in(conn: &Connection, name: &str, parent: Option<i64>) -> rusqlite::Result<i64> {
    let id = folder_named(conn, name)?;
    let parent_is_top: bool = match parent {
        Some(p) => conn.query_row("SELECT parent_id IS NULL FROM folders WHERE id=?1", [p], |r| r.get(0)).optional()?.unwrap_or(false),
        None => false,
    };
    if parent_is_top && parent != Some(id) {
        let has_children: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM folders WHERE parent_id=?1)", [id], |r| r.get(0))?;
        let current: Option<i64> = conn.query_row("SELECT parent_id FROM folders WHERE id=?1", [id], |r| r.get(0))?;
        if !has_children && current != parent {
            set_folder_parent(conn, id, parent)?;
        }
    }
    Ok(id)
}

pub fn set_folder_parent(conn: &Connection, id: i64, parent: Option<i64>) -> rusqlite::Result<()> {
    conn.execute("UPDATE folders SET parent_id=?1 WHERE id=?2", params![parent, id])?;
    Ok(())
}

/// Delete a folder; its feeds stay, unfiled, and folders inside it move up to the top.
pub fn delete_folder(conn: &Connection, id: i64) -> rusqlite::Result<()> {
    conn.execute("UPDATE folders SET parent_id=NULL WHERE parent_id=?1", [id])?;
    conn.execute("UPDATE feeds SET folder_id=NULL WHERE folder_id=?1", [id])?;
    conn.execute("DELETE FROM folders WHERE id=?1", [id])?;
    Ok(())
}

/// One folder of "Sort my feeds": one you have (`folder_id`), or a new one by name; and the feeds that go in it.
#[derive(serde::Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SortGroup {
    #[serde(default)]
    pub folder_id: Option<i64>,
    #[serde(default)]
    pub name: String,
    pub feeds: Vec<i64>,
}

/// What a sort did, so Undo can put exactly that back.
#[derive(Serialize, serde::Deserialize, Default, Debug, PartialEq)]
pub struct Sorted {
    /// folders the sort made
    pub made: Vec<i64>,
    /// (feed, the folder it went into)
    pub moved: Vec<(i64, i64)>,
}

/// Put loose feeds into folders, all together or not at all. Only feeds that are still in no folder move.
pub fn sort_feeds(conn: &mut Connection, groups: &[SortGroup]) -> rusqlite::Result<Sorted> {
    let tx = conn.transaction()?;
    let mut out = Sorted::default();
    for g in groups {
        let mut loose = vec![];
        for id in &g.feeds {
            let free: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM feeds WHERE id=?1 AND (folder_id IS NULL OR folder_id NOT IN (SELECT id FROM folders)))", [id], |r| r.get(0))?;
            if free { loose.push(*id) }
        }
        let name: String = g.name.trim().chars().take(60).collect();
        if loose.is_empty() || (g.folder_id.is_none() && name.is_empty()) { continue }
        let known: Option<i64> = match g.folder_id {
            Some(id) => tx.query_row("SELECT id FROM folders WHERE id=?1", [id], |r| r.get(0)).optional()?,
            None => tx.query_row("SELECT id FROM folders WHERE name=?1 COLLATE NOCASE", [&name], |r| r.get(0)).optional()?,
        };
        let folder = match known {
            Some(id) => id,
            None if name.is_empty() => continue, // a folder that went away meanwhile
            None => { let id = folder_named(&tx, &name)?; out.made.push(id); id }
        };
        for id in loose {
            set_feed_folder(&tx, id, Some(folder))?;
            out.moved.push((id, folder));
        }
    }
    tx.commit()?;
    Ok(out)
}

/// Undo a sort: feeds still where it put them come out again, and the folders it made go if nothing else is in them.
pub fn unsort_feeds(conn: &mut Connection, done: &Sorted) -> rusqlite::Result<usize> {
    let tx = conn.transaction()?;
    let mut n = 0;
    for (feed, folder) in &done.moved {
        n += tx.execute("UPDATE feeds SET folder_id=NULL WHERE id=?1 AND folder_id=?2", params![feed, folder])?;
    }
    for id in &done.made {
        let used: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM feeds WHERE folder_id=?1) OR EXISTS(SELECT 1 FROM folders WHERE parent_id=?1)", [id], |r| r.get(0))?;
        if !used { delete_folder(&tx, *id)?; }
    }
    tx.commit()?;
    Ok(n)
}

/// One folder of "Tidy my folders": where it is (or a new one's name, and the folder it goes inside), and the feeds
/// that move into it, each with the folder it was in when the ideas were made.
#[derive(serde::Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct TidyGroup {
    #[serde(default)]
    pub folder_id: Option<i64>,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub parent: Option<i64>,
    pub feeds: Vec<(i64, Option<i64>)>,
}

/// What a tidy did, so Undo can put exactly that back.
#[derive(Serialize, serde::Deserialize, Default, Debug)]
pub struct Tidied {
    pub made: Vec<i64>,
    /// (feed, the folder it was in, the folder it went into)
    pub moved: Vec<(i64, Option<i64>, i64)>,
    /// folders left empty by it, which it removed
    pub dropped: Vec<Folder>,
}

fn folder_in_use(conn: &Connection, id: i64) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM feeds WHERE folder_id=?1) OR EXISTS(SELECT 1 FROM folders WHERE parent_id=?1)", [id], |r| r.get(0))
}

/// Move feeds between folders, all together or not at all. A feed that has moved since the ideas were made stays put.
/// `drop`: folders to remove if this leaves them with nothing in them.
pub fn tidy_feeds(conn: &mut Connection, groups: &[TidyGroup], drop: &[i64]) -> rusqlite::Result<Tidied> {
    let tx = conn.transaction()?;
    let mut out = Tidied::default();
    for g in groups {
        let mut go = vec![];
        for (id, from) in &g.feeds {
            let there: Option<Option<i64>> = tx.query_row(
                "SELECT (SELECT id FROM folders WHERE id=feeds.folder_id) FROM feeds WHERE id=?1", [id], |r| r.get(0)).optional()?;
            if there == Some(*from) { go.push((*id, *from)) }
        }
        let name: String = g.name.trim().chars().take(60).collect();
        if go.is_empty() { continue }
        let known: Option<i64> = match g.folder_id {
            Some(id) => tx.query_row("SELECT id FROM folders WHERE id=?1", [id], |r| r.get(0)).optional()?,
            None => tx.query_row("SELECT id FROM folders WHERE name=?1 COLLATE NOCASE", [&name], |r| r.get(0)).optional()?,
        };
        let folder = match known {
            Some(id) => id,
            None if g.folder_id.is_some() || name.is_empty() => continue, // a folder that went away meanwhile
            None => { let id = folder_named_in(&tx, &name, g.parent)?; out.made.push(id); id }
        };
        for (id, from) in go {
            if from == Some(folder) { continue }
            set_feed_folder(&tx, id, Some(folder))?;
            out.moved.push((id, from, folder));
        }
    }
    for id in drop {
        let emptied = out.moved.iter().any(|m| m.1 == Some(*id)); // only one this emptied, never one that was already empty
        if !emptied || out.made.contains(id) || folder_in_use(&tx, *id)? { continue }
        if let Some(f) = folders(&tx)?.into_iter().find(|f| f.id == *id) {
            delete_folder(&tx, *id)?;
            out.dropped.push(f);
        }
    }
    tx.commit()?;
    Ok(out)
}

/// Undo a tidy: removed folders come back, feeds still where it put them go back to where they were, and the folders
/// it made go if nothing else is in them.
pub fn untidy_feeds(conn: &mut Connection, done: &Tidied) -> rusqlite::Result<usize> {
    let tx = conn.transaction()?;
    let mut back = std::collections::HashMap::new(); // a removed folder's id, and the one that stands for it now
    for f in &done.dropped {
        let same: Option<i64> = tx.query_row("SELECT id FROM folders WHERE name=?1 COLLATE NOCASE", [&f.name], |r| r.get(0)).optional()?;
        let id = match same {
            Some(id) => id,
            None => {
                tx.execute("INSERT INTO folders(id, name) VALUES (?1, ?2)", params![f.id, f.name])?;
                let top: Option<i64> = match f.parent_id {
                    Some(p) => tx.query_row("SELECT id FROM folders WHERE id=?1 AND parent_id IS NULL", [p], |r| r.get(0)).optional()?,
                    None => None,
                };
                if top.is_some() { set_folder_parent(&tx, f.id, top)?; }
                f.id
            }
        };
        back.insert(f.id, id);
    }
    let mut n = 0;
    for (feed, from, to) in &done.moved {
        let from = from.map(|id| back.get(&id).copied().unwrap_or(id));
        n += tx.execute(
            "UPDATE feeds SET folder_id=(SELECT id FROM folders WHERE id=?1) WHERE id=?2 AND folder_id=?3", params![from, feed, to])?;
    }
    for id in &done.made {
        if !folder_in_use(&tx, *id)? { delete_folder(&tx, *id)?; }
    }
    tx.commit()?;
    Ok(n)
}

pub fn set_feed_folder(conn: &Connection, feed_id: i64, folder_id: Option<i64>) -> rusqlite::Result<()> {
    conn.execute("UPDATE feeds SET folder_id=?1 WHERE id=?2", params![folder_id, feed_id])?;
    Ok(())
}

// ---------------------------------------------------------------- feeds

fn feed_from_row(r: &rusqlite::Row) -> rusqlite::Result<Feed> {
    Ok(Feed {
        id: r.get(0)?,
        url: r.get(1)?,
        title: r.get(2)?,
        site: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
        status: r.get::<_, Option<String>>(4)?.unwrap_or_else(|| "pending".into()),
        error: r.get::<_, Option<String>>(5)?.unwrap_or_default(),
        last_fetched: r.get(6)?,
        folder_id: r.get(7)?,
        recent: r.get(8)?,
        latest: r.get(9)?,
        tips: r.get::<_, Option<String>>(10)?.unwrap_or_default(),
        err_since: r.get(11)?,
    })
}

const FEED_COLS: &str = "id, url, title, site, status, error, last_fetched, folder_id,
    (SELECT COUNT(*) FROM items i WHERE i.feed_id = feeds.id AND i.date >= strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-30 days')) AS recent,
    (SELECT MAX(date) FROM items i WHERE i.feed_id = feeds.id) AS latest, tips, err_since";

pub fn feeds(conn: &Connection) -> rusqlite::Result<Vec<Feed>> {
    let mut st = conn.prepare(&format!("SELECT {FEED_COLS} FROM feeds ORDER BY title COLLATE NOCASE"))?;
    let rows = st.query_map([], feed_from_row)?;
    rows.collect()
}

pub fn feeds_by_ids(conn: &Connection, ids: &[i64]) -> rusqlite::Result<Vec<Feed>> {
    Ok(feeds(conn)?.into_iter().filter(|f| ids.contains(&f.id)).collect())
}

pub fn feed(conn: &Connection, id: i64) -> rusqlite::Result<Option<Feed>> {
    conn.query_row(&format!("SELECT {FEED_COLS} FROM feeds WHERE id=?1"), [id], feed_from_row)
        .optional()
}

/// What the feed says about tips, from its latest read (empty when it no longer says)
pub fn set_tips(conn: &Connection, id: i64, tips: &str) -> rusqlite::Result<()> {
    conn.execute("UPDATE feeds SET tips=?1 WHERE id=?2 AND COALESCE(tips,'')<>?1", params![tips, id])?;
    Ok(())
}

pub fn url_exists(conn: &Connection, url: &str) -> rusqlite::Result<bool> {
    Ok(conn.query_row("SELECT 1 FROM feeds WHERE url=?1", [url], |_| Ok(())).optional()?.is_some())
}

pub fn add_feed(conn: &Connection, url: &str, title: &str, site: &str, folder_id: Option<i64>) -> rusqlite::Result<i64> {
    conn.execute(
        "INSERT INTO feeds(url, title, site, folder_id) VALUES (?1, ?2, ?3, ?4)",
        params![url, title, site, folder_id],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Insert a feed if it isn't there yet; returns the new id when one was added.
/// An existing feed with no folder is moved into `folder_id`.
pub fn add_feed_if_new(conn: &Connection, url: &str, title: &str, folder_id: Option<i64>) -> rusqlite::Result<Option<i64>> {
    let n = conn.execute(
        "INSERT OR IGNORE INTO feeds(url, title, folder_id) VALUES (?1, ?2, ?3)",
        params![url, title, folder_id],
    )?;
    if n > 0 {
        return Ok(Some(conn.last_insert_rowid()));
    }
    if folder_id.is_some() {
        conn.execute("UPDATE feeds SET folder_id=?1 WHERE url=?2 AND folder_id IS NULL", params![folder_id, url])?;
    }
    Ok(None)
}

pub fn remove_feed(conn: &Connection, id: i64) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM highlights WHERE item_id IN (SELECT id FROM items WHERE feed_id=?1)", [id])?;
    conn.execute("DELETE FROM items WHERE feed_id=?1", [id])?;
    conn.execute("DELETE FROM feeds WHERE id=?1", [id])?;
    Ok(())
}

/// What "Add my YouTube subscriptions" did, so Undo can take exactly that back.
#[derive(Serialize, serde::Deserialize, Default, Debug)]
pub struct Followed {
    /// the feeds it added
    pub feeds: Vec<i64>,
    pub folder: Option<i64>,
    /// the folder is new
    pub made: bool,
}

/// Follow YouTube channels (id, name), all together or not at all, in one folder: `folder_id`, or the folder called
/// `name`, made if needed; with neither, in no folder. Channels you already follow stay as and where they are.
pub fn follow_channels(conn: &mut Connection, channels: &[(String, String)], folder_id: Option<i64>, name: &str) -> rusqlite::Result<Followed> {
    let tx = conn.transaction()?;
    let mut have: std::collections::HashSet<String> = {
        let mut st = tx.prepare("SELECT url FROM feeds WHERE url LIKE '%youtube.com/%'")?;
        let l = st.query_map([], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        l.iter().filter_map(|u| crate::youtube::channel_from_url(u)).collect()
    };
    let new: Vec<_> = channels.iter().filter(|(id, _)| crate::ytsubs::is_channel_id(id) && have.insert(id.clone())).collect();
    let mut out = Followed::default();
    if new.is_empty() {
        return Ok(out);
    }
    let name: String = name.trim().chars().take(60).collect();
    let known: Option<i64> = match folder_id {
        Some(id) => tx.query_row("SELECT id FROM folders WHERE id=?1", [id], |r| r.get(0)).optional()?,
        None => tx.query_row("SELECT id FROM folders WHERE name=?1 COLLATE NOCASE", [&name], |r| r.get(0)).optional()?,
    };
    out.folder = known;
    if known.is_none() && !name.is_empty() {
        out.folder = Some(folder_named(&tx, &name)?);
        out.made = true;
    }
    for (id, title) in new {
        let title: String = title.trim().chars().take(200).collect();
        let title = if title.is_empty() { "YouTube channel" } else { &title };
        if let Some(feed) = add_feed_if_new(&tx, &crate::ytsubs::feed_url(id), title, out.folder)? {
            out.feeds.push(feed);
        }
    }
    tx.commit()?;
    Ok(out)
}

/// Undo `follow_channels`: the feeds it added go, and the folder it made too if nothing else is in it.
pub fn unfollow_channels(conn: &mut Connection, done: &Followed) -> rusqlite::Result<usize> {
    let tx = conn.transaction()?;
    let mut n = 0;
    for id in &done.feeds {
        if tx.query_row("SELECT EXISTS(SELECT 1 FROM feeds WHERE id=?1)", [id], |r| r.get(0))? {
            remove_feed(&tx, *id)?;
            n += 1;
        }
    }
    if let (true, Some(id)) = (done.made, done.folder) {
        if !folder_in_use(&tx, id)? { delete_folder(&tx, id)?; }
    }
    tx.commit()?;
    Ok(n)
}

/// Unfollow several feeds at once (the feed checkup), keeping a copy so it can be undone until the next time or
/// until the app closes.
pub fn remove_feeds(conn: &mut Connection, ids: &[i64]) -> rusqlite::Result<usize> {
    let tx = conn.transaction()?;
    let list = if ids.is_empty() { "-1".to_string() } else { ids.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(",") };
    tx.execute_batch(&format!(
        "DROP TABLE IF EXISTS temp.gone_feeds; DROP TABLE IF EXISTS temp.gone_items; DROP TABLE IF EXISTS temp.gone_highlights;
         CREATE TEMP TABLE gone_feeds AS SELECT * FROM main.feeds WHERE id IN ({list});
         CREATE TEMP TABLE gone_items AS SELECT * FROM main.items WHERE feed_id IN ({list});
         CREATE TEMP TABLE gone_highlights AS SELECT * FROM main.highlights WHERE item_id IN (SELECT id FROM main.items WHERE feed_id IN ({list}));"
    ))?;
    let n = tx.query_row("SELECT COUNT(*) FROM temp.gone_feeds", [], |r| r.get::<_, i64>(0))? as usize;
    for id in ids {
        remove_feed(&tx, *id)?;
    }
    tx.commit()?;
    Ok(n)
}

/// Bring back what `remove_feeds` last took away: the feeds, their stories (read and saved marks too) and highlights.
/// Highlights get a new sync id, because the old one may already be marked as deleted on your other devices.
pub fn undo_remove_feeds(conn: &mut Connection) -> rusqlite::Result<usize> {
    let tx = conn.transaction()?;
    let kept: i64 = tx.query_row("SELECT COUNT(*) FROM sqlite_temp_master WHERE name='gone_feeds'", [], |r| r.get(0))?;
    if kept == 0 {
        return Ok(0);
    }
    let n = tx.execute("INSERT OR IGNORE INTO main.feeds SELECT * FROM temp.gone_feeds", [])?;
    // the saved and read marks count as made now, so they also win on a device that already let the feed go
    tx.execute_batch(
        "UPDATE temp.gone_highlights SET uid = lower(hex(randomblob(16)));
         INSERT OR IGNORE INTO main.items SELECT * FROM temp.gone_items WHERE feed_id IN (SELECT id FROM main.feeds);
         INSERT OR IGNORE INTO main.highlights SELECT * FROM temp.gone_highlights WHERE item_id IN (SELECT id FROM main.items);
         DROP TABLE temp.gone_feeds; DROP TABLE temp.gone_items; DROP TABLE temp.gone_highlights;",
    )?;
    tx.commit()?;
    Ok(n)
}

/// A feed that moved: the same feed, with its stories, folder and name, at its new address.
pub fn move_feed(conn: &mut Connection, id: i64, url: &str) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    let old: String = tx.query_row("SELECT url FROM feeds WHERE id=?1", [id], |r| r.get(0))?;
    tx.execute(
        "UPDATE feeds SET url=?1, was=?2, updated_at=strftime('%Y-%m-%dT%H:%M:%fZ', 'now'), followed_at=strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id=?3",
        params![url, old, id],
    )?;
    tx.execute("INSERT OR REPLACE INTO tombstones VALUES ('feed', ?1, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))", [&old])?;
    tx.execute("DELETE FROM tombstones WHERE kind='feed' AND key=?1", [url])?;
    tx.commit()
}

/// What the feed checkup needs to know about a feed before suggesting anything.
#[derive(Serialize, Clone, Debug)]
pub struct FeedFacts {
    pub id: i64,
    /// The usual number of days between its posts (only for feeds quiet for a while, with a few posts to go by)
    pub pace: Option<f64>,
    pub saved: i64,
    pub highlights: i64,
}

pub fn feed_facts(conn: &Connection) -> rusqlite::Result<Vec<FeedFacts>> {
    let mut st = conn.prepare(
        "SELECT f.id, (SELECT COUNT(*) FROM items i WHERE i.feed_id=f.id AND i.saved=1),
                (SELECT COUNT(*) FROM highlights h JOIN items i ON i.id=h.item_id WHERE i.feed_id=f.id),
                COALESCE((SELECT MAX(date) FROM items i WHERE i.feed_id=f.id) < strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-80 days'), 0)
         FROM feeds f WHERE f.url NOT LIKE 'saved:%'",
    )?;
    let rows: Vec<(FeedFacts, bool)> = st
        .query_map([], |r| Ok((FeedFacts { id: r.get(0)?, pace: None, saved: r.get(1)?, highlights: r.get(2)? }, r.get(3)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut dates = conn.prepare("SELECT DISTINCT substr(date, 1, 10) FROM items WHERE feed_id=?1 ORDER BY date DESC LIMIT 13")?;
    let mut out = Vec::with_capacity(rows.len());
    for (mut f, quiet) in rows {
        if quiet {
            let days: Vec<chrono::NaiveDate> = dates
                .query_map([f.id], |r| r.get::<_, String>(0))?
                .filter_map(|d| d.ok().and_then(|d| chrono::NaiveDate::parse_from_str(&d, "%Y-%m-%d").ok()))
                .collect();
            f.pace = usual_gap(&days);
        }
        out.push(f);
    }
    Ok(out)
}

/// The middle gap, in days, between posts (newest first). It takes four posts on different days to call it a pace.
fn usual_gap(days: &[chrono::NaiveDate]) -> Option<f64> {
    if days.len() < 4 {
        return None;
    }
    let mut gaps: Vec<i64> = days.windows(2).map(|w| (w[0] - w[1]).num_days()).collect();
    gaps.sort_unstable();
    let m = gaps.len() / 2;
    Some(if gaps.len() % 2 == 1 { gaps[m] as f64 } else { (gaps[m - 1] + gaps[m]) as f64 / 2.0 })
}

pub fn rename_feed(conn: &Connection, id: i64, title: &str) -> rusqlite::Result<()> {
    conn.execute("UPDATE feeds SET title=?1 WHERE id=?2", params![title, id])?;
    Ok(())
}

// ---------------------------------------------------------------- stories

/// However busy the other feeds are, each feed's newest stories this many are always loaded.
pub const PER_FEED_SHOWN: i64 = 20;

pub fn items(conn: &Connection, limit: i64) -> rusqlite::Result<Vec<Item>> {
    // An email's "links" is its sender's address (mailto:…), so the app can match emails to the people you read
    let mail: i64 = conn.query_row("SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='email_meta'", [], |r| r.get(0))?;
    let links = if mail > 0 {
        "COALESCE(NULLIF(links, ''), (SELECT 'mailto:' || m.from_addr FROM email_meta m WHERE m.link = items.link AND m.from_addr <> ''), '')"
    } else {
        "COALESCE(links, '')"
    };
    let mut st = conn.prepare(&format!(
        "SELECT id, feed_id, title, link, date, summary, image, read, saved, read_at, COALESCE(audio, ''), COALESCE(shares, ''), COALESCE(byline, ''), COALESCE(paid, 0), {links}, COALESCE(comments, -1), COALESCE(tags, ''), COALESCE(videos, ''), COALESCE(thread, ''), COALESCE(reply, ''), COALESCE(ask, '')
         FROM items
         WHERE id IN (SELECT id FROM items ORDER BY date DESC LIMIT ?1)
            OR saved=1 OR id IN (SELECT item_id FROM highlights)
            -- every feed's own newest few too, so a quiet channel or blog isn't empty when busy feeds fill the limit
            OR id IN (SELECT id FROM (SELECT id, ROW_NUMBER() OVER (PARTITION BY feed_id ORDER BY date DESC) AS n FROM items) WHERE n <= ?2)
         ORDER BY date DESC"
    ))?;
    let rows = st.query_map([limit, PER_FEED_SHOWN], |r| {
        Ok(Item {
            id: r.get(0)?,
            feed_id: r.get(1)?,
            title: r.get(2)?,
            link: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
            date: r.get(4)?,
            summary: r.get::<_, Option<String>>(5)?.unwrap_or_default(),
            image: r.get::<_, Option<String>>(6)?.unwrap_or_default(),
            read: r.get::<_, i64>(7)? != 0,
            saved: r.get::<_, i64>(8)? != 0,
            read_at: r.get(9)?,
            audio: r.get(10)?,
            shares: r.get(11)?,
            byline: r.get(12)?,
            paid: r.get::<_, i64>(13)? != 0,
            links: r.get(14)?,
            comments: r.get(15)?,
            tags: r.get(16)?,
            videos: r.get(17)?,
            thread: r.get(18)?,
            reply: r.get(19)?,
            ask: r.get(20)?,
        })
    })?;
    rows.collect()
}

#[allow(dead_code)]
pub fn unread_count(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row("SELECT COUNT(*) FROM items WHERE read=0", [], |r| r.get(0))
}

pub fn mark(conn: &mut Connection, ids: &[String], read: Option<bool>, saved: Option<bool>, now: &str) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    for id in ids {
        if let Some(v) = read {
            if v {
                tx.execute("UPDATE items SET read=1, read_at=COALESCE(read_at, ?1) WHERE id=?2", params![now, id])?;
            } else {
                tx.execute("UPDATE items SET read=0, read_at=NULL WHERE id=?1", params![id])?;
            }
        }
        if let Some(v) = saved {
            tx.execute("UPDATE items SET saved=?1 WHERE id=?2", params![v as i64, id])?;
        }
    }
    tx.commit()
}

/// Newest stories that came without a picture and haven't had their web page checked for one.
pub fn items_needing_image(conn: &Connection, limit: i64) -> rusqlite::Result<Vec<(String, String)>> {
    let mut st = conn.prepare(
        "SELECT id, link FROM items
         WHERE COALESCE(image,'') = '' AND COALESCE(image_checked,0) = 0 AND link LIKE 'http%'
         ORDER BY date DESC LIMIT ?1",
    )?;
    let rows = st.query_map([limit], |r| Ok((r.get(0)?, r.get(1)?)))?.collect();
    rows
}

/// Remember what the web page offered (an empty image means it had none).
pub fn set_page_image(conn: &Connection, id: &str, image: &str) -> rusqlite::Result<()> {
    conn.execute("UPDATE items SET image = CASE WHEN ?1 <> '' THEN ?1 ELSE image END, image_checked = 1 WHERE id = ?2", params![image, id])?;
    Ok(())
}

pub fn feed_error(conn: &Connection, id: i64, msg: &str, now: &str) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE feeds SET status='error', error=?1, last_fetched=?2, err_since=COALESCE(err_since, ?2) WHERE id=?3",
        params![msg, now, id],
    )?;
    Ok(())
}

/// Store a successful fetch. Returns how many stories were new.
pub fn store_fetch(
    conn: &mut Connection,
    feed: &Feed,
    fetched_title: &str,
    site: &str,
    items: &[NewItem],
    now: &str,
) -> rusqlite::Result<usize> {
    let tx = conn.transaction()?;
    // unfollowed while it was being checked: its stories would belong to no feed
    if !tx.query_row("SELECT EXISTS(SELECT 1 FROM feeds WHERE id=?1)", [feed.id], |r| r.get(0))? {
        return Ok(0);
    }
    let mut added = 0;
    for it in items {
        // Already have it (by id, or by link for stories carried over from older versions)?
        let known: Option<(String, String)> = tx
            .query_row(
                "SELECT id, COALESCE(image,'') FROM items WHERE id=?1 OR (feed_id=?2 AND link<>'' AND link=?3)",
                params![it.id, feed.id, it.link],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((id, image)) = known {
            if image.is_empty() && !it.image.is_empty() {
                tx.execute("UPDATE items SET image=?1 WHERE id=?2", params![it.image, id])?;
            }
            if !it.audio.is_empty() {
                tx.execute("UPDATE items SET audio=?1 WHERE id=?2 AND COALESCE(audio,'')=''", params![it.audio, id])?;
            }
            // a video saved before the app read YouTube's descriptions gets its text on the next check
            if !it.summary.is_empty() {
                tx.execute("UPDATE items SET summary=?1 WHERE id=?2 AND COALESCE(summary,'')=''", params![it.summary, id])?;
            }
            if !it.shares.is_empty() {
                tx.execute("UPDATE items SET shares=?1 WHERE id=?2 AND COALESCE(shares,'')=''", params![it.shares, id])?;
            }
            // posts get edited, so keep what they link to now
            if !it.links.is_empty() {
                tx.execute("UPDATE items SET links=?1 WHERE id=?2", params![it.links, id])?;
            }
            // a post can go free later (or behind the paywall), so follow what the feed says now
            tx.execute("UPDATE items SET paid=?1 WHERE id=?2", params![it.paid as i64, id])?;
            if it.comments >= 0 {
                tx.execute("UPDATE items SET comments=?1 WHERE id=?2", params![it.comments, id])?;
            }
            if !it.tags.is_empty() {
                tx.execute("UPDATE items SET tags=?1 WHERE id=?2", params![it.tags, id])?;
            }
            if !it.videos.is_empty() {
                tx.execute("UPDATE items SET videos=?1 WHERE id=?2", params![it.videos, id])?;
            }
            // replies arrive after the post: keep where they are now
            if !it.thread.is_empty() {
                tx.execute("UPDATE items SET thread=?1 WHERE id=?2", params![it.thread, id])?;
            }
            if !it.reply.is_empty() {
                tx.execute("UPDATE items SET reply=?1 WHERE id=?2", params![it.reply, id])?;
            }
            if !it.ask.is_empty() {
                tx.execute("UPDATE items SET ask=?1 WHERE id=?2", params![it.ask, id])?;
            }
            continue;
        }
        tx.execute(
            "INSERT INTO items(id, feed_id, title, link, date, summary, image, fetched_at, audio, shares, paid, links, comments, tags, videos, thread, reply, ask) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18)",
            params![it.id, feed.id, it.title, it.link, it.date, it.summary, it.image, now, it.audio, it.shares, it.paid as i64, it.links, it.comments, it.tags, it.videos, it.thread, it.reply, it.ask],
        )?;
        added += 1;
    }
    // Replace a placeholder name (the bare web address) with the feed's own title.
    let host = url::Url::parse(&feed.url).ok().and_then(|u| u.host_str().map(|h| h.to_string())).unwrap_or_default();
    let title = if !fetched_title.is_empty() && (feed.title.is_empty() || feed.title == host) {
        fetched_title.to_string()
    } else {
        feed.title.clone()
    };
    let site = if site.is_empty() { feed.site.clone() } else { site.to_string() };
    tx.execute(
        "UPDATE feeds SET status='ok', error='', err_since=NULL, site=?1, title=?2, last_fetched=?3 WHERE id=?4",
        params![site, title, now, feed.id],
    )?;
    // Before trimming old stories away, keep a light copy of them for Search everything
    tx.execute(
        "INSERT OR IGNORE INTO archive(id, feed_id, title, link, date, summary, read)
           SELECT id, feed_id, title, link, date, substr(COALESCE(summary, ''), 1, 400), read FROM items WHERE feed_id=?1 AND saved=0
           AND id NOT IN (SELECT item_id FROM highlights)
           AND id NOT IN (SELECT id FROM items WHERE feed_id=?1 ORDER BY date DESC LIMIT ?2)",
        params![feed.id, KEEP_PER_FEED],
    )?;
    tx.execute(
        "DELETE FROM items WHERE feed_id=?1 AND saved=0
           AND id NOT IN (SELECT item_id FROM highlights)
           AND id NOT IN (SELECT id FROM items WHERE feed_id=?1 ORDER BY date DESC LIMIT ?2)",
        params![feed.id, KEEP_PER_FEED],
    )?;
    tx.commit()?;
    Ok(added)
}

// ---------------------------------------------------------------- reader copy

pub fn item_link(conn: &Connection, id: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row("SELECT link FROM items WHERE id=?1", [id], |r| r.get(0)).optional()
}

pub fn cached_article(conn: &Connection, id: &str) -> rusqlite::Result<Option<Cached>> {
    conn.query_row(
        "SELECT content, COALESCE(byline,'') FROM items WHERE id=?1 AND content IS NOT NULL AND content<>''",
        [id],
        |r| Ok(Cached { html: r.get(0)?, byline: r.get(1)? }),
    )
    .optional()
}

pub fn cache_article(conn: &Connection, id: &str, html: &str, byline: &str) -> rusqlite::Result<()> {
    conn.execute("UPDATE items SET content=?1, byline=?2 WHERE id=?3", params![html, byline, id])?;
    Ok(())
}

// ---------------------------------------------------------------- highlights and notes

pub fn highlights(conn: &Connection) -> rusqlite::Result<Vec<Highlight>> {
    let mut st = conn.prepare("SELECT id, item_id, text, COALESCE(note,''), COALESCE(start,-1), created_at FROM highlights ORDER BY created_at")?;
    let rows = st.query_map([], |r| {
        Ok(Highlight { id: r.get(0)?, item_id: r.get(1)?, text: r.get(2)?, note: r.get(3)?, start: r.get(4)?, created_at: r.get(5)? })
    })?;
    rows.collect()
}

pub fn add_highlight(conn: &Connection, item_id: &str, text: &str, note: &str, start: i64, now: &str) -> rusqlite::Result<i64> {
    conn.execute(
        "INSERT INTO highlights(item_id, text, note, start, created_at) VALUES (?1,?2,?3,?4,?5)",
        params![item_id, text, note, start, now],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn set_note(conn: &Connection, id: i64, note: &str) -> rusqlite::Result<()> {
    conn.execute("UPDATE highlights SET note=?1 WHERE id=?2", params![note, id])?;
    Ok(())
}

pub fn delete_highlight(conn: &Connection, id: i64) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM highlights WHERE id=?1", [id])?;
    Ok(())
}

pub fn get_meta(conn: &Connection, key: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row("SELECT value FROM meta WHERE key=?1", [key], |r| r.get(0)).optional()
}

pub fn set_meta(conn: &Connection, key: &str, value: &str) -> rusqlite::Result<()> {
    conn.execute("INSERT OR REPLACE INTO meta(key, value) VALUES (?1, ?2)", params![key, value])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checkup_db(name: &str) -> Connection {
        let dir = std::env::temp_dir().join(format!("rr-checkup-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        open(&dir.join("t.db"), false).unwrap()
    }
    fn posts(c: &mut Connection, feed_id: i64, dates: &[&str]) {
        let f = feed(c, feed_id).unwrap().unwrap();
        let items: Vec<NewItem> = dates.iter().map(|d| NewItem {
            id: format!("{feed_id}-{d}"), title: "T".into(), link: format!("https://x{feed_id}.com/{d}"), date: format!("{d}T00:00:00Z"), comments: -1, ..Default::default()
        }).collect();
        store_fetch(c, &f, "", "", &items, "2026-12-01T00:00:00Z").unwrap();
    }

    #[test]
    fn sort_loose_feeds_and_undo() {
        let mut c = checkup_db("sort");
        c.execute("DELETE FROM feeds", []).unwrap();
        let mine = folder_named(&c, "Food & Gardens").unwrap();
        let kept = add_feed(&c, "https://kept.example/feed", "Kept", "", Some(mine)).unwrap();
        let ids: Vec<i64> = (0..4).map(|i| add_feed(&c, &format!("https://f{i}.example/feed"), &format!("F{i}"), "", None).unwrap()).collect();
        let at = |c: &Connection, id: i64| -> Option<i64> { c.query_row("SELECT folder_id FROM feeds WHERE id=?1", [id], |r| r.get(0)).unwrap() };
        let g = |folder_id, name: &str, feeds: &[i64]| SortGroup { folder_id, name: name.into(), feeds: feeds.to_vec() };
        let done = sort_feeds(&mut c, &[
            g(None, "Books", &[ids[0], ids[1], kept]),
            g(Some(mine), "", &[ids[2]]),
            g(Some(99_999), "", &[ids[3]]),
            g(None, "  ", &[ids[3]]),
        ]).unwrap();
        assert_eq!(done.made.len(), 1);
        assert_eq!(done.moved.len(), 3);
        assert_eq!(at(&c, kept), Some(mine), "a feed in your own folder never moves");
        assert_eq!(at(&c, ids[2]), Some(mine));
        assert_eq!(at(&c, ids[3]), None);
        // a name you already use joins that folder, any case
        let again = sort_feeds(&mut c, &[g(None, "books", &[ids[3]])]).unwrap();
        assert!(again.made.is_empty());
        assert_eq!(at(&c, ids[3]), at(&c, ids[0]));
        // Undo leaves alone what you moved since, and a folder that still holds something
        set_feed_folder(&c, ids[1], Some(mine)).unwrap();
        assert_eq!(unsort_feeds(&mut c, &done).unwrap(), 2);
        assert_eq!((at(&c, ids[0]), at(&c, ids[1]), at(&c, ids[2])), (None, Some(mine), None));
        assert!(folders(&c).unwrap().iter().any(|f| f.name == "Books"), "the second sort still uses it");
        assert_eq!(unsort_feeds(&mut c, &again).unwrap(), 1);
        let left = Sorted { made: done.made, moved: vec![] };
        unsort_feeds(&mut c, &left).unwrap();
        assert_eq!(folders(&c).unwrap().iter().map(|f| f.name.clone()).collect::<Vec<_>>(), ["Food & Gardens"]);
        assert_eq!(at(&c, kept), Some(mine));
    }

    #[test]
    fn tidy_folders_and_undo() {
        let mut c = checkup_db("tidy");
        c.execute("DELETE FROM feeds", []).unwrap();
        let [tech, food, recipes, empty] = ["Tech", "Food", "Recipes", "Empty"].map(|n| folder_named(&c, n).unwrap());
        let sub = folder_named_in(&c, "Bread", Some(food)).unwrap();
        let mut n = 0;
        let mut add = |c: &Connection, f: Option<i64>| { n += 1; add_feed(c, &format!("https://t{n}.example/feed"), &format!("T{n}"), "", f).unwrap() };
        let (code, code2, soup, stew, rye, loose, loaf) = (add(&c, Some(tech)), add(&c, Some(tech)), add(&c, Some(recipes)), add(&c, Some(food)), add(&c, Some(tech)), add(&c, None), add(&c, Some(sub)));
        let all = [code, code2, soup, stew, rye, loose, loaf];
        let at = |c: &Connection| -> Vec<Option<i64>> { all.iter().map(|id| c.query_row("SELECT folder_id FROM feeds WHERE id=?1", [id], |r| r.get(0)).unwrap()).collect() };
        let shape = |c: &Connection| folders(c).unwrap().into_iter().map(|f| (f.id, f.name, f.parent_id)).collect::<Vec<_>>();
        let (was, had) = (at(&c), shape(&c));
        let ideas = [
            TidyGroup { folder_id: None, name: "Web & Coding".into(), parent: Some(tech), feeds: vec![(code, Some(tech)), (code2, Some(tech))] },
            TidyGroup { folder_id: Some(food), name: String::new(), parent: None, feeds: vec![(soup, Some(recipes)), (rye, Some(tech)), (loose, None), (loaf, Some(sub)), (stew, Some(recipes))] },
            TidyGroup { folder_id: Some(99_999), name: "Gone".into(), parent: None, feeds: vec![(rye, Some(food))] },
        ];
        let done = tidy_feeds(&mut c, &ideas, &[recipes, sub, tech, empty]).unwrap();
        assert_eq!((done.made.len(), done.moved.len()), (1, 6), "stew wasn't where the idea said, so it stays");
        let web = done.made[0];
        assert_eq!(at(&c), [Some(web), Some(web), Some(food), Some(food), Some(food), Some(food), Some(food)]);
        assert_eq!(folders(&c).unwrap().iter().find(|f| f.id == web).unwrap().parent_id, Some(tech));
        assert_eq!(done.dropped.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["Recipes", "Bread"], "Tech still holds a folder; Empty was empty before");
        assert_eq!(untidy_feeds(&mut c, &done).unwrap(), 6);
        assert_eq!((at(&c), shape(&c)), (was, had), "Undo puts everything back, folders inside folders too");
        // Undo leaves alone what you moved since, and joins a folder you've made again under the same name
        let done = tidy_feeds(&mut c, &ideas, &[recipes, sub]).unwrap();
        set_feed_folder(&c, code, None).unwrap();
        let again = folder_named(&c, "recipes").unwrap();
        assert_eq!(untidy_feeds(&mut c, &done).unwrap(), 5);
        let now = at(&c);
        assert_eq!((now[0], now[1], now[2], now[6]), (None, Some(tech), Some(again), Some(sub)));
        assert!(!folders(&c).unwrap().iter().any(|f| f.name == "Web & Coding"));
    }

    #[test]
    fn unfollow_several_and_undo() {
        let mut c = checkup_db("undo");
        let folder = folder_named(&c, "Friends").unwrap();
        let a = add_feed(&c, "https://a.com/feed", "A", "", Some(folder)).unwrap();
        let b = add_feed(&c, "https://b.com/feed", "B", "", None).unwrap();
        let keep = add_feed(&c, "https://k.com/feed", "K", "", None).unwrap();
        posts(&mut c, a, &["2024-01-01", "2024-02-01"]);
        posts(&mut c, b, &["2024-01-01"]);
        posts(&mut c, keep, &["2024-01-01"]);
        mark(&mut c, &[format!("{a}-2024-01-01")], Some(true), Some(true), "2026-12-01T00:00:00Z").unwrap();
        add_highlight(&c, &format!("{a}-2024-01-01"), "words", "a note", 0, "2026-12-01T00:00:00Z").unwrap();
        let old_uid: String = c.query_row("SELECT uid FROM highlights", [], |r| r.get(0)).unwrap();

        assert_eq!(remove_feeds(&mut c, &[a, b]).unwrap(), 2);
        assert_eq!(feeds(&c).unwrap().len(), 1);
        assert!(highlights(&c).unwrap().is_empty());

        assert_eq!(undo_remove_feeds(&mut c).unwrap(), 2);
        assert_eq!(feed(&c, a).unwrap().unwrap().folder_id, Some(folder));
        let it = items(&c, 50).unwrap();
        assert_eq!(it.len(), 4);
        let saved = it.iter().find(|i| i.saved).unwrap();
        assert!(saved.read);
        assert_eq!(highlights(&c).unwrap()[0].note, "a note");
        let uid: String = c.query_row("SELECT uid FROM highlights", [], |r| r.get(0)).unwrap();
        assert_ne!(uid, old_uid, "its old id is marked deleted for other devices");
        let gone: i64 = c.query_row("SELECT COUNT(*) FROM tombstones WHERE kind='feed'", [], |r| r.get(0)).unwrap();
        assert_eq!(gone, 0);
        assert_eq!(undo_remove_feeds(&mut c).unwrap(), 0, "only once");
    }

    #[test]
    fn checkup_facts_and_errors() {
        let mut c = checkup_db("facts");
        let slow = add_feed(&c, "https://slow.com/feed", "Slow", "", None).unwrap();
        let new = add_feed(&c, "https://new.com/feed", "New", "", None).unwrap();
        add_feed(&c, "saved:pages", "Saved pages", "", None).unwrap();
        posts(&mut c, slow, &["2023-01-01", "2023-07-01", "2024-01-01", "2024-07-01"]);
        posts(&mut c, new, &["2024-07-01"]);
        let f = feed_facts(&c).unwrap();
        assert_eq!(f.len(), 2, "saved pages isn't a feed to clean up");
        assert_eq!(f.iter().find(|x| x.id == slow).unwrap().pace, Some(182.0));
        assert_eq!(f.iter().find(|x| x.id == new).unwrap().pace, None);

        feed_error(&c, slow, "404", "2026-12-02T00:00:00Z").unwrap();
        feed_error(&c, slow, "404", "2026-12-05T00:00:00Z").unwrap();
        assert_eq!(feed(&c, slow).unwrap().unwrap().err_since.as_deref(), Some("2026-12-02T00:00:00Z"));
        posts(&mut c, slow, &["2026-01-01"]);
        assert_eq!(feed(&c, slow).unwrap().unwrap().err_since, None);
    }

    #[test]
    fn folders_and_upgrade() {
        let dir = std::env::temp_dir().join(format!("rr-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.db");
        let _ = std::fs::remove_file(&path);
        // an old-style database without the 0.2 columns
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch("CREATE TABLE feeds (id INTEGER PRIMARY KEY AUTOINCREMENT, url TEXT UNIQUE NOT NULL, title TEXT NOT NULL, site TEXT DEFAULT '', status TEXT DEFAULT 'pending', error TEXT DEFAULT '', last_fetched TEXT);
                CREATE TABLE items (id TEXT PRIMARY KEY, feed_id INTEGER NOT NULL, title TEXT NOT NULL, link TEXT DEFAULT '', date TEXT NOT NULL, summary TEXT DEFAULT '', read INTEGER DEFAULT 0, saved INTEGER DEFAULT 0, fetched_at TEXT);
                INSERT INTO feeds(url,title) VALUES ('https://a.com/feed','A');").unwrap();
        }
        let mut c = open(&path, false).unwrap();
        let f = folder_named(&c, "Web Design").unwrap();
        assert_eq!(folder_named(&c, "web design").unwrap(), f);
        set_feed_folder(&c, 1, Some(f)).unwrap();
        assert_eq!(feeds(&c).unwrap()[0].folder_id, Some(f));
        let feed = feed(&c, 1).unwrap().unwrap();
        let it = NewItem { id: "x".into(), title: "T".into(), link: "https://a.com/1".into(), date: "2026-10-28T00:00:00Z".into(), summary: "".into(), image: "https://a.com/i.jpg".into(), audio: String::new(), shares: String::new(), paid: false, links: String::new(), comments: -1, tags: String::new(), videos: String::new(), ..Default::default() };
        store_fetch(&mut c, &feed, "A", "", &[it], "2026-10-28T01:00:00Z").unwrap();
        mark(&mut c, &["x".into()], Some(true), None, "2026-10-28T02:00:00Z").unwrap();
        let i = &items(&c, 10).unwrap()[0];
        assert!(i.read && i.read_at.as_deref() == Some("2026-10-28T02:00:00Z") && i.image.ends_with("i.jpg"));
        // Folders inside folders: Blogroll › Charlotte NC; deleting Blogroll moves Charlotte NC to the top
        let blogroll = folder_named(&c, "Blogroll").unwrap();
        let clt = folder_named_in(&c, "Charlotte NC", Some(blogroll)).unwrap();
        assert_eq!(folders(&c).unwrap().iter().find(|x| x.id == clt).unwrap().parent_id, Some(blogroll));
        // never three deep: a folder inside Charlotte NC stays at the top
        let deeper = folder_named_in(&c, "Plaza Midwood", Some(clt)).unwrap();
        assert_eq!(folders(&c).unwrap().iter().find(|x| x.id == deeper).unwrap().parent_id, None);
        delete_folder(&c, blogroll).unwrap();
        assert_eq!(folders(&c).unwrap().iter().find(|x| x.id == clt).unwrap().parent_id, None);
        delete_folder(&c, f).unwrap();
        assert_eq!(feeds(&c).unwrap()[0].folder_id, None);
        // A saved copy with a picture survives opening the database again (it used to be wiped each launch)
        cache_article(&c, "x", "<p><img src=\"https://a.com/i.jpg\"><figure>f</figure></p>", "Ann").unwrap();
        drop(c);
        let c = open(&path, false).unwrap();
        let c = { drop(c); open(&path, false).unwrap() };
        assert_eq!(cached_article(&c, "x").unwrap().map(|k| k.byline), Some("Ann".to_string()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn quiet_feeds_still_load() {
        // A busy feed fills the limit with newer stories; the quiet one's videos still come in
        let dir = std::env::temp_dir().join(format!("rr-quiet-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("q.db");
        let _ = std::fs::remove_file(&path);
        let mut c = open(&path, false).unwrap();
        let busy = add_feed(&c, "https://busy.example/feed", "Busy", "", None).unwrap();
        let quiet = add_feed(&c, "https://www.youtube.com/feeds/videos.xml?channel_id=UCq", "Quiet", "", None).unwrap();
        let mk = |id: String, day: u32| NewItem { id: id.clone(), title: id.clone(), link: format!("https://x/{id}"), date: format!("2026-11-{day:02}T00:00:00Z"), summary: "".into(), image: "".into(), audio: String::new(), shares: String::new(), paid: false, links: String::new(), comments: -1, tags: String::new(), videos: String::new(), ..Default::default() };
        let b: Vec<NewItem> = (0..50).map(|n| mk(format!("b{n}"), 15 + (n % 5))).collect();
        let q: Vec<NewItem> = (0..30).map(|n| mk(format!("q{n}"), 1 + (n % 7))).collect();
        let fb = feed(&c, busy).unwrap().unwrap();
        let fq = feed(&c, quiet).unwrap().unwrap();
        store_fetch(&mut c, &fb, "Busy", "", &b, "2026-11-19T00:00:00Z").unwrap();
        store_fetch(&mut c, &fq, "Quiet", "", &q, "2026-11-19T00:00:00Z").unwrap();
        let got = items(&c, 10).unwrap();
        assert_eq!(got.iter().filter(|i| i.feed_id == quiet).count(), PER_FEED_SHOWN as usize);
        assert_eq!(got.iter().filter(|i| i.feed_id == busy).count(), PER_FEED_SHOWN as usize);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn youtube_subscriptions_come_and_go() {
        let dir = std::env::temp_dir().join(format!("rr-ytsubs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("y.db");
        let _ = std::fs::remove_file(&path);
        let mut c = open(&path, false).unwrap();
        let id = |x: &str| format!("UC{}", x.repeat(22));
        // one you follow already, through its uploads list, stays as it is
        let mine = add_feed(&c, &format!("https://www.youtube.com/feeds/videos.xml?playlist_id=UULF{}", "a".repeat(22)), "Mine", "", None).unwrap();
        let list = vec![(id("a"), "A".to_string()), (id("b"), "B".into()), (id("b"), "B again".into()), (id("c"), " ".into()), ("nope".into(), "X".into())];
        let done = follow_channels(&mut c, &list, None, "YouTube").unwrap();
        assert_eq!((done.feeds.len(), done.made), (2, true));
        let l = feeds(&c).unwrap();
        assert_eq!(l.iter().find(|f| f.id == mine).unwrap().folder_id, None);
        assert_eq!(l.iter().find(|f| f.id == done.feeds[0]).unwrap().folder_id, done.folder);
        // again: nothing to add, no second folder; a folder of yours is used and kept
        assert!(follow_channels(&mut c, &list, None, "youtube").unwrap().feeds.is_empty());
        let more = follow_channels(&mut c, &[(id("d"), "D".into())], done.folder, "").unwrap();
        assert_eq!((more.folder, more.made), (done.folder, false));
        let loose = follow_channels(&mut c, &[(id("e"), "E".into())], None, "").unwrap();
        assert_eq!(loose.folder, None);
        // a check that finishes after Undo leaves no stories behind
        let gone = feed(&c, more.feeds[0]).unwrap().unwrap();
        assert_eq!(unfollow_channels(&mut c, &more).unwrap(), 1);
        let item = NewItem { id: "v1".into(), title: "V".into(), date: "2026-12-01T00:00:00Z".into(), comments: -1, ..Default::default() };
        assert_eq!(store_fetch(&mut c, &gone, "D", "", &[item], "2026-12-02T00:00:00Z").unwrap(), 0);
        assert!(items(&c, 10).unwrap().is_empty());
        assert_eq!(folders(&c).unwrap().len(), 1);
        assert_eq!(unfollow_channels(&mut c, &done).unwrap(), 2);
        assert!(folders(&c).unwrap().is_empty());
        assert_eq!(unfollow_channels(&mut c, &done).unwrap(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}


// ---------------------------------------------------------------- search everything

#[derive(Serialize, Clone, Debug)]
pub struct Found {
    pub id: String,
    pub feed_id: i64,
    pub feed: String,
    pub title: String,
    pub link: String,
    pub date: String,
    pub summary: String,
    /// still in the app (opens in the reader) or only in the archive (opens on the web)
    pub kept: bool,
}

/// Every story whose title or summary has all the words, newest first: the ones still kept and the archive.
pub fn search_all(conn: &Connection, query: &str, limit: i64) -> rusqlite::Result<Vec<Found>> {
    let words: Vec<String> = query.split_whitespace().filter(|w| w.chars().count() > 1).take(6)
        .map(|w| format!("%{}%", w.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"))).collect();
    if words.is_empty() { return Ok(vec![]); }
    let cond = |t: &str| words.iter().enumerate()
        .map(|(i, _)| format!("({t}.title LIKE ?{n} ESCAPE '\\' OR {t}.summary LIKE ?{n} ESCAPE '\\')", n = i + 1))
        .collect::<Vec<_>>().join(" AND ");
    let sql = format!(
        "SELECT * FROM (
           SELECT i.id, i.feed_id, COALESCE(f.title, ''), i.title, i.link, i.date, substr(COALESCE(i.summary, ''), 1, 300), 1 FROM items i LEFT JOIN feeds f ON f.id = i.feed_id WHERE {a}
           UNION ALL
           SELECT a.id, a.feed_id, COALESCE(f.title, ''), a.title, a.link, a.date, a.summary, 0 FROM archive a LEFT JOIN feeds f ON f.id = a.feed_id
             WHERE {b} AND a.id NOT IN (SELECT id FROM items))
         ORDER BY 6 DESC LIMIT {limit}", a = cond("i"), b = cond("a"));
    let mut st = conn.prepare(&sql)?;
    let rows = st.query_map(rusqlite::params_from_iter(words.iter()), |r| Ok(Found {
        id: r.get(0)?, feed_id: r.get::<_, Option<i64>>(1)?.unwrap_or(0), feed: r.get(2)?, title: r.get(3)?, link: r.get(4)?,
        date: r.get(5)?, summary: r.get(6)?, kept: r.get::<_, i64>(7)? == 1,
    }))?;
    rows.collect()
}
