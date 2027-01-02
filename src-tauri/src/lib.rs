//! The Reading Room — app wiring: window, menus, background refresh and the commands the page calls.

mod article;
mod audiobooks;
mod bookmark;
mod channels;
mod db;
mod discover;
mod feeds;
mod lists;
mod opml;
mod reply;
mod social;
mod tumblr;
mod flickr;
mod unsplash;
mod micropub;
mod sources;
mod sync;
mod topics;
mod watch;
mod share;
mod email;
mod webmention;
mod fedi;
mod review;
mod appicon;
mod youtube;
mod ytsubs;
mod offline;
mod daybook;
mod deviceauth;
mod journal;
mod mybooks;
mod locbooks;
mod speech;
mod spell;
mod goodweb;
mod mycomments;
mod readers;

use futures::stream::{self, StreamExt};
use rusqlite::Connection;
use serde::Serialize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
#[cfg(desktop)]
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::{AppHandle, Emitter, Manager, State};
#[cfg(desktop)]
use tauri::{WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;
#[cfg(mobile)]
use tauri_plugin_icloud_folder::FolderExt;

const REFRESH_EVERY: Duration = Duration::from_secs(30 * 60);
/// When no feed answered (this device looks offline), try again this soon instead.
const OFFLINE_RETRY: Duration = Duration::from_secs(3 * 60);
const ITEM_LIMIT: i64 = 2000;

pub struct AppState {
    db: Mutex<Connection>,
    refreshing: AtomicBool,
    /// The last feed check stopped because nothing answered
    offline: AtomicBool,
    finding_images: AtomicBool,
    discovering: AtomicBool,
    client: reqwest::Client,
    sync: Mutex<SyncInfo>,
    sync_now: tokio::sync::Notify,
    /// The window has its first list of stories. Until then the launch refresh and sync wait, so the
    /// stories already saved on this device show first instead of queueing behind them for the database.
    window_ready: AtomicBool,
}

#[derive(Default)]
struct SyncInfo {
    last_sync: Option<String>,
    error: Option<String>,
    peers: Vec<(String, String)>, // name, last written
    last_written: Option<sync::SyncFile>,
}

const SYNC_EVERY: Duration = Duration::from_secs(30);
/// At launch, the longest the first refresh and sync wait for the window to show the saved stories.
const LAUNCH_WAIT: Duration = Duration::from_secs(6);
/// While feeds come in, the window is told about new stories at most this often (each telling reloads the list).
const NEWS_EVERY: Duration = Duration::from_secs(3);

/// Wait (briefly) until the window has shown the stories already on this device.
async fn wait_for_window(st: &Shared) {
    let start = std::time::Instant::now();
    while !st.window_ready.load(Ordering::SeqCst) && start.elapsed() < LAUNCH_WAIT {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// How far a refresh has got, for the bar under the title: feeds checked of feeds to check.
#[derive(Serialize, Clone)]
struct RefreshProgress {
    running: bool,
    done: usize,
    total: usize,
    /// The check stopped early because no feed answered: this device looks to be offline
    offline: bool,
}

pub(crate) type Shared = Arc<AppState>;
// Commands that take the database lock run with #[tauri::command(async)], off the main thread (David, Dec 2: the
// app locked up opening a story on Today). A plain #[tauri::command] runs on the main thread, so while a refresh or
// a sync round held the database, opening a story (which marks it read) froze the whole window until they let go.

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    folders: Vec<db::Folder>,
    feeds: Vec<db::Feed>,
    items: Vec<db::Item>,
    highlights: Vec<db::Highlight>,
    mutes: Vec<String>,
    prefs: serde_json::Value,
    lists: Vec<lists::ListView>,
    refreshing: bool,
    offline: bool,
    last_refresh: Option<String>,
}

#[derive(Serialize)]
struct Added {
    id: i64,
    title: String,
}

/// Something you changed should reach your other devices: sync now instead of waiting for the next round.
/// (iPhone and iPad pause the app soon after you leave it, so waiting 30 seconds can mean never.)
fn changed(state: &Shared) {
    state.sync_now.notify_one();
}

fn err<E: std::fmt::Display>(e: E) -> String {
    format!("Something went wrong saving your reader ({e}).")
}

// ------------------------------------------------------------------ refresh

/// Check feeds (all of them, or just some). Says whether it gave up because nothing answered.
async fn refresh_feeds(app: AppHandle, only: Option<Vec<i64>>) -> bool {
    let st: Shared = app.state::<Shared>().inner().clone();
    if st.refreshing.swap(true, Ordering::SeqCst) {
        return false; // already running
    }
    // Just the progress, not a whole reload: the list stays as it is until stories arrive.
    let _ = app.emit("refresh-progress", RefreshProgress { running: true, done: 0, total: 0, offline: false });

    // Followed lists first, so feeds that just joined one are fetched in this same round.
    if only.is_none() {
        let due = lists::due(&st.db.lock().unwrap()).unwrap_or_default();
        for (title, r) in check_lists(&st, due).await {
            if let Ok(a) = r {
                if !a.new_ids.is_empty() || a.pending > 0 || a.left > 0 {
                    let _ = app.emit("list-news", serde_json::json!({ "title": title, "added": a.new_ids.len(), "pending": a.pending, "left": a.left }));
                }
            }
        }
    }

    let list = {
        let conn = st.db.lock().unwrap();
        match &only {
            Some(ids) => db::feeds_by_ids(&conn, ids),
            None => db::feeds(&conn),
        }
        .unwrap_or_default()
    };

    // Each feed is stored as soon as it answers (not after the slowest one), and the window hears about
    // new stories every few seconds, so they appear while the rest are still being checked.
    let total = list.len();
    let _ = app.emit("refresh-progress", RefreshProgress { running: true, done: 0, total, offline: false });
    let now = feeds::now_iso();
    let mut fetches = stream::iter(list)
        .map(|feed| {
            let client = st.client.clone();
            async move {
                let r = feeds::fetch_patient(&client, &feed.url).await;
                (feed, r)
            }
        })
        .buffer_unordered(6);
    let (mut done, mut fresh) = (0usize, false);
    // Feeds that gave no answer wait here until one does: when none does, the trouble is this device's connection, so
    // the check stops and no feed is marked as unreachable for it.
    let (mut answered, mut missed, mut offline) = (0usize, Vec::<(i64, String)>::new(), false);
    let mut told = std::time::Instant::now();
    let mut told_progress = std::time::Instant::now();
    while let Some((feed, r)) = fetches.next().await {
        match &r {
            Err(e) if feeds::never_answered(e) => {
                missed.push((feed.id, e.clone()));
                if feeds::seems_offline(missed.len(), answered, total) {
                    offline = true;
                    break;
                }
            }
            _ if share::is_saved_feed(&feed.url) => {} // nothing was asked of the web
            _ => answered += 1,
        }
        // One feed at a time, letting go of the database between feeds, so opening or marking a story
        // never waits for hundreds of feeds to be stored.
        {
            let mut conn = st.db.lock().unwrap();
            match r {
                Ok(mut f) => {
                    if watch::is_watch(&feed.url) {
                        watch::finalize(&conn, &feed.title, &mut f);
                    }
                    let items = feeds::to_new_items(feed.id, &f.items);
                    match db::store_fetch(&mut conn, &feed, &f.title, &f.site, &items, &now) {
                        Err(e) => {
                            let _ = db::feed_error(&conn, feed.id, &err(e), &now);
                        }
                        Ok(added) => {
                            fresh |= added > 0;
                            if !watch::is_watch(&feed.url) {
                                let _ = db::set_tips(&conn, feed.id, &f.tips);
                            }
                        }
                    }
                }
                Err(msg) if !feeds::never_answered(&msg) => {
                    let _ = db::feed_error(&conn, feed.id, &msg, &now);
                }
                Err(_) => {} // in `missed`
            }
            if answered > 0 {
                for (id, msg) in missed.drain(..) {
                    let _ = db::feed_error(&conn, id, &msg, &now);
                }
            }
        }
        done += 1;
        if told_progress.elapsed() >= Duration::from_millis(250) || done == total {
            told_progress = std::time::Instant::now();
            let _ = app.emit("refresh-progress", RefreshProgress { running: true, done, total, offline: false });
        }
        if fresh && told.elapsed() >= NEWS_EVERY && done < total {
            told = std::time::Instant::now();
            fresh = false;
            let _ = app.emit("state-changed", ());
        }
    }
    drop(fetches); // lets go of the ones still waiting
    if !offline {
        let conn = st.db.lock().unwrap();
        for (id, msg) in &missed {
            let _ = db::feed_error(&conn, *id, msg, &now);
        }
        let _ = db::set_meta(&conn, "last_refresh", &now);
    }
    st.offline.store(offline, Ordering::SeqCst);
    st.refreshing.store(false, Ordering::SeqCst);
    st.sync_now.notify_one(); // newly downloaded stories may have marks from another Mac
    update_badge(&app);
    let _ = app.emit("refresh-progress", RefreshProgress { running: false, done: total, total, offline });
    let _ = app.emit("state-changed", ());
    if !offline {
        tauri::async_runtime::spawn(find_images(app.clone()));
    }
    offline
}

// ------------------------------------------------------------------ followed lists (dynamic OPML)

/// Download a list of feeds: its name (if it gives one) and the feeds in it.
async fn fetch_list(client: &reqwest::Client, url: &str) -> Result<(Option<String>, Vec<opml::Outline>), String> {
    let (body, _, _) = feeds::get(client, url).await?;
    let text = String::from_utf8_lossy(&body).to_string();
    let outlines = opml::parse(&text).map_err(|_| "That address isn't a list of feeds (an OPML file). Check the link with whoever shares the list.".to_string())?;
    if outlines.is_empty() {
        return Err("That list doesn't have any feeds in it yet.".into());
    }
    Ok((opml::title(&text), outlines))
}

/// Check some followed lists and bring this device up to date with each.
async fn check_lists(st: &Shared, urls: Vec<String>) -> Vec<(String, Result<lists::Applied, String>)> {
    if urls.is_empty() {
        return vec![];
    }
    let fetched: Vec<_> = stream::iter(urls)
        .map(|u| {
            let client = st.client.clone();
            async move {
                let r = fetch_list(&client, &u).await;
                (u, r)
            }
        })
        .buffer_unordered(3)
        .collect()
        .await;
    let now = feeds::now_iso();
    let mut out = Vec::new();
    let mut touched = false;
    {
        let conn = st.db.lock().unwrap();
        let subs = lists::subs(&conn).unwrap_or_default();
        for (u, r) in fetched {
            let title = subs.iter().find(|s| s.url == u).map(|s| s.title.clone()).unwrap_or_else(|| u.clone());
            let r = match r {
                Ok((_, outlines)) => lists::apply(&conn, &u, &outlines, false, &now).map_err(err),
                Err(m) => {
                    let _ = lists::failed(&conn, &u, &m, &now);
                    Err(m)
                }
            };
            if let Ok(a) = &r {
                touched |= !a.new_ids.is_empty();
            }
            out.push((title, r));
        }
    }
    if touched {
        changed(st);
    }
    out
}

fn list_url(url: &str) -> Result<String, String> {
    let mut u = url.trim().to_string();
    if u.is_empty() {
        return Err("Paste the address of the list first.".into());
    }
    if !u.contains("://") {
        u = format!("https://{u}");
    }
    match url::Url::parse(&u) {
        Ok(p) if (p.scheme() == "https" || p.scheme() == "http") && p.host_str().is_some() => Ok(u),
        _ => Err("That doesn't look like a web address.".into()),
    }
}

/// Follow a list of feeds by its address. Everything in it is followed now; feeds that join later follow on their own.
#[tauri::command]
async fn follow_list(app: AppHandle, state: State<'_, Shared>, url: String) -> Result<serde_json::Value, String> {
    let url = list_url(&url)?;
    if lists::subs(&state.db.lock().unwrap()).map_err(err)?.iter().any(|s| s.url == url) {
        return Err("You already follow this list.".into());
    }
    let (title, outlines) = fetch_list(&state.client, &url).await?;
    let title = title.unwrap_or_else(|| url::Url::parse(&url).ok().and_then(|u| u.host_str().map(String::from)).unwrap_or_else(|| "Followed list".into()));
    let now = feeds::now_iso();
    let (applied, name, folder_id) = {
        let conn = state.db.lock().unwrap();
        if !lists::subscribe(&conn, &url, &title).map_err(err)? {
            return Err("You already follow this list.".into());
        }
        let a = lists::apply(&conn, &url, &outlines, true, &now).map_err(err)?;
        let v = lists::views(&conn).map_err(err)?.into_iter().find(|v| v.url == url);
        (a, v.as_ref().map(|v| v.title.clone()).unwrap_or(title), v.and_then(|v| v.folder_id))
    };
    changed(state.inner());
    if !applied.new_ids.is_empty() {
        tauri::async_runtime::spawn(refresh_feeds(app, Some(applied.new_ids.clone())));
    }
    Ok(serde_json::json!({
        "title": name,
        "folderId": folder_id,
        "added": applied.new_ids.len(),
        "total": outlines.len().min(lists::MAX_FEEDS),
    }))
}

/// Check one list right away.
#[tauri::command]
async fn list_check(app: AppHandle, state: State<'_, Shared>, url: String) -> Result<serde_json::Value, String> {
    let (_, r) = check_lists(state.inner(), vec![url]).await.pop().ok_or("You don't follow that list any more.")?;
    let a = r?;
    if !a.new_ids.is_empty() {
        tauri::async_runtime::spawn(refresh_feeds(app, Some(a.new_ids.clone())));
    }
    Ok(serde_json::json!({ "added": a.new_ids.len(), "pending": a.pending, "left": a.left }))
}

#[tauri::command(async)]
fn list_set_auto(state: State<'_, Shared>, url: String, on: bool) -> Result<(), String> {
    lists::set_auto(&state.db.lock().unwrap(), &url, on).map_err(err)?;
    changed(state.inner());
    Ok(())
}

/// Keep following a feed that left a list.
#[tauri::command(async)]
fn list_keep(state: State<'_, Shared>, url: String, feed_url: String) -> Result<(), String> {
    lists::keep(&state.db.lock().unwrap(), &url, &feed_url).map_err(err)
}

/// Follow (or let go of) the new feeds waiting in a list.
#[tauri::command(async)]
fn list_pending(app: AppHandle, state: State<'_, Shared>, url: String, follow: bool) -> Result<usize, String> {
    let ids = lists::take_pending(&state.db.lock().unwrap(), &url, follow).map_err(err)?;
    if !ids.is_empty() {
        changed(state.inner());
        tauri::async_runtime::spawn(refresh_feeds(app, Some(ids.clone())));
    }
    Ok(ids.len())
}

/// Stop following a list, keeping its feeds or unfollowing them too.
#[tauri::command(async)]
fn list_unfollow(app: AppHandle, state: State<'_, Shared>, url: String, remove_feeds: bool) -> Result<usize, String> {
    let n = lists::unsubscribe(&state.db.lock().unwrap(), &url, remove_feeds).map_err(err)?;
    changed(state.inner());
    update_badge(&app);
    Ok(n)
}

/// Stories that came without a picture: look for the one their web page offers for sharing.
/// A few at a time in the background, newest first; each page is only checked once.
async fn find_images(app: AppHandle) {
    let st: Shared = app.state::<Shared>().inner().clone();
    if st.finding_images.swap(true, Ordering::SeqCst) {
        return;
    }
    for _round in 0..10 {
        let todo = db::items_needing_image(&st.db.lock().unwrap(), 24).unwrap_or_default();
        if todo.is_empty() {
            break;
        }
        let found: Vec<(String, String)> = stream::iter(todo)
            .map(|(id, link)| {
                let client = st.client.clone();
                async move { (id, feeds::page_image(&client, &link).await.unwrap_or_default()) }
            })
            .buffer_unordered(4)
            .collect()
            .await;
        let any = found.iter().any(|(_, img)| !img.is_empty());
        {
            let conn = st.db.lock().unwrap();
            for (id, img) in &found {
                let _ = db::set_page_image(&conn, id, img);
            }
        }
        if any {
            let _ = app.emit("state-changed", ());
        }
    }
    st.finding_images.store(false, Ordering::SeqCst);
}

/// The Dock icon's number is set by the page, which counts exactly what Today shows (the last day's unread
/// stories, without muted words, job ads or copies folded into their originals). Nothing to do here.
fn update_badge(_app: &AppHandle) {}

/// The Today unread count on the app icon: the Dock on a Mac, the Home Screen on iPhone and iPad.
#[tauri::command]
fn set_badge(app: AppHandle, n: i64, dot: Option<bool>) {
    // With dots instead of numbers the Dock shows a dot; an iPhone or iPad icon can only hold a number, so nothing.
    let dot = dot.unwrap_or(false) && n > 0;
    #[cfg(target_os = "ios")]
    let n = if dot { 0 } else { n };
    #[cfg(target_os = "macos")]
    if dot {
        if let Some(w) = app.get_webview_window("main") {
            let _ = w.set_badge_label(Some("•".into()));
        }
        return;
    }
    #[cfg(not(target_os = "macos"))]
    let _ = dot;
    #[cfg(desktop)]
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.set_badge_count(if n > 0 { Some(n) } else { None });
    }
    #[cfg(target_os = "ios")]
    {
        let _ = &app;
        ios_badge::set(n);
    }
    #[cfg(all(mobile, not(target_os = "ios")))]
    let _ = (app, n);
}

/// iPhone and iPad: a number on the icon needs the person's OK once (badges only: no alerts, no sounds).
/// iOS asks only the first time; after that the answer stands (it can be changed in Settings › Notifications).
#[cfg(target_os = "ios")]
mod ios_badge {
    use block2::RcBlock;
    use objc2::runtime::Bool;
    use objc2_foundation::NSError;
    use objc2_user_notifications::{UNAuthorizationOptions, UNUserNotificationCenter};
    use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

    static ASKED: AtomicBool = AtomicBool::new(false);
    static ALLOWED: AtomicBool = AtomicBool::new(false);
    static LATEST: AtomicI64 = AtomicI64::new(0);

    fn apply(n: i64) {
        let center = UNUserNotificationCenter::currentNotificationCenter();
        center.setBadgeCount_withCompletionHandler(n.clamp(0, 99_999) as _, None);
    }

    pub fn set(n: i64) {
        LATEST.store(n, Ordering::SeqCst);
        if ALLOWED.load(Ordering::SeqCst) {
            apply(n);
            return;
        }
        if n <= 0 {
            apply(0); // clearing the number never asks for permission
            return;
        }
        if ASKED.swap(true, Ordering::SeqCst) {
            return; // the question is still open (or the answer was no)
        }
        let center = UNUserNotificationCenter::currentNotificationCenter();
        let done = RcBlock::new(|granted: Bool, _err: *mut NSError| {
            if granted.as_bool() {
                ALLOWED.store(true, Ordering::SeqCst);
                apply(LATEST.load(Ordering::SeqCst));
            }
        });
        center.requestAuthorizationWithOptions_completionHandler(UNAuthorizationOptions::Badge, &done);
    }
}

// ------------------------------------------------------------------ commands

#[tauri::command(async)]
fn get_state(state: State<'_, Shared>) -> Result<Snapshot, String> {
    let snap = {
        let conn = state.db.lock().unwrap();
        snapshot(&conn, state.inner())?
    };
    // the window has its stories: the launch refresh and sync can start (see wait_for_window)
    state.window_ready.store(true, Ordering::SeqCst);
    Ok(snap)
}

fn snapshot(conn: &Connection, state: &Shared) -> Result<Snapshot, String> {
    Ok(Snapshot {
        folders: db::folders(&conn).map_err(err)?,
        feeds: db::feeds(&conn).map_err(err)?,
        items: db::items(&conn, ITEM_LIMIT).map_err(err)?,
        highlights: db::highlights(&conn).map_err(err)?,
        mutes: db::get_meta(&conn, "mutes").map_err(err)?.and_then(|m| serde_json::from_str(&m).ok()).unwrap_or_default(),
        prefs: db::get_meta(&conn, "prefs").map_err(err)?.and_then(|m| serde_json::from_str(&m).ok()).unwrap_or_else(|| serde_json::json!({})),
        lists: lists::views(&conn).map_err(err)?,
        refreshing: state.refreshing.load(Ordering::SeqCst),
        offline: state.offline.load(Ordering::SeqCst),
        last_refresh: db::get_meta(&conn, "last_refresh").map_err(err)?,
    })
}

#[tauri::command(async)]
fn mark(app: AppHandle, state: State<'_, Shared>, ids: Vec<String>, read: Option<bool>, saved: Option<bool>) -> Result<(), String> {
    let mut emails = vec![];
    {
        let mut conn = state.db.lock().unwrap();
        db::mark(&mut conn, &ids, read, saved, &feeds::now_iso()).map_err(err)?;
        if read.is_some() && email_table(&conn).is_ok() {
            for id in &ids {
                if let Ok(k) = conn.query_row(
                    "SELECT m.uid, m.message_id, m.link FROM items i JOIN email_meta m ON m.link = i.link WHERE i.id=?1 AND m.uid<>''",
                    [id],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)),
                ) {
                    emails.push(k);
                }
            }
        }
    }
    // read or unread on the mail server too, so your other email apps agree (David, Nov 29)
    if let (Some(r), false, Some(a)) = (read, emails.is_empty(), email_account_saved()) {
        for (_, _, link) in &emails {
            email_seen_pushed(link);
        }
        let keys: Vec<(String, String)> = emails.into_iter().map(|(u, m, _)| (u, m)).collect();
        let app2 = app.clone();
        tauri::async_runtime::spawn(async move {
            if let Err(e) = email::set_seen(&a, &keys, r).await {
                let _ = app2.emit("email-error", e);
            }
        });
    }
    changed(state.inner());
    update_badge(&app);
    Ok(())
}

#[tauri::command]
async fn add_feed(
    app: AppHandle,
    state: State<'_, Shared>,
    url: String,
    title: Option<String>,
    folder_id: Option<i64>,
) -> Result<Added, String> {
    let mut url = url.trim().to_string();
    if url.is_empty() {
        return Err("Paste a feed or website address first.".into());
    }
    // A single YouTube video: follow the channel that made it
    if let Some(id) = youtube::video_id(&url) {
        url = youtube::video_info(&state.client, &id)
            .await
            .map(|v| v.channel_url)
            .ok_or("Couldn't find the channel for that video. Paste the channel's address instead.")?;
    }
    // Words rather than an address: follow that search on Google News.
    let mut title = title;
    let looks_social = url.trim().starts_with('@');
    let mut tries = if let Some(query) = feeds::news_query(&url).filter(|_| !looks_social) {
        if title.as_deref().map_or(true, |t| t.trim().is_empty()) {
            title = Some(format!("Google News: {query}"));
        }
        url = feeds::google_news_url(&query);
        vec![url.clone()]
    } else {
        // Mastodon, Bluesky, YouTube, Apple Podcasts and Medium addresses become the feeds behind them
        let plan = sources::plan(&url);
        let mut tries = plan.tries;
        if let Some(id) = plan.podcast_id {
            tries.insert(0, sources::podcast_feed(&state.client, &id).await?);
        }
        tries
    };
    tries.dedup();
    let host = url::Url::parse(&tries[0])
        .ok()
        .and_then(|u| u.host_str().map(String::from))
        .ok_or("That doesn't look like a web address. Paste the full feed or site URL.")?;

    let mut first_err = None;
    let mut found = None;
    for t in &tries {
        match feeds::fetch_patient(&state.client, t).await {
            Ok(f) => {
                found = Some(f);
                break;
            }
            Err(e) => {
                first_err.get_or_insert(e);
            }
        }
    }
    let fetched = found.ok_or_else(|| first_err.unwrap_or_else(|| "Couldn't read that feed.".into()))?;
    let name = title
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .or_else(|| Some(fetched.title.clone()).filter(|t| !t.is_empty()))
        .unwrap_or(host);

    let now = feeds::now_iso();
    let id = {
        let mut conn = state.db.lock().unwrap();
        if db::url_exists(&conn, &fetched.url).map_err(err)? {
            return Err("You already follow this feed.".into());
        }
        let id = db::add_feed(&conn, &fetched.url, &name, &fetched.site, folder_id).map_err(err)?;
        let feed = db::feed(&conn, id).map_err(err)?.ok_or("The new feed went missing. Try again.")?;
        let items = feeds::to_new_items(id, &fetched.items);
        db::store_fetch(&mut conn, &feed, &fetched.title, &fetched.site, &items, &now).map_err(err)?;
        let _ = db::set_tips(&conn, id, &fetched.tips);
        id
    };
    changed(state.inner());
    update_badge(&app);
    Ok(Added { id, title: name })
}

/// The topic circles a new person picks from on the first run: small groups of writers who link to each other.
/// The list lives on the app's site (readingroomapp.com/lists/circles.json) so it can change without a new build;
/// the interface carries a copy for when the site can't be reached.
#[tauri::command]
async fn circles(state: State<'_, Shared>) -> Result<serde_json::Value, String> {
    let r = state
        .client
        .get("https://readingroomapp.com/lists/circles.json")
        .timeout(std::time::Duration::from_secs(8))
        .send()
        .await
        .map_err(err)?;
    if !r.status().is_success() {
        return Err(format!("The circles list answered with error {}.", r.status().as_u16()));
    }
    r.json::<serde_json::Value>().await.map_err(err)
}

/// Watch a page that has no feed: it joins your feeds, and each change to it becomes a story.
#[tauri::command]
async fn watch_page(app: AppHandle, state: State<'_, Shared>, url: String, title: Option<String>, folder_id: Option<i64>) -> Result<Added, String> {
    let wurl = watch::watch_url(&url)?;
    let mut fetched = watch::fetch(&state.client, &wurl).await?;
    let name = title.map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).unwrap_or_else(|| fetched.title.clone());
    let now = feeds::now_iso();
    let id = {
        let mut conn = state.db.lock().unwrap();
        if db::url_exists(&conn, &wurl).map_err(err)? {
            return Err("You're already watching this page.".into());
        }
        let id = db::add_feed(&conn, &wurl, &name, &fetched.site, folder_id).map_err(err)?;
        let feed = db::feed(&conn, id).map_err(err)?.ok_or("The new page went missing. Try again.")?;
        watch::finalize(&conn, &name, &mut fetched);
        let items = feeds::to_new_items(id, &fetched.items);
        db::store_fetch(&mut conn, &feed, &fetched.title, &fetched.site, &items, &now).map_err(err)?;
        let _ = db::set_tips(&conn, id, &fetched.tips);
        id
    };
    changed(state.inner());
    update_badge(&app);
    Ok(Added { id, title: name })
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Newsletter {
    email: String,
    feed: String,
}

/// Newsletters in your reader: a private email address from Kill the Newsletter (free, open source).
/// Newsletters sent to it arrive as stories in a feed, which joins your feeds.
#[tauri::command]
async fn newsletter_address(state: State<'_, Shared>, title: String) -> Result<Newsletter, String> {
    let title: String = title.trim().chars().take(200).collect();
    let title = if title.is_empty() { "Newsletters".to_string() } else { title };
    let resp = state
        .client
        .post("https://kill-the-newsletter.com/feeds")
        .header("Accept", "application/json")
        .header("CSRF-Protection", "true")
        .form(&[("title", title.as_str())])
        .send()
        .await
        .map_err(|_| "Couldn't reach Kill the Newsletter. Check your connection and try again.".to_string())?;
    if !resp.status().is_success() {
        return Err(format!("Kill the Newsletter answered with error {}. Try again in a little while.", resp.status().as_u16()));
    }
    let n: Newsletter = resp.json().await.map_err(|_| "Kill the Newsletter sent something unexpected. Try again in a little while.".to_string())?;
    if !n.email.contains('@') || !n.feed.starts_with("https://") {
        return Err("Kill the Newsletter sent something unexpected. Try again in a little while.".into());
    }
    Ok(n)
}

// ---- Email: one mailbox of your own, read in the Email tab (see email.rs)

// Each device keeps its own mailbox, in its own Keychain (not iCloud Keychain): Proton through Bridge
// only works on the Mac, and disconnecting one device shouldn't sign out the others.
const EMAIL_KEY: &str = "email-device";
// Builds 87–1095 kept one shared sign-in in iCloud Keychain under this name
const EMAIL_SHARED_KEY: &str = "email";

fn email_account_saved() -> Option<email::Account> {
    if let Some(a) = social::local_get(EMAIL_KEY).and_then(|s| serde_json::from_str(&s).ok()) {
        return Some(a);
    }
    // First time on this version: take the shared sign-in, if there is one, for this device
    let a: email::Account = social::secret_get(EMAIL_SHARED_KEY).and_then(|v| serde_json::from_value(v).ok())?;
    let _ = social::local_set(EMAIL_KEY, &serde_json::to_string(&a).ok()?);
    Some(a)
}

fn email_account_store(a: &email::Account) -> Result<(), String> {
    social::local_set(EMAIL_KEY, &serde_json::to_string(a).map_err(err)?).map_err(|e| format!("Couldn't save the sign-in to the Keychain ({e})."))
}

fn email_table(conn: &rusqlite::Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS email_meta (
            link TEXT PRIMARY KEY, uid TEXT NOT NULL DEFAULT '', from_name TEXT NOT NULL DEFAULT '',
            from_addr TEXT NOT NULL DEFAULT '', reply_to TEXT NOT NULL DEFAULT '', message_id TEXT NOT NULL DEFAULT '',
            refs TEXT NOT NULL DEFAULT '', subject TEXT NOT NULL DEFAULT '');
         CREATE INDEX IF NOT EXISTS email_meta_uid ON email_meta(uid);
         CREATE TABLE IF NOT EXISTS email_parsed (uid TEXT PRIMARY KEY, v INTEGER NOT NULL);",
    )?;
    // added later: who else it went to, newsletter or person, where to unsubscribe, the conversation
    for col in ["to_addrs TEXT NOT NULL DEFAULT ''", "cc_addrs TEXT NOT NULL DEFAULT ''", "bulk INTEGER NOT NULL DEFAULT 0", "unsub TEXT NOT NULL DEFAULT ''", "unsub_post INTEGER NOT NULL DEFAULT 0", "thread TEXT NOT NULL DEFAULT ''", "folder TEXT NOT NULL DEFAULT 'inbox'", "flag INTEGER NOT NULL DEFAULT -1", "answered INTEGER NOT NULL DEFAULT 0"] {
        let name = col.split(' ').next().unwrap_or("");
        let has: bool = conn.prepare(&format!("SELECT {name} FROM email_meta LIMIT 0")).is_ok();
        if !has {
            conn.execute_batch(&format!("ALTER TABLE email_meta ADD COLUMN {col};"))?;
        }
    }
    Ok(())
}
/// How the app reads an email: raise it when that improves, and the emails still in the inbox are read again
/// (keeping read marks). 2: every part, pictures sent in the email, attached files listed, newsletter previews.
/// 3: newsletters told apart, unsubscribe, conversations, who else it went to, attached files that open.
const EMAIL_PARSE: i64 = 3;

fn email_feed(conn: &rusqlite::Connection) -> Result<db::Feed, String> {
    let id = match db::feeds(conn).map_err(err)?.into_iter().find(|f| f.url == email::FEED) {
        Some(f) => f.id,
        None => db::add_feed(conn, email::FEED, email::TITLE, "", None).map_err(err)?,
    };
    db::feed(conn, id).map_err(err)?.ok_or_else(|| "The Email feed went missing.".to_string())
}

/// The connected mailbox (without its password), or null.
#[tauri::command(async)]
fn email_account() -> Option<serde_json::Value> {
    email_account_saved().map(|a| a.public())
}

/// Check the sign-in with the mail server, then keep it in the Keychain. A blank password keeps the saved one.
#[tauri::command]
async fn email_connect(state: State<'_, Shared>, account: email::Account) -> Result<serde_json::Value, String> {
    let mut a = account;
    a.address = a.address.trim().to_string();
    a.imap_host = a.imap_host.trim().to_string();
    a.smtp_host = a.smtp_host.trim().to_string();
    if a.password.is_empty() {
        a.password = email_account_saved().filter(|o| o.address.eq_ignore_ascii_case(&a.address)).map(|o| o.password).unwrap_or_default();
    }
    if !a.address.contains('@') || a.password.is_empty() || a.imap_host.is_empty() || a.smtp_host.is_empty() {
        return Err("Fill in the address, password and both servers.".into());
    }
    email::check(&a).await?;
    let elsewhere = email::delivered_elsewhere(&state.client, &a).await;
    email_account_store(&a)?;
    {
        let conn = state.db.lock().unwrap();
        email_table(&conn).map_err(err)?;
        email_feed(&conn)?;
    }
    changed(state.inner());
    let mut out = a.public();
    out["elsewhere"] = serde_json::json!(elsewhere);
    Ok(out)
}

/// Forget the mailbox on this device only. Emails already here stay.
#[tauri::command(async)]
fn email_disconnect() {
    social::local_delete(EMAIL_KEY);
    // the old shared sign-in, so this device doesn't take it up again
    social::secret_delete(EMAIL_SHARED_KEY);
}

/// Keep emails just downloaded: as stories in the Email tab, with the cleaned email and what's known about it.
fn email_store(conn: &mut rusqlite::Connection, mails: &[email::Mail]) -> Result<usize, String> {
    email_store_in(conn, mails, "inbox")
}

/// Keep emails from a folder ("inbox", "sent", "archive", "trash", "spam"). An email the app already has from
/// another folder stays where it is (Gmail's All Mail holds the inbox too); emails outside the inbox arrive read.
fn email_store_in(conn: &mut rusqlite::Connection, mails: &[email::Mail], folder: &str) -> Result<usize, String> {
    let owned: Vec<email::Mail>;
    let mails = if folder == "inbox" {
        // an email just deleted or archived here isn't brought back by a check that was already under way
        owned = mails.iter().filter(|m| !email_just_moved(&m.link)).cloned().collect();
        &owned
    } else {
        owned = mails
            .iter()
            .filter(|m| !conn.query_row("SELECT 1 FROM email_meta WHERE link=?1 AND folder<>?2", rusqlite::params![m.link, folder], |_| Ok(())).is_ok())
            .cloned()
            .collect();
        &owned
    };
    let added = email_store_raw(conn, mails)?;
    for m in mails {
        conn.execute("UPDATE email_meta SET folder=?1 WHERE link=?2", rusqlite::params![folder, m.link]).map_err(err)?;
        if folder != "inbox" {
            conn.execute("UPDATE items SET read=1 WHERE link=?1 AND read=0 AND id NOT IN (SELECT id FROM items WHERE link=?1 AND saved=1)", [&m.link]).map_err(err)?;
        }
    }
    Ok(added)
}

fn email_store_raw(conn: &mut rusqlite::Connection, mails: &[email::Mail]) -> Result<usize, String> {
    let now = feeds::now_iso();
    {
        let feed = email_feed(conn)?;
        let fresh: Vec<db::NewItem> = mails
            .iter()
            .map(|m| db::NewItem {
                id: feeds::item_id(feed.id, &m.link),
                title: m.subject.clone(),
                link: m.link.clone(),
                date: m.date.clone(),
                summary: m.summary.clone(),
                image: String::new(),
                audio: String::new(),
                shares: String::new(),
                paid: false,
                links: String::new(),
                comments: -1,
            tags: String::new(),
            videos: String::new(),
            ..Default::default()
            })
            .collect();
        let added = db::store_fetch(conn, &feed, email::TITLE, "", &fresh, &now).map_err(err)?;
        for m in mails {
            // the story may have come first through sync from another device, under its own id
            let id: Option<String> = conn.query_row("SELECT id FROM items WHERE link=?1 LIMIT 1", [&m.link], |r| r.get(0)).ok();
            if let Some(id) = id {
                db::cache_article(conn, &id, &article::clean_mail(&m.html), &m.from_name).map_err(err)?;
                if !m.summary.is_empty() {
                    conn.execute("UPDATE items SET summary=?1 WHERE id=?2", rusqlite::params![m.summary, id]).map_err(err)?;
                }
            }
            conn.execute("INSERT OR REPLACE INTO email_parsed(uid, v) VALUES (?1, ?2)", rusqlite::params![m.uid, EMAIL_PARSE]).map_err(err)?;
            conn.execute(
                "INSERT OR REPLACE INTO email_meta(link, uid, from_name, from_addr, reply_to, message_id, refs, subject, to_addrs, cc_addrs, bulk, unsub, unsub_post, thread)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
                rusqlite::params![m.link, m.uid, m.from_name, m.from_addr, m.reply_to, m.message_id, m.references, m.subject, m.to, m.cc, m.bulk, m.unsub, m.unsub_post, m.thread],
            )
            .map_err(err)?;
        }
        Ok(added)
    }
}


/// Flags and reply arrows as the mail server has them (flagged or answered in another email app: here too),
/// except emails just flagged here, whose change may not have reached the server yet. How many changed.
fn email_apply_marks(conn: &rusqlite::Connection, marks: &[(String, i64, bool)]) -> usize {
    let mut n = 0;
    for (key, flag, answered) in marks {
        let link: Option<String> = conn.query_row("SELECT link FROM email_meta WHERE uid=?1", [key], |row| row.get(0)).ok();
        let Some(link) = link else { continue };
        if email_flag_just_pushed(&link) {
            continue;
        }
        n += conn
            .execute(
                "UPDATE email_meta SET flag=?2, answered=MAX(answered, ?3) WHERE link=?1 AND (flag<>?2 OR answered<?3)",
                rusqlite::params![link, flag, *answered as i64],
            )
            .unwrap_or(0);
    }
    n
}
fn email_flag_list() -> &'static std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>> {
    static L: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>>> = std::sync::OnceLock::new();
    L.get_or_init(Default::default)
}
fn email_flag_pushed(link: &str) {
    let mut l = email_flag_list().lock().unwrap();
    l.retain(|_, t| t.elapsed() < std::time::Duration::from_secs(180));
    l.insert(link.to_string(), std::time::Instant::now());
}
fn email_flag_just_pushed(link: &str) -> bool {
    email_flag_list().lock().unwrap().get(link).is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(180))
}

/// Email keys from a query (its first column).
fn uids(conn: &rusqlite::Connection, sql: &str) -> Result<std::collections::HashSet<String>, String> {
    let mut st = conn.prepare(sql).map_err(err)?;
    let rows = st.query_map([], |r| r.get::<_, String>(0)).map_err(err)?;
    Ok(rows.filter_map(Result::ok).collect())
}

/// Bring in new email from the inbox: how many arrived, and how many the inbox holds.
#[tauri::command]
async fn email_refresh(app: AppHandle, state: State<'_, Shared>) -> Result<serde_json::Value, String> {
    let Some(a) = email_account_saved() else { return Ok(serde_json::json!({ "added": 0, "inbox": null })) };
    let (known, seen) = {
        let conn = state.db.lock().unwrap();
        email_table(&conn).map_err(err)?;
        // an email counts as fetched only while its text is still here (else it's downloaded again)
        // (read again when the app has since learned to read email better)
        let known = uids(&conn, &format!("SELECT m.uid FROM email_meta m JOIN items i ON i.link = m.link JOIN email_parsed p ON p.uid = m.uid AND p.v >= {EMAIL_PARSE} WHERE COALESCE(i.content, '') <> ''"))?;
        let seen = uids(&conn, "SELECT m.uid FROM email_meta m JOIN items i ON i.link = m.link")?;
        (known, seen)
    };
    let email::Inbox { mails, count: inbox, gone, flags, marks } = email::fetch(&a, &known, &seen).await?;
    // Emails deleted (or moved out of the inbox) elsewhere leave the Email tab too, unless kept in Read later
    let removed = if gone.is_empty() {
        0
    } else {
        let conn = state.db.lock().unwrap();
        let mut n = 0;
        for uid in &gone {
            n += conn
                .execute("DELETE FROM items WHERE saved=0 AND link IN (SELECT link FROM email_meta WHERE uid=?1)", [uid])
                .map_err(err)?;
            conn.execute("DELETE FROM email_meta WHERE uid=?1", [uid]).map_err(err)?;
        }
        n
    };
    let added = if mails.is_empty() {
        0
    } else {
        let mut conn = state.db.lock().unwrap();
        email_store(&mut conn, &mails)?
    };
    // read or unread as the mail server says (read in another email app: read here), except emails just marked
    // here, whose change may not have reached the server yet
    let reread = {
        let conn = state.db.lock().unwrap();
        let now = feeds::now_iso();
        let mut n = 0;
        for (key, r) in &flags {
            let link: Option<String> = conn.query_row("SELECT link FROM email_meta WHERE uid=?1", [key], |row| row.get(0)).ok();
            let Some(link) = link else { continue };
            if email_seen_just_pushed(&link) {
                continue;
            }
            n += conn
                .execute(
                    "UPDATE items SET read=?2, read_at=CASE WHEN ?2=1 THEN COALESCE(read_at, ?3) ELSE NULL END WHERE link=?1 AND read<>?2",
                    rusqlite::params![link, *r as i64, now],
                )
                .unwrap_or(0);
        }
        n + email_apply_marks(&conn, &marks)
    };
    if mails.is_empty() {
        if removed > 0 || reread > 0 {
            let _ = app.emit("state-changed", ());
            update_badge(&app);
        }
        if reread > 0 {
            changed(state.inner());
        }
        return Ok(serde_json::json!({ "added": 0, "inbox": inbox, "removed": removed }));
    }
    let _ = app.emit("state-changed", ());
    update_badge(&app);
    changed(state.inner());
    Ok(serde_json::json!({ "added": added, "inbox": inbox, "removed": removed }))
}

/// Who a reply to this email goes to, and its subject.
/// Who sent an email (for the header above it in the reader).
#[tauri::command(async)]
fn email_from(state: State<'_, Shared>, item_id: String) -> Result<serde_json::Value, String> {
    let conn = state.db.lock().unwrap();
    email_table(&conn).map_err(err)?;
    let r = conn
        .query_row(
            "SELECT m.from_name, m.from_addr, m.reply_to FROM items i JOIN email_meta m ON m.link = i.link WHERE i.id=?1",
            [&item_id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)),
        )
        .map_err(|_| "Not an email.".to_string())?;
    Ok(serde_json::json!({ "name": r.0, "address": r.1, "replyTo": r.2, "to": email_account_saved().map(|a| a.address) }))
}

#[tauri::command(async)]
fn email_reply_to(state: State<'_, Shared>, item_id: String) -> Result<serde_json::Value, String> {
    let conn = state.db.lock().unwrap();
    email_table(&conn).map_err(err)?;
    let r = conn
        .query_row(
            "SELECT m.from_name, CASE WHEN m.reply_to<>'' THEN m.reply_to ELSE m.from_addr END, m.subject, m.to_addrs || ', ' || m.cc_addrs
             FROM items i JOIN email_meta m ON m.link = i.link WHERE i.id=?1",
            [&item_id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?)),
        )
        .map_err(|_| "This email can't be replied to from here.".to_string())?;
    let subject = if r.2.to_lowercase().starts_with("re:") { r.2.clone() } else { format!("Re: {}", r.2) };
    let me = email_account_saved().map(|a| a.address).unwrap_or_default();
    Ok(serde_json::json!({ "name": r.0, "to": r.1, "subject": subject, "from": me, "cc": reply_all_cc(&r.3, &r.1, &me) }))
}

/// Reply All: everyone the email went to, but not you and not the person you're answering.
fn reply_all_cc(others: &str, to: &str, me: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for a in email::cc_list(others) {
        if !a.eq_ignore_ascii_case(me) && !a.eq_ignore_ascii_case(to) && !out.iter().any(|o| o.eq_ignore_ascii_case(&a)) {
            out.push(a);
        }
    }
    out
}

/// Send a reply from your mailbox, and file it in its Sent folder.
#[tauri::command]
async fn email_reply(state: State<'_, Shared>, item_id: String, body: String, all: Option<bool>, files: Option<Vec<OutFile>>) -> Result<String, String> {
    let files = out_files(files)?;
    let a = email_account_saved().ok_or("Connect your email in Settings first.")?;
    if body.trim().is_empty() {
        return Err("Write something first.".into());
    }
    let (to, subject, msg_id, refs, others) = {
        let conn = state.db.lock().unwrap();
        email_table(&conn).map_err(err)?;
        conn.query_row(
            "SELECT CASE WHEN m.reply_to<>'' THEN m.reply_to ELSE m.from_addr END, m.subject, m.message_id, m.refs, m.to_addrs || ', ' || m.cc_addrs
             FROM items i JOIN email_meta m ON m.link = i.link WHERE i.id=?1",
            [&item_id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?)),
        )
        .map_err(|_| "This email can't be replied to from here.".to_string())?
    };
    let subject = if subject.to_lowercase().starts_with("re:") { subject } else { format!("Re: {subject}") };
    let cc = if all.unwrap_or(false) { reply_all_cc(&others, &to, &a.address).join(", ") } else { String::new() };
    let out = email::Outgoing { to: &to, cc: &cc, subject: &subject, body: &body, in_reply_to: &msg_id, references: &refs, files: &files, ..Default::default() };
    let raw = email::send(&a, &out).await?;
    email::file_sent(&a, &raw).await;
    email_answered(state.inner(), &a, &item_id).await;
    Ok(to)
}

/// After a reply: the email you answered gets Mail's reply arrow, here and on the mail server.
async fn email_answered(state: &Shared, a: &email::Account, item_id: &str) {
    let key = {
        let conn = state.db.lock().unwrap();
        let k = conn
            .query_row("SELECT m.uid, m.message_id, m.link FROM items i JOIN email_meta m ON m.link = i.link WHERE i.id=?1", [item_id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
            })
            .ok();
        if let Some((_, _, link)) = &k {
            let _ = conn.execute("UPDATE email_meta SET answered=1 WHERE link=?1", [link]);
        }
        k
    };
    if let Some((uid, mid, _)) = key.filter(|k| !k.0.is_empty()) {
        let _ = email::set_answered(a, &[(uid, mid)]).await;
    }
    changed(state);
}

/// Flag emails (a color, 0 red … 6 gray, Apple Mail's) or take their flag off (null): here at once, then on the
/// mail server, so Mail on your Mac and iPhone shows the same.
#[tauri::command]
async fn email_flag(app: AppHandle, state: State<'_, Shared>, item_ids: Vec<String>, color: Option<i64>) -> Result<(), String> {
    let mut keys = vec![];
    {
        let conn = state.db.lock().unwrap();
        email_table(&conn).map_err(err)?;
        for id in &item_ids {
            if let Ok((uid, mid, link)) = conn.query_row("SELECT m.uid, m.message_id, m.link FROM items i JOIN email_meta m ON m.link = i.link WHERE i.id=?1", [id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
            }) {
                conn.execute("UPDATE email_meta SET flag=?2 WHERE link=?1", rusqlite::params![link, color.map(|c| c.clamp(0, 6)).unwrap_or(-1)]).map_err(err)?;
                email_flag_pushed(&link);
                if !uid.is_empty() {
                    keys.push((uid, mid));
                }
            }
        }
    }
    changed(state.inner());
    if let (false, Some(a)) = (keys.is_empty(), email_account_saved()) {
        let app2 = app.clone();
        tauri::async_runtime::spawn(async move {
            if let Err(e) = email::set_flag(&a, &keys, color).await {
                let _ = app2.emit("email-error", e);
            }
        });
    }
    Ok(())
}

/// Move an email to one of your folders, or back to the inbox ("INBOX"): it leaves the list it's in, and shows up
/// when you open that folder.
#[tauri::command]
async fn email_move_to(app: AppHandle, state: State<'_, Shared>, item_id: String, folder: String) -> Result<Option<String>, String> {
    let a = email_account_saved().ok_or("Connect your email in Settings first.")?;
    let (link, uid, msg_id) = email_ids(state.inner(), &item_id)?;
    let went = email::move_to(&a, &uid, &msg_id, &folder).await?;
    email_moved(&link);
    {
        let conn = state.db.lock().unwrap();
        conn.execute("DELETE FROM items WHERE id=?1 AND saved=0", [&item_id]).map_err(err)?;
        conn.execute("DELETE FROM email_meta WHERE link=?1 AND NOT EXISTS (SELECT 1 FROM items WHERE link=?1)", [&link]).map_err(err)?;
    }
    let _ = app.emit("state-changed", ());
    update_badge(&app);
    changed(state.inner());
    Ok(went)
}

/// Keep an unfinished email in your mailbox's Drafts folder (replacing the draft with the same id).
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn email_draft_save(draft_id: String, to: String, cc: Option<String>, bcc: Option<String>, subject: String, body: String, html: Option<String>) -> Result<(), String> {
    let a = email_account_saved().ok_or("Connect your email in Settings first.")?;
    let (cc, bcc, html) = (cc.unwrap_or_default(), bcc.unwrap_or_default(), html.unwrap_or_default());
    let out = email::Outgoing { to: &to, cc: &cc, bcc: &bcc, subject: subject.trim(), body: &body, html: &html, message_id: &draft_id, ..Default::default() };
    email::save_draft(&a, &email::compose(&a, &out), &draft_id).await
}

/// Throw a draft away in your mailbox's Drafts folder.
#[tauri::command]
async fn email_draft_delete(draft_id: String) -> Result<(), String> {
    let a = email_account_saved().ok_or("Connect your email in Settings first.")?;
    email::delete_draft(&a, &draft_id).await
}

/// Emails deleted or archived in the last few minutes (by link), so a check that started before can't put them
/// back in the inbox list (David, Nov 29: deleted emails came back).
fn email_moved_list() -> &'static std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>> {
    static L: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>>> = std::sync::OnceLock::new();
    L.get_or_init(Default::default)
}
fn email_moved(link: &str) {
    let mut l = email_moved_list().lock().unwrap();
    l.retain(|_, t| t.elapsed() < std::time::Duration::from_secs(600));
    l.insert(link.to_string(), std::time::Instant::now());
}
fn email_just_moved(link: &str) -> bool {
    email_moved_list().lock().unwrap().get(link).is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(600))
}

/// Emails marked read or unread here in the last few minutes (by link): an inbox check doesn't undo the mark
/// before the mail server has it.
fn email_seen_list() -> &'static std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>> {
    static L: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>>> = std::sync::OnceLock::new();
    L.get_or_init(Default::default)
}
fn email_seen_pushed(link: &str) {
    let mut l = email_seen_list().lock().unwrap();
    l.retain(|_, t| t.elapsed() < std::time::Duration::from_secs(180));
    l.insert(link.to_string(), std::time::Instant::now());
}
fn email_seen_just_pushed(link: &str) -> bool {
    email_seen_list().lock().unwrap().get(link).is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(180))
}

/// Report an email as spam: it moves to the mailbox's Spam folder and leaves the Email tab.
#[tauri::command]
async fn email_spam(app: AppHandle, state: State<'_, Shared>, item_id: String) -> Result<Option<String>, String> {
    let a = email_account_saved().ok_or("Connect your email in Settings first.")?;
    let (link, uid, msg_id) = email_ids(state.inner(), &item_id)?;
    let folder = email::spam(&a, &uid, &msg_id).await?;
    email_moved(&link);
    {
        let conn = state.db.lock().unwrap();
        conn.execute("DELETE FROM items WHERE id=?1 AND saved=0", [&item_id]).map_err(err)?;
        conn.execute("DELETE FROM email_meta WHERE link=?1 AND NOT EXISTS (SELECT 1 FROM items WHERE link=?1)", [&link]).map_err(err)?;
    }
    let _ = app.emit("state-changed", ());
    update_badge(&app);
    changed(state.inner());
    Ok(folder)
}

/// Delete an email: it goes to the mailbox's Trash (where you can still get it back) and leaves the Email tab.
#[tauri::command]
async fn email_delete(app: AppHandle, state: State<'_, Shared>, item_id: String) -> Result<Option<String>, String> {
    let a = email_account_saved().ok_or("Connect your email in Settings first.")?;
    let (link, uid, msg_id) = {
        let conn = state.db.lock().unwrap();
        email_table(&conn).map_err(err)?;
        conn.query_row(
            "SELECT i.link, COALESCE(m.uid,''), COALESCE(m.message_id,'') FROM items i LEFT JOIN email_meta m ON m.link = i.link WHERE i.id=?1",
            [&item_id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)),
        )
        .map_err(|_| "That email isn't here any more.".to_string())?
    };
    let folder = email::trash(&a, &uid, &msg_id).await?;
    email_moved(&link);
    {
        let conn = state.db.lock().unwrap();
        conn.execute("DELETE FROM highlights WHERE item_id=?1", [&item_id]).map_err(err)?;
        conn.execute("DELETE FROM items WHERE id=?1", [&item_id]).map_err(err)?;
        conn.execute("DELETE FROM email_meta WHERE link=?1", [&link]).map_err(err)?;
    }
    let _ = app.emit("state-changed", ());
    update_badge(&app);
    changed(state.inner());
    Ok(folder)
}

/// Send an email from your mailbox (New email, Reply, Reply all, Forward, Write back, Share › Email), and file it
/// in Sent. To, Cc and Bcc can each hold several addresses. `html` is the email with its formatting (bold, links,
/// pictures in `inline`), sent beside the plain words. `reply_item`: the email it answers (so it joins that
/// conversation and gets the reply arrow). `draft_id`: its draft in the Drafts folder, taken out once it's sent.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn email_send(
    state: State<'_, Shared>,
    to: String,
    subject: String,
    body: String,
    files: Option<Vec<OutFile>>,
    cc: Option<String>,
    bcc: Option<String>,
    html: Option<String>,
    inline: Option<Vec<OutFile>>,
    reply_item: Option<String>,
    draft_id: Option<String>,
) -> Result<String, String> {
    let files = out_files(files)?;
    let inline = out_files(inline)?;
    let a = email_account_saved().ok_or("Connect your email in Settings first.")?;
    let to_list = email::cc_list(&to);
    if to_list.is_empty() {
        return Err("Enter an email address to send to.".into());
    }
    let to = to_list.join(", ");
    if body.trim().is_empty() && files.is_empty() && inline.is_empty() {
        return Err("Write something first.".into());
    }
    let (msg_id, refs) = match &reply_item {
        Some(id) => {
            let conn = state.db.lock().unwrap();
            conn.query_row("SELECT m.message_id, m.refs FROM items i JOIN email_meta m ON m.link = i.link WHERE i.id=?1", [id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .unwrap_or_default()
        }
        None => Default::default(),
    };
    let (cc, bcc, html) = (cc.unwrap_or_default(), bcc.unwrap_or_default(), html.unwrap_or_default());
    let out = email::Outgoing {
        to: &to,
        cc: &cc,
        bcc: &bcc,
        subject: subject.trim(),
        body: &body,
        html: &html,
        in_reply_to: &msg_id,
        references: &refs,
        files: &files,
        inline: &inline,
        message_id: "",
    };
    let raw = email::send(&a, &out).await?;
    email::file_sent(&a, &raw).await;
    if let Some(d) = draft_id.filter(|d| !d.is_empty()) {
        let _ = email::delete_draft(&a, &d).await;
    }
    if let Some(id) = reply_item {
        email_answered(state.inner(), &a, &id).await;
    }
    Ok(to)
}

/// A file to attach, as the interface sends it (its bytes in base64).
#[derive(serde::Deserialize)]
struct OutFile {
    name: String,
    mime: String,
    data: String,
}

/// Files to attach, decoded; at most 20 MB together (most mail servers refuse bigger emails).
fn out_files(files: Option<Vec<OutFile>>) -> Result<Vec<(String, String, Vec<u8>)>, String> {
    use base64::Engine;
    let mut out = vec![];
    let mut total = 0usize;
    for f in files.unwrap_or_default() {
        let b = base64::engine::general_purpose::STANDARD.decode(f.data.trim()).map_err(|_| format!("Couldn't read {}.", f.name))?;
        total += b.len();
        out.push((f.name, f.mime, b));
    }
    if total > 20 * 1024 * 1024 {
        return Err("The files are too big together (over 20 MB). Most mail servers won't send that; try fewer or smaller files.".into());
    }
    Ok(out)
}

/// Search the whole inbox on the mail server; matches the app doesn't have yet are brought in.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn email_search(
    app: AppHandle,
    state: State<'_, Shared>,
    query: String,
    from: Option<String>,
    subject: Option<String>,
    flagged: Option<bool>,
    unread: Option<bool>,
    folder: Option<String>,
) -> Result<serde_json::Value, String> {
    let a = email_account_saved().ok_or("Connect your email in Settings first.")?;
    let have: std::collections::HashSet<String> = {
        let conn = state.db.lock().unwrap();
        email_table(&conn).map_err(err)?;
        let mut st = conn.prepare("SELECT uid FROM email_meta").map_err(err)?;
        let rows = st.query_map([], |r| r.get::<_, String>(0)).map_err(err)?;
        rows.filter_map(Result::ok).collect()
    };
    // which folder: the inbox, Sent, Archive, Trash, Spam or one of yours ("box:<name>")
    let kind = folder.unwrap_or_else(|| "inbox".into());
    let name = if kind == "inbox" {
        "INBOX".to_string()
    } else if let Some(own) = kind.strip_prefix("box:") {
        own.to_string()
    } else {
        let k = email::Kind::from_str(&kind).ok_or("That isn't an email folder.")?;
        email::folder_name(&a, k).await?.ok_or("Your mailbox has no such folder.")?
    };
    let (from, subject) = (from.unwrap_or_default(), subject.unwrap_or_default());
    let q = email::Query { text: &query, from: &from, subject: &subject, flagged: flagged.unwrap_or(false), unread: unread.unwrap_or(false) };
    let (mails, found) = email::search_in(&a, &name, &q, &have).await?;
    let added = {
        let mut conn = state.db.lock().unwrap();
        email_store_in(&mut conn, &mails, &kind)?
    };
    if added > 0 {
        let _ = app.emit("state-changed", ());
        changed(state.inner());
    }
    Ok(serde_json::json!({ "added": added, "found": found }))
}

/// The emails between you and one person, newest first, for the card on their name (headers only; nothing is kept).
/// `who`: their addresses, or "@theirsite.com".
#[tauri::command]
async fn email_between(who: Vec<String>) -> Result<Vec<serde_json::Value>, String> {
    let a = email_account_saved().ok_or("Connect your email in Settings first.")?;
    let list = email::between(&a, &who).await?;
    Ok(list.into_iter().map(|(m, folder)| serde_json::json!({ "link": m.link, "uid": m.uid, "message_id": m.message_id, "subject": m.subject, "date": m.date, "folder": folder, "mine": folder == "sent" || m.from_addr.eq_ignore_ascii_case(&a.address) })).collect())
}

/// Bring in one email email_between found, so it can be opened.
#[tauri::command]
async fn email_bring(app: AppHandle, state: State<'_, Shared>, uid: String, message_id: String, folder: String) -> Result<(), String> {
    let a = email_account_saved().ok_or("Connect your email in Settings first.")?;
    if folder != "inbox" && email::Kind::from_str(&folder).is_none() {
        return Err("That isn't an email folder.".into());
    }
    let raw = email::fetch_raw(&a, &uid, &message_id).await?;
    let m = email::parse(&raw, &uid).ok_or("That email couldn't be read.")?;
    let added = {
        let mut conn = state.db.lock().unwrap();
        email_table(&conn).map_err(err)?;
        email_store_in(&mut conn, &[m], &folder)?
    };
    if added > 0 {
        let _ = app.emit("state-changed", ());
        changed(state.inner());
    }
    Ok(())
}

/// A newsletter's own feed, when it has one: looked for on its site (from its links and the sender's domain),
/// so you can follow it in your reader and unsubscribe from the email. Null when none is found.
#[tauri::command]
async fn email_newsletter_feed(state: State<'_, Shared>, item_id: String) -> Result<serde_json::Value, String> {
    let (html, from) = {
        let conn = state.db.lock().unwrap();
        email_table(&conn).map_err(err)?;
        conn.query_row(
            "SELECT COALESCE(i.content,''), COALESCE(m.from_addr,'') FROM items i LEFT JOIN email_meta m ON m.link = i.link WHERE i.id=?1",
            [&item_id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .map_err(|_| "That email isn't here any more.".to_string())?
    };
    for site in email::newsletter_sites(&html, &from) {
        let url = format!("https://{site}");
        // a known platform's feed address, or the feed the site's front page names
        if site.contains('/') {
            if let Ok(f) = feeds::fetch(&state.client, &url).await {
                return Ok(serde_json::json!({ "feed": if f.url.is_empty() { url.clone() } else { f.url.clone() }, "title": f.title, "site": format!("https://{}", site.split('/').next().unwrap_or(&site)) }));
            }
            continue;
        }
        let Ok(resp) = state.client.get(&url).send().await else { continue };
        if !resp.status().is_success() {
            continue;
        }
        let base = resp.url().to_string();
        let Ok(page) = resp.text().await else { continue };
        if let Some(feed) = feeds::discover(&page, &base) {
            if let Ok(f) = feeds::fetch(&state.client, &feed).await {
                return Ok(serde_json::json!({ "feed": if f.url.is_empty() { feed.clone() } else { f.url.clone() }, "title": f.title, "site": base }));
            }
        }
    }
    Ok(serde_json::Value::Null)
}

/// What the Email tab needs to know about each email, by its link: newsletter or person, whether it can be
/// unsubscribed from, its conversation, and its sender's address (to find their blog among your feeds).
#[tauri::command(async)]
fn email_meta_all(state: State<'_, Shared>) -> Result<serde_json::Value, String> {
    let conn = state.db.lock().unwrap();
    email_table(&conn).map_err(err)?;
    // files: the email lists attached files (the reader's paperclip)
    let mut st = conn
        .prepare(
            "SELECT link, from_addr, bulk, unsub<>'', thread, to_addrs, cc_addrs, folder, flag, answered,
             EXISTS (SELECT 1 FROM items i WHERE i.link = email_meta.link AND i.content LIKE '%data-rr-att%')
             FROM email_meta",
        )
        .map_err(err)?;
    let rows = st
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                serde_json::json!({ "from": r.get::<_, String>(1)?, "bulk": r.get::<_, bool>(2)?, "unsub": r.get::<_, bool>(3)?, "thread": r.get::<_, String>(4)?, "to": r.get::<_, String>(5)?, "cc": r.get::<_, String>(6)?, "folder": r.get::<_, String>(7)?,
                    "flag": r.get::<_, i64>(8)?, "answered": r.get::<_, bool>(9)?, "files": r.get::<_, bool>(10)? }),
            ))
        })
        .map_err(err)?;
    let mut map = serde_json::Map::new();
    for (k, v) in rows.filter_map(Result::ok) {
        map.insert(k, v);
    }
    Ok(serde_json::Value::Object(map))
}

/// The uid and Message-ID of an email in the Email tab.
fn email_ids(state: &Shared, item_id: &str) -> Result<(String, String, String), String> {
    let conn = state.db.lock().unwrap();
    email_table(&conn).map_err(err)?;
    conn.query_row(
        "SELECT i.link, COALESCE(m.uid,''), COALESCE(m.message_id,'') FROM items i LEFT JOIN email_meta m ON m.link = i.link WHERE i.id=?1",
        [item_id],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)),
    )
    .map_err(|_| "That email isn't here any more.".to_string())
}

/// The Sent, Archive, Trash and Spam folders this mailbox has: [{kind, name}].
#[tauri::command]
async fn email_folders() -> Result<serde_json::Value, String> {
    let a = email_account_saved().ok_or("Connect your email in Settings first.")?;
    let list = email::folders(&a).await?;
    let own = email::own_folders(&a).await.unwrap_or_default();
    let mut out: Vec<serde_json::Value> = list.into_iter().map(|(k, n)| serde_json::json!({ "kind": k.as_str(), "name": n })).collect();
    // your own folders: {kind: "box:<name>", name, own: true}
    out.extend(own.into_iter().map(|n| serde_json::json!({ "kind": format!("box:{n}"), "name": n, "own": true })));
    Ok(serde_json::json!(out))
}

/// Bring a folder up to date (its newest 100), or with `older` the 100 before the oldest one here. Emails that
/// left the folder leave the app. Sent shows what you sent; Gmail's All Mail (its Archive) leaves out your own
/// sent emails and anything already in the inbox.
#[tauri::command]
async fn email_folder(app: AppHandle, state: State<'_, Shared>, kind: String, older: Option<bool>) -> Result<serde_json::Value, String> {
    let a = email_account_saved().ok_or("Connect your email in Settings first.")?;
    // one of your own folders ("box:<its name>"), or Sent, Archive, Trash, Spam
    let own = kind.strip_prefix("box:").map(str::to_string);
    let k = if own.is_some() { None } else { Some(email::Kind::from_str(&kind).ok_or("That isn't an email folder.")?) };
    let name = match (&own, k) {
        (Some(n), _) => {
            if !email::own_folders(&a).await?.contains(n) {
                return Ok(serde_json::json!({ "missing": true }));
            }
            n.clone()
        }
        (None, Some(k)) => match email::folder_name(&a, k).await? {
            Some(n) => n,
            None => return Ok(serde_json::json!({ "missing": true })),
        },
        _ => unreachable!(),
    };
    let (known, seen) = {
        let conn = state.db.lock().unwrap();
        email_table(&conn).map_err(err)?;
        let known = uids(&conn, &format!("SELECT m.uid FROM email_meta m JOIN items i ON i.link = m.link JOIN email_parsed p ON p.uid = m.uid AND p.v >= {EMAIL_PARSE} WHERE COALESCE(i.content, '') <> ''"))?;
        let seen = uids(&conn, "SELECT m.uid FROM email_meta m JOIN items i ON i.link = m.link")?;
        (known, seen)
    };
    let me = a.address.to_ascii_lowercase();
    let keep = |m: &email::Mail| !(k == Some(email::Kind::Archive) && m.from_addr.to_ascii_lowercase() == me);
    let (mails, count, left, gone, marks) = if older.unwrap_or(false) {
        let (mails, left) = email::fetch_older_in(&a, &name, &seen).await?;
        (mails, 0, left, vec![], vec![])
    } else {
        let f = email::fetch_in(&a, &name, &known, &seen).await?;
        (f.mails, f.count, 0, f.gone, f.marks)
    };
    let mails: Vec<email::Mail> = mails.into_iter().filter(|m| keep(m)).collect();
    let added = {
        let mut conn = state.db.lock().unwrap();
        for uid in &gone {
            conn.execute("DELETE FROM items WHERE saved=0 AND link IN (SELECT link FROM email_meta WHERE uid=?1)", [uid]).map_err(err)?;
            conn.execute("DELETE FROM email_meta WHERE uid=?1", [uid]).map_err(err)?;
        }
        let n = email_store_in(&mut conn, &mails, k.map(|k| k.as_str()).unwrap_or(&kind))?;
        for m in &mails {
            conn.execute("INSERT OR REPLACE INTO email_parsed(uid, v) VALUES (?1, ?2)", rusqlite::params![m.uid, EMAIL_PARSE]).map_err(err)?;
        }
        n
    };
    let remarked = {
        let conn = state.db.lock().unwrap();
        email_apply_marks(&conn, &marks)
    };
    if added > 0 || !gone.is_empty() || remarked > 0 {
        let _ = app.emit("state-changed", ());
        changed(state.inner());
    }
    Ok(serde_json::json!({ "name": name, "added": added, "count": count, "left": left, "removed": gone.len() }))
}

/// Empty Trash (asked first in the app): the mailbox's Trash is emptied for good, and its emails leave the app.
#[tauri::command]
async fn email_empty_trash(app: AppHandle, state: State<'_, Shared>) -> Result<serde_json::Value, String> {
    let a = email_account_saved().ok_or("Connect your email in Settings first.")?;
    let (name, n) = email::empty_trash(&a).await?;
    {
        let conn = state.db.lock().unwrap();
        email_table(&conn).map_err(err)?;
        // kept in Read later: it stays there
        conn.execute("DELETE FROM items WHERE saved=0 AND link IN (SELECT link FROM email_meta WHERE folder='trash')", []).map_err(err)?;
        conn.execute("DELETE FROM email_meta WHERE folder='trash' AND NOT EXISTS (SELECT 1 FROM items WHERE items.link = email_meta.link)", []).map_err(err)?;
    }
    let _ = app.emit("state-changed", ());
    changed(state.inner());
    Ok(serde_json::json!({ "name": name, "deleted": n }))
}

/// Move to Inbox (from Archive or Trash) and Not spam: the email goes back to the inbox, and the next check
/// brings it in there.
#[tauri::command]
async fn email_move(app: AppHandle, state: State<'_, Shared>, item_id: String) -> Result<(), String> {
    let a = email_account_saved().ok_or("Connect your email in Settings first.")?;
    let (link, uid, msg_id) = email_ids(state.inner(), &item_id)?;
    email::to_inbox(&a, &uid, &msg_id).await?;
    email_moved_list().lock().unwrap().remove(&link); // back in the inbox: the next check may bring it in
    {
        let conn = state.db.lock().unwrap();
        conn.execute("DELETE FROM items WHERE id=?1 AND saved=0", [&item_id]).map_err(err)?;
        conn.execute("DELETE FROM email_meta WHERE link=?1", [&link]).map_err(err)?;
    }
    let _ = app.emit("state-changed", ());
    changed(state.inner());
    Ok(())
}

/// Archive an email: it leaves the inbox (and the Email tab) for the mailbox's Archive folder.
#[tauri::command]
async fn email_archive(app: AppHandle, state: State<'_, Shared>, item_id: String) -> Result<Option<String>, String> {
    let a = email_account_saved().ok_or("Connect your email in Settings first.")?;
    let (link, uid, msg_id) = email_ids(state.inner(), &item_id)?;
    let folder = email::archive(&a, &uid, &msg_id).await?;
    email_moved(&link);
    {
        let conn = state.db.lock().unwrap();
        // kept in Read later: it stays there
        conn.execute("DELETE FROM items WHERE id=?1 AND saved=0", [&item_id]).map_err(err)?;
        conn.execute("DELETE FROM email_meta WHERE link=?1 AND NOT EXISTS (SELECT 1 FROM items WHERE link=?1)", [&link]).map_err(err)?;
    }
    let _ = app.emit("state-changed", ());
    update_badge(&app);
    changed(state.inner());
    Ok(folder)
}

/// Unsubscribe from a newsletter the way it asks to be: one click on its server (RFC 8058), else an email to
/// its unsubscribe address, else its unsubscribe page, which the app opens for you to finish there.
#[tauri::command]
async fn email_unsubscribe(state: State<'_, Shared>, item_id: String) -> Result<serde_json::Value, String> {
    let (header, post) = {
        let conn = state.db.lock().unwrap();
        email_table(&conn).map_err(err)?;
        conn.query_row("SELECT m.unsub, m.unsub_post FROM items i JOIN email_meta m ON m.link = i.link WHERE i.id=?1", [&item_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?)))
            .map_err(|_| "This email doesn't say how to unsubscribe.".to_string())?
    };
    let (web, mail) = email::unsubscribe_targets(&header);
    if let (Some(url), true) = (&web, post) {
        let r = state
            .client
            .post(url)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body("List-Unsubscribe=One-Click")
            .send()
            .await;
        if r.map(|r| r.status().is_success()).unwrap_or(false) {
            return Ok(serde_json::json!({ "how": "done" }));
        }
    }
    if let (Some(m), Some(a)) = (&mail, email_account_saved()) {
        let rest = m.trim_start_matches("mailto:").trim_start_matches("MAILTO:");
        let (addr, query) = rest.split_once('?').unwrap_or((rest, ""));
        let mut subject = "unsubscribe".to_string();
        let mut body = "unsubscribe".to_string();
        for (k, v) in url::form_urlencoded::parse(query.as_bytes()) {
            match k.to_ascii_lowercase().as_str() {
                "subject" if !v.trim().is_empty() => subject = v.to_string(),
                "body" if !v.trim().is_empty() => body = v.to_string(),
                _ => {}
            }
        }
        let addr = url::form_urlencoded::parse(format!("a={addr}").as_bytes()).next().map(|(_, v)| v.to_string()).unwrap_or_default();
        if let Some(to) = email::plain_address(&addr) {
            let out = email::Outgoing { to: &to, cc: "", subject: &subject, body: &body, in_reply_to: "", references: "", files: &[], ..Default::default() };
            if email::send(&a, &out).await.is_ok() {
                return Ok(serde_json::json!({ "how": "emailed", "to": to }));
            }
        }
    }
    match web {
        Some(url) => Ok(serde_json::json!({ "how": "page", "url": url })),
        None => Err("Couldn't unsubscribe from here. Look for Unsubscribe at the end of the email.".into()),
    }
}

/// A file attached to an email: downloaded again from the inbox, then opened in the app that opens that kind
/// of file (open), saved where you choose (save), or handed back to share (data, for iPhone and iPad).
#[tauri::command]
async fn email_attachment(app: AppHandle, state: State<'_, Shared>, item_id: String, index: usize, action: String) -> Result<serde_json::Value, String> {
    use base64::Engine;
    let a = email_account_saved().ok_or("Connect your email in Settings first.")?;
    let (_, uid, msg_id) = email_ids(state.inner(), &item_id)?;
    let raw = email::fetch_raw(&a, &uid, &msg_id).await?;
    let (name, mime, bytes) = email::attachment(&raw, index).ok_or("That file isn't in the email any more.")?;
    match action.as_str() {
        "save" => {
            let Some(file) = app.dialog().file().set_title("Save the attached file").set_file_name(&name).blocking_save_file() else {
                return Ok(serde_json::json!({ "saved": false }));
            };
            let path = file.into_path().map_err(|_| "Couldn't save there. Pick another folder.".to_string())?;
            std::fs::write(&path, &bytes).map_err(|_| "Couldn't save there. Pick another folder.".to_string())?;
            Ok(serde_json::json!({ "saved": true, "name": name }))
        }
        "open" => {
            let dir = app.path().app_cache_dir().map_err(err)?.join("Attachments");
            std::fs::create_dir_all(&dir).map_err(err)?;
            let path = dir.join(&name);
            std::fs::write(&path, &bytes).map_err(err)?;
            app.opener().open_path(path.to_string_lossy().to_string(), None::<&str>).map_err(|_| "Couldn't open the file. Try Save instead.".to_string())?;
            Ok(serde_json::json!({ "opened": true, "name": name }))
        }
        _ => Ok(serde_json::json!({ "name": name, "mime": mime, "data": base64::engine::general_purpose::STANDARD.encode(&bytes) })),
    }
}

/// Bring in older email: the next hundred from the inbox before the oldest one here. Says how many more are left.
#[tauri::command]
async fn email_older(app: AppHandle, state: State<'_, Shared>) -> Result<serde_json::Value, String> {
    let a = email_account_saved().ok_or("Connect your email in Settings first.")?;
    let have: std::collections::HashSet<String> = {
        let conn = state.db.lock().unwrap();
        email_table(&conn).map_err(err)?;
        let mut st = conn.prepare("SELECT uid FROM email_meta").map_err(err)?;
        let rows = st.query_map([], |r| r.get::<_, String>(0)).map_err(err)?;
        rows.filter_map(Result::ok).collect()
    };
    let (mails, left) = email::fetch_older(&a, &have).await?;
    let added = {
        let mut conn = state.db.lock().unwrap();
        email_store(&mut conn, &mails)?
    };
    let _ = app.emit("state-changed", ());
    update_badge(&app);
    changed(state.inner());
    Ok(serde_json::json!({ "added": added, "left": left }))
}

/// Save a page you found elsewhere to Read later (in a feed of its own, "Saved pages").
async fn save_page(app: &AppHandle, url: &str, title: &str) -> Result<String, String> {
    let st: Shared = app.state::<Shared>().inner().clone();
    let u = url::Url::parse(url.trim()).map_err(|_| "That isn't a web address.".to_string())?;
    if !matches!(u.scheme(), "http" | "https") {
        return Err("That isn't a web page.".into());
    }
    let item = share::page_item(&st.client, u.as_str(), title).await;
    let now = feeds::now_iso();
    let mut conn = st.db.lock().unwrap();
    let id = match db::feeds(&conn).map_err(err)?.into_iter().find(|f| f.url == share::SAVED_FEED) {
        Some(f) => f.id,
        None => db::add_feed(&conn, share::SAVED_FEED, share::SAVED_TITLE, "", None).map_err(err)?,
    };
    let feed = db::feed(&conn, id).map_err(err)?.ok_or("The Saved pages feed went missing.")?;
    let items = feeds::to_new_items(id, std::slice::from_ref(&item));
    let item_id = items[0].id.clone();
    db::store_fetch(&mut conn, &feed, share::SAVED_TITLE, "", &items, &now).map_err(err)?;
    db::mark(&mut conn, &[item_id.clone()], None, Some(true), &now).map_err(err)?;
    Ok(item_id)
}

/// A web page as a card to post about: its title, a line about it and its picture (og: tags), for reblogging a page
/// that isn't in your feeds, like one "I'm feeling lucky" found.
#[derive(Serialize)]
struct PageCard {
    title: String,
    summary: String,
    image: String,
}

#[tauri::command]
async fn page_card(state: State<'_, Shared>, url: String, title: Option<String>) -> Result<PageCard, String> {
    let u = web_url(&url)?;
    let client = state.client.clone();
    let it = share::page_item(&client, u.as_str(), title.as_deref().unwrap_or("")).await;
    Ok(PageCard { title: it.title, summary: it.summary, image: it.image })
}

/// A link to save from inside the app (or from the Share menu's inbox).
#[tauri::command]
async fn save_url(app: AppHandle, url: String, title: Option<String>) -> Result<String, String> {
    let id = save_page(&app, &url, title.as_deref().unwrap_or("")).await?;
    let st: Shared = app.state::<Shared>().inner().clone();
    changed(&st);
    Ok(id)
}

#[derive(Serialize, Default)]
struct Shared2 {
    /// pages added to Read later
    saved: usize,
    /// comments of yours to follow (shared from a page whose address points at your comment: #comment-123)
    comments: Vec<share::Shared>,
}

/// Pages saved from Safari's Share menu while the app was closed: add them to Read later. A page shared right
/// after you commented on it (its address ends in #comment-123) is a comment to follow instead (Café › You).
#[tauri::command]
async fn share_inbox(app: AppHandle) -> Result<Shared2, String> {
    let waiting = share::take_inbox();
    let mut out = Shared2::default();
    for s in waiting {
        if url::Url::parse(&s.url).ok().as_ref().and_then(mycomments::comment_id).is_some() {
            out.comments.push(s);
        } else if save_page(&app, &s.url, &s.title).await.is_ok() {
            out.saved += 1;
        }
    }
    if out.saved > 0 {
        let st: Shared = app.state::<Shared>().inner().clone();
        changed(&st);
    }
    Ok(out)
}

/// The public comments on someone's post, to see who answered a comment you left there.
#[tauri::command]
async fn comment_thread(state: State<'_, Shared>, url: String) -> Result<mycomments::Thread, String> {
    mycomments::thread(&state.client, &url).await
}

/// What the Home Screen widgets show (a small JSON summary made by the app).
#[tauri::command(async)]
fn widget_data(json: String) {
    share::put_widget(&json);
}

/// Search everything: the stories still in the app and the older ones it has let go.
#[tauri::command(async)]
fn search_all(state: State<'_, Shared>, q: String, limit: Option<i64>) -> Result<Vec<db::Found>, String> {
    let conn = state.db.lock().unwrap();
    db::search_all(&conn, &q, limit.unwrap_or(60).clamp(1, 300)).map_err(err)
}

/// A notification on this Mac, iPhone or iPad (keyword alerts). The first one asks for permission.
#[tauri::command]
fn notify(title: String, body: String, id: String) {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    alerts::send(&title, &body, &id);
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    let _ = (title, body, id);
}

/// My Day's daily nudge: a notification every day at `hour`:`minute` (on), or none (off). `id` is md-plan or md-win.
#[tauri::command]
fn nudge_set(id: String, title: String, body: String, hour: i64, minute: i64, on: bool) {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    alerts::daily(&id, &title, &body, hour, minute, on);
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    let _ = (id, title, body, hour, minute, on);
}

/// One notification at a set time (`at`, in seconds since 1970), or take it away (off). The system keeps it, so it
/// comes even when the app is closed.
#[tauri::command]
fn remind_at(id: String, title: String, body: String, at: f64, on: bool) {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    alerts::once(&id, &title, &body, at, on);
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    let _ = (id, title, body, at, on);
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod alerts {
    use block2::{DynBlock, RcBlock};
    use objc2::rc::Retained;
    use objc2::runtime::{Bool, NSObject, NSObjectProtocol, ProtocolObject};
    use objc2::{define_class, msg_send, AnyThread};
    use objc2_foundation::{NSArray, NSDateComponents, NSError, NSString};
    use objc2_user_notifications::{
        UNAuthorizationOptions, UNCalendarNotificationTrigger, UNTimeIntervalNotificationTrigger, UNMutableNotificationContent, UNNotification, UNNotificationPresentationOptions, UNNotificationRequest,
        UNNotificationResponse, UNNotificationSound, UNUserNotificationCenter, UNUserNotificationCenterDelegate,
    };
    use std::sync::{Mutex, OnceLock};
    use tauri::{AppHandle, Emitter};

    /// The alert someone tapped, kept until the page asks for it (when a tap opened the app, the page isn't there yet)
    static TAPPED: Mutex<Option<String>> = Mutex::new(None);
    static APP: OnceLock<AppHandle> = OnceLock::new();

    fn thread_for(id: &str) -> &'static str {
        if id.starts_with("md-") { "my-day" }
        else if id.starts_with("you-") || id.starts_with("msg-") { "replies" }
        else if id.starts_with("mail-") { "email" }
        else if id.starts_with("friend-") { "close-friends" }
        else if id.starts_with("live-") { "live-videos" }
        else { "keyword-alerts" }
    }

    define_class!(
        // SAFETY: NSObject has no subclassing requirements, and AlertDelegate doesn't implement Drop.
        #[unsafe(super(NSObject))]
        #[name = "RRAlertDelegate"]
        struct AlertDelegate;

        unsafe impl NSObjectProtocol for AlertDelegate {}

        unsafe impl UNUserNotificationCenterDelegate for AlertDelegate {
            // Show the banner even while the app is in front (Apple hides it otherwise, and that's when the app checks)
            #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
            fn will_present(&self, _center: &UNUserNotificationCenter, _n: &UNNotification, done: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>) {
                done.call((UNNotificationPresentationOptions::Banner | UNNotificationPresentationOptions::List | UNNotificationPresentationOptions::Sound,));
            }

            // A tap on the alert: bring the window back and tell the page what it was about
            #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
            fn did_receive(&self, _center: &UNUserNotificationCenter, response: &UNNotificationResponse, done: &DynBlock<dyn Fn()>) {
                let id = response.notification().request().identifier().to_string();
                if let Ok(mut t) = TAPPED.lock() {
                    *t = Some(id.clone());
                }
                if let Some(app) = APP.get() {
                    #[cfg(desktop)]
                    super::show_main(app);
                    let _ = app.emit("alert-tapped", id);
                }
                done.call(());
            }
        }
    );

    /// Called once at launch, before any alert can be tapped
    pub fn install(app: &AppHandle) {
        let _ = APP.set(app.clone());
        let this = AlertDelegate::alloc().set_ivars(());
        let d: Retained<AlertDelegate> = unsafe { msg_send![super(this), init] };
        UNUserNotificationCenter::currentNotificationCenter().setDelegate(Some(ProtocolObject::from_ref(&*d)));
        std::mem::forget(d); // the notification center only keeps a weak reference
    }

    /// The tapped alert once; the page also hears about taps as they happen ("alert-tapped")
    pub fn take() -> Option<String> {
        TAPPED.lock().ok().and_then(|mut t| t.take())
    }

    /// A notification every day at the same time (replacing any with this id), or take it away.
    pub fn daily(id: &str, title: &str, body: &str, hour: i64, minute: i64, on: bool) {
        let center = UNUserNotificationCenter::currentNotificationCenter();
        center.removePendingNotificationRequestsWithIdentifiers(&NSArray::from_retained_slice(&[NSString::from_str(id)]));
        if !on {
            return;
        }
        let (t, b, i) = (title.to_string(), body.to_string(), id.to_string());
        let done = RcBlock::new(move |granted: Bool, _err: *mut NSError| {
            if !granted.as_bool() {
                return;
            }
            let content = UNMutableNotificationContent::new();
            content.setTitle(&NSString::from_str(&t));
            content.setBody(&NSString::from_str(&b));
            content.setThreadIdentifier(&NSString::from_str(thread_for(&i)));
            content.setSound(Some(&UNNotificationSound::defaultSound()));
            let when = NSDateComponents::new();
            when.setHour(hour as _);
            when.setMinute(minute as _);
            let trigger = UNCalendarNotificationTrigger::triggerWithDateMatchingComponents_repeats(&when, true);
            let req = UNNotificationRequest::requestWithIdentifier_content_trigger(&NSString::from_str(&i), &content, Some(&trigger));
            UNUserNotificationCenter::currentNotificationCenter().addNotificationRequest_withCompletionHandler(&req, None);
        });
        center.requestAuthorizationWithOptions_completionHandler(UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound, &done);
    }

    /// One notification at a set time (replacing any with this id), or take it away.
    pub fn once(id: &str, title: &str, body: &str, at: f64, on: bool) {
        let center = UNUserNotificationCenter::currentNotificationCenter();
        center.removePendingNotificationRequestsWithIdentifiers(&NSArray::from_retained_slice(&[NSString::from_str(id)]));
        if !on {
            return;
        }
        let (t, b, i) = (title.to_string(), body.to_string(), id.to_string());
        let done = RcBlock::new(move |granted: Bool, _err: *mut NSError| {
            if !granted.as_bool() {
                return;
            }
            let content = UNMutableNotificationContent::new();
            content.setTitle(&NSString::from_str(&t));
            content.setBody(&NSString::from_str(&b));
            content.setThreadIdentifier(&NSString::from_str(thread_for(&i)));
            content.setSound(Some(&UNNotificationSound::defaultSound()));
            // the system refuses a wait of zero or less
            let wait = (at - chrono::Utc::now().timestamp_millis() as f64 / 1000.0).max(1.0);
            let trigger = UNTimeIntervalNotificationTrigger::triggerWithTimeInterval_repeats(wait, false);
            let req = UNNotificationRequest::requestWithIdentifier_content_trigger(&NSString::from_str(&i), &content, Some(&trigger));
            UNUserNotificationCenter::currentNotificationCenter().addNotificationRequest_withCompletionHandler(&req, None);
        });
        center.requestAuthorizationWithOptions_completionHandler(UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound, &done);
    }

    pub fn send(title: &str, body: &str, id: &str) {
        let (t, b, i) = (title.to_string(), body.to_string(), id.to_string());
        let center = UNUserNotificationCenter::currentNotificationCenter();
        let done = RcBlock::new(move |granted: Bool, _err: *mut NSError| {
            if !granted.as_bool() {
                return;
            }
            let content = UNMutableNotificationContent::new();
            content.setTitle(&NSString::from_str(&t));
            content.setBody(&NSString::from_str(&b));
            // Each kind stacks on its own in Notification Center: replies apart from story alerts
            content.setThreadIdentifier(&NSString::from_str(thread_for(&i)));
            content.setSound(Some(&UNNotificationSound::defaultSound()));
            let req = UNNotificationRequest::requestWithIdentifier_content_trigger(&NSString::from_str(&i), &content, None);
            UNUserNotificationCenter::currentNotificationCenter().addNotificationRequest_withCompletionHandler(&req, None);
        });
        center.requestAuthorizationWithOptions_completionHandler(
            UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound | UNAuthorizationOptions::Badge,
            &done,
        );
    }
}

/// Print what's on screen (the Morning Edition's print button).
#[tauri::command]
fn print_page(app: AppHandle) -> Result<(), String> {
    #[cfg(desktop)]
    {
        let w = app.get_webview_window("main").ok_or("The window went missing.")?;
        w.print().map_err(|e| format!("Couldn't print ({e})."))
    }
    // iPhone and iPad: WKWebView ignores window.print(), so hand the page (in its print
    // layout) to the system print sheet, which also offers Save to Files and Share.
    #[cfg(target_os = "ios")]
    {
        let w = app.get_webview_window("main").ok_or("The window went missing.")?;
        w.with_webview(|wv| unsafe {
            use objc2::msg_send;
            use objc2::runtime::{AnyClass, AnyObject};
            use objc2_foundation::NSString;
            let web = wv.inner() as *mut AnyObject;
            let (Some(ctl_cls), Some(info_cls)) = (AnyClass::get(c"UIPrintInteractionController"), AnyClass::get(c"UIPrintInfo")) else { return };
            if web.is_null() { return; }
            let fmt: *mut AnyObject = msg_send![web, viewPrintFormatter];
            let ctl: *mut AnyObject = msg_send![ctl_cls, sharedPrintController];
            let info: *mut AnyObject = msg_send![info_cls, printInfo];
            if fmt.is_null() || ctl.is_null() || info.is_null() { return; }
            let job = NSString::from_str("My Day");
            let _: () = msg_send![info, setJobName: &*job];
            let _: () = msg_send![info, setOutputType: 0isize]; // general: text and graphics
            let _: () = msg_send![ctl, setPrintInfo: info];
            let _: () = msg_send![ctl, setPrintFormatter: fmt];
            let done: Option<&block2::Block<dyn Fn(*mut AnyObject, objc2::runtime::Bool, *mut AnyObject)>> = None;
            let _: bool = msg_send![ctl, presentAnimated: true, completionHandler: done];
        })
        .map_err(|e| format!("Couldn't print ({e})."))
    }
    #[cfg(all(mobile, not(target_os = "ios")))]
    {
        let _ = app;
        Err("Printing goes through the page here.".into())
    }
}

#[tauri::command(async)]
fn remove_feed(app: AppHandle, state: State<'_, Shared>, id: i64) -> Result<(), String> {
    db::remove_feed(&state.db.lock().unwrap(), id).map_err(err)?;
    changed(state.inner());
    update_badge(&app);
    Ok(())
}

/// Feed checkup: unfollow the ticked feeds together. `undo_remove_feeds` brings them back.
#[tauri::command(async)]
fn remove_feeds(app: AppHandle, state: State<'_, Shared>, ids: Vec<i64>) -> Result<usize, String> {
    let n = db::remove_feeds(&mut state.db.lock().unwrap(), &ids).map_err(err)?;
    changed(state.inner());
    update_badge(&app);
    Ok(n)
}

#[tauri::command(async)]
fn undo_remove_feeds(app: AppHandle, state: State<'_, Shared>) -> Result<usize, String> {
    let n = db::undo_remove_feeds(&mut state.db.lock().unwrap()).map_err(err)?;
    changed(state.inner());
    update_badge(&app);
    Ok(n)
}

/// Feed checkup: how often each quiet feed used to post, and what you've kept from it.
#[tauri::command(async)]
fn feed_facts(state: State<'_, Shared>) -> Result<Vec<db::FeedFacts>, String> {
    db::feed_facts(&state.db.lock().unwrap()).map_err(err)
}

#[derive(serde::Serialize)]
struct FeedCheck {
    /// "ok" (it answers again), "moved" (its site lists a feed at `url`) or "gone"
    state: &'static str,
    url: String,
    title: String,
    error: String,
}

/// Feed checkup: try a feed that can't be reached once more; if it still doesn't answer, ask its site where its feed is now.
#[tauri::command]
async fn check_feed(app: AppHandle, state: State<'_, Shared>, id: i64) -> Result<FeedCheck, String> {
    let feed = db::feed(&state.db.lock().unwrap(), id).map_err(err)?.ok_or("That feed isn't here anymore.")?;
    let error = match feeds::fetch_patient(&state.client, &feed.url).await {
        Ok(mut f) => {
            {
                let mut conn = state.db.lock().unwrap();
                if watch::is_watch(&feed.url) {
                    watch::finalize(&conn, &feed.title, &mut f);
                }
                let items = feeds::to_new_items(id, &f.items);
                db::store_fetch(&mut conn, &feed, &f.title, &f.site, &items, &feeds::now_iso()).map_err(err)?;
            }
            update_badge(&app);
            return Ok(FeedCheck { state: "ok", url: feed.url, title: feed.title, error: String::new() });
        }
        Err(e) => e,
    };
    let _ = db::feed_error(&state.db.lock().unwrap(), id, &error, &feeds::now_iso());
    for place in feeds::places_to_look(&feed.url, &feed.site) {
        let Ok(f) = feeds::fetch(&state.client, &place).await else { continue };
        if f.url != feed.url && !f.items.is_empty() {
            return Ok(FeedCheck { state: "moved", url: f.url, title: f.title, error });
        }
    }
    Ok(FeedCheck { state: "gone", url: String::new(), title: String::new(), error })
}

/// Feed checkup: use the new address `check_feed` found. The feed keeps its name, folder, stories and highlights.
#[tauri::command]
async fn move_feed(app: AppHandle, state: State<'_, Shared>, id: i64, url: String) -> Result<(), String> {
    let f = feeds::fetch(&state.client, &url).await?;
    {
        let mut conn = state.db.lock().unwrap();
        if db::url_exists(&conn, &f.url).map_err(err)? {
            return Err("You already follow the feed at that address, so you can unfollow this one.".into());
        }
        db::move_feed(&mut conn, id, &f.url).map_err(err)?;
        let feed = db::feed(&conn, id).map_err(err)?.ok_or("That feed isn't here anymore.")?;
        let items = feeds::to_new_items(id, &f.items);
        db::store_fetch(&mut conn, &feed, &f.title, &f.site, &items, &feeds::now_iso()).map_err(err)?;
    }
    changed(state.inner());
    update_badge(&app);
    Ok(())
}

#[tauri::command(async)]
fn rename_feed(state: State<'_, Shared>, id: i64, title: String) -> Result<(), String> {
    let title: String = title.trim().chars().take(120).collect();
    if title.is_empty() {
        return Err("Give the feed a name.".into());
    }
    let r = db::rename_feed(&state.db.lock().unwrap(), id, &title).map_err(err);
    changed(state.inner());
    r
}

fn clean_name(name: &str) -> Result<String, String> {
    let name: String = name.trim().chars().take(60).collect();
    if name.is_empty() {
        Err("Give the folder a name.".into())
    } else {
        Ok(name)
    }
}

/// Folders go two levels deep: a folder can sit inside a top-level folder, and that's all.
fn check_nesting(conn: &rusqlite::Connection, id: Option<i64>, parent: Option<i64>) -> Result<(), String> {
    use rusqlite::OptionalExtension;
    let Some(p) = parent else { return Ok(()) };
    if Some(p) == id {
        return Err("A folder can't go inside itself.".into());
    }
    let parent_of_parent: Option<Option<i64>> =
        conn.query_row("SELECT parent_id FROM folders WHERE id=?1", [p], |r| r.get(0)).optional().map_err(err)?;
    match parent_of_parent {
        None => return Err("That folder isn't here any more.".into()),
        Some(Some(_)) => return Err("Folders go two levels deep: that folder is already inside another one.".into()),
        Some(None) => {}
    }
    if let Some(id) = id {
        let has_children: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM folders WHERE parent_id=?1)", [id], |r| r.get(0)).map_err(err)?;
        if has_children {
            return Err("Folders go two levels deep: this folder has folders inside it, so it stays at the top.".into());
        }
    }
    Ok(())
}

#[tauri::command(async)]
fn create_folder(state: State<'_, Shared>, name: String, parent: Option<i64>) -> Result<i64, String> {
    let name = clean_name(&name)?;
    let conn = state.db.lock().unwrap();
    if db::folder_name_taken(&conn, &name, None).map_err(err)? {
        return Err(format!("You already have a folder called {name}."));
    }
    check_nesting(&conn, None, parent)?;
    let id = db::folder_named(&conn, &name).map_err(err)?;
    if parent.is_some() {
        db::set_folder_parent(&conn, id, parent).map_err(err)?;
    }
    changed(state.inner());
    Ok(id)
}

/// Put a folder inside another (or back at the top, with no parent).
#[tauri::command(async)]
fn set_folder_parent(state: State<'_, Shared>, id: i64, parent: Option<i64>) -> Result<(), String> {
    let conn = state.db.lock().unwrap();
    check_nesting(&conn, Some(id), parent)?;
    db::set_folder_parent(&conn, id, parent).map_err(err)?;
    changed(state.inner());
    Ok(())
}

#[tauri::command(async)]
fn rename_folder(state: State<'_, Shared>, id: i64, name: String) -> Result<(), String> {
    let name = clean_name(&name)?;
    let conn = state.db.lock().unwrap();
    if db::folder_name_taken(&conn, &name, Some(id)).map_err(err)? {
        return Err(format!("You already have a folder called {name}."));
    }
    let r = db::rename_folder(&conn, id, &name).map_err(err);
    changed(state.inner());
    r
}

#[tauri::command(async)]
fn delete_folder(state: State<'_, Shared>, id: i64) -> Result<(), String> {
    let r = db::delete_folder(&state.db.lock().unwrap(), id).map_err(err);
    changed(state.inner());
    r
}

#[tauri::command(async)]
fn set_feed_folder(state: State<'_, Shared>, feed_id: i64, folder_id: Option<i64>) -> Result<(), String> {
    let r = db::set_feed_folder(&state.db.lock().unwrap(), feed_id, folder_id).map_err(err);
    changed(state.inner());
    r
}

/// Sort my feeds: put loose feeds into the folders you agreed to. The page works out the folders itself.
#[tauri::command(async)]
fn sort_feeds(state: State<'_, Shared>, groups: Vec<db::SortGroup>) -> Result<db::Sorted, String> {
    let r = db::sort_feeds(&mut state.db.lock().unwrap(), &groups).map_err(err);
    changed(state.inner());
    r
}

#[tauri::command(async)]
fn unsort_feeds(state: State<'_, Shared>, done: db::Sorted) -> Result<usize, String> {
    let r = db::unsort_feeds(&mut state.db.lock().unwrap(), &done).map_err(err);
    changed(state.inner());
    r
}

/// Tidy my folders: move feeds between folders the way you agreed to, and remove the ones that leaves empty.
#[tauri::command(async)]
fn tidy_feeds(state: State<'_, Shared>, groups: Vec<db::TidyGroup>, drop: Vec<i64>) -> Result<db::Tidied, String> {
    let r = db::tidy_feeds(&mut state.db.lock().unwrap(), &groups, &drop).map_err(err);
    changed(state.inner());
    r
}

#[tauri::command(async)]
fn untidy_feeds(state: State<'_, Shared>, done: db::Tidied) -> Result<usize, String> {
    let r = db::untidy_feeds(&mut state.db.lock().unwrap(), &done).map_err(err);
    changed(state.inner());
    r
}

// ---- reader, web window, sharing, highlights

#[tauri::command]
async fn get_article(state: State<'_, Shared>, item_id: String, refetch: Option<bool>) -> Result<article::Article, String> {
    let link = {
        let conn = state.db.lock().unwrap();
        if !refetch.unwrap_or(false) {
            if let Some(c) = db::cached_article(&conn, &item_id).map_err(err)? {
                return Ok(article::Article { html: c.html, byline: c.byline });
            }
        }
        db::item_link(&conn, &item_id).map_err(err)?.unwrap_or_default()
    };
    if link.starts_with("email:") {
        // An email whose text isn't here (yet): show its preview; the next check downloads it again
        let conn = state.db.lock().unwrap();
        let summary: String = conn.query_row("SELECT COALESCE(summary,'') FROM items WHERE id=?1", [&item_id], |r| r.get(0)).unwrap_or_default();
        let html = format!(
            "<p>{}</p><p class=\"note\" id=\"rMailWait\">Getting the whole email from your mailbox…</p>",
            html_escape::encode_text(&summary)
        );
        return Ok(article::Article { html, byline: String::new() });
    }
    if !link.starts_with("http") {
        return Err("This story has no web page to open.".into());
    }
    let a = article::fetch(&state.client, &link).await?;
    db::cache_article(&state.db.lock().unwrap(), &item_id, &a.html, &a.byline).map_err(err)?;
    Ok(a)
}

fn web_url(url: &str) -> Result<url::Url, String> {
    let u = url::Url::parse(url).map_err(|_| "That link isn't a web address.".to_string())?;
    if u.scheme() == "http" || u.scheme() == "https" {
        Ok(u)
    } else {
        Err("That link isn't a web address.".into())
    }
}

/// Show a web page in the app's own browsing window (one window, reused). The window holds two views: a
/// toolbar of the app's own (back, forward, reload, the address, open in your browser, follow the site) and
/// the page itself below it. The page never gets to talk to the app; only the toolbar does.
#[cfg(desktop)]
const WEB_BAR: f64 = 56.0;

#[cfg(desktop)]
#[derive(Clone, Serialize)]
struct WebState {
    url: String,
    title: String,
    loading: bool,
}

#[cfg(desktop)]
fn web_page(app: &AppHandle) -> Option<tauri::Webview> {
    app.get_webview("webpage")
}

/// Where the web window's page is, as the page itself reported it. The page is never asked while it's loading:
/// asking from inside WebKit's own callbacks could trip Rust up, and there it can't recover (the app would quit).
#[cfg(desktop)]
static WEB_NOW: std::sync::Mutex<Option<WebState>> = std::sync::Mutex::new(None);

/// When the comment form was last sent in the web window
#[cfg(desktop)]
static WEB_COMMENTED: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);

#[cfg(desktop)]
fn web_now() -> WebState {
    WEB_NOW.lock().map(|g| g.clone()).ok().flatten().unwrap_or(WebState { url: String::new(), title: String::new(), loading: false })
}

/// Note what changed and tell the toolbar, off WebKit's callback.
#[cfg(desktop)]
fn web_tell(app: &AppHandle, url: Option<String>, title: Option<String>, loading: Option<bool>) {
    let now = {
        let Ok(mut g) = WEB_NOW.lock() else { return };
        let cur = g.get_or_insert(WebState { url: String::new(), title: String::new(), loading: false });
        if let Some(u) = url { cur.url = u; }
        if let Some(t) = title { cur.title = t; }
        if let Some(l) = loading { cur.loading = l; }
        cur.clone()
    };
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Some(w) = app.get_window("web") {
            let t = now.title.trim();
            let _ = w.set_title(if t.is_empty() { "The Reading Room — Web" } else { t });
        }
        let _ = app.emit_to("webbar", "web-state", now);
    });
}

/// Ask the page for its own address. Sites like YouTube go from page to page without loading a new one, so no page
/// load says where you are; "Follow channel" then sent the search page. The question goes in as a script, because
/// Tauri's own url() crashes the app when WebKit has no address yet. Never asked while a page is loading (above).
#[cfg(desktop)]
async fn web_ask(app: &AppHandle) {
    if web_now().loading { return; }
    let Some(p) = web_page(app) else { return };
    let (tx, rx) = tokio::sync::oneshot::channel::<String>();
    let tx = std::sync::Mutex::new(Some(tx));
    let asked = p.eval_with_callback("location.href", move |r| {
        if let Some(tx) = tx.lock().ok().and_then(|mut g| g.take()) { let _ = tx.send(r); }
    });
    if asked.is_err() { return; }
    let Ok(Ok(json)) = tokio::time::timeout(Duration::from_secs(1), rx).await else { return };
    let Some(u) = serde_json::from_str::<String>(&json).ok().filter(|u| web_url(u).is_ok()) else { return };
    let now = web_now();
    if !now.loading && now.url != u { web_tell(app, Some(u), None, None); }
}

#[cfg(desktop)]
fn web_layout(w: &tauri::Window) {
    let app = w.app_handle();
    let (Ok(size), Ok(scale)) = (w.inner_size(), w.scale_factor()) else { return };
    let s = size.to_logical::<f64>(scale);
    if let Some(bar) = app.get_webview("webbar") {
        let _ = bar.set_position(tauri::LogicalPosition::new(0.0, 0.0));
        let _ = bar.set_size(tauri::LogicalSize::new(s.width, WEB_BAR));
    }
    if let Some(page) = app.get_webview("webpage") {
        let _ = page.set_position(tauri::LogicalPosition::new(0.0, WEB_BAR));
        let _ = page.set_size(tauri::LogicalSize::new(s.width, (s.height - WEB_BAR).max(0.0)));
    }
}

/// Arrow keys never type boxes into a text field, in the windows that show other sites too (see src/keys.js)
#[cfg(desktop)]
const KEYS_JS: &str = include_str!("../../src/keys.js");

#[cfg(desktop)]
#[tauri::command]
async fn open_web(app: AppHandle, url: String) -> Result<(), String> {
    let u = web_url(&url)?;
    if let (Some(w), Some(p)) = (app.get_window("web"), web_page(&app)) {
        p.navigate(u).map_err(|e| e.to_string())?;
        let _ = w.show();
        let _ = w.set_focus();
        return Ok(());
    }
    let w = tauri::window::WindowBuilder::new(&app, "web")
        .title("The Reading Room — Web")
        .inner_size(1120.0, 860.0)
        .min_inner_size(420.0, 400.0)
        .build()
        .map_err(|e| e.to_string())?;
    let s = w.inner_size().map_err(|e| e.to_string())?.to_logical::<f64>(w.scale_factor().unwrap_or(1.0));
    let bar = tauri::webview::WebviewBuilder::new("webbar", WebviewUrl::App("webbar.html".into()));
    let opener = app.clone();
    let page = tauri::webview::WebviewBuilder::new("webpage", WebviewUrl::External(u))
        .initialization_script_for_all_frames(KEYS_JS) // comment boxes are often in a frame
        // It is Safari's engine: say so, or Google refuses to sign in here ("This browser or app may not be secure"),
        // and members-only YouTube videos need that sign-in (David, Nov 28).
        .user_agent(SAFARI_UA)
        // Links that ask for a new tab (Bluesky, Mastodon and many sites open outside links that way) open right here;
        // Back returns to where you were.
        .on_new_window(move |url, _features| {
            if url.scheme() == "http" || url.scheme() == "https" {
                let app = opener.clone();
                tauri::async_runtime::spawn(async move {
                    if let Some(p) = app.get_webview("webpage") {
                        let _ = p.navigate(url);
                    }
                });
            }
            tauri::webview::NewWindowResponse::Deny
        })
        // You just posted a comment (WordPress sends the form to wp-comments-post.php): the page it lands on
        // (…#comment-123) is your comment, to follow in Café › You (David, Dec 16)
        .on_navigation(|u| {
            if mycomments::is_comment_post(u) {
                if let Ok(mut g) = WEB_COMMENTED.lock() { *g = Some(std::time::Instant::now()); }
            }
            true
        })
        .on_page_load(|wv, p| {
            let started = matches!(p.event(), tauri::webview::PageLoadEvent::Started);
            web_tell(wv.app_handle(), Some(p.url().to_string()), started.then(String::new), Some(started));
            if !started && !mycomments::is_comment_post(p.url()) {
                let just = WEB_COMMENTED.lock().ok().and_then(|mut g| g.take_if(|t| t.elapsed() < Duration::from_secs(120)).map(|_| ()));
                if just.is_some() {
                    let app = wv.app_handle().clone();
                    let url = p.url().to_string();
                    tauri::async_runtime::spawn(async move {
                        let title = web_now().title;
                        let _ = app.emit_to("main", "web-commented", WebState { url: url.clone(), title, loading: false });
                        let _ = app.emit_to("webbar", "web-following", url);
                    });
                }
            }
        })
        .on_document_title_changed(|wv, title| {
            web_tell(wv.app_handle(), None, Some(title), None);
            // a new title can mean a new page that never "loaded" (YouTube)
            let app = wv.app_handle().clone();
            tauri::async_runtime::spawn(async move { web_ask(&app).await });
        });
    w.add_child(bar, tauri::LogicalPosition::new(0.0, 0.0), tauri::LogicalSize::new(s.width, WEB_BAR))
        .map_err(|e| e.to_string())?;
    w.add_child(page, tauri::LogicalPosition::new(0.0, WEB_BAR), tauri::LogicalSize::new(s.width, (s.height - WEB_BAR).max(0.0)))
        .map_err(|e| e.to_string())?;
    let w2 = w.clone();
    w.on_window_event(move |e| {
        if matches!(e, tauri::WindowEvent::Resized(_) | tauri::WindowEvent::ScaleFactorChanged { .. }) {
            web_layout(&w2);
        }
    });
    Ok(())
}

/// The toolbar's buttons: back, forward, reload, stop, go to an address, open in your browser.
#[cfg(desktop)]
#[tauri::command]
async fn web_nav(app: AppHandle, action: String, url: Option<String>) -> Result<(), String> {
    let p = web_page(&app).ok_or("The web window is closed.")?;
    if matches!(action.as_str(), "browser" | "reblog" | "follow") { web_ask(&app).await; }
    match action.as_str() {
        "back" => p.eval("history.back()").map_err(|e| e.to_string())?,
        "forward" => p.eval("history.forward()").map_err(|e| e.to_string())?,
        "reload" => p.reload().map_err(|e| e.to_string())?,
        "stop" => p.eval("window.stop()").map_err(|e| e.to_string())?,
        "go" => {
            let raw = url.unwrap_or_default();
            let raw = raw.trim();
            let full = if raw.contains("://") { raw.to_string() } else if raw.contains('.') && !raw.contains(' ') { format!("https://{raw}") } else {
                format!("https://duckduckgo.com/?q={}", url::form_urlencoded::byte_serialize(raw.as_bytes()).collect::<String>())
            };
            p.navigate(web_url(&full)?).map_err(|e| e.to_string())?;
        }
        "browser" => {
            let u = web_now().url;
            if u.is_empty() { return Err("The page hasn't loaded yet.".into()); }
            app.opener().open_url(u.as_str(), None::<&str>).map_err(|_| "Couldn't open your browser.".to_string())?;
        }
        // Reblog the page you're on (David, Dec 7: "I'm feeling lucky" finds pages worth passing on): the app comes
        // to the front with a note about it, ready for your site, Tumblr, Bluesky and Mastodon.
        "reblog" => {
            let now = web_now();
            if now.url.is_empty() { return Err("The page hasn't loaded yet.".into()); }
            let _ = app.emit_to("main", "web-reblog", now);
            if let Some(m) = app.get_webview_window("main") {
                let _ = m.show();
                let _ = m.set_focus();
            }
        }
        "follow" => {
            let u = web_now().url;
            if u.is_empty() { return Err("The page hasn't loaded yet.".into()); }
            let _ = app.emit_to("main", "web-follow", u);
            if let Some(m) = app.get_webview_window("main") {
                let _ = m.show();
                let _ = m.set_focus();
            }
        }
        // "Following replies": show them in Café › You
        "replies" => {
            let _ = app.emit_to("main", "web-replies", ());
            if let Some(m) = app.get_webview_window("main") {
                let _ = m.show();
                let _ = m.set_focus();
            }
        }
        _ => return Err("Unknown action.".into()),
    }
    Ok(())
}

/// Where the page is now, for the toolbar when it first loads.
#[cfg(desktop)]
#[tauri::command]
async fn web_state() -> WebState {
    web_now()
}

#[cfg(mobile)]
#[tauri::command]
fn web_nav(_action: String, _url: Option<String>) -> Result<(), String> {
    Err("Not on this device.".into())
}

#[cfg(mobile)]
#[tauri::command]
fn web_state() -> () {}

/// iPhone and iPad have one window per app, so web pages open in Safari.
#[cfg(mobile)]
#[tauri::command]
async fn open_web(app: AppHandle, url: String) -> Result<(), String> {
    let u = web_url(&url)?;
    app.opener().open_url(u.as_str(), None::<&str>).map_err(|_| "Couldn't open that page.".to_string())
}

#[cfg(mobile)]
#[tauri::command]
async fn open_share(app: AppHandle, url: String) -> Result<(), String> {
    open_web(app, url).await
}

/// A small sharing window (X, LinkedIn). Sign in there once; the app remembers it.
#[cfg(desktop)]
#[tauri::command]
async fn open_share(app: AppHandle, url: String) -> Result<(), String> {
    let u = web_url(&url)?;
    if let Some(w) = app.get_webview_window("share") {
        let _ = w.close();
    }
    WebviewWindowBuilder::new(&app, "share", WebviewUrl::External(u))
        .initialization_script_for_all_frames(KEYS_JS)
        .title("Share")
        .inner_size(620.0, 720.0)
        .center()
        .build()
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// The page YouTube itself opens for "Pop out chat"; None when that isn't a video id.
fn live_chat_url(id: &str) -> Option<url::Url> {
    let ok = id.len() == 11 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if !ok { return None; }
    url::Url::parse(&format!("https://www.youtube.com/live_chat?is_popout=1&v={id}")).ok()
}

/// A live stream's chat in a small window beside the app (David, Dec 25), so the video keeps playing in the app. It's
/// YouTube's own chat page, with the sign-in from the app's web window; it gets no access to the app. One window, reused.
#[cfg(desktop)]
#[tauri::command]
async fn open_live_chat(app: AppHandle, id: String) -> Result<(), String> {
    let u = live_chat_url(&id).ok_or("That video has no chat to open.")?;
    if let Some(w) = app.get_webview_window("livechat") {
        w.navigate(u).map_err(|e| e.to_string())?;
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        return Ok(());
    }
    let opener = app.clone();
    WebviewWindowBuilder::new(&app, "livechat", WebviewUrl::External(u))
        .initialization_script_for_all_frames(KEYS_JS)
        .title("Live chat on YouTube")
        .inner_size(420.0, 720.0)
        .min_inner_size(320.0, 400.0)
        .user_agent(SAFARI_UA) // Google refuses to sign in without it
        // Signing in stays in this window; anything else someone posted a link to opens in the app's web window
        .on_new_window(move |url, _features| {
            let app = opener.clone();
            tauri::async_runtime::spawn(async move {
                if url.host_str() == Some("accounts.google.com") {
                    if let Some(w) = app.get_webview_window("livechat") { let _ = w.navigate(url); }
                } else {
                    let _ = open_web(app, url.to_string()).await;
                }
            });
            tauri::webview::NewWindowResponse::Deny
        })
        .build()
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// iPhone and iPad: the stream itself, in the YouTube app or Safari, where its chat is.
#[cfg(mobile)]
#[tauri::command]
async fn open_live_chat(app: AppHandle, id: String) -> Result<(), String> {
    live_chat_url(&id).ok_or("That video has no chat to open.")?;
    open_web(app, format!("https://www.youtube.com/watch?v={id}")).await
}

/// A video in its own small window that floats above the app while you keep reading (Mac). The window
/// shows the video's page only (readingroomapp.com/play for YouTube, or the file itself) and gets no
/// access to the app. One window, reused.
#[cfg(desktop)]
const SAFARI_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.5 Safari/605.1.15";

#[cfg(desktop)]
#[tauri::command]
async fn open_player(app: AppHandle, url: String, title: String) -> Result<(), String> {
    let u = web_url(&url)?;
    let name = if title.trim().is_empty() { "Video".to_string() } else { title.trim().chars().take(120).collect() };
    if let Some(w) = app.get_webview_window("player") {
        w.navigate(u).map_err(|e| e.to_string())?;
        let _ = w.set_title(&name);
        let _ = w.show();
        let _ = w.set_focus();
        return Ok(());
    }
    WebviewWindowBuilder::new(&app, "player", WebviewUrl::External(u))
        .title(name)
        .inner_size(640.0, 360.0)
        .min_inner_size(320.0, 180.0)
        .always_on_top(true)
        // Members-only videos play only on youtube.com's own page, shown as YouTube made it (Dec 25: hiding the rest
        // of the page could count as changing YouTube's site under its API policies). Same Safari identity as the web
        // window, which shares its YouTube sign-in.
        .user_agent(SAFARI_UA)
        .build()
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(mobile)]
#[tauri::command]
async fn open_player(_url: String, _title: String) -> Result<(), String> {
    Err("A video window is only on the Mac.".into())
}

/// The note in its own window (David, Jan 1, 2027: to write about an article with the article beside it). The window is
/// the app's own page, told by NOTE_WIN to show only the note. `packet` is the note on its way to that window; `hold`
/// is where the pointer held the note when it was dragged out of the app, so the window keeps under the pointer.
#[derive(Default)]
pub struct NoteWindow {
    packet: Mutex<Option<serde_json::Value>>,
    hold: Mutex<Option<(f64, f64)>>,
    /// Rung by the window's page once it has drawn the note it was handed (note_window_ready).
    drawn: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
}

/// Where a window of size `w` goes: right of the app, else left of it, else at the screen's right edge, over the app.
/// Rectangles are (x, y, width, height). A window taller than the screen is put at its top.
fn beside(app: (f64, f64, f64, f64), screen: (f64, f64, f64, f64), w: (f64, f64)) -> (f64, f64) {
    const GAP: f64 = 12.0;
    let (sx, sy, sw, sh) = screen;
    let right = app.0 + app.2 + GAP;
    let left = app.0 - GAP - w.0;
    let x = if right + w.0 <= sx + sw { right } else if left >= sx { left } else { (sx + sw - w.0 - GAP).max(sx) };
    (x, app.1.min(sy + sh - w.1).max(sy))
}

/// The pointer on the screen, in points.
#[cfg(desktop)]
fn pointer(app: &AppHandle) -> Option<(f64, f64)> {
    let p = app.cursor_position().ok()?;
    let k = app.primary_monitor().ok()??.scale_factor();
    Some((p.x / k, p.y / k))
}

#[cfg(desktop)]
fn note_follow(app: &AppHandle) {
    let hold = app.state::<NoteWindow>().hold.lock().ok().and_then(|g| *g);
    if let (Some(w), Some(h), Some(p)) = (app.get_webview_window("note"), hold, pointer(app)) {
        let _ = w.set_position(tauri::LogicalPosition::new(p.0 - h.0, p.1 - h.1));
    }
}

/// While you're in the app the note stays above it, so a click on the article doesn't bury it. In another app it's an
/// ordinary window, and doesn't cover that app.
#[cfg(desktop)]
fn note_float(app: &AppHandle) {
    if app.get_webview_window("note").is_none() { return; }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        // going from one of the app's windows to another, neither has the focus for a moment
        tokio::time::sleep(Duration::from_millis(80)).await;
        let here = app.windows().values().any(|w| w.is_focused().unwrap_or(false));
        if let Some(n) = app.get_webview_window("note") { let _ = n.set_always_on_top(here); }
    });
}

/// The window, unseen until note_reveal, so its page is loaded by the time the note is dragged out.
#[cfg(desktop)]
fn note_build(app: &AppHandle) -> Result<tauri::WebviewWindow, String> {
    let b = WebviewWindowBuilder::new(app, "note", WebviewUrl::App("index.html".into()))
        .title("Note")
        .initialization_script("window.__NOTE_WIN = true;")
        .inner_size(520.0, 720.0)
        .min_inner_size(360.0, 400.0)
        .always_on_top(true)
        .visible(false)
        // dragged out, the button is still down: it gets the focus when it's let go (note_window_show)
        .focused(false)
        // it waits unseen while you write in the app, and must still answer at once after a while
        .background_throttling(tauri::utils::config::BackgroundThrottlingPolicy::Disabled)
        .disable_drag_drop_handler();
    #[cfg(target_os = "macos")]
    let b = b.title_bar_style(tauri::TitleBarStyle::Overlay).hidden_title(true);
    b.build().map_err(|e| e.to_string())
}

/// Show the window without taking the focus from the app, where the mouse button is still down.
#[cfg(desktop)]
fn note_reveal(w: &tauri::WebviewWindow) {
    #[cfg(target_os = "macos")]
    {
        let win = w.clone();
        let _ = w.run_on_main_thread(move || {
            if let Ok(p) = win.ns_window() {
                let p = p as *mut objc2::runtime::AnyObject;
                // SAFETY: on the main thread, with the live NSWindow of a window we hold
                if !p.is_null() { let _: () = unsafe { objc2::msg_send![p, orderFrontRegardless] }; }
            }
        });
    }
    #[cfg(not(target_os = "macos"))]
    let _ = w.show();
}

/// A note was opened in the app: have its window ready, in case it's popped out. Loading it only then took about a
/// second, and the drag seemed to stop at the edge (David, Jan 1, 2027).
#[cfg(desktop)]
#[tauri::command]
async fn note_window_warm(app: AppHandle) {
    if app.get_webview_window("note").is_none() { let _ = note_build(&app); }
}

/// The note was closed without popping out: let the unseen window go. One that's showing stays.
#[cfg(desktop)]
#[tauri::command]
async fn note_window_cool(app: AppHandle) {
    if let Some(w) = app.get_webview_window("note") {
        if !w.is_visible().unwrap_or(true) { let _ = w.destroy(); }
    }
}

/// Show a note in its own window. Answers once the note can be seen there, so the app keeps its copy on screen till then.
#[cfg(desktop)]
#[tauri::command]
async fn note_window_open(app: AppHandle, packet: serde_json::Value, hold: Option<(f64, f64)>, size: Option<(f64, f64)>) -> Result<(), String> {
    let st = app.state::<NoteWindow>();
    *st.packet.lock().map_err(|e| e.to_string())? = Some(packet);
    let there = app.get_webview_window("note");
    if let Some(w) = there.as_ref().filter(|w| w.is_visible().unwrap_or(false) || w.is_minimized().unwrap_or(false)) {
        let _ = app.emit_to("note", "note-next", ());
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        return Ok(());
    }
    // the window has room at its top for the Mac's three buttons, which the note inside the app doesn't
    let hold = hold.map(|(x, y)| (x, y + if cfg!(target_os = "macos") { 18.0 } else { 0.0 }));
    *st.hold.lock().map_err(|e| e.to_string())? = hold;
    let (ring, drawn) = tokio::sync::oneshot::channel();
    *st.drawn.lock().map_err(|e| e.to_string())? = Some(ring);
    let main = app.get_webview_window("main").ok_or("The window went missing.")?;
    let (mut w, mut h) = size.unwrap_or((520.0, 720.0));
    let mut at = (80.0, 80.0);
    if let Ok(Some(m)) = main.current_monitor() {
        let k = m.scale_factor();
        let a = m.work_area();
        let (pos, siz) = (a.position.to_logical::<f64>(k), a.size.to_logical::<f64>(k));
        let screen = (pos.x, pos.y, siz.width, siz.height);
        w = w.clamp(400.0, 760.0);
        h = h.clamp(480.0, 900.0).min(screen.3);
        let wk = main.scale_factor().unwrap_or(k);
        if let (Ok(p), Ok(s)) = (main.outer_position(), main.outer_size()) {
            let (p, s) = (p.to_logical::<f64>(wk), s.to_logical::<f64>(wk));
            at = beside((p.x, p.y, s.width, s.height), screen, (w, h));
        }
    }
    let win = match there { Some(w) => w, None => note_build(&app)? };
    let _ = win.set_size(tauri::LogicalSize::new(w, h));
    let _ = win.set_position(tauri::LogicalPosition::new(at.0, at.1));
    let _ = app.emit_to("note", "note-next", ()); // a page still loading asks for the note by itself once it's up
    // never wait for good: an empty window that fills in late is better than a note that won't come out
    let _ = tokio::time::timeout(Duration::from_secs(4), drawn).await;
    note_follow(&app); // where the pointer is by now
    note_reveal(&win);
    Ok(())
}

/// The note's window has drawn the note it was handed.
#[cfg(desktop)]
#[tauri::command]
async fn note_window_ready(app: AppHandle) {
    if let Some(ring) = app.state::<NoteWindow>().drawn.lock().ok().and_then(|mut g| g.take()) { let _ = ring.send(()); }
}

/// The note is being dragged out of the app: its window keeps up with the pointer.
#[cfg(desktop)]
#[tauri::command]
async fn note_window_move(app: AppHandle) {
    note_follow(&app);
}

/// Bring the note's window forward, ready to type in.
#[cfg(desktop)]
#[tauri::command]
async fn note_window_show(app: AppHandle) {
    if let Ok(mut h) = app.state::<NoteWindow>().hold.lock() { *h = None; }
    if let Some(w) = app.get_webview_window("note") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        let _ = AsRef::<tauri::Webview>::as_ref(&w).set_focus(); // the page in it too, so you can type at once
        let _ = app.emit_to("note", "note-type", ());
    }
}

/// The note's window asks for the note it was opened for (once: the words live in the page from then on).
#[cfg(desktop)]
#[tauri::command]
async fn note_window_packet(app: AppHandle) -> Option<serde_json::Value> {
    app.state::<NoteWindow>().packet.lock().ok().and_then(|mut g| g.take())
}

/// What the note's window has to say to the app: the words so far, that it's posted, or the note itself on its way back.
#[cfg(desktop)]
#[tauri::command]
async fn note_window_tell(app: AppHandle, kind: String, data: serde_json::Value) {
    let back = kind == "back";
    let _ = app.emit_to("main", "note-window", serde_json::json!({ "kind": kind, "data": data }));
    if back { show_main(&app); }
}

#[cfg(desktop)]
#[tauri::command]
async fn note_window_close(app: AppHandle) {
    if let Some(w) = app.get_webview_window("note") { let _ = w.close(); }
}

/// iPhone and iPad have one window per app; the note stays in it and nothing calls these.
#[cfg(mobile)]
#[tauri::command]
async fn note_window_open() -> Result<(), String> {
    Err("Not on this device.".into())
}
#[cfg(mobile)]
#[tauri::command]
async fn note_window_warm() {}
#[cfg(mobile)]
#[tauri::command]
async fn note_window_cool() {}
#[cfg(mobile)]
#[tauri::command]
async fn note_window_ready() {}
#[cfg(mobile)]
#[tauri::command]
async fn note_window_move() {}
#[cfg(mobile)]
#[tauri::command]
async fn note_window_show() {}
#[cfg(mobile)]
#[tauri::command]
async fn note_window_packet() {}
#[cfg(mobile)]
#[tauri::command]
async fn note_window_tell() {}
#[cfg(mobile)]
#[tauri::command]
async fn note_window_close() {}

/// Hand a link to the Mac: web pages to your browser, mailto: to Mail.
#[tauri::command]
fn open_external(app: AppHandle, url: String) -> Result<(), String> {
    // dict: opens a word in the Mac's own Dictionary (Look Up in Books)
    let ok = url.starts_with("https://") || url.starts_with("http://") || url.starts_with("mailto:") || (cfg!(target_os = "macos") && url.starts_with("dict://"));
    if !ok {
        return Err("That link can't be opened.".into());
    }
    app.opener().open_url(url, None::<&str>).map_err(|_| "Couldn't hand that link to your Mac.".to_string())
}

#[tauri::command(async)]
fn add_highlight(state: State<'_, Shared>, item_id: String, text: String, note: Option<String>, start: i64) -> Result<i64, String> {
    let text = text.trim().to_string();
    if text.is_empty() {
        return Err("Select some text to highlight.".into());
    }
    let r = db::add_highlight(&state.db.lock().unwrap(), &item_id, &text, note.as_deref().unwrap_or("").trim(), start, &feeds::now_iso()).map_err(err);
    changed(state.inner());
    r
}

#[tauri::command(async)]
fn set_note(state: State<'_, Shared>, id: i64, note: String) -> Result<(), String> {
    let r = db::set_note(&state.db.lock().unwrap(), id, note.trim()).map_err(err);
    changed(state.inner());
    r
}

#[tauri::command(async)]
fn delete_highlight(state: State<'_, Shared>, id: i64) -> Result<(), String> {
    let r = db::delete_highlight(&state.db.lock().unwrap(), id).map_err(err);
    changed(state.inner());
    r
}

// ---- sync between Macs

fn sync_dir(conn: &Connection) -> Option<PathBuf> {
    db::get_meta(conn, "sync_dir").ok().flatten().filter(|d| !d.is_empty()).map(PathBuf::from)
}

fn device_id(conn: &Connection) -> String {
    if let Ok(Some(id)) = db::get_meta(conn, "device_id") {
        return id;
    }
    let id: String = conn.query_row("SELECT lower(hex(randomblob(8)))", [], |r| r.get(0)).unwrap_or_else(|_| "mac".into());
    let _ = db::set_meta(conn, "device_id", &id);
    id
}

/// Write this device's sync file if anything changed since it was last written.
fn publish(st: &Shared, dir: &std::path::Path, me: &str) -> Result<(), String> {
    let mut mine = {
        let conn = st.db.lock().unwrap();
        sync::export(&conn, me, &sync::device_name()).map_err(err)?
    };
    let unchanged = st.sync.lock().unwrap().last_written.as_ref() == Some(&mine);
    let own_file = dir.join(format!("{me}.json"));
    if !unchanged || !own_file.exists() {
        let compare = mine.clone();
        mine.written_at = feeds::now_iso();
        sync::write_own(dir, &mine).map_err(|_| "Couldn't write to the sync folder. Check that it still exists and isn't full.".to_string())?;
        st.sync.lock().unwrap().last_written = Some(compare);
    }
    Ok(())
}

/// One round of sync: take in the other devices' changes, then publish this one's.
fn run_sync(app: &AppHandle) {
    let st: Shared = app.state::<Shared>().inner().clone();
    let (dir, me) = {
        let conn = st.db.lock().unwrap();
        (sync_dir(&conn), device_id(&conn))
    };
    let Some(dir) = dir else { return };
    let result = (|| -> Result<sync::Applied, String> {
        if !dir.is_dir() {
            return Err("The sync folder can't be found. If it's in iCloud Drive, check that iCloud Drive is on for this device.".into());
        }
        // iPhone and iPad: send this device's changes first (the app may be paused any moment),
        // then wait for iCloud to bring down the other devices' files.
        #[cfg(mobile)]
        {
            publish(&st, &dir, &me)?;
            let _ = app.icloud_folder().download(&dir.display().to_string());
        }
        let peers = sync::read_peers(&dir, &me);
        let mut total = sync::Applied::default();
        if sync::join(&mut st.db.lock().unwrap(), &peers).map_err(err)? {
            total.changes += 1;
        }
        // one device at a time, letting go of the database in between, so opening a story never waits for all of them
        for p in &peers {
            let got = sync::merge(&mut st.db.lock().unwrap(), p).map_err(err)?;
            total.changes += got.changes;
            total.new_feeds.extend(got.new_feeds);
        }
        st.sync.lock().unwrap().peers = peers.iter().map(|p| (p.device_name.clone(), p.written_at.clone())).collect();
        publish(&st, &dir, &me)?;
        Ok(total)
    })();
    let now = feeds::now_iso();
    match result {
        Ok(applied) => {
            {
                let mut info = st.sync.lock().unwrap();
                info.last_sync = Some(now);
                info.error = None;
            }
            if !applied.new_feeds.is_empty() {
                tauri::async_runtime::spawn(refresh_feeds(app.clone(), Some(applied.new_feeds)));
            }
            if applied.changes > 0 {
                update_badge(app);
                let _ = app.emit("state-changed", ());
            }
        }
        Err(e) => st.sync.lock().unwrap().error = Some(e),
    }
    let _ = app.emit("sync-changed", ());
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SyncStatus {
    on: bool,
    folder: Option<String>,
    label: Option<String>,
    icloud_available: bool,
    this_mac: String,
    last_sync: Option<String>,
    error: Option<String>,
    peers: Vec<Peer>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Peer {
    name: String,
    last_seen: String,
}

fn status_of(state: &Shared) -> SyncStatus {
    let dir = sync_dir(&state.db.lock().unwrap());
    let info = state.sync.lock().unwrap();
    let icloud = sync::icloud_drive();
    let label = dir.as_ref().map(|d| match &icloud {
        Some(root) if d.starts_with(root) => {
            let rest = d.strip_prefix(root).map(|r| r.display().to_string()).unwrap_or_default();
            if rest.is_empty() { "iCloud Drive".to_string() } else { format!("iCloud Drive › {}", rest.replace('/', " › ")) }
        }
        _ => {
            // iPhone and iPad: …/Mobile Documents/com~apple~CloudDocs/<rest>
            let full = d.display().to_string();
            match full.split_once("/com~apple~CloudDocs") {
                Some((_, rest)) if rest.trim_matches('/').is_empty() => "iCloud Drive".to_string(),
                Some((_, rest)) => format!("iCloud Drive › {}", rest.trim_matches('/').replace('/', " › ")),
                None => full,
            }
        }
    });
    SyncStatus {
        on: dir.is_some(),
        folder: dir.map(|d| d.display().to_string()),
        label,
        icloud_available: icloud.is_some() || cfg!(mobile),
        this_mac: sync::device_name(),
        last_sync: info.last_sync.clone(),
        error: info.error.clone(),
        peers: info.peers.iter().map(|(n, w)| Peer { name: n.clone(), last_seen: w.clone() }).collect(),
    }
}

fn start_sync(app: &AppHandle, state: &Shared, dir: PathBuf) -> Result<SyncStatus, String> {
    std::fs::create_dir_all(&dir).map_err(|_| "Couldn't create the sync folder there. Pick another folder.".to_string())?;
    db::set_meta(&state.db.lock().unwrap(), "sync_dir", &dir.display().to_string()).map_err(err)?;
    state.sync.lock().unwrap().last_written = None;
    run_sync(app);
    Ok(status_of(state))
}

#[tauri::command(async)]
fn sync_status(state: State<'_, Shared>) -> Result<SyncStatus, String> {
    Ok(status_of(state.inner()))
}

/// Ask for a folder. In the App Store version this is also what gives the app permission to use it,
/// so it's remembered as a bookmark for later launches.
/// iPhone and iPad: Apple's Files picker. The bookmark keeps the app's access to the folder after restarts.
#[cfg(mobile)]
fn pick_folder(app: &AppHandle, state: &Shared, _title: &str, _start: Option<PathBuf>) -> Result<Option<PathBuf>, String> {
    let Some((path, bookmark)) = app.icloud_folder().pick()? else { return Ok(None) };
    let conn = state.db.lock().unwrap();
    db::set_meta(&conn, "sync_bookmark_ios", &bookmark).map_err(err)?;
    db::delete_meta(&conn, "sync_subfolder").map_err(err)?;
    Ok(Some(PathBuf::from(path)))
}

/// At launch on iPhone and iPad: reopen the folder you picked, and learn this device's name.
#[cfg(mobile)]
fn reopen_ios(app: &AppHandle) {
    if let Some(name) = app.icloud_folder().device_name() {
        let _ = sync::DEVICE_NAME.set(name);
    }
    let st: Shared = app.state::<Shared>().inner().clone();
    let Some(bookmark) = db::get_meta(&st.db.lock().unwrap(), "sync_bookmark_ios").ok().flatten() else { return };
    match app.icloud_folder().open(&bookmark) {
        Ok((path, keep)) => {
            let conn = st.db.lock().unwrap();
            let sub = db::get_meta(&conn, "sync_subfolder").ok().flatten().filter(|s| !s.is_empty());
            let dir = match sub {
                Some(sub) => PathBuf::from(&path).join(sub),
                // Older builds didn't remember the subfolder: picking iCloud Drive always meant this one.
                None if PathBuf::from(&path).file_name().map_or(false, |n| n == "com~apple~CloudDocs") => {
                    let _ = db::set_meta(&conn, "sync_subfolder", "The Reading Room");
                    PathBuf::from(&path).join("The Reading Room")
                }
                None => PathBuf::from(&path),
            };
            let _ = db::set_meta(&conn, "sync_dir", &dir.display().to_string());
            if keep != bookmark {
                let _ = db::set_meta(&conn, "sync_bookmark_ios", &keep);
            }
        }
        Err(e) => st.sync.lock().unwrap().error = Some(e),
    }
}

#[cfg(desktop)]
fn pick_folder(app: &AppHandle, state: &Shared, title: &str, start: Option<PathBuf>) -> Result<Option<PathBuf>, String> {
    let mut dialog = app.dialog().file().set_title(title);
    if let Some(dir) = start {
        dialog = dialog.set_directory(dir);
    }
    let Some(folder) = dialog.blocking_pick_folder() else { return Ok(None) };
    let picked = folder.into_path().map_err(|_| "Couldn't use that folder.".to_string())?;
    if bookmark::sandboxed() {
        let data = bookmark::create(&picked)?;
        db::set_meta(&state.db.lock().unwrap(), "sync_bookmark", &bookmark::to_hex(&data)).map_err(err)?;
    }
    Ok(Some(picked))
}

/// iPhone and iPad: pick iCloud Drive (or its "The Reading Room" folder) in the Files picker.
#[cfg(mobile)]
#[tauri::command]
async fn sync_use_icloud(app: AppHandle, state: State<'_, Shared>) -> Result<Option<SyncStatus>, String> {
    let Some(picked) = pick_folder(&app, state.inner(), "", None)? else { return Ok(None) };
    // Picking iCloud Drive itself means its "The Reading Room" folder. Remember that part: after a restart
    // the bookmark only reopens the folder that was picked.
    let dir = if picked.file_name().map_or(false, |n| n == "com~apple~CloudDocs") {
        db::set_meta(&state.db.lock().unwrap(), "sync_subfolder", "The Reading Room").map_err(err)?;
        picked.join("The Reading Room")
    } else {
        picked
    };
    start_sync(&app, state.inner(), dir).map(Some)
}

#[cfg(desktop)]
#[tauri::command]
async fn sync_use_icloud(app: AppHandle, state: State<'_, Shared>) -> Result<Option<SyncStatus>, String> {
    let root = sync::icloud_drive()
        .ok_or("iCloud Drive isn't on for this Mac. Turn it on in System Settings › your name › iCloud › iCloud Drive, then try again.")?;
    if !bookmark::sandboxed() {
        return start_sync(&app, state.inner(), root.join("The Reading Room")).map(Some);
    }
    // App Store version: you choose the folder once, and macOS lets the app keep using it.
    let Some(picked) = pick_folder(&app, state.inner(), "Choose iCloud Drive (or its “The Reading Room” folder), then click Open", Some(root.clone()))? else {
        return Ok(None);
    };
    let dir = if picked == root || picked.file_name().map_or(false, |n| n == "com~apple~CloudDocs") {
        picked.join("The Reading Room")
    } else {
        picked
    };
    start_sync(&app, state.inner(), dir).map(Some)
}

#[tauri::command]
async fn sync_choose_folder(app: AppHandle, state: State<'_, Shared>) -> Result<Option<SyncStatus>, String> {
    let Some(dir) = pick_folder(&app, state.inner(), "Choose a folder to sync through", None)? else {
        return Ok(None);
    };
    start_sync(&app, state.inner(), dir).map(Some)
}

/// At launch, reopen the folder you picked (App Store version only).
fn reopen_sync_folder(conn: &Connection) {
    let Some(hex) = db::get_meta(conn, "sync_bookmark").ok().flatten() else { return };
    let Some(data) = bookmark::from_hex(&hex) else { return };
    if let Ok((path, stale)) = bookmark::open(&data) {
        if stale {
            if let Ok(fresh) = bookmark::create(&path) {
                let _ = db::set_meta(conn, "sync_bookmark", &bookmark::to_hex(&fresh));
            }
        }
    }
}

#[tauri::command(async)]
fn sync_turn_off(state: State<'_, Shared>) -> Result<SyncStatus, String> {
    db::delete_meta(&state.db.lock().unwrap(), "sync_dir").map_err(err)?;
    db::delete_meta(&state.db.lock().unwrap(), "sync_bookmark").map_err(err)?;
    db::delete_meta(&state.db.lock().unwrap(), "sync_bookmark_ios").map_err(err)?;
    db::delete_meta(&state.db.lock().unwrap(), "sync_subfolder").map_err(err)?;
    *state.sync.lock().unwrap() = SyncInfo::default();
    Ok(status_of(state.inner()))
}

#[tauri::command]
async fn sync_now(app: AppHandle, state: State<'_, Shared>) -> Result<SyncStatus, String> {
    run_sync(&app);
    Ok(status_of(state.inner()))
}

/// Reading preferences (people or publications, hidden news sources, your own site), shared with your other devices.
#[tauri::command(async)]
fn set_prefs(state: State<'_, Shared>, prefs: serde_json::Value) -> Result<(), String> {
    if !prefs.is_object() || prefs.to_string().len() > 200_000 {
        return Err("Those settings couldn't be saved.".into());
    }
    {
        let conn = state.db.lock().unwrap();
        sync::save_prefs(&conn, &prefs, &chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()).map_err(err)?;
    }
    changed(state.inner());
    Ok(())
}

/// Words and phrases whose stories you don't want to see (shared with your other devices).
#[tauri::command(async)]
fn set_mutes(state: State<'_, Shared>, words: Vec<String>) -> Result<Vec<String>, String> {
    let mut clean: Vec<String> = Vec::new();
    for w in words {
        let w: String = w.trim().chars().take(60).collect();
        if !w.is_empty() && !clean.iter().any(|c| c.eq_ignore_ascii_case(&w)) {
            clean.push(w);
        }
    }
    clean.truncate(300);
    {
        let conn = state.db.lock().unwrap();
        db::set_meta(&conn, "mutes", &serde_json::to_string(&clean).map_err(err)?).map_err(err)?;
        db::set_meta(&conn, "mutes_at", &chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()).map_err(err)?;
    }
    changed(state.inner());
    Ok(clean)
}

// ---- reading aloud (iPhone and iPad: native, with background audio; the Mac uses the page's own speech)

#[cfg(mobile)]
#[tauri::command]
async fn speak(app: AppHandle, text: String, title: String, source: String, rate: f32, offset: i64, voice: Option<String>) -> Result<tauri_plugin_icloud_folder::SpeechState, String> {
    app.icloud_folder().speak(&text, &title, &source, rate, offset, voice.as_deref().unwrap_or(""))
}

#[cfg(mobile)]
#[tauri::command]
async fn speech_voices(app: AppHandle) -> Result<tauri_plugin_icloud_folder::Voices, String> {
    app.icloud_folder().voices()
}

#[cfg(desktop)]
#[tauri::command]
async fn speech_voices() -> Result<(), String> {
    Err("On the Mac, voices come from the page.".into())
}

#[cfg(mobile)]
#[tauri::command]
async fn speech_control(app: AppHandle, action: String, value: Option<f32>) -> Result<tauri_plugin_icloud_folder::SpeechState, String> {
    app.icloud_folder().speech_control(&action, value)
}

#[cfg(mobile)]
#[tauri::command]
async fn speech_status(app: AppHandle) -> Result<tauri_plugin_icloud_folder::SpeechState, String> {
    app.icloud_folder().speech_status()
}

#[cfg(desktop)]
#[tauri::command]
async fn speak() -> Result<(), String> {
    Err("On the Mac, reading aloud uses the system voice in the page.".into())
}

#[cfg(desktop)]
#[tauri::command]
async fn speech_control() -> Result<(), String> {
    Err("On the Mac, reading aloud uses the system voice in the page.".into())
}

#[cfg(desktop)]
#[tauri::command]
async fn speech_status() -> Result<(), String> {
    Err("On the Mac, reading aloud uses the system voice in the page.".into())
}

// ---- weather on Today (Open-Meteo: free, no account; only the place you choose is sent)

async fn get_json(state: &Shared, url: &str) -> Result<serde_json::Value, String> {
    let resp = state.client.get(url).timeout(Duration::from_secs(12)).send().await.map_err(|_| "Couldn't reach the weather service.".to_string())?;
    if !resp.status().is_success() {
        return Err(format!("The weather service answered with error {}.", resp.status().as_u16()));
    }
    let text = resp.text().await.map_err(|_| "The weather service was cut off.".to_string())?;
    serde_json::from_str(&text).map_err(|_| "The weather service sent something unexpected.".to_string())
}

/// Find a town (or ZIP code): a few matches with their coordinates.
#[tauri::command]
async fn weather_place(state: State<'_, Shared>, query: String) -> Result<serde_json::Value, String> {
    let q = query.trim();
    if q.is_empty() {
        return Err("Type a town or ZIP code.".into());
    }
    // "Fort Mill, SC" → search "Fort Mill", then prefer matches in SC
    let (name, region) = match q.split_once(',') {
        Some((n, r)) => (n.trim().to_string(), r.trim().to_lowercase()),
        None => (q.to_string(), String::new()),
    };
    let mut u = url::Url::parse("https://geocoding-api.open-meteo.com/v1/search").expect("static url");
    u.query_pairs_mut().append_pair("name", &name).append_pair("count", "8").append_pair("language", "en").append_pair("format", "json");
    let v = get_json(state.inner(), u.as_str()).await?;
    let mut results: Vec<serde_json::Value> = v.get("results").and_then(|r| r.as_array()).cloned().unwrap_or_default();
    if !region.is_empty() {
        let abbr = us_state_name(&region).unwrap_or(&region).to_lowercase();
        results.sort_by_key(|r| {
            let a1 = r.get("admin1").and_then(|x| x.as_str()).unwrap_or("").to_lowercase();
            let cc = r.get("country_code").and_then(|x| x.as_str()).unwrap_or("").to_lowercase();
            !(a1 == abbr || a1 == region || cc == region)
        });
    }
    let out: Vec<serde_json::Value> = results
        .iter()
        .map(|r| {
            let label = [r.get("name"), r.get("admin1"), r.get("country")]
                .iter()
                .filter_map(|x| x.and_then(|y| y.as_str()))
                .collect::<Vec<_>>()
                .join(", ");
            serde_json::json!({ "name": r.get("name"), "label": label, "lat": r.get("latitude"), "lon": r.get("longitude"), "country": r.get("country_code") })
        })
        .collect();
    if out.is_empty() {
        return Err(format!("Couldn't find {q}. Try the town's name, like Fort Mill."));
    }
    Ok(serde_json::Value::Array(out))
}

fn us_state_name(abbr: &str) -> Option<&'static str> {
    const STATES: &[(&str, &str)] = &[("al","Alabama"),("ak","Alaska"),("az","Arizona"),("ar","Arkansas"),("ca","California"),("co","Colorado"),("ct","Connecticut"),("de","Delaware"),("fl","Florida"),("ga","Georgia"),("hi","Hawaii"),("id","Idaho"),("il","Illinois"),("in","Indiana"),("ia","Iowa"),("ks","Kansas"),("ky","Kentucky"),("la","Louisiana"),("me","Maine"),("md","Maryland"),("ma","Massachusetts"),("mi","Michigan"),("mn","Minnesota"),("ms","Mississippi"),("mo","Missouri"),("mt","Montana"),("ne","Nebraska"),("nv","Nevada"),("nh","New Hampshire"),("nj","New Jersey"),("nm","New Mexico"),("ny","New York"),("nc","North Carolina"),("nd","North Dakota"),("oh","Ohio"),("ok","Oklahoma"),("or","Oregon"),("pa","Pennsylvania"),("ri","Rhode Island"),("sc","South Carolina"),("sd","South Dakota"),("tn","Tennessee"),("tx","Texas"),("ut","Utah"),("vt","Vermont"),("va","Virginia"),("wa","Washington"),("wv","West Virginia"),("wi","Wisconsin"),("wy","Wyoming"),("dc","District of Columbia")];
    STATES.iter().find(|(a, _)| *a == abbr).map(|(_, n)| *n)
}

/// Current conditions and today's high and low.
#[tauri::command]
async fn weather_now(state: State<'_, Shared>, lat: f64, lon: f64, fahrenheit: bool) -> Result<serde_json::Value, String> {
    let mut u = url::Url::parse("https://api.open-meteo.com/v1/forecast").expect("static url");
    u.query_pairs_mut()
        .append_pair("latitude", &format!("{lat:.3}"))
        .append_pair("longitude", &format!("{lon:.3}"))
        .append_pair("current", "temperature_2m,weather_code,is_day")
        .append_pair("daily", "temperature_2m_max,temperature_2m_min")
        .append_pair("timezone", "auto")
        .append_pair("forecast_days", "1")
        .append_pair("temperature_unit", if fahrenheit { "fahrenheit" } else { "celsius" });
    let v = get_json(state.inner(), u.as_str()).await?;
    let cur = v.get("current").cloned().unwrap_or_default();
    let daily = v.get("daily").cloned().unwrap_or_default();
    let first = |k: &str| daily.get(k).and_then(|a| a.get(0)).cloned().unwrap_or_default();
    Ok(serde_json::json!({
        "temp": cur.get("temperature_2m"), "code": cur.get("weather_code"), "day": cur.get("is_day"),
        "high": first("temperature_2m_max"), "low": first("temperature_2m_min"),
    }))
}

// ---- Journal (journal.rs): private entries like Day One, kept here and in the sync folder

fn journal_local(app: &AppHandle) -> Result<PathBuf, String> {
    let d = app.path().app_data_dir().map_err(err)?.join("journal");
    std::fs::create_dir_all(d.join("photos")).map_err(err)?;
    std::fs::create_dir_all(d.join("thumbs")).map_err(err)?;
    std::fs::create_dir_all(d.join("audio")).map_err(err)?;
    Ok(d)
}

fn journal_sync_dir(state: &Shared) -> Option<PathBuf> {
    let dir = sync_dir(&state.db.lock().unwrap());
    dir.filter(|d| d.is_dir()) // looked at without holding the database (iCloud can be slow to answer)
}

#[derive(Serialize)]
struct JournalAll {
    entries: Vec<journal::Entry>,
    /// is there a sync folder for the journal to travel through
    synced: bool,
}

#[tauri::command]
async fn journal_entries(state: State<'_, Shared>) -> Result<JournalAll, String> {
    let synced = journal_sync_dir(state.inner()).is_some();
    let conn = state.db.lock().unwrap();
    Ok(JournalAll { entries: journal::all(&conn).map_err(err)?, synced })
}

/// Save an entry (new or changed). It's written to the sync folder right away.
#[tauri::command]
async fn journal_save(state: State<'_, Shared>, mut entry: journal::Entry) -> Result<journal::Entry, String> {
    if entry.id.is_empty() {
        let conn = state.db.lock().unwrap();
        entry.id = conn.query_row("SELECT lower(hex(randomblob(10)))", [], |r| r.get(0)).map_err(err)?;
    }
    if !entry.id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err("That entry can't be saved.".into());
    }
    entry.modified = feeds::now_iso();
    entry.tags = entry.tags.iter().map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect();
    {
        let conn = state.db.lock().unwrap();
        journal::put(&conn, &entry).map_err(err)?;
    }
    if let Some(d) = journal_sync_dir(state.inner()) {
        let _ = journal::write_entry_file(&d, &entry);
    }
    Ok(entry)
}

#[tauri::command]
async fn journal_delete(state: State<'_, Shared>, id: String) -> Result<(), String> {
    let gone = {
        let conn = state.db.lock().unwrap();
        let Some(mut e) = journal::get(&conn, &id).map_err(err)? else { return Ok(()) };
        e.deleted = true;
        e.text.clear();
        e.photos.clear();
        e.place = None;
        e.weather = None;
        e.modified = feeds::now_iso();
        journal::put(&conn, &e).map_err(err)?;
        e
    };
    if let Some(d) = journal_sync_dir(state.inner()) {
        let _ = journal::write_entry_file(&d, &gone);
    }
    Ok(())
}

/// Bring in entries from your other devices and send this one's.
#[tauri::command]
async fn journal_sync(app: AppHandle, state: State<'_, Shared>) -> Result<journal::Synced, String> {
    let Some(dir) = journal_sync_dir(state.inner()) else { return Ok(journal::Synced::default()) };
    let local = journal_local(&app)?;
    let st = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        #[cfg(mobile)]
        {
            let _ = std::fs::create_dir_all(journal::entries_dir(&dir));
            let _ = app.icloud_folder().download(&journal::entries_dir(&dir).display().to_string());
        }
        #[cfg(not(mobile))]
        let _ = &app;
        journal::sync(&st.db, &dir, &local.join("photos"), &local.join("audio"))
    })
    .await
    .map_err(err)?
}

fn journal_mime(name: &str) -> &'static str {
    match name.rsplit('.').next().unwrap_or("").to_lowercase().as_str() {
        "png" => "image/png",
        "gif" => "image/gif",
        "heic" | "heif" => "image/heic",
        "webp" => "image/webp",
        _ => "image/jpeg",
    }
}

fn data_url_bytes(data: &str) -> Result<Vec<u8>, String> {
    use base64::Engine;
    let b64 = data.split_once(',').map(|(_, b)| b).unwrap_or(data);
    base64::engine::general_purpose::STANDARD.decode(b64.trim()).map_err(|_| "Couldn't read that picture.".to_string())
}

/// A new photo for an entry (already made smaller on the page) and its thumbnail. Returns its file name.
#[tauri::command]
async fn journal_photo_add(app: AppHandle, state: State<'_, Shared>, data: String, thumb: String) -> Result<String, String> {
    use sha1::{Digest, Sha1};
    let bytes = data_url_bytes(&data)?;
    let mut h = Sha1::new();
    h.update(&bytes);
    let hex: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
    let name = format!("{}.jpg", &hex[..20]);
    let local = journal_local(&app)?;
    journal::write_atomic(&local.join("photos").join(&name), &bytes).map_err(|_| "Couldn't save the photo.".to_string())?;
    if !thumb.is_empty() {
        let _ = journal::write_atomic(&local.join("thumbs").join(&name), &data_url_bytes(&thumb)?);
    }
    if let Some(d) = journal_sync_dir(state.inner()) {
        let _ = journal::write_atomic(&journal::photos_dir(&d).join(&name), &bytes);
    }
    Ok(name)
}

/// A voice recording for an entry (made on the page with the microphone), as a data: address. Returns its file name.
#[tauri::command]
async fn journal_audio_add(app: AppHandle, state: State<'_, Shared>, data: String) -> Result<String, String> {
    use sha1::{Digest, Sha1};
    let bytes = data_url_bytes(&data)?;
    if bytes.len() < 64 {
        return Err("Nothing was recorded.".into());
    }
    let mut h = Sha1::new();
    h.update(&bytes);
    let hex: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
    // WebKit records AAC in an MP4 box; other engines record WebM
    let ext = if data.starts_with("data:audio/webm") { "webm" } else { "m4a" };
    let name = format!("{}.{ext}", &hex[..20]);
    let local = journal_local(&app)?;
    journal::write_atomic(&local.join("audio").join(&name), &bytes).map_err(|_| "Couldn't save the recording.".to_string())?;
    if let Some(d) = journal_sync_dir(state.inner()) {
        let _ = journal::write_atomic(&journal::audio_dir(&d).join(&name), &bytes);
    }
    Ok(name)
}

/// Where a recording is on this device, copying it down from the sync folder if it was made on another one
fn journal_audio_path(app: &AppHandle, state: &Shared, name: &str) -> Result<PathBuf, String> {
    if !journal::safe_name(name) {
        return Err("No such recording.".into());
    }
    let full = journal_local(app)?.join("audio").join(name);
    if !full.exists() {
        if let Some(d) = journal_sync_dir(state) {
            let from = journal::audio_dir(&d).join(name);
            #[cfg(mobile)]
            if !from.exists() {
                let _ = app.icloud_folder().download_all(&journal::audio_dir(&d).display().to_string());
            }
            if let Ok(b) = std::fs::read(&from) {
                let _ = journal::write_atomic(&full, &b);
            }
        }
    }
    if full.exists() {
        Ok(full)
    } else {
        Err("This recording hasn't come over from your other device yet.".into())
    }
}

/// A recording as a data: address, to play
#[tauri::command]
async fn journal_audio(app: AppHandle, state: State<'_, Shared>, name: String) -> Result<String, String> {
    use base64::Engine;
    let p = journal_audio_path(&app, state.inner(), &name)?;
    let b = std::fs::read(&p).map_err(|_| "Couldn't read the recording.".to_string())?;
    let mime = if name.ends_with(".webm") { "audio/webm" } else { "audio/mp4" };
    Ok(format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(b)))
}

/// What was said in a recording, as text, by Apple's speech recognition on the device (nothing is sent anywhere)
#[tauri::command]
async fn journal_transcribe(app: AppHandle, state: State<'_, Shared>, name: String) -> Result<String, String> {
    let p = journal_audio_path(&app, state.inner(), &name)?;
    tauri::async_runtime::spawn_blocking(move || speech::transcribe(&p)).await.map_err(err)?
}

/// A photo as a data: address (thumb: the small one, if it's been made; None when there's no small one yet).
#[tauri::command]
async fn journal_photo(app: AppHandle, state: State<'_, Shared>, name: String, thumb: bool) -> Result<Option<String>, String> {
    use base64::Engine;
    if !journal::safe_name(&name) {
        return Err("No such photo.".into());
    }
    let local = journal_local(&app)?;
    let small = local.join("thumbs").join(&name);
    if thumb {
        return Ok(std::fs::read(&small).ok().map(|b| format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(b))));
    }
    let full = local.join("photos").join(&name);
    if !full.exists() {
        // made on another device: copy it down from the sync folder
        if let Some(d) = journal_sync_dir(state.inner()) {
            let from = journal::photos_dir(&d).join(&name);
            #[cfg(mobile)]
            if !from.exists() {
                let _ = app.icloud_folder().download_all(&journal::photos_dir(&d).display().to_string());
            }
            if let Ok(b) = std::fs::read(&from) {
                let _ = journal::write_atomic(&full, &b);
            }
        }
    }
    let b = std::fs::read(&full).map_err(|_| "This photo hasn't come over from your other device yet.".to_string())?;
    Ok(Some(format!("data:{};base64,{}", journal_mime(&name), base64::engine::general_purpose::STANDARD.encode(b))))
}

/// Keep the small copy of a photo the page made (for photos from Day One, which come without one).
#[tauri::command]
async fn journal_thumb_save(app: AppHandle, name: String, data: String) -> Result<(), String> {
    if !journal::safe_name(&name) {
        return Err("No such photo.".into());
    }
    let local = journal_local(&app)?;
    journal::write_atomic(&local.join("thumbs").join(&name), &data_url_bytes(&data)?).map_err(err)
}

/// Bring in a Day One export (the .zip from Export › JSON in Day One). None when you cancel.
#[tauri::command]
async fn journal_import_dayone(app: AppHandle, state: State<'_, Shared>) -> Result<Option<journal::Imported>, String> {
    let Some(file) = app.dialog().file().set_title("Bring in your Day One journal").add_filter("Day One export", &["zip", "json"]).blocking_pick_file() else {
        return Ok(None);
    };
    let path = file.into_path().map_err(|_| "Couldn't open that file.".to_string())?;
    let local = journal_local(&app)?;
    let sync = journal_sync_dir(state.inner());
    let st = state.inner().clone();
    let now = feeds::now_iso();
    tauri::async_runtime::spawn_blocking(move || {
        let conn = st.db.lock().unwrap();
        journal::import_dayone(&conn, &path, &local.join("photos"), sync.as_deref(), &now).map(Some)
    })
    .await
    .map_err(err)?
}

/// The weather for an entry (always in Celsius; the page shows °F where that's used). For today: right now.
/// For another day: that day's high and low, and what it was mostly like.
#[tauri::command]
async fn journal_weather(state: State<'_, Shared>, lat: f64, lon: f64, date: String, now: bool) -> Result<serde_json::Value, String> {
    let ok_date = date.len() == 10 && date.chars().all(|c| c.is_ascii_digit() || c == '-');
    if !ok_date {
        return Err("That date can't be looked up.".into());
    }
    let days_ago = chrono::NaiveDate::parse_from_str(&date, "%Y-%m-%d")
        .map(|d| (chrono::Local::now().date_naive() - d).num_days())
        .map_err(|_| "That date can't be looked up.".to_string())?;
    let base = if days_ago > 85 { "https://archive-api.open-meteo.com/v1/archive" } else { "https://api.open-meteo.com/v1/forecast" };
    let mut u = url::Url::parse(base).expect("static url");
    {
        let mut q = u.query_pairs_mut();
        q.append_pair("latitude", &format!("{lat:.3}"))
            .append_pair("longitude", &format!("{lon:.3}"))
            .append_pair("daily", "weather_code,temperature_2m_max,temperature_2m_min")
            .append_pair("timezone", "auto")
            .append_pair("start_date", &date)
            .append_pair("end_date", &date);
        if now && days_ago == 0 {
            q.append_pair("current", "temperature_2m,weather_code,is_day");
        }
    }
    let v = get_json(state.inner(), u.as_str()).await?;
    let daily = v.get("daily").cloned().unwrap_or_default();
    let first = |k: &str| daily.get(k).and_then(|a| a.get(0)).cloned().unwrap_or_default();
    let (high, low) = (first("temperature_2m_max"), first("temperature_2m_min"));
    if high.is_null() {
        return Err("No weather was found for that day.".into());
    }
    let cur = v.get("current").cloned().unwrap_or_default();
    let temp = cur.get("temperature_2m").cloned().filter(|t| !t.is_null()).unwrap_or_else(|| high.clone());
    let code = cur.get("weather_code").cloned().filter(|t| !t.is_null()).unwrap_or_else(|| first("weather_code"));
    Ok(serde_json::json!({ "temp_c": temp, "code": code, "high_c": high, "low_c": low, "now": !cur.is_null() }))
}

// ---- Today's calendar and reminders (daybook.rs) and journaling in Day One

/// Today's events and reminders from this device. `ask` shows the system's OK prompt for anything not yet answered.
#[tauri::command]
/// `done` also lists the reminders finished between `from` and `to` (for a journal page about yesterday).
async fn day_today(from: f64, to: f64, calendar: bool, reminders: bool, ask: bool, done: Option<bool>, list: Option<String>) -> Result<daybook::Day, String> {
    tauri::async_runtime::spawn_blocking(move || daybook::today(from, to, calendar, reminders, ask, done.unwrap_or(false), list))
        .await
        .map_err(|_| "Couldn't read Calendar and Reminders.".to_string())
}

/// Touch ID / Face ID or the device's password, for the Journal's lock (deviceauth.rs).
#[tauri::command]
async fn device_confirm(reason: String) -> Result<bool, String> {
    tauri::async_runtime::spawn_blocking(move || deviceauth::confirm(&reason))
        .await
        .map_err(|_| "Couldn't ask the device.".to_string())?
}

/// The names of the Reminders lists on this device (for picking which list My Day uses).
#[tauri::command]
async fn reminder_lists() -> Vec<String> {
    tauri::async_runtime::spawn_blocking(daybook::lists).await.unwrap_or_default()
}

/// Tick a reminder off in Reminders (or untick it).
#[tauri::command]
async fn reminder_done(id: String, done: bool) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || daybook::set_done(&id, done))
        .await
        .map_err(|_| "Couldn't reach Reminders.".to_string())?
}

/// Add a reminder to the default Reminders list (quick capture on My Day). Returns its id.
#[tauri::command]
async fn reminder_add(title: String, due: Option<f64>, timed: Option<bool>, list: Option<String>) -> Result<String, String> {
    if title.trim().is_empty() {
        return Err("Type the reminder first.".into());
    }
    tauri::async_runtime::spawn_blocking(move || daybook::add(&title, due, timed.unwrap_or(false), list.as_deref()))
        .await
        .map_err(|_| "Couldn't reach Reminders.".to_string())?
}

/// Add an event to the default calendar (Put it down on My Day). Times are seconds since 1970.
#[tauri::command]
async fn event_add(title: String, start: f64, end: f64, all_day: bool) -> Result<String, String> {
    if title.trim().is_empty() {
        return Err("Type the event first.".into());
    }
    tauri::async_runtime::spawn_blocking(move || daybook::add_event(&title, start, end, all_day))
        .await
        .map_err(|_| "Couldn't reach Calendar.".to_string())?
}

/// Move an event to a new time (My Day › Timeline). `was` is its start before the move. Times are seconds since 1970.
#[tauri::command]
async fn event_move(id: String, was: f64, start: f64, end: f64) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || daybook::move_event(&id, was, start, end))
        .await
        .map_err(|_| "Couldn't reach Calendar.".to_string())?
}

/// Delete an event from Calendar (the event card on My Day). `future`: a repeating event's this-and-all-after.
#[tauri::command]
async fn event_delete(id: String, was: f64, future: bool) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || daybook::delete_event(&id, was, future))
        .await
        .map_err(|_| "Couldn't reach Calendar.".to_string())?
}

/// Rename an event and set how it repeats (the event card on My Day).
#[tauri::command]
async fn event_edit(id: String, was: f64, title: String, repeat: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || daybook::edit_event(&id, was, &title, &repeat))
        .await
        .map_err(|_| "Couldn't reach Calendar.".to_string())?
}

/// Give a reminder a new due date, or none (My Day: Timeline, "Tomorrow"). `timed` keeps the time of day.
#[tauri::command]
async fn reminder_due(id: String, due: Option<f64>, timed: Option<bool>) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || daybook::set_due(&id, due, timed.unwrap_or(false)))
        .await
        .map_err(|_| "Couldn't reach Reminders.".to_string())?
}

#[tauri::command]
async fn reminder_rename(id: String, title: String) -> Result<(), String> {
    if title.trim().is_empty() {
        return Err("Type the task first.".into());
    }
    tauri::async_runtime::spawn_blocking(move || daybook::rename(&id, &title))
        .await
        .map_err(|_| "Couldn't reach Reminders.".to_string())?
}

// ---- Markets on Today: a few stocks (Finnhub, with your own free key) and coins (CoinGecko, no key)

const FINNHUB_KEY: &str = "finnhub-key";

async fn market_json(state: &Shared, url: &str, who: &str) -> Result<serde_json::Value, String> {
    let resp = state.client.get(url).timeout(Duration::from_secs(12)).send().await.map_err(|_| format!("Couldn't reach {who}."))?;
    match resp.status().as_u16() {
        200 => {}
        401 | 403 => return Err(format!("{who} didn't accept the key. Check it in Settings › Markets on Today.")),
        429 => return Err(format!("{who} asked the app to slow down. Prices will come back in a minute.")),
        s => return Err(format!("{who} answered with error {s}.")),
    }
    let text = resp.text().await.map_err(|_| format!("{who} was cut off."))?;
    serde_json::from_str(&text).map_err(|_| format!("{who} sent something unexpected."))
}

fn finnhub_key() -> Option<String> {
    social::secret_get(FINNHUB_KEY).and_then(|v| v.as_str().map(str::to_string)).filter(|k| !k.trim().is_empty())
}

/// A stock symbol as people type it: "aapl" → "AAPL", "brk.b" → "BRK.B"
fn clean_symbol(s: &str) -> String {
    s.trim().trim_start_matches('$').to_uppercase().chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':')).take(15).collect()
}

async fn stock_quote(state: &Shared, key: &str, sym: &str) -> Result<(f64, f64), String> {
    stock_full(state, key, sym).await.map(|q| (q.0, q.1))
}

/// A stock's price, change in percent, and the day's open, high, low and the close before.
async fn stock_full(state: &Shared, key: &str, sym: &str) -> Result<(f64, f64, f64, f64, f64, f64), String> {
    let mut u = url::Url::parse("https://finnhub.io/api/v1/quote").expect("static url");
    u.query_pairs_mut().append_pair("symbol", sym).append_pair("token", key);
    let v = market_json(state, u.as_str(), "Finnhub").await?;
    let price = v.get("c").and_then(|x| x.as_f64()).unwrap_or(0.0);
    let prev = v.get("pc").and_then(|x| x.as_f64()).unwrap_or(0.0);
    if price <= 0.0 {
        return Err(format!("Finnhub doesn't know {sym}. Free keys cover U.S. stocks and funds."));
    }
    let pct = v.get("dp").and_then(|x| x.as_f64()).unwrap_or(if prev > 0.0 { (price - prev) / prev * 100.0 } else { 0.0 });
    let f = |k: &str| v.get(k).and_then(|x| x.as_f64()).unwrap_or(0.0);
    Ok((price, pct, f("o"), f("h"), f("l"), prev))
}

/// Today's prices: each stock and coin with its price and the day's change in percent.
#[tauri::command]
async fn markets_now(state: State<'_, Shared>, stocks: Vec<String>, coins: Vec<String>) -> Result<serde_json::Value, String> {
    let mut out = Vec::new();
    let mut problem = String::new();
    let stocks: Vec<String> = stocks.iter().map(|s| clean_symbol(s)).filter(|s| !s.is_empty()).take(5).collect();
    if !stocks.is_empty() {
        match finnhub_key() {
            None => problem = "Add a free Finnhub key in Settings › Markets on Today to see stocks.".into(),
            Some(key) => {
                for s in &stocks {
                    match stock_full(state.inner(), &key, s).await {
                        Ok((price, pct, open, high, low, prev)) => out.push(serde_json::json!({ "kind": "stock", "id": s, "sym": s, "price": price, "pct": pct,
                            "open": open, "high": high, "low": low, "prev": prev })),
                        Err(e) => {
                            out.push(serde_json::json!({ "kind": "stock", "id": s, "sym": s, "price": null, "pct": null }));
                            if problem.is_empty() { problem = e; }
                        }
                    }
                }
            }
        }
    }
    let coins: Vec<String> = coins.iter().map(|c| c.trim().to_lowercase()).filter(|c| !c.is_empty() && c.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '-')).take(5).collect();
    if !coins.is_empty() {
        // coins/markets: price, 24-hour change and range, and the last 7 days (hourly) for the trend line
        let mut u = url::Url::parse("https://api.coingecko.com/api/v3/coins/markets").expect("static url");
        u.query_pairs_mut().append_pair("vs_currency", "usd").append_pair("ids", &coins.join(","))
            .append_pair("sparkline", "true").append_pair("price_change_percentage", "7d");
        match market_json(state.inner(), u.as_str(), "CoinGecko").await {
            Ok(v) => {
                let list = v.as_array().cloned().unwrap_or_default();
                for c in &coins {
                    let e = list.iter().find(|x| x.get("id").and_then(|i| i.as_str()) == Some(c.as_str()));
                    let n = |k: &str| e.and_then(|x| x.get(k)).and_then(|x| x.as_f64());
                    // every 4th hourly price is plenty for a small line
                    let spark: Vec<f64> = e.and_then(|x| x.get("sparkline_in_7d")).and_then(|x| x.get("price")).and_then(|x| x.as_array())
                        .map(|a| a.iter().filter_map(|p| p.as_f64()).step_by(4).collect()).unwrap_or_default();
                    out.push(serde_json::json!({ "kind": "coin", "id": c,
                        "price": n("current_price"), "pct": n("price_change_percentage_24h"),
                        "high": n("high_24h"), "low": n("low_24h"), "pct7": n("price_change_percentage_7d_in_currency"),
                        "cap": n("market_cap"), "spark": spark }));
                }
            }
            Err(e) => {
                for c in &coins { out.push(serde_json::json!({ "kind": "coin", "id": c, "price": null, "pct": null })); }
                if problem.is_empty() { problem = e; }
            }
        }
    }
    Ok(serde_json::json!({ "quotes": out, "problem": problem }))
}

/// Find a coin by name or ticker ("btc", "solana"): CoinGecko's id, symbol and name for the top matches.
#[tauri::command]
async fn coin_search(state: State<'_, Shared>, query: String) -> Result<serde_json::Value, String> {
    let q = query.trim();
    if q.is_empty() {
        return Err("Type a coin's name or ticker.".into());
    }
    let mut u = url::Url::parse("https://api.coingecko.com/api/v3/search").expect("static url");
    u.query_pairs_mut().append_pair("query", q);
    let v = market_json(state.inner(), u.as_str(), "CoinGecko").await?;
    let found: Vec<serde_json::Value> = v.get("coins").and_then(|c| c.as_array()).map(|a| a.iter().take(6).map(|c| serde_json::json!({
        "id": c.get("id"), "sym": c.get("symbol").and_then(|s| s.as_str()).unwrap_or("").to_uppercase(), "name": c.get("name"),
    })).collect()).unwrap_or_default();
    if found.is_empty() {
        return Err(format!("CoinGecko didn't find “{q}”."));
    }
    Ok(serde_json::Value::Array(found))
}

/// Whether a Finnhub key is saved (the key itself never goes back to the page).
#[tauri::command(async)]
fn markets_key_status() -> bool {
    finnhub_key().is_some()
}

/// Check a Finnhub key with one quote, then keep it in the Keychain. An empty key removes it.
#[tauri::command]
async fn markets_key_set(state: State<'_, Shared>, key: String) -> Result<bool, String> {
    let key = key.trim().to_string();
    if key.is_empty() {
        social::secret_delete(FINNHUB_KEY);
        return Ok(false);
    }
    if key.len() > 100 || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return Err("That doesn't look like a Finnhub key. Copy it from your Finnhub dashboard.".into());
    }
    stock_quote(state.inner(), &key, "AAPL").await?;
    social::secret_set(FINNHUB_KEY, &serde_json::Value::String(key))?;
    Ok(true)
}

/// Is this a stock Finnhub knows? Its price, so the settings can show it's right.
#[tauri::command]
async fn stock_check(state: State<'_, Shared>, symbol: String) -> Result<serde_json::Value, String> {
    let sym = clean_symbol(&symbol);
    if sym.is_empty() {
        return Err("Type a ticker, like AAPL.".into());
    }
    let key = finnhub_key().ok_or("Add your free Finnhub key first.")?;
    let (price, pct) = stock_quote(state.inner(), &key, &sym).await?;
    Ok(serde_json::json!({ "sym": sym, "price": price, "pct": pct }))
}

// ---- Discover: blogs your sites recommend (see discover.rs)

fn followed_domains(conn: &Connection) -> std::collections::HashSet<String> {
    db::feeds(conn)
        .unwrap_or_default()
        .iter()
        .flat_map(|f| [discover::domain_of(&f.url), discover::domain_of(&f.site)])
        .flatten()
        .collect()
}

fn discover_hidden(conn: &Connection) -> std::collections::HashSet<String> {
    db::get_meta(conn, "discover_hidden")
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
        .unwrap_or_default()
        .into_iter()
        .collect()
}

/// The last look, minus anything followed or hidden since.
fn discover_cached(conn: &Connection) -> Option<discover::Report> {
    let mut r: discover::Report = serde_json::from_str(&db::get_meta(conn, "discover").ok()??).ok()?;
    let followed = followed_domains(conn);
    let hidden = discover_hidden(conn);
    r.suggestions.retain(|s| {
        !followed.contains(&s.domain) && !hidden.contains(&s.domain) && discover::domain_of(&s.feed).map_or(true, |d| !followed.contains(&d))
    });
    Some(r)
}

#[tauri::command(async)]
fn discover_get(state: State<'_, Shared>) -> Result<serde_json::Value, String> {
    let conn = state.db.lock().unwrap();
    Ok(serde_json::json!({ "report": discover_cached(&conn), "running": state.discovering.load(Ordering::SeqCst) }))
}

/// A free audiobook from LibriVox: its chapters, reader and cover. Kept after the first look.
#[tauri::command]
async fn audiobook(state: State<'_, Shared>, input: String) -> Result<audiobooks::Audiobook, String> {
    if let Some(id) = audiobooks::id_from(&input) {
        if let Ok(Some(j)) = db::get_meta(&state.db.lock().unwrap(), &format!("ab:{id}")) {
            if let Ok(b) = serde_json::from_str::<audiobooks::Audiobook>(&j) { return Ok(b); }
        }
    }
    let b = audiobooks::find(&state.client, &input).await?;
    if let Ok(j) = serde_json::to_string(&b) { let _ = db::set_meta(&state.db.lock().unwrap(), &format!("ab:{}", b.id), &j); }
    Ok(b)
}

/// A free classic from Standard Ebooks, as one page. Kept after the first download, so it opens offline.
#[tauri::command]
async fn book_text(app: AppHandle, state: State<'_, Shared>, slug: String) -> Result<String, String> {
    if slug.is_empty() || !slug.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '/') || slug.contains("..") {
        return Err("That book can’t be found.".into());
    }
    let key = format!("book:{slug}");
    if let Ok(Some(html)) = db::get_meta(&state.db.lock().unwrap(), &key) {
        if html.len() > 1000 { return Ok(html); }
    }
    // A book you added yourself: turn its EPUB into one page (once), from this device or the sync folder
    if let Some(id) = slug.strip_prefix("local/") {
        let bytes = my_book_bytes(&app, state.inner(), id, "epub")?;
        let e = tauri::async_runtime::spawn_blocking(move || mybooks::epub(&bytes)).await.map_err(err)??;
        let conn = state.db.lock().unwrap();
        let _ = db::set_meta(&conn, &key, &e.html);
        if let Some(c) = &e.cover { let _ = db::set_meta(&conn, &format!("bookcover:{slug}"), c); }
        return Ok(e.html);
    }
    let url = format!("https://standardebooks.org/ebooks/{slug}/text/single-page");
    let (body, _, _) = feeds::get(&state.client, &url).await
        .map_err(|_| "Couldn’t download the book. Check your connection and try again.".to_string())?;
    let html = String::from_utf8_lossy(&body).to_string();
    if !html.contains("<section") && !html.contains("<article") {
        return Err("The book didn’t download in full. Try again.".into());
    }
    let _ = db::set_meta(&state.db.lock().unwrap(), &key, &html);
    Ok(html)
}

// ---- Books you bring (mybooks.rs): EPUB and PDF files you already own. Each is kept on this device and,
// when there's a sync folder, in its Books folder too, so it opens on your other devices.

fn my_books_local(app: &AppHandle) -> Result<PathBuf, String> {
    let d = app.path().app_data_dir().map_err(err)?.join("books");
    std::fs::create_dir_all(&d).map_err(err)?;
    Ok(d)
}

fn my_books_synced(state: &Shared) -> Option<PathBuf> {
    journal_sync_dir(state).map(|d| d.join("Books"))
}

/// A book file's bytes, copying it down from the sync folder if it was added on another device
fn my_book_bytes(app: &AppHandle, state: &Shared, id: &str, ext: &str) -> Result<Vec<u8>, String> {
    if !mybooks::safe_id(id) {
        return Err("That book can’t be found.".into());
    }
    let name = format!("{id}.{ext}");
    let full = my_books_local(app)?.join(&name);
    if !full.exists() {
        if let Some(d) = my_books_synced(state) {
            let from = d.join(&name);
            #[cfg(mobile)]
            if !from.exists() {
                let _ = app.icloud_folder().download_all(&d.display().to_string());
            }
            if let Ok(b) = std::fs::read(&from) {
                let _ = journal::write_atomic(&full, &b);
            }
        }
    }
    std::fs::read(&full).map_err(|_| "This book hasn’t come over from your other device yet. If you have the file here, add it again.".to_string())
}

#[derive(Serialize)]
struct AddedBook {
    slug: String,
    kind: String,
    title: String,
    author: String,
    cover: Option<String>,
}

/// Keep a book file you own (EPUB or PDF): on this device, in the sync folder, and (EPUB) converted for the reader
fn import_book_bytes(app: &AppHandle, state: &Shared, bytes: &[u8], name: &str) -> Result<AddedBook, String> {
    let Some(kind) = mybooks::kind_of(bytes) else {
        return Err("That file isn’t an EPUB or a PDF.".into());
    };
    let id = mybooks::id_of(bytes);
    let slug = format!("local/{id}");
    let file = format!("{id}.{kind}");
    let (title, author, cover, html) = if kind == "epub" {
        let e = mybooks::epub(bytes)?;
        (e.title, e.author, e.cover, Some(e.html))
    } else {
        let (t, a) = mybooks::pdf_info(bytes);
        (t, a, None, None)
    };
    let title = if title.is_empty() { mybooks::title_from_name(name) } else { title };
    journal::write_atomic(&my_books_local(app)?.join(&file), bytes).map_err(|_| "Couldn’t save the book on this device.".to_string())?;
    if let Some(d) = my_books_synced(state) {
        let _ = journal::write_atomic(&d.join(&file), bytes);
    }
    let conn = state.db.lock().unwrap();
    if let Some(h) = &html { let _ = db::set_meta(&conn, &format!("book:{slug}"), h); }
    if let Some(c) = &cover { let _ = db::set_meta(&conn, &format!("bookcover:{slug}"), c); }
    Ok(AddedBook { slug, kind: kind.into(), title, author, cover })
}

/// Add a book file you own. The page sends the file's bytes as they are, with its name in the x-name header.
#[tauri::command]
async fn book_import(app: AppHandle, request: tauri::ipc::Request<'_>) -> Result<AddedBook, String> {
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else { return Err("Couldn’t read that file.".into()) };
    let name = request.headers().get("x-name").and_then(|v| v.to_str().ok()).map(|v| url::form_urlencoded::parse(format!("n={v}").as_bytes()).next().map(|(_, n)| n.into_owned()).unwrap_or_default()).unwrap_or_default();
    let bytes = bytes.clone();
    tauri::async_runtime::spawn_blocking(move || import_book_bytes(&app, app.state::<Shared>().inner(), &bytes, &name)).await.map_err(err)?
}

/// Books opened from Finder, Files or the Share menu ("Open in The Reading Room"), waiting for the window
#[derive(Serialize)]
struct OpenedBook {
    #[serde(skip_serializing_if = "Option::is_none")]
    book: Option<AddedBook>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    name: String,
}
static OPENED_BOOKS: Mutex<Vec<OpenedBook>> = Mutex::new(Vec::new());

#[allow(dead_code)]
fn open_book_file(app: &AppHandle, path: &std::path::Path) {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let got = std::fs::read(path).map_err(|_| "Couldn’t read that file.".to_string()).and_then(|b| import_book_bytes(app, app.state::<Shared>().inner(), &b, &name));
    let (book, error) = match got { Ok(b) => (Some(b), None), Err(e) => (None, Some(e)) };
    if let Ok(mut g) = OPENED_BOOKS.lock() { g.push(OpenedBook { book, error, name }); }
    let _ = app.emit_to("main", "books-opened", ());
}

/// The books opened from outside since the window last asked
#[tauri::command]
fn books_opened() -> Vec<OpenedBook> {
    OPENED_BOOKS.lock().map(|mut g| std::mem::take(&mut *g)).unwrap_or_default()
}

/// A PDF you added, as its bytes (drawn on the page by pdf.js)
#[tauri::command]
async fn book_pdf(app: AppHandle, state: State<'_, Shared>, slug: String) -> Result<tauri::ipc::Response, String> {
    let id = slug.strip_prefix("local/").unwrap_or("");
    Ok(tauri::ipc::Response::new(my_book_bytes(&app, state.inner(), id, "pdf")?))
}

// ---- Free scans from the Library of Congress (locbooks.rs). A scan on your shelf is downloaded when you first open it,
// on each device; it isn't copied into the sync folder, because one can be over 100 MB and the Library always has it.

#[tauri::command]
async fn loc_search(state: State<'_, Shared>, query: String, page: u32) -> Result<locbooks::Found, String> {
    locbooks::search(&state.client, &query, page).await
}

#[tauri::command]
async fn loc_size(state: State<'_, Shared>, pdf: String) -> Result<Option<u64>, String> {
    Ok(locbooks::size(&state.client, &pdf).await)
}

/// Is this scan already on this device?
#[tauri::command]
fn loc_have(app: AppHandle, slug: String) -> bool {
    slug.strip_prefix("local/").filter(|id| mybooks::safe_id(id))
        .and_then(|id| my_books_local(&app).ok().map(|d| d.join(format!("{id}.pdf")).exists())).unwrap_or(false)
}

/// Download a scan to this device. The page hears how far it is through "loc-progress".
#[tauri::command]
async fn loc_get(app: AppHandle, state: State<'_, Shared>, pdf: String) -> Result<(), String> {
    let slug = locbooks::slug_of(&pdf);
    let tell = |got: u64, total: u64| { let _ = app.emit_to("main", "loc-progress", serde_json::json!({ "slug": slug, "got": got, "total": total })); };
    let bytes = locbooks::download(&state.client, &pdf, tell).await?;
    let to = my_books_local(&app)?.join(format!("{}.pdf", slug.trim_start_matches("local/")));
    tauri::async_runtime::spawn_blocking(move || journal::write_atomic(&to, &bytes)).await.map_err(err)?
        .map_err(|_| "Couldn’t save the book on this device. Check that there’s room for it.".to_string())
}

#[tauri::command]
fn loc_stop() { locbooks::stop(); }

/// Keep the picture of a scan's cover, so the shelf shows it without a connection
#[tauri::command]
async fn loc_cover(state: State<'_, Shared>, slug: String, url: String) -> Result<Option<String>, String> {
    if !url.starts_with("https://tile.loc.gov/") || !slug.strip_prefix("local/").is_some_and(mybooks::safe_id) { return Ok(None); }
    let got = cover_picture(&state.client, &url).await;
    if let Some(d) = &got { let _ = db::set_meta(&state.db.lock().unwrap(), &format!("bookcover:{slug}"), d); }
    Ok(got)
}

/// A book's file, to send to someone. Free classics come from Standard Ebooks (public domain, so anyone may have
/// them); a book you added is read from this device. The page only offers your own file after you say it's yours to share.
async fn book_file_bytes(app: &AppHandle, state: &Shared, slug: &str) -> Result<(Vec<u8>, &'static str), String> {
    if let Some(id) = slug.strip_prefix("local/") {
        if let Ok(b) = my_book_bytes(app, state, id, "epub") { return Ok((b, "epub")); }
        return Ok((my_book_bytes(app, state, id, "pdf")?, "pdf"));
    }
    if slug.is_empty() || !slug.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '/') || slug.contains("..") || slug.split('/').count() < 2 {
        return Err("That book can’t be found.".into());
    }
    let url = format!("https://standardebooks.org/ebooks/{slug}/downloads/{}.epub", slug.replace('/', "_"));
    let (body, _, _) = feeds::get(&state.client, &url).await
        .map_err(|_| "Couldn’t download the book. Check your connection and try again.".to_string())?;
    if mybooks::kind_of(&body) != Some("epub") {
        return Err("The book didn’t download in full. Try again.".into());
    }
    Ok((body, "epub"))
}

/// The book's file as bytes, for the share sheet on iPhone and iPad
#[tauri::command]
async fn book_file(app: AppHandle, state: State<'_, Shared>, slug: String) -> Result<tauri::ipc::Response, String> {
    Ok(tauri::ipc::Response::new(book_file_bytes(&app, state.inner(), &slug).await?.0))
}

/// Save the book's file where you choose (Mac), to attach to an email or a message. Returns false if you cancel.
#[tauri::command]
async fn book_file_save(app: AppHandle, state: State<'_, Shared>, slug: String, title: String) -> Result<bool, String> {
    let (bytes, ext) = book_file_bytes(&app, state.inner(), &slug).await?;
    let clean: String = title.chars().filter(|c| !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')).collect::<String>().trim().chars().take(120).collect();
    let name = format!("{}.{ext}", if clean.is_empty() { "Book".to_string() } else { clean });
    let Some(file) = app.dialog().file().set_title("Save the book").set_file_name(&name).blocking_save_file() else { return Ok(false) };
    let path = file.into_path().map_err(|_| "Couldn't save there. Pick another folder.".to_string())?;
    std::fs::write(&path, &bytes).map_err(|_| "Couldn't save there. Pick another folder.".to_string())?;
    Ok(true)
}

/// Put a book you added on your own site, so a note can link straight to the file (a book you wrote, or one its
/// writer lets you share; the page asks first). Gives back the file's address on your site.
#[tauri::command]
async fn site_book_upload(app: AppHandle, state: State<'_, Shared>, slug: String, title: String) -> Result<String, String> {
    if !slug.starts_with("local/") {
        return Err("Free classics are shared with a link to Standard Ebooks.".into());
    }
    let (bytes, ext) = book_file_bytes(&app, state.inner(), &slug).await?;
    let clean: String = title.chars().filter(|c| c.is_alphanumeric() || *c == ' ' || *c == '-').collect::<String>().trim().replace(' ', "-").chars().take(80).collect();
    let name = format!("{}.{ext}", if clean.is_empty() { "book".to_string() } else { clean.to_lowercase() });
    social::site_upload_file(bytes, &name, if ext == "pdf" { "application/pdf" } else { "application/epub+zip" }).await
}

/// The covers of books you added (data: addresses), for the ones that have one on this device
#[tauri::command]
async fn book_covers(state: State<'_, Shared>, slugs: Vec<String>) -> Result<std::collections::HashMap<String, String>, String> {
    let conn = state.db.lock().unwrap();
    Ok(slugs.into_iter().take(500).filter_map(|s| db::get_meta(&conn, &format!("bookcover:{s}")).ok().flatten().map(|c| (s, c))).collect())
}

#[derive(serde::Deserialize)]
struct CoverAsk { slug: String, #[serde(default)] title: String, #[serde(default)] author: String }

/// The picture itself, when the bytes really are a picture (not a "thanks for downloading" page)
async fn cover_picture(client: &reqwest::Client, url: &str) -> Option<String> {
    use base64::Engine;
    let (body, _, _) = feeds::get(client, url).await.ok()?;
    let kind = if body.starts_with(&[0xFF, 0xD8, 0xFF]) { "jpeg" }
        else if body.starts_with(&[0x89, b'P', b'N', b'G']) { "png" }
        else if body.len() > 12 && &body[0..4] == b"RIFF" && &body[8..12] == b"WEBP" { "webp" }
        else { return None };
    if body.len() < 800 || body.len() > 3_000_000 { return None; }
    Some(format!("data:image/{kind};base64,{}", base64::engine::general_purpose::STANDARD.encode(&body)))
}

/// Covers for the free classics, kept on this device as pictures. Standard Ebooks' cover addresses
/// didn't show in the app (David, Dec 10 and 16), so the app downloads the picture itself: first the
/// covers named on the book's page, then the book's download cover, then Open Library by title.
#[tauri::command]
async fn book_cover_urls(state: State<'_, Shared>, books: Vec<CoverAsk>) -> Result<std::collections::HashMap<String, String>, String> {
    let mut out = std::collections::HashMap::new();
    for b in books.into_iter().take(200) {
        let slug = b.slug;
        if slug.is_empty() || slug.starts_with("local/") || slug.contains("..") || !slug.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '/') { continue; }
        let key = format!("bookcoverimg:{slug}");
        if let Ok(Some(u)) = db::get_meta(&state.db.lock().unwrap(), &key) { out.insert(slug, u); continue; }
        let mut tries: Vec<String> = Vec::new();
        if let Ok((body, _, _)) = feeds::get(&state.client, &format!("https://standardebooks.org/ebooks/{slug}")).await {
            let html = String::from_utf8_lossy(&body).to_string();
            let mut from = 0;
            while let Some(i) = html[from..].find("/images/covers/") {
                let rest = &html[from + i..];
                let end = rest.find(|c: char| c == '"' || c == '\'' || c == ' ' || c == ')' || c == '?' || c == ',' || c == '<').unwrap_or(rest.len());
                let path = &rest[..end];
                from += i + end.max(1);
                // a page lists the cover and its wide hero picture; the cover sits beside it as cover.jpg
                if let Some((dir, _)) = path.rsplit_once('/') {
                    for name in ["cover.jpg", "cover@2x.jpg"] {
                        let u = format!("https://standardebooks.org{dir}/{name}");
                        if !tries.contains(&u) { tries.push(u); }
                    }
                }
                if tries.len() >= 6 { break; }
            }
        }
        tries.push(format!("https://standardebooks.org/ebooks/{slug}/downloads/cover.jpg"));
        let mut got = None;
        for u in &tries { if let Some(d) = cover_picture(&state.client, u).await { got = Some(d); break; } }
        if got.is_none() && !b.title.is_empty() {
            let q = reqwest::Url::parse_with_params("https://openlibrary.org/search.json",
                &[("title", b.title.as_str()), ("author", b.author.as_str()), ("limit", "1"), ("fields", "cover_i")]).map(|u| u.to_string()).unwrap_or_default();
            if let Ok((body, _, _)) = feeds::get(&state.client, &q).await {
                if let Some(id) = serde_json::from_slice::<serde_json::Value>(&body).ok()
                    .and_then(|v| v["docs"][0]["cover_i"].as_i64()) {
                    got = cover_picture(&state.client, &format!("https://covers.openlibrary.org/b/id/{id}-M.jpg")).await;
                }
            }
        }
        if let Some(d) = got {
            let _ = db::set_meta(&state.db.lock().unwrap(), &key, &d);
            out.insert(slug, d);
        }
    }
    Ok(out)
}

/// Keep a cover the page made (a PDF's first page)
#[tauri::command]
async fn book_cover_set(state: State<'_, Shared>, slug: String, data: String) -> Result<(), String> {
    if !slug.starts_with("local/") || !data.starts_with("data:image/") || data.len() > 2_000_000 {
        return Err("That cover can’t be kept.".into());
    }
    db::set_meta(&state.db.lock().unwrap(), &format!("bookcover:{slug}"), &data).map_err(err)
}

/// Take a book you added off this device (and out of the sync folder, since it's off your shelf everywhere)
#[tauri::command]
async fn book_forget(app: AppHandle, state: State<'_, Shared>, slug: String) -> Result<(), String> {
    let Some(id) = slug.strip_prefix("local/").filter(|id| mybooks::safe_id(id)) else { return Ok(()) };
    for ext in ["epub", "pdf"] {
        let _ = std::fs::remove_file(my_books_local(&app)?.join(format!("{id}.{ext}")));
        if let Some(d) = my_books_synced(state.inner()) {
            let _ = std::fs::remove_file(d.join(format!("{id}.{ext}")));
        }
    }
    let conn = state.db.lock().unwrap();
    let _ = conn.execute("DELETE FROM meta WHERE key IN (?1, ?2)", [format!("book:{slug}"), format!("bookcover:{slug}")]);
    Ok(())
}

/// The App Store country this copy of the app came from ("USA", "GBR" …), or None when it can't tell.
/// Links to shops that sell books are shown only where the App Store allows them.
#[tauri::command]
fn storefront() -> Option<String> {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    unsafe {
        use objc2::msg_send;
        use objc2::runtime::{AnyClass, AnyObject};
        #[link(name = "StoreKit", kind = "framework")]
        extern "C" {}
        let cls = AnyClass::get(c"SKPaymentQueue")?;
        let q: *mut AnyObject = msg_send![cls, defaultQueue];
        if q.is_null() { return None; }
        let sf: *mut AnyObject = msg_send![q, storefront];
        if sf.is_null() { return None; }
        let code: *mut objc2_foundation::NSString = msg_send![sf, countryCode];
        if code.is_null() { return None; }
        return Some((*code).to_string());
    }
    #[allow(unreachable_code)]
    None
}

/// The featured pictures of a few web pages (search results), looked up side by side.
#[tauri::command]
async fn page_images(state: State<'_, Shared>, urls: Vec<String>) -> Result<Vec<(String, String)>, String> {
    use futures::stream::{self, StreamExt};
    let client = state.client.clone();
    Ok(stream::iter(urls.into_iter().take(40))
        .map(|u| { let c = client.clone(); async move { let img = feeds::page_image(&c, &u).await.unwrap_or_default(); (u, img) } })
        .buffer_unordered(8)
        .collect()
        .await)
}

/// A few pictures as data addresses, so the Café can tell when two posts carry the same photo (a page can't read
/// the pixels of another site's picture). Never a local address, and nothing over 8 MB.
#[tauri::command]
async fn picture_data(state: State<'_, Shared>, urls: Vec<String>) -> Result<Vec<(String, String)>, String> {
    let client = state.client.clone();
    Ok(stream::iter(urls.into_iter().take(24))
        .map(|u| { let c = client.clone(); async move { let d = picture_of(&c, &u).await.unwrap_or_default(); (u, d) } })
        .buffer_unordered(6)
        .collect()
        .await)
}

async fn picture_of(client: &reqwest::Client, url: &str) -> Option<String> {
    use base64::Engine;
    const MOST: usize = 8_000_000;
    if !webmention::public_address(&url::Url::parse(url).ok()?) { return None; }
    let mut r = client.get(url).header("Accept", "image/*").timeout(Duration::from_secs(20)).send().await.ok()?;
    if !r.status().is_success() || !webmention::public_address(r.url()) { return None; }
    let mime = r.headers().get("content-type")?.to_str().ok()?.split(';').next()?.trim().to_ascii_lowercase();
    if !mime.starts_with("image/") { return None; }
    let mut bytes = Vec::new();
    while let Some(part) = r.chunk().await.ok()? {
        if bytes.len() + part.len() > MOST { return None; }
        bytes.extend_from_slice(&part);
    }
    Some(format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(&bytes)))
}

/// The videos a few blog posts show, to play them in the Café.
#[tauri::command]
async fn page_videos(state: State<'_, Shared>, urls: Vec<String>) -> Result<Vec<(String, String)>, String> {
    use futures::stream::{self, StreamExt};
    let client = state.client.clone();
    Ok(stream::iter(urls.into_iter().take(40))
        .map(|u| { let c = client.clone(); async move { let v = feeds::page_video(&c, &u).await.unwrap_or_default(); (u, v) } })
        .buffer_unordered(6)
        .collect()
        .await)
}

/// Search a topic for Discover: news coverage and personal sites, without following anything yet.
#[tauri::command]
async fn topic_search(state: State<'_, Shared>, query: String) -> Result<topics::Results, String> {
    if query.trim().len() < 2 { return Err("Type a few words to search for.".into()); }
    Ok(topics::search(&state.client, &query).await)
}

/// A conversation from feeds: walk a post's replies feed (source:comments — rss.chat and other source-namespace
/// feeds) and its replies' replies. Read-only, no account.
#[tauri::command]
async fn source_thread(state: State<'_, Shared>, url: String) -> Result<Vec<feeds::ThreadPost>, String> {
    if !(url.starts_with("https://") || url.starts_with("http://")) { return Err("That isn't a feed address.".into()); }
    feeds::walk_thread(&state.client, &url).await
}

/// More "Personal sites about …" for a search (Marginalia, 20 a page).
#[tauri::command]
async fn web_search(state: State<'_, Shared>, query: String, page: Option<u32>) -> Result<serde_json::Value, String> {
    if query.trim().len() < 2 { return Err("Type a few words to search for.".into()); }
    let (web, pages) = topics::web_page(&state.client, query.trim(), page.unwrap_or(1)).await?;
    Ok(serde_json::json!({ "web": web, "pages": pages }))
}

/// Find blogs about a topic: sites rather than pages, each with its feed when Marginalia knows it.
#[tauri::command]
async fn blogs_about(state: State<'_, Shared>, query: String, page: Option<u32>) -> Result<serde_json::Value, String> {
    if query.trim().len() < 2 { return Err("Type a few words to search for.".into()); }
    let (blogs, pages) = topics::blogs_about(&state.client, query.trim(), page.unwrap_or(1)).await?;
    Ok(serde_json::json!({ "blogs": blogs, "pages": pages }))
}

/// What the app's own player can play for a PeerTube video page (its stream, or a video file).
#[tauri::command]
async fn peertube_stream(state: State<'_, Shared>, url: String) -> Result<String, String> {
    channels::peertube_stream(&state.client, &url).await
}

/// Find channels about a topic for Videos: from personal sites (Marginalia) and on PeerTube (Sepia Search).
#[tauri::command]
async fn find_channels(state: State<'_, Shared>, query: String) -> Result<channels::Found, String> {
    if query.trim().len() < 2 { return Err("Type a topic to look for.".into()); }
    Ok(channels::find(&state.client, query.trim()).await)
}

/// Sites like this one (Marginalia: sites linked from the same places), for a person's page.
#[tauri::command]
async fn similar_sites(state: State<'_, Shared>, site: String) -> Result<Vec<topics::Similar>, String> {
    topics::similar_sites(&state.client, &site).await
}

/// The newest posts from personal sites, from Kagi Small Web, for Discover.
#[tauri::command]
async fn smallweb_feed(state: State<'_, Shared>) -> Result<Vec<topics::SmallPost>, String> {
    topics::smallweb(&state.client).await.map(|p| p.into_iter().take(30).collect())
}

/// When the people you read posted over the last few weeks (kept stories and the light archive copies of older ones),
/// so the Café can say how busy today is next to a usual day. Only dates leave the database, never text.
#[tauri::command]
fn post_times(state: State<'_, Shared>, feeds: Vec<i64>, days: i64) -> Result<Vec<(i64, String)>, String> {
    if feeds.is_empty() {
        return Ok(Vec::new());
    }
    let since = (chrono::Utc::now() - chrono::Duration::days(days.clamp(1, 60))).format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let ids = feeds.iter().map(|f| f.to_string()).collect::<Vec<_>>().join(",");
    let conn = state.db.lock().unwrap();
    let mut st = conn
        .prepare(&format!(
            "SELECT feed_id, date FROM items WHERE date >= ?1 AND feed_id IN ({ids})
             UNION SELECT feed_id, date FROM archive WHERE date >= ?1 AND feed_id IN ({ids})"
        ))
        .map_err(err)?;
    let rows = st.query_map([&since], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))).map_err(err)?;
    Ok(rows.filter_map(Result::ok).collect())
}

/// Everyone on one writer's blogroll, for their page in Conversations.
#[tauri::command]
async fn person_blogroll(state: State<'_, Shared>, site: String) -> Result<Vec<discover::Entry>, String> {
    tokio::time::timeout(std::time::Duration::from_secs(45), discover::blogroll(&state.client, &site))
        .await
        .map_err(|_| "Their site took too long to answer.".to_string())
}

#[derive(Serialize)]
struct NowPage {
    url: String,
    title: String,
    text: String,
}

/// A person's /now page (nownownow.com): what they're focused on these days, as lines of text. None when their
/// site has none: a missing page, or one that sends you to the home page instead. Café › Neighborhood checks the
/// people you read about once a day and says when one changes.
#[tauri::command]
async fn now_page(state: State<'_, Shared>, site: String) -> Result<Option<NowPage>, String> {
    let base = url::Url::parse(&site).map_err(|_| "That doesn't look like a web address.".to_string())?;
    if !matches!(base.scheme(), "http" | "https") {
        return Ok(None);
    }
    for path in ["/now/", "/now"] {
        let Ok(u) = base.join(path) else { continue };
        let Ok(Ok((body, final_url, _))) = tokio::time::timeout(Duration::from_secs(20), feeds::get(&state.client, u.as_str())).await else { continue };
        let at = url::Url::parse(&final_url).ok();
        if !at.is_some_and(|a| a.path().trim_end_matches('/').ends_with("/now")) {
            continue;
        }
        let (title, text) = watch::text_of(&String::from_utf8_lossy(&body), &final_url);
        if text.chars().count() < 40 {
            continue;
        }
        let text: String = text.chars().take(8000).collect();
        return Ok(Some(NowPage { url: final_url, title, text }));
    }
    Ok(None)
}

#[tauri::command]
async fn discover_scan(app: AppHandle, state: State<'_, Shared>) -> Result<Option<discover::Report>, String> {
    if state.discovering.swap(true, Ordering::SeqCst) {
        return Ok(None); // already looking; a "discover-done" event follows
    }
    let (sources, followed, hidden) = {
        let conn = state.db.lock().unwrap();
        let sources: Vec<discover::Source> = db::feeds(&conn)
            .unwrap_or_default()
            .into_iter()
            .filter(|f| !f.url.contains("news.google.com"))
            .map(|f| discover::Source { title: f.title, url: f.url, site: f.site })
            .collect();
        (sources, followed_domains(&conn), discover_hidden(&conn))
    };
    let handle = app.clone();
    let report = discover::run(&state.client, sources, followed, hidden, move |done, total| {
        let _ = handle.emit("discover-progress", (done, total));
    })
    .await;
    {
        let conn = state.db.lock().unwrap();
        if let Ok(json) = serde_json::to_string(&report) {
            let _ = db::set_meta(&conn, "discover", &json);
        }
    }
    state.discovering.store(false, Ordering::SeqCst);
    let _ = app.emit("discover-done", ());
    Ok(Some(report))
}

/// "Not for me": keep this site out of suggestions.
#[tauri::command(async)]
fn discover_hide(state: State<'_, Shared>, domain: String) -> Result<(), String> {
    let conn = state.db.lock().unwrap();
    let mut hidden: Vec<String> = discover_hidden(&conn).into_iter().collect();
    if !hidden.contains(&domain) {
        hidden.push(domain);
    }
    db::set_meta(&conn, "discover_hidden", &serde_json::to_string(&hidden).unwrap_or_default()).map_err(err)
}

/// Write back: the ways this story's writer can be reached (email, comments, Mastodon, Bluesky, contact page).
#[tauri::command]
async fn reply_options(state: State<'_, Shared>, item_id: String) -> Result<reply::Options, String> {
    let (link, feed_url): (String, String) = {
        let conn = state.db.lock().unwrap();
        conn.query_row(
            "SELECT COALESCE(i.link,''), COALESCE(f.url,'') FROM items i LEFT JOIN feeds f ON f.id = i.feed_id WHERE i.id=?1",
            [&item_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(err)?
    };
    if !link.starts_with("http") {
        return Err("This story has no web page to reply to.".into());
    }
    let (mut opts, fedi, home_fedi) = tokio::join!(
        reply::find(&state.client, &link, &feed_url),
        fedi::post_address(&state.client, &link),
        fedi::home_federates(),
    );
    // Some sites name their Webmention address only in the server's Link header, not in the page
    if !opts.webmention {
        opts.webmention = webmention::discover(&state.client, &link).await.is_some();
    }
    // a post on Mastodon (or elsewhere on the fediverse): a reply from your site lands in its thread when your
    // site runs the ActivityPub plugin
    opts.fediverse_thread = fedi.is_some() && home_fedi;
    opts.fediverse = fedi;
    Ok(opts)
}

/// The bundle id of My Day by The Reading Room: the same code built as the planner on its own (tauri.myday.conf.json).
pub const MYDAY_ID: &str = "com.daviddaniels.myday";
pub fn is_myday_app<R: tauri::Runtime>(app: &AppHandle<R>) -> bool {
    app.config().identifier == MYDAY_ID
}

/// Which kind of device the page is running on, so it can lay itself out to match.
#[tauri::command]
fn app_info(app: AppHandle) -> serde_json::Value {
    let platform = if cfg!(target_os = "ios") { "ios" } else if cfg!(target_os = "macos") { "macos" } else { "other" };
    // the Journal's map tiles: CARTO's key (CARTO_KEY at build time; tile keys are public by design)
    let map_key = option_env!("CARTO_KEY").map(str::trim).unwrap_or("");
    let flavor = if is_myday_app(&app) { "myday" } else { "readingroom" };
    serde_json::json!({ "platform": platform, "mobile": cfg!(mobile), "version": env!("CARGO_PKG_VERSION"), "map_key": map_key, "flavor": flavor,
        // the Note sheet's "+ From Unsplash" shows only in builds made with Unsplash's key
        "unsplash": !option_env!("UNSPLASH_KEY").unwrap_or("").trim().is_empty(),
        // Videos' "Live today" shows only in builds made with a YouTube key
        "yt_live": youtube::can_look_up_live() })
}

#[tauri::command]
fn refresh(app: AppHandle) {
    tauri::async_runtime::spawn(refresh_feeds(app, None));
}

#[tauri::command]
async fn import_opml(app: AppHandle, state: State<'_, Shared>) -> Result<usize, String> {
    let Some(file) = app
        .dialog()
        .file()
        .set_title("Import subscriptions")
        .add_filter("OPML", &["opml", "xml"])
        .blocking_pick_file()
    else {
        return Ok(0); // cancelled
    };
    let path = file.into_path().map_err(|_| "Couldn't open that file.".to_string())?;
    let text = std::fs::read_to_string(&path).map_err(|_| "Couldn't read that file.".to_string())?;
    let outlines = opml::parse(&text)?;
    let mut new_ids = Vec::new();
    {
        let conn = state.db.lock().unwrap();
        for o in &outlines {
            let folder_id = match &o.folder {
                Some(name) => {
                    let parent = match &o.parent {
                        Some(p) => Some(db::folder_named_in(&conn, p, None).map_err(err)?),
                        None => None,
                    };
                    Some(db::folder_named_in(&conn, name, parent).map_err(err)?)
                }
                None => None,
            };
            if let Some(id) = db::add_feed_if_new(&conn, &o.url, &o.title, folder_id).map_err(err)? {
                new_ids.push(id);
            }
        }
    }
    if !new_ids.is_empty() {
        tauri::async_runtime::spawn(refresh_feeds(app, Some(new_ids.clone())));
    }
    Ok(new_ids.len())
}

// ---- "Add my YouTube subscriptions" (ytsubs.rs): Google's file of your subscriptions, as feeds in a folder. Nothing
// on your YouTube account changes, and the file isn't kept.

/// The channels in Google's file. The page sends the file's bytes as they are.
#[tauri::command]
async fn youtube_subs_read(request: tauri::ipc::Request<'_>) -> Result<Vec<ytsubs::Channel>, String> {
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else { return Err("Couldn’t read that file.".into()) };
    let bytes = bytes.clone();
    tauri::async_runtime::spawn_blocking(move || ytsubs::read(&bytes)).await.map_err(err)?
}

/// When each channel's newest video came out, from its feed: "404" when YouTube has no feed for it (about a quarter
/// of a real list, the same ones every time), empty when the feed has no videos, null when it didn't answer. One quick
/// try each; the page asks for a few at a time and tries the ones without a date again at the end.
#[tauri::command]
async fn youtube_subs_latest(state: State<'_, Shared>, ids: Vec<String>) -> Result<Vec<(String, Option<String>)>, String> {
    let ids: Vec<String> = ids.into_iter().filter(|id| ytsubs::is_channel_id(id)).take(24).collect();
    Ok(stream::iter(ids)
        .map(|id| {
            let client = state.client.clone();
            async move {
                let r = match feeds::fetch(&client, &ytsubs::feed_url(&id)).await {
                    Ok(f) => Some(f.items.iter().map(|i| i.date.clone()).max().unwrap_or_default()),
                    Err(e) if e.contains("404") => Some("404".to_string()),
                    Err(_) => None,
                };
                (id, r)
            }
        })
        .buffer_unordered(6)
        .collect()
        .await)
}

/// Follow the ticked channels, all in one folder (one of yours, or a new one by name), and fetch their videos.
#[tauri::command]
async fn youtube_subs_add(app: AppHandle, state: State<'_, Shared>, channels: Vec<(String, String)>, folder_id: Option<i64>, folder_name: Option<String>) -> Result<db::Followed, String> {
    let done = db::follow_channels(&mut state.db.lock().unwrap(), &channels, folder_id, folder_name.as_deref().unwrap_or("")).map_err(err)?;
    if !done.feeds.is_empty() {
        changed(state.inner());
        let (st, ids) = (state.inner().clone(), done.feeds.clone());
        tauri::async_runtime::spawn(async move {
            // a check that's already running would turn this one away
            for _ in 0..600 {
                if !st.refreshing.load(Ordering::SeqCst) { break }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            refresh_feeds(app, Some(ids)).await;
        });
    }
    Ok(done)
}

#[tauri::command(async)]
fn youtube_subs_undo(app: AppHandle, state: State<'_, Shared>, done: db::Followed) -> Result<usize, String> {
    let n = db::unfollow_channels(&mut state.db.lock().unwrap(), &done).map_err(err)?;
    changed(state.inner());
    update_badge(&app);
    Ok(n)
}

/// Save some text (your highlights as Markdown) to a file you choose. Mac only; iPhone uses the share sheet.
#[tauri::command]
async fn save_text(app: AppHandle, name: String, text: String) -> Result<bool, String> {
    let name: String = name.chars().filter(|c| !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')).take(80).collect();
    let Some(file) = app
        .dialog()
        .file()
        .set_title("Save highlights")
        .set_file_name(if name.trim().is_empty() { "Highlights.md".to_string() } else { format!("{}.md", name.trim()) })
        .add_filter("Markdown", &["md", "txt"])
        .blocking_save_file()
    else {
        return Ok(false);
    };
    let path = file.into_path().map_err(|_| "Couldn't save there. Pick another folder.".to_string())?;
    std::fs::write(&path, text).map_err(|_| "Couldn't save there. Pick another folder.".to_string())?;
    Ok(true)
}

/// Save a picture the app made (a quote card, PNG) to a file you choose. Mac only; iPhone uses the share sheet.
#[tauri::command]
async fn save_image(app: AppHandle, name: String, data: String) -> Result<bool, String> {
    use base64::Engine;
    let b64 = data.split_once(',').map(|(_, b)| b).unwrap_or(&data);
    let bytes = base64::engine::general_purpose::STANDARD.decode(b64.trim()).map_err(|_| "Couldn't make the picture.".to_string())?;
    let name: String = name.chars().filter(|c| !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')).take(80).collect();
    let Some(file) = app
        .dialog()
        .file()
        .set_title("Save picture")
        .set_file_name(if name.trim().is_empty() { "Quote.png".to_string() } else { format!("{}.png", name.trim()) })
        .add_filter("PNG picture", &["png"])
        .blocking_save_file()
    else {
        return Ok(false);
    };
    let path = file.into_path().map_err(|_| "Couldn't save there. Pick another folder.".to_string())?;
    std::fs::write(&path, bytes).map_err(|_| "Couldn't save there. Pick another folder.".to_string())?;
    Ok(true)
}

#[tauri::command]
async fn export_opml(app: AppHandle, state: State<'_, Shared>) -> Result<bool, String> {
    let text = {
        let conn = state.db.lock().unwrap();
        opml::export(&db::folders(&conn).map_err(err)?, &db::feeds(&conn).map_err(err)?, &feeds::now_iso())
    };
    let Some(file) = app
        .dialog()
        .file()
        .set_title("Export subscriptions")
        .set_file_name("Reading Room feeds.opml")
        .add_filter("OPML", &["opml"])
        .blocking_save_file()
    else {
        return Ok(false);
    };
    let path = file.into_path().map_err(|_| "Couldn't save there. Pick another folder.".to_string())?;
    std::fs::write(&path, text).map_err(|_| "Couldn't save there. Pick another folder.".to_string())?;
    Ok(true)
}

// ------------------------------------------------------------------ setup

/// Data folder, carrying over the earlier Python version's reader the first time.
fn open_database(app: &AppHandle) -> Result<Connection, Box<dyn std::error::Error>> {
    let dir = app.path().app_data_dir()?;
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("reader.db");
    let mut fresh = !path.exists();
    if fresh {
        if let Some(home) = app.path().home_dir().ok() {
            // The earlier Python version (front_porch.py) kept its data here.
            let legacy: PathBuf = home.join(".front-porch").join("reader.db");
            if legacy.exists() && std::fs::copy(&legacy, &path).is_ok() {
                fresh = false;
            }
        }
    }
    Ok(db::open(&path, fresh)?)
}

#[cfg(desktop)]
fn build_menu(app: &AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    let menu = Menu::default(app)?;
    let feeds_menu = Submenu::with_items(
        app,
        "Feeds",
        true,
        &[
            &MenuItem::with_id(app, "refresh", "Refresh All", true, Some("CmdOrCtrl+R"))?,
            &MenuItem::with_id(app, "add-feed", "Add Feed…", true, Some("CmdOrCtrl+N"))?,
            &MenuItem::with_id(app, "new-folder", "New Folder…", true, Some("CmdOrCtrl+Shift+N"))?,
            &PredefinedMenuItem::separator(app)?,
            &MenuItem::with_id(app, "import", "Import OPML…", true, None::<&str>)?,
            &MenuItem::with_id(app, "export", "Export OPML…", true, None::<&str>)?,
            &PredefinedMenuItem::separator(app)?,
            &MenuItem::with_id(app, "sync", "Sync Between Macs…", true, Some("CmdOrCtrl+,"))?,
        ],
    )?;
    menu.append(&feeds_menu)?;
    let go = Submenu::with_items(
        app,
        "Go",
        true,
        &[
            &MenuItem::with_id(app, "back", "Back", true, Some("CmdOrCtrl+["))?,
            &MenuItem::with_id(app, "forward", "Forward", true, Some("CmdOrCtrl+]"))?,
            &PredefinedMenuItem::separator(app)?,
            &MenuItem::with_id(app, "browser", "Open Page in Browser", true, Some("CmdOrCtrl+Shift+O"))?,
            &PredefinedMenuItem::separator(app)?,
            &MenuItem::with_id(app, "text-bigger", "Bigger Text", true, Some("CmdOrCtrl+="))?,
            &MenuItem::with_id(app, "text-smaller", "Smaller Text", true, Some("CmdOrCtrl+-"))?,
            &MenuItem::with_id(app, "text-reset", "Actual Size Text", true, Some("CmdOrCtrl+0"))?,
            &PredefinedMenuItem::separator(app)?,
            &MenuItem::with_id(app, "slim", "Sidebar: Icons Only / Full", true, Some("Ctrl+Cmd+S"))?,
        ],
    )?;
    menu.append(&go)?;
    // The Window menu lists the main window, so it can always be brought back after it's closed (Apple guideline 4)
    let main_item = MenuItem::with_id(app, "show-main", "The Reading Room", true, Some("CmdOrCtrl+1"))?;
    let mut in_window = false;
    for it in menu.items()? {
        if let Some(sm) = it.as_submenu() {
            if sm.text().unwrap_or_default() == "Window" {
                sm.prepend(&PredefinedMenuItem::separator(app)?)?;
                sm.prepend(&main_item)?;
                in_window = true;
            }
        }
    }
    if !in_window {
        menu.append(&Submenu::with_items(app, "Window", true, &[&main_item, &PredefinedMenuItem::separator(app)?, &PredefinedMenuItem::minimize(app, None)?])?)?;
    }
    // The guide goes in the standard Help menu
    let guide = MenuItem::with_id(app, "help", "The Reading Room Guide", true, None::<&str>)?;
    let mut placed = false;
    for it in menu.items()? {
        if let Some(sm) = it.as_submenu() {
            if sm.text().unwrap_or_default() == "Help" {
                sm.append(&guide)?;
                placed = true;
            }
        }
    }
    if !placed {
        menu.append(&Submenu::with_items(app, "Help", true, &[&guide])?)?;
    }
    Ok(menu)
}

/// A feed address from a link outside the app, waiting for the window to pick it up:
/// "Open in The Reading Room" buttons on websites (readingroom://subscribe?url=https://example.com/feed/)
/// and plain feed:// links. The window asks before following anything.
#[derive(Default)]
pub struct PendingLink(Mutex<Option<String>>);

/// The http(s) feed address inside a readingroom:// or feed: link, or None.
fn feed_from_open_link(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let lower = raw.to_ascii_lowercase();
    let candidate = if lower.starts_with("readingroom:") {
        let u = url::Url::parse(raw).ok()?;
        let found = u.query_pairs().find(|(k, _)| k == "url" || k == "feed").map(|(_, v)| v.into_owned());
        found?
    } else if lower.starts_with("feed:") {
        let rest = raw[5..].trim_start_matches('/');
        let rl = rest.to_ascii_lowercase();
        if rl.starts_with("http:") || rl.starts_with("https:") { rest.to_string() } else { format!("https://{rest}") }
    } else {
        return None;
    };
    let u = url::Url::parse(candidate.trim()).ok()?;
    if matches!(u.scheme(), "http" | "https") && u.host_str().is_some() { Some(u.to_string()) } else { None }
}

/// The alert that opened the app, if one did (see alerts::install)
#[tauri::command]
fn take_alert_tap() -> Option<String> {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    return alerts::take();
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    None
}

#[tauri::command]
fn take_open_link(state: tauri::State<PendingLink>) -> Option<String> {
    state.0.lock().ok().and_then(|mut g| g.take())
}

/// Bring the main window back: after it was closed (it's only hidden), or minimized to the Dock.
#[cfg(desktop)]
fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

fn now_iso_utc() -> String {
    chrono::Utc::now().format("%Y-%m-%d %H:%M UTC").to_string()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // If something goes wrong in a way Rust can't recover from, write down what and where before the app closes,
    // so the next launch can show it (crash reports from the App Store builds have no names in them).
    std::panic::set_hook(Box::new(|info| {
        let place = info.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
        let what = info.payload().downcast_ref::<&str>().map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned()).unwrap_or_else(|| "unknown".into());
        let _ = std::fs::write(std::env::temp_dir().join("reading-room-last-crash.txt"),
            format!("{} {} at {} (version {})", now_iso_utc(), what, place, env!("CARGO_PKG_VERSION")));
        eprintln!("panic: {what} at {place}");
    }));
    spell::spell_while_typing();
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_iap::init())
        .plugin(tauri_plugin_icloud_folder::init())
        .setup(|app| {
            // My Day by The Reading Room: set first, before anything can reach the Keychain or the sync folder
            sync::PLANNER_ONLY.store(is_myday_app(app.handle()), std::sync::atomic::Ordering::Relaxed);
            // tell the window about a crash last time, once
            let crash = std::env::temp_dir().join("reading-room-last-crash.txt");
            if let Ok(t) = std::fs::read_to_string(&crash) {
                let _ = std::fs::remove_file(&crash);
                let h = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_secs(4)).await;
                    let _ = h.emit_to("main", "last-crash", t);
                });
            }
            let handle = app.handle().clone();
            let conn = open_database(&handle)?;
            reopen_sync_folder(&conn);
            app.manage(PendingLink::default());
            app.manage(NoteWindow::default());
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            alerts::install(app.handle());
            app.manage::<Shared>(Arc::new(AppState {
                db: Mutex::new(conn),
                refreshing: AtomicBool::new(false),
                offline: AtomicBool::new(false),
                finding_images: AtomicBool::new(false),
                discovering: AtomicBool::new(false),
                client: feeds::client(),
                sync: Mutex::new(SyncInfo::default()),
                sync_now: tokio::sync::Notify::new(),
                window_ready: AtomicBool::new(false),
            }));

            #[cfg(desktop)]
            app.set_menu(build_menu(&handle)?)?;
            #[cfg(desktop)]
            app.on_menu_event(|app, event| {
                if event.id().as_ref() == "show-main" {
                    show_main(app);
                    return;
                }
                // Back / Forward / Open in Browser act on the web window when it's in front.
                let focused = app.get_window("web").is_some_and(|w| w.is_focused().unwrap_or(false));
                let web = app.get_webview("webpage").filter(|_| focused);
                match (event.id().as_ref(), &web) {
                    ("refresh", Some(w)) => {
                        let _ = w.reload();
                        return;
                    }
                    ("back", Some(w)) => {
                        let _ = w.eval("history.back()");
                        return;
                    }
                    ("forward", Some(w)) => {
                        let _ = w.eval("history.forward()");
                        return;
                    }
                    ("browser", Some(w)) => {
                        if let Ok(u) = w.url() {
                            let _ = app.opener().open_url(u.as_str(), None::<&str>);
                        }
                        return;
                    }
                    _ => {}
                }
                let name = match event.id().as_ref() {
                    "back" => "menu-back",
                    "forward" => "menu-forward",
                    "browser" => "menu-browser",
                    "refresh" => "menu-refresh",
                    "add-feed" => "menu-add-feed",
                    "new-folder" => "menu-new-folder",
                    "import" => "menu-import",
                    "export" => "menu-export",
                    "sync" => "menu-sync",
                    "help" => "menu-help",
                    "text-bigger" => "menu-text-bigger",
                    "text-smaller" => "menu-text-smaller",
                    "text-reset" => "menu-text-reset",
                    "slim" => "menu-slim",
                    _ => return,
                };
                let _ = app.emit(name, ());
            });

            update_badge(&handle);
            // Sync with your other Macs now, then every 30 seconds (or right away when asked).
            let sync_handle = handle.clone();
            tauri::async_runtime::spawn(async move {
                #[cfg(mobile)]
                reopen_ios(&sync_handle);
                wait_for_window(&sync_handle.state::<Shared>().inner().clone()).await;
                loop {
                    run_sync(&sync_handle);
                    let st: Shared = sync_handle.state::<Shared>().inner().clone();
                    tokio::select! {
                        _ = st.sync_now.notified() => {}
                        _ = tokio::time::sleep(SYNC_EVERY) => {}
                    }
                }
            });
            // Check feeds now, then every 30 minutes while the app is open. My Day by The Reading Room (the planner
            // on its own) has no feeds to check.
            sync::PLANNER_ONLY.store(is_myday_app(&handle), Ordering::Relaxed);
            if !is_myday_app(&handle) { tauri::async_runtime::spawn(async move {
                wait_for_window(&handle.state::<Shared>().inner().clone()).await;
                loop {
                    let offline = refresh_feeds(handle.clone(), None).await;
                    tokio::time::sleep(if offline { OFFLINE_RETRY } else { REFRESH_EVERY }).await;
                }
            }); }
            Ok(())
        })
        .on_window_event(|window, event| {
            // Mac convention: closing the window keeps the app running (and refreshing) in the Dock.
            #[cfg(target_os = "macos")]
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == "main" {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
            #[cfg(desktop)]
            match event {
                tauri::WindowEvent::Focused(_) => note_float(window.app_handle()),
                // however the note's window went (Close, Post, its red button), the app hears of it
                tauri::WindowEvent::Destroyed if window.label() == "note" => {
                    let _ = window.app_handle().emit_to("main", "note-window", serde_json::json!({ "kind": "gone" }));
                }
                // off the Mac, closing the app quits it: an unseen note window mustn't keep it running
                tauri::WindowEvent::Destroyed if window.label() == "main" => {
                    if let Some(w) = window.app_handle().get_webview_window("note") {
                        if !w.is_visible().unwrap_or(true) { let _ = w.destroy(); }
                    }
                }
                _ => {}
            }
            #[cfg(mobile)]
            let _ = (window, event);
        })
        .invoke_handler(tauri::generate_handler![
            device_confirm,
            journal_entries,
            journal_save,
            journal_delete,
            journal_sync,
            journal_photo_add,
            journal_photo,
            journal_audio_add,
            journal_audio,
            journal_transcribe,
            journal_thumb_save,
            journal_import_dayone,
            journal_weather,
            reply_options,
            comment_thread,
            circles,
            social::social_accounts,
            social::bsky_connect,
            social::masto_begin,
            social::masto_finish,
            social::social_disconnect,
            social::social_post,
            social::social_conversations,
            social::social_thread,
            social::bsky_chats,
            social::bsky_chat_messages,
            social::bsky_chat_read,
            social::bsky_chat_leave,
            social::bsky_chat_send,
            social::bsky_chat_people,
            social::bsky_chat_start,
            social::bsky_chat_reach,
            social::social_whole,
            social::site_connect,
            social::site_switch,
            social::site_forget,
            social::wpcom_begin,
            social::wpcom_finish,
            tumblr::tumblr_begin,
            tumblr::tumblr_finish,
            tumblr::tumblr_pick_blog,
            tumblr::tumblr_disconnect,
            tumblr::tumblr_write,
            tumblr::tumblr_stats,
            tumblr::tumblr_profile,
            tumblr::tumblr_activity,
            tumblr::tumblr_post,
            tumblr::tumblr_list,
            tumblr::tumblr_publish,
            tumblr::tumblr_delete,
            social::gab_begin,
            social::gab_finish,
            flickr::flickr_begin,
            flickr::flickr_finish,
            flickr::flickr_disconnect,
            flickr::flickr_contacts,
            flickr::flickr_mine,
            flickr::flickr_activity,
            flickr::flickr_upload,
            flickr::flickr_photo,
            flickr::flickr_fave,
            flickr::flickr_comment,
            flickr::flickr_person,
            flickr::flickr_edit,
            flickr::flickr_picture,
            unsplash::unsplash_search,
            unsplash::unsplash_pick,
            flickr::flickr_albums,
            flickr::flickr_album,
            flickr::flickr_faves,
            flickr::flickr_search,
            flickr::flickr_contexts,
            flickr::flickr_add_to_album,
            flickr::flickr_people,
            flickr::flickr_profile,
            flickr::flickr_descriptions,
            flickr::flickr_comments,
            flickr::flickr_photos_who,
            flickr::flickr_delete_many,
            flickr::flickr_meta_get,
            flickr::flickr_meta_many,
            flickr::flickr_album_add_many,
            flickr::flickr_album_who,
            flickr::flickr_licenses,
            flickr::flickr_album_edit,
            flickr::flickr_album_cover,
            flickr::flickr_album_remove,
            flickr::flickr_album_delete,
            flickr::flickr_albums_order,
            flickr::flickr_delete,
            micropub::micropub_begin,
            micropub::micropub_finish,
            micropub::micropub_disconnect,
            social::site_avatar,
            social::site_comments,
            social::site_comments_with,
            social::social_between,
            social::site_comment_set,
            social::site_comment_reply,
            social::site_visit_check,
            social::people_likes,
            social::post_comments,
            person_blogroll,
            goodweb::good_web,
            now_page,
            post_times,
            social::site_like,
            social::social_like,
            webmention::wm_counts,
            webmention::wm_mentions,
            social::site_note,
            social::blog_stats,
            social::site_categories,
            social::site_posts,
            social::site_post_get,
            social::site_post,
            social::site_upload_picture,
            spell::spell_check,
            spell::spell_learn,
            social::site_post_publish,
            social::site_post_trash,
            social::site_preview,
            social::site_post_view,
            social::site_post_restore,
            social::site_post_gone,
            social::site_repost_of,
            offline::offline_save,
            youtube::video_channels,
            youtube::youtube_live,
            youtube::youtube_channel,
            offline::offline_path,
            offline::offline_remove,
            offline::offline_usage,
            offline::offline_clear,
            social::social_share_note,
            social::social_reply,
            social::social_moderate,
            social::social_profiles,
            social::social_diag,
            social::social_followers,
            social::social_follow,
            social::social_person,
            social::social_shared,
            social::social_search,
            social::social_blog_mentions,
            topic_search,
            web_search,
            source_thread,
            blogs_about,
            similar_sites,
            find_channels,
            peertube_stream,
            smallweb_feed,
            set_badge,
            book_text,
            book_import,
            loc_search,
            loc_size,
            loc_have,
            loc_get,
            loc_stop,
            loc_cover,
            book_pdf,
            book_covers,
            book_cover_urls,
            book_cover_set,
            book_forget,
            book_file,
            book_file_save,
            site_book_upload,
            storefront,
            books_opened,
            audiobook,
            page_images,
            picture_data,
            page_videos,
            social::site_accounts,
            social::social_resolve,
            social::social_lookup,
            social::social_following_blogs,
            discover_get,
            discover_scan,
            discover_hide,
            app_info,
            weather_place,
            weather_now,
            markets_now,
            day_today,
            reminder_done,
            reminder_lists,
            reminder_add,
            event_add,
            event_move,
            event_delete,
            nudge_set,
            remind_at,
            event_edit,
            reminder_due,
            reminder_rename,
            email_from,
            coin_search,
            markets_key_status,
            markets_key_set,
            stock_check,
            set_mutes,
            set_prefs,
            speak,
            speech_control,
            speech_status,
            speech_voices,
            get_state,
            mark,
            add_feed,
            watch_page,
            newsletter_address,
            email_account,
            email_connect,
            email_disconnect,
            email_refresh,
            email_reply_to,
            email_reply,
            email_send,
            email_delete,
            email_archive,
            email_spam,
            email_meta_all,
            email_unsubscribe,
            email_attachment,
            email_older,
            email_search,
            email_between,
            email_bring,
            email_folders,
            email_folder,
            email_flag,
            email_move_to,
            email_draft_save,
            email_draft_delete,
            email_move,
            email_empty_trash,
            email_newsletter_feed,
            save_url,
            page_card,
            share_inbox,
            widget_data,
            search_all,
            notify,
            print_page,
            remove_feed,
            remove_feeds,
            undo_remove_feeds,
            feed_facts,
            check_feed,
            move_feed,
            rename_feed,
            create_folder,
            set_folder_parent,
            rename_folder,
            delete_folder,
            set_feed_folder,
            sort_feeds,
            unsort_feeds,
            tidy_feeds,
            untidy_feeds,
            get_article,
            open_web,
            web_nav,
            web_state,
            open_share,
            open_live_chat,
            open_player,
            note_window_open,
            note_window_warm,
            note_window_cool,
            note_window_ready,
            note_window_move,
            note_window_show,
            note_window_packet,
            note_window_tell,
            note_window_close,
            open_external,
            review::request_review,
            appicon::app_icon_set,
            add_highlight,
            set_note,
            delete_highlight,
            sync_status,
            sync_use_icloud,
            sync_choose_folder,
            sync_turn_off,
            sync_now,
            refresh,
            import_opml,
            youtube_subs_read,
            youtube_subs_latest,
            youtube_subs_add,
            youtube_subs_undo,
            export_opml,
            follow_list,
            readers::readers_list,
            readers::readers_me,
            readers::readers_join,
            readers::readers_edit,
            readers::readers_leave,
            readers::readers_waiting,
            readers::readers_decide,
            list_check,
            list_set_auto,
            list_keep,
            list_pending,
            list_unfollow,
            save_text,
            save_image,
            take_open_link,
            take_alert_tap
        ])
        .build(tauri::generate_context!())
        .expect("error while starting The Reading Room")
        .run(|app, event| {
            // readingroom:// and feed:// links (Mac and iPhone): keep the feed for the window, then tell it
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            if let tauri::RunEvent::Opened { urls } = &event {
                for u in urls {
                    // an EPUB or PDF opened with The Reading Room (Finder, Files, the Share menu)
                    if u.scheme() == "file" {
                        if let Ok(path) = u.to_file_path() {
                            let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
                            if ext == "epub" || ext == "pdf" {
                                let (a, p) = (app.clone(), path.clone());
                                std::thread::spawn(move || open_book_file(&a, &p));
                                #[cfg(target_os = "macos")]
                                show_main(app);
                                continue;
                            }
                        }
                    }
                    if let Some(feed) = feed_from_open_link(u.as_str()) {
                        if let Some(p) = app.try_state::<PendingLink>() {
                            if let Ok(mut g) = p.0.lock() { *g = Some(feed); }
                        }
                        let _ = app.emit_to("main", "link-follow", ());
                        #[cfg(target_os = "macos")]
                        show_main(app);
                    }
                }
            }
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = event {
                show_main(app);
            }
            #[cfg(not(any(target_os = "macos", target_os = "ios")))]
            let _ = (app, event);
        });
}

#[cfg(test)]
mod live_chat_tests {
    use super::live_chat_url;

    #[test]
    fn chat_only_for_a_video_id() {
        assert_eq!(live_chat_url("a-B_4567890").unwrap().as_str(), "https://www.youtube.com/live_chat?is_popout=1&v=a-B_4567890");
        assert!(live_chat_url("short").is_none() && live_chat_url("abc&evil=12").is_none() && live_chat_url("").is_none());
    }
}

#[cfg(test)]
mod note_window_tests {
    use super::beside;

    const SCREEN: (f64, f64, f64, f64) = (0.0, 25.0, 1728.0, 1050.0);

    #[test]
    fn goes_where_there_is_room() {
        // right of the app when it fits there, left when only that side has room
        assert_eq!(beside((40.0, 60.0, 1100.0, 800.0), SCREEN, (520.0, 720.0)), (1152.0, 60.0));
        assert_eq!(beside((600.0, 60.0, 1100.0, 800.0), SCREEN, (520.0, 720.0)), (68.0, 60.0));
    }

    #[test]
    fn stays_on_the_screen() {
        // the app fills the screen: over its right edge
        assert_eq!(beside((0.0, 25.0, 1728.0, 1050.0), SCREEN, (520.0, 720.0)), (1196.0, 25.0));
        // the app sits low: the note comes up so its buttons show
        assert_eq!(beside((40.0, 700.0, 1100.0, 800.0), SCREEN, (520.0, 720.0)).1, 355.0);
        // a second screen to the left of the first
        assert_eq!(beside((-1800.0, 50.0, 1000.0, 800.0), (-1920.0, 0.0, 1920.0, 1080.0), (520.0, 720.0)), (-788.0, 50.0));
    }
}
