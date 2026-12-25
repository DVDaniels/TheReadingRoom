//! YouTube addresses, oEmbed (who made a video), channel feeds and what's live. The app reads YouTube only through
//! its feeds, oEmbed and the YouTube Data API, never its web pages.

use regex::Regex;
use serde_json::Value;
use std::sync::OnceLock;
use std::time::Duration;

fn re(cell: &'static OnceLock<Regex>, pat: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pat).expect("regex"))
}

/// The channel's id (UC…) from a feed address, a /channel/ page, or an uploads playlist (UU…, UULF… → UC…).
pub fn channel_from_url(url: &str) -> Option<String> {
    static CH: OnceLock<Regex> = OnceLock::new();
    static UU: OnceLock<Regex> = OnceLock::new();
    if let Some(c) = re(&CH, r"(?:channel_id=|/channel/)(UC[A-Za-z0-9_-]{22})").captures(url) {
        return Some(c[1].to_string());
    }
    re(&UU, r"playlist_id=UU(?:LF|SH)?([A-Za-z0-9_-]{22})").captures(url).map(|c| format!("UC{}", &c[1]))
}

/// A single video's id, from any of YouTube's video addresses (watch, youtu.be, shorts, live, embed).
pub fn video_id(url: &str) -> Option<String> {
    static V: OnceLock<Regex> = OnceLock::new();
    re(&V, r"^(?:https?://)?(?:www\.|m\.|music\.)?(?:youtube(?:-nocookie)?\.com/(?:watch\?(?:[^#]*?&)?v=|shorts/|live/|embed/)|youtu\.be/)([A-Za-z0-9_-]{11})")
        .captures(url.trim())
        .map(|c| c[1].to_string())
}

/// Who made a video, from YouTube's oEmbed answer: its title, the channel's name and address.
#[derive(serde::Serialize, Clone, Debug)]
pub struct VideoInfo {
    pub id: String,
    pub title: String,
    pub channel: String,
    pub channel_url: String,
}

static INFO: OnceLock<std::sync::Mutex<std::collections::HashMap<String, Option<VideoInfo>>>> = OnceLock::new();

pub async fn video_info(client: &reqwest::Client, id: &str) -> Option<VideoInfo> {
    let cache = INFO.get_or_init(Default::default);
    if let Some(hit) = cache.lock().ok().and_then(|c| c.get(id).cloned()) {
        return hit;
    }
    let watch = format!("https://www.youtube.com/watch?v={id}");
    let resp = client.get("https://www.youtube.com/oembed").query(&[("url", watch.as_str()), ("format", "json")]).timeout(Duration::from_secs(12)).send().await.ok()?;
    let found = if resp.status().is_success() {
        let v: Value = resp.json().await.ok()?;
        let channel_url = v["author_url"].as_str().unwrap_or_default().to_string();
        (!channel_url.is_empty()).then(|| VideoInfo {
            id: id.to_string(),
            title: v["title"].as_str().unwrap_or_default().trim().to_string(),
            channel: v["author_name"].as_str().unwrap_or_default().trim().to_string(),
            channel_url,
        })
    } else if resp.status().as_u16() == 404 || resp.status().as_u16() == 401 || resp.status().as_u16() == 403 {
        None // gone, private, or not allowed to be shown elsewhere: remember that
    } else {
        return None; // a hiccup: ask again next time
    };
    if let Ok(mut c) = cache.lock() {
        c.insert(id.to_string(), found.clone());
    }
    found
}

/// Who made each of these videos (up to 60, six at a time); videos that can't be looked up are left out.
#[tauri::command]
pub async fn video_channels(ids: Vec<String>) -> Vec<VideoInfo> {
    use futures::stream::{self, StreamExt};
    let client = crate::feeds::client();
    let ids: Vec<String> = ids.into_iter().filter(|i| i.len() == 11).take(60).collect();
    stream::iter(ids)
        .map(|id| { let c = client.clone(); async move { video_info(&c, &id).await } })
        .buffered(6)
        .filter_map(|x| async move { x })
        .collect()
        .await
}

/// A YouTube channel address (/channel/UC…, @handle, /user/name) → the channel's feed. The app never reads YouTube's
/// web pages (YouTube's API policies don't allow it): a /channel/ address names the channel, and an @handle or
/// /user/ name is looked up with the YouTube Data API (one of the app's shared daily lookups). None for
/// addresses that aren't a channel, or when this build has no YouTube key.
pub async fn channel_feed(client: &reqwest::Client, url: &str) -> Result<Option<String>, String> {
    if url.contains("/feeds/videos.xml") {
        return Ok(None);
    }
    if let Some(id) = channel_from_url(url) {
        return Ok(Some(format!("https://www.youtube.com/feeds/videos.xml?channel_id={id}")));
    }
    let Some((field, name)) = channel_name(url) else { return Ok(None) };
    let key = yt_key();
    if key.is_empty() {
        return Err("This version of the app can't look up YouTube @names. Paste the channel's /channel/ address instead.".into());
    }
    let r = client.get("https://www.googleapis.com/youtube/v3/channels")
        .query(&[("part", "id"), (field, name.as_str()), ("fields", "items(id)")])
        .header("X-Goog-Api-Key", key)
        .header("X-Ios-Bundle-Identifier", BUNDLE)
        .timeout(Duration::from_secs(15)).send().await
        .map_err(|_| "Couldn't reach YouTube. Check your connection.".to_string())?;
    if !r.status().is_success() {
        return Err(format!("YouTube couldn't look up that channel right now ({}).", r.status().as_u16()));
    }
    let v: Value = r.json().await.map_err(|_| "Couldn't read YouTube's answer.".to_string())?;
    match v["items"][0]["id"].as_str() {
        Some(id) => Ok(Some(format!("https://www.youtube.com/feeds/videos.xml?channel_id={id}"))),
        None => Err("YouTube has no channel at that address.".into()),
    }
}

const BUNDLE: &str = "com.daviddaniels.readingroom";

/// The name to look up for an @handle (forHandle) or /user/ (forUsername) address on youtube.com.
fn channel_name(url: &str) -> Option<(&'static str, String)> {
    let u = url::Url::parse(url).ok()?;
    let host = u.host_str()?.trim_start_matches("www.").trim_start_matches("m.");
    if host != "youtube.com" {
        return None;
    }
    let segs: Vec<&str> = u.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segs.as_slice() {
        [h, ..] if h.starts_with('@') && h.len() > 1 => Some(("forHandle", h.to_string())),
        ["user", name, ..] => Some(("forUsername", name.to_string())),
        _ => None,
    }
}

/// A live stream (or premiere): on now, coming up, or over. Ordinary videos come back as "none".
#[derive(serde::Serialize, Debug, PartialEq)]
pub struct LiveInfo {
    pub id: String,
    /// "live", "upcoming", "ended" or "none"
    pub state: String,
    pub title: String,
    /// when it started, or when it's due to (ISO 8601; empty when YouTube doesn't say)
    pub start: String,
    /// a premiere (a finished video shown at a set time); only known while it's upcoming or on
    pub premiere: bool,
    /// length in seconds (0 when there isn't one yet)
    pub secs: u64,
    pub views: u64,
    /// how many are watching right now (0 when it isn't on, or the channel hides it)
    pub watching: u64,
}

/// YouTube's lengths ("PT1H12M40S", "P1DT2H") in seconds.
fn secs(d: &str) -> u64 {
    let (mut n, mut out) = (0u64, 0u64);
    for c in d.chars() {
        match c {
            '0'..='9' => n = n.saturating_mul(10).saturating_add(c as u64 - '0' as u64),
            'D' => { out += n * 86400; n = 0 }
            'H' => { out += n * 3600; n = 0 }
            'M' => { out += n * 60; n = 0 }
            'S' => { out += n; n = 0 }
            _ => n = 0,
        }
    }
    out
}

fn yt_key() -> &'static str {
    option_env!("YOUTUBE_KEY").unwrap_or("").trim()
}

/// Whether this build can ask YouTube what's live (it needs the app's own YouTube key).
pub fn can_look_up_live() -> bool {
    !yt_key().is_empty()
}

fn parse_live(v: &Value) -> Vec<LiveInfo> {
    let s = |x: &Value| x.as_str().unwrap_or_default().to_string();
    v["items"].as_array().map(|a| a.iter().map(|i| {
        let d = &i["liveStreamingDetails"];
        let (began, over) = (s(&d["actualStartTime"]), s(&d["actualEndTime"]));
        let state = match i["snippet"]["liveBroadcastContent"].as_str() {
            Some("live") => "live",
            Some("upcoming") => "upcoming",
            _ if !over.is_empty() || !began.is_empty() => "ended",
            _ => "none",
        };
        // YouTube's docs: a live stream's length is P0D until it's over, and an upcoming or running premiere has none
        let length = i["contentDetails"]["duration"].as_str();
        let num = |x: &Value| x.as_str().and_then(|n| n.parse().ok()).unwrap_or(0);
        LiveInfo {
            id: s(&i["id"]), state: state.into(), title: s(&i["snippet"]["title"]),
            start: if began.is_empty() { s(&d["scheduledStartTime"]) } else { began },
            premiere: matches!(state, "live" | "upcoming") && length.is_none(),
            secs: secs(length.unwrap_or_default()), views: num(&i["statistics"]["viewCount"]), watching: num(&d["concurrentViewers"]),
        }
    }).collect()).unwrap_or_default()
}

/// Which of these videos are live, coming up, or were live once (David, Dec 24: "track my subscriptions that may go
/// live"). YouTube's feeds don't say, so this asks its Data API with the app's own key; nobody signs in, and only
/// video ids are sent. Fifty ids cost one of the app's 10,000 daily lookups, which everyone using the app shares.
/// A video that YouTube no longer has is missing from the answer.
#[tauri::command]
pub async fn youtube_live(app: tauri::AppHandle, ids: Vec<String>) -> Result<Vec<LiveInfo>, String> {
    let key = yt_key();
    if key.is_empty() {
        return Err("This version of the app can't look up live streams yet.".into());
    }
    let client = crate::feeds::client();
    let ok = |i: &String| i.len() == 11 && i.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    let ids: Vec<String> = ids.into_iter().filter(ok).take(200).collect();
    let mut out = Vec::new();
    for batch in ids.chunks(50) {
        let r = client.get("https://www.googleapis.com/youtube/v3/videos")
            .query(&[("part", "snippet,liveStreamingDetails,contentDetails,statistics"), ("id", &batch.join(",")),
                ("fields", "items(id,snippet(title,liveBroadcastContent),liveStreamingDetails(actualStartTime,actualEndTime,scheduledStartTime,concurrentViewers),contentDetails(duration),statistics(viewCount))")])
            .header("X-Goog-Api-Key", key)
            // lets the key be limited to this app in Google's settings
            .header("X-Ios-Bundle-Identifier", app.config().identifier.as_str())
            .timeout(Duration::from_secs(20)).send().await
            .map_err(|_| "Couldn't reach YouTube. Check your connection.".to_string())?;
        if !r.status().is_success() {
            return Err(format!("YouTube couldn't say what's live right now ({}).", r.status().as_u16()));
        }
        out.extend(parse_live(&r.json::<Value>().await.map_err(|_| "Couldn't read YouTube's answer.".to_string())?));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_whats_live() {
        let v = serde_json::json!({ "items": [
            { "id": "aaaaaaaaaaa", "snippet": { "title": "On now", "liveBroadcastContent": "live" }, "contentDetails": { "duration": "P0D" }, "liveStreamingDetails": { "scheduledStartTime": "2026-12-25T00:30:00Z", "actualStartTime": "2026-12-25T00:32:10Z", "concurrentViewers": "1240" } },
            { "id": "bbbbbbbbbbb", "snippet": { "title": "Later", "liveBroadcastContent": "upcoming" }, "liveStreamingDetails": { "scheduledStartTime": "2026-12-26T01:00:00Z" } },
            { "id": "ccccccccccc", "snippet": { "title": "Was live", "liveBroadcastContent": "none" }, "liveStreamingDetails": { "actualStartTime": "2026-12-05T01:00:00Z", "actualEndTime": "2026-12-05T02:00:00Z" }, "contentDetails": { "duration": "PT1H12M40S" }, "statistics": { "viewCount": "8431" } },
            { "id": "ddddddddddd", "snippet": { "title": "A video", "liveBroadcastContent": "none" } } ] });
        let l = parse_live(&v);
        let got: Vec<_> = l.iter().map(|x| (x.state.as_str(), x.start.as_str())).collect();
        assert_eq!(got, [("live", "2026-12-25T00:32:10Z"), ("upcoming", "2026-12-26T01:00:00Z"), ("ended", "2026-12-05T01:00:00Z"), ("none", "")]);
        assert_eq!(l.iter().map(|x| x.premiere).collect::<Vec<_>>(), [false, true, false, false]);
        assert_eq!((l[0].watching, l[2].secs, l[2].views), (1240, 4360, 8431));
        assert_eq!((secs("PT58S"), secs("P1DT2H"), secs("P0D"), secs("")), (58, 93600, 0, 0));
        assert!(parse_live(&serde_json::json!({ "error": {} })).is_empty());
    }

    #[test]
    fn finds_a_video_id() {
        assert_eq!(video_id("https://www.youtube.com/watch?v=S9dOX-Xtfbc").as_deref(), Some("S9dOX-Xtfbc"));
        assert_eq!(video_id("https://youtu.be/S9dOX-Xtfbc?si=abc").as_deref(), Some("S9dOX-Xtfbc"));
        assert_eq!(video_id("youtube.com/shorts/S9dOX-Xtfbc").as_deref(), Some("S9dOX-Xtfbc"));
        assert_eq!(video_id("https://m.youtube.com/watch?feature=share&v=S9dOX-Xtfbc").as_deref(), Some("S9dOX-Xtfbc"));
        assert_eq!(video_id("https://www.youtube.com/@JessaLynnASMR"), None);
        assert_eq!(video_id("https://example.com/watch?v=S9dOX-Xtfbc"), None);
    }

    #[test]
    fn finds_the_name_to_look_up() {
        assert_eq!(channel_name("https://www.youtube.com/@JessaLynnASMR/videos"), Some(("forHandle", "@JessaLynnASMR".to_string())));
        assert_eq!(channel_name("https://m.youtube.com/@JessaLynnASMR"), Some(("forHandle", "@JessaLynnASMR".to_string())));
        assert_eq!(channel_name("https://www.youtube.com/user/somebody"), Some(("forUsername", "somebody".to_string())));
        assert_eq!(channel_name("https://www.youtube.com/watch?v=abc"), None);
        assert_eq!(channel_name("https://example.com/@x"), None);
        assert_eq!(channel_from_url("https://www.youtube.com/feeds/videos.xml?playlist_id=UUsDghDG43xzVzFYs8mnumHw").as_deref(), Some("UCsDghDG43xzVzFYs8mnumHw"));
    }
}
