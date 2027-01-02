//! Fetching and reading feeds: RSS 0.9x/1.0/2.0, Atom and JSON Feed (via feed-rs),
//! plus finding a site's feed from its home page.

use serde::Serialize;
use crate::db::NewItem;
use chrono::Utc;
use regex::Regex;
use sha1::{Digest, Sha1};
use std::sync::OnceLock;
use std::time::Duration;

pub const SUMMARY_CHARS: usize = 700;
/// A video's description is the story's whole text (the reader shows it under the player), so it's kept longer.
pub const DESCRIPTION_CHARS: usize = 5000;
const MAX_BYTES: usize = 8_000_000;

pub struct Fetched {
    pub url: String,
    pub title: String,
    pub site: String,
    pub items: Vec<ParsedItem>,
    /// The feed accepts tips: who gets them, as the feed's value tag says (JSON {names, address, kind}); empty if not
    pub tips: String,
}

pub struct ParsedItem {
    pub key: String,
    pub title: String,
    pub link: String,
    pub date: String,
    pub summary: String,
    pub image: String,
    /// A podcast episode's audio file
    pub audio: String,
    /// The page a post points to (a toot or skeet sharing a blog post); a full address, or the start of one
    /// when the feed only has the shortened text
    pub shares: String,
    /// The feed says this post is for paying subscribers or members (Substack, Ghost and others)
    pub paid: bool,
    /// Every outside page the post links to (space-separated, up to 25): how the app spots one blog
    /// answering another, and posts that link to your own site
    pub links: String,
    /// How many comments the post has, when the feed says (slash:comments, thr:total); -1 when it doesn't
    pub comments: i64,
    /// The post's own topics (RSS/Atom categories, JSON Feed tags), tab-separated, up to 8
    pub tags: String,
    /// YouTube videos the post shows or links to: their ids, space-separated, up to 10
    pub videos: String,
    /// Where the post's replies are, as a feed (source:comments)
    pub thread: String,
    /// What the post answers (source:inReplyTo): permalink, feed, feed name — tab-separated
    pub reply: String,
    /// The question the post asks its readers, near its end ("What are you reading this winter?"); empty if none
    pub ask: String,
}

/// A post's place in a conversation, from the source namespace (source.scripting.com) that rss.chat feeds use.
#[derive(Default, Clone, Debug, PartialEq)]
pub struct SourceMeta {
    /// the replies feed (source:comments feedUrl) and how many replies it says there are
    pub thread: String,
    pub count: i64,
    /// the post it answers (source:inReplyTo), that post's feed and the feed's name
    pub reply_to: String,
    pub reply_feed: String,
    pub reply_title: String,
    /// who wrote it, when a feed of several people's posts says (<source url="feed">name</source>)
    pub author: String,
    pub author_feed: String,
}

/// source:comments / source:inReplyTo / <source> for each item, keyed like comment_counts (link, guid).
pub fn source_meta(body: &str) -> std::collections::HashMap<String, SourceMeta> {
    use regex::Regex;
    static ENTRY: OnceLock<Regex> = OnceLock::new();
    static COMMENTS: OnceLock<Regex> = OnceLock::new();
    static REPLY: OnceLock<Regex> = OnceLock::new();
    static SRC: OnceLock<Regex> = OnceLock::new();
    static ATTR: OnceLock<Regex> = OnceLock::new();
    static LINK: OnceLock<Regex> = OnceLock::new();
    static ID: OnceLock<Regex> = OnceLock::new();
    let mut out = std::collections::HashMap::new();
    if !body.contains("source:comments") && !body.contains("source:inReplyTo") && !body.contains("<source ") { return out }
    let entry = ENTRY.get_or_init(|| Regex::new(r"(?is)<item\b.*?</item>").unwrap());
    let comments = COMMENTS.get_or_init(|| Regex::new(r"(?is)<source:comments\b([^>]*)/?>").unwrap());
    let reply = REPLY.get_or_init(|| Regex::new(r"(?is)<source:inReplyTo\b([^>]*)>\s*(?:<!\[CDATA\[)?\s*([^<\]\s]+)").unwrap());
    let src = SRC.get_or_init(|| Regex::new(r"(?is)<source\s([^>]*)>([^<]*)</source>").unwrap());
    let attr = ATTR.get_or_init(|| Regex::new(r#"(?i)\b([a-z]+)\s*=\s*"([^"]*)""#).unwrap());
    let link = LINK.get_or_init(|| Regex::new(r"(?is)<link>\s*(?:<!\[CDATA\[)?\s*([^<\]\s]+)").unwrap());
    let id = ID.get_or_init(|| Regex::new(r"(?is)<guid\b[^>]*>\s*(?:<!\[CDATA\[)?\s*([^<\]\s]+)").unwrap());
    let dec = |t: &str| html_escape::decode_html_entities(t.trim()).to_string();
    let attrs = |t: &str| attr.captures_iter(t).map(|c| (c[1].to_ascii_lowercase(), dec(&c[2]))).collect::<std::collections::HashMap<_, _>>();
    for m in entry.find_iter(body) {
        let e = m.as_str();
        let mut sm = SourceMeta::default();
        if let Some(c) = comments.captures(e) {
            let a = attrs(&c[1]);
            sm.thread = a.get("feedurl").cloned().unwrap_or_default();
            sm.count = a.get("count").and_then(|n| n.parse().ok()).unwrap_or(-1);
        }
        if let Some(c) = reply.captures(e) {
            let a = attrs(&c[1]);
            sm.reply_to = dec(&c[2]);
            sm.reply_feed = a.get("feedurl").cloned().unwrap_or_default();
            sm.reply_title = a.get("feedtitle").cloned().unwrap_or_default();
        }
        if let Some(c) = src.captures(e) {
            sm.author_feed = attrs(&c[1]).get("url").cloned().unwrap_or_default();
            sm.author = dec(&c[2]);
        }
        if sm == SourceMeta::default() { continue }
        if !sm.thread.starts_with("http") { sm.thread.clear(); }
        if !sm.reply_to.starts_with("http") { sm.reply_to.clear(); }
        for k in [link.captures(e).map(|c| dec(&c[1])), id.captures(e).map(|c| dec(&c[1]))].into_iter().flatten() {
            out.entry(k).or_insert_with(|| sm.clone());
        }
    }
    out
}

/// Comment counts feeds give for each post (WordPress's slash:comments, Atom's thr:total or thr:count),
/// keyed by the post's link and its guid or id as they appear in the feed.
pub fn comment_counts(body: &str) -> std::collections::HashMap<String, i64> {
    use regex::Regex;
    static ENTRY: OnceLock<Regex> = OnceLock::new();
    static COUNT: OnceLock<Regex> = OnceLock::new();
    static RSS_LINK: OnceLock<Regex> = OnceLock::new();
    static ATOM_LINK: OnceLock<Regex> = OnceLock::new();
    static ID: OnceLock<Regex> = OnceLock::new();
    static REL: OnceLock<Regex> = OnceLock::new();
    static HREF: OnceLock<Regex> = OnceLock::new();
    let rel_re = REL.get_or_init(|| Regex::new(r#"(?i)\brel\s*=\s*["']([^"']*)["']"#).unwrap());
    let href_re = HREF.get_or_init(|| Regex::new(r#"(?i)\bhref\s*=\s*["']([^"']+)["']"#).unwrap());
    let entry = ENTRY.get_or_init(|| Regex::new(r"(?is)<(item|entry)\b.*?</(item|entry)>").unwrap());
    let count = COUNT.get_or_init(|| Regex::new(r#"(?is)<[a-z0-9]+:(?:comments|total)>\s*(\d+)\s*<|\b[a-z0-9]+:count\s*=\s*["'](\d+)["']"#).unwrap());
    let rss_link = RSS_LINK.get_or_init(|| Regex::new(r"(?is)<link>\s*(?:<!\[CDATA\[)?\s*([^<\]\s]+)").unwrap());
    let atom_link = ATOM_LINK.get_or_init(|| Regex::new(r"(?is)<link\b[^>]*>").unwrap());
    let id = ID.get_or_init(|| Regex::new(r"(?is)<(?:guid|id)\b[^>]*>\s*(?:<!\[CDATA\[)?\s*([^<\]\s]+)").unwrap());
    let mut out = std::collections::HashMap::new();
    if !body.contains(":comments>") && !body.contains(":total>") && !body.contains(":count=") { return out }
    for m in entry.find_iter(body) {
        let e = m.as_str();
        let Some(c) = count.captures(e) else { continue };
        let n: i64 = c.get(1).or(c.get(2)).and_then(|x| x.as_str().parse().ok()).unwrap_or(-1);
        if n < 0 { continue }
        let mut keys: Vec<String> = Vec::new();
        if let Some(l) = rss_link.captures(e) { keys.push(l[1].to_string()); }
        for t in atom_link.find_iter(e) {
            let t = t.as_str();
            let rel = rel_re.captures(t).map(|c| c[1].to_ascii_lowercase());
            if rel.as_deref().map_or(true, |r| r == "alternate") {
                if let Some(h) = href_re.captures(t) { keys.push(html_escape::decode_html_entities(&h[1]).to_string()); }
            }
        }
        if let Some(g) = id.captures(e) { keys.push(g[1].to_string()); }
        for k in keys { out.entry(k).or_insert(n); }
    }
    out
}

/// Words feeds use when a post is only for paying subscribers or members. Only the post's own
/// text is checked; known subscription sites are marked in the app.
pub fn looks_paid(html: &str) -> bool {
    let t = html.to_lowercase();
    const SIGNS: [&str; 12] = [
        "this post is for paid subscribers",
        "this post is for paying subscribers",
        "for paid subscribers only",
        "this post is for subscribers",
        "keep reading with a 7-day free trial",
        "to keep reading this post and get",
        "become a paid subscriber to read",
        "upgrade to paid to read",
        "subscribe to continue reading",
        "this post is for members",
        "members-only post",
        "this content is for paying members",
    ];
    SIGNS.iter().any(|s| t.contains(s))
}

pub fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(concat!("ReadingRoom/", env!("CARGO_PKG_VERSION"), " (+personal RSS reader)"))
        .timeout(Duration::from_secs(25))
        .connect_timeout(Duration::from_secs(10))
        .build()
        .expect("http client")
}

pub fn now_iso() -> String {
    Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

fn re(cell: &'static OnceLock<Regex>, pat: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pat).expect("regex"))
}

/// A video's description from the feed's media:description (YouTube's feeds have no other text).
fn media_description(e: &feed_rs::model::Entry) -> String {
    e.media
        .iter()
        .filter_map(|m| m.description.as_ref())
        .map(|d| {
            if d.content_type.subty().as_str().eq_ignore_ascii_case("html") {
                // an HTML description: keep its paragraphs as blank lines
                static BR: OnceLock<Regex> = OnceLock::new();
                let t = re(&BR, r"(?i)<br\s*/?>|</p>").replace_all(&d.content, "\n");
                static TAG: OnceLock<Regex> = OnceLock::new();
                html_escape::decode_html_entities(&re(&TAG, r"(?s)<[^>]*>").replace_all(&t, "")).to_string()
            } else {
                d.content.clone()
            }
        })
        .find(|t| !t.trim().is_empty())
        .unwrap_or_default()
}

/// Plain text with its line breaks kept (a video description's lines, chapters and link lists):
/// spaces tidied within lines, at most one blank line in a row.
pub fn plain_lines(s: &str, limit: usize) -> String {
    static SP: OnceLock<Regex> = OnceLock::new();
    static GAP: OnceLock<Regex> = OnceLock::new();
    let s = s.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<String> = s.lines().map(|l| re(&SP, r"[ \t\u{a0}]+").replace_all(l, " ").trim().to_string()).collect();
    let s = re(&GAP, r"\n{3,}").replace_all(&lines.join("\n"), "\n\n").trim().to_string();
    if s.chars().count() <= limit {
        return s;
    }
    let cut: String = s.chars().take(limit).collect();
    match cut.rfind(char::is_whitespace) {
        Some(i) if i > limit / 2 => format!("{}…", cut[..i].trim_end()),
        _ => format!("{cut}…"),
    }
}

/// Turn HTML into a tidy plain-text snippet.
pub fn plain(s: &str, limit: usize) -> String {
    static SCRIPT: OnceLock<Regex> = OnceLock::new();
    static TAG: OnceLock<Regex> = OnceLock::new();
    static WS: OnceLock<Regex> = OnceLock::new();
    let s = re(&SCRIPT, r"(?is)<(script|style)\b.*?</(script|style)>").replace_all(s, " ");
    let s = re(&TAG, r"(?s)<[^>]*>").replace_all(&s, " ");
    let s = html_escape::decode_html_entities(&s);
    let s = re(&WS, r"\s+").replace_all(&s, " ");
    let s = s.trim();
    if s.chars().count() <= limit {
        return s.to_string();
    }
    let cut: String = s.chars().take(limit).collect();
    match cut.rfind(' ') {
        Some(i) if i > limit / 2 => format!("{}…", &cut[..i]),
        _ => format!("{cut}…"),
    }
}

/// The question a post asks its readers, when it asks one: near the end of the post (its last few sentences),
/// a sentence ending in "?" that speaks to the reader ("What are you reading this winter?"), or a line inviting
/// an answer ("Let me know if you've found a better way."). Not a pitch (subscribe, support me). Empty when none.
pub fn reader_question(html: &str) -> String {
    static SENT: OnceLock<Regex> = OnceLock::new();
    static YOU: OnceLock<Regex> = OnceLock::new();
    static INVITE: OnceLock<Regex> = OnceLock::new();
    static PITCH: OnceLock<Regex> = OnceLock::new();
    let text = plain(html, 60_000);
    if text.is_empty() {
        return String::new();
    }
    // the last 1,200 characters, where a post turns to its readers
    let n = text.chars().count();
    let tail: String = text.chars().skip(n.saturating_sub(1200)).collect();
    let mut sents: Vec<&str> = re(&SENT, r#"[^.!?]+[.!?]+[\x{201D}\x{2019}"')]*"#).find_iter(&tail).map(|m| m.as_str().trim()).collect();
    if n > 1200 && !sents.is_empty() {
        sents.remove(0); // cut off at its start
    }
    let you = re(&YOU, r"(?i)\b(you|your|yours|you['\x{2019}](re|ve|d|ll)|anyone|anybody|readers?|y['\x{2019}]all|folks)\b");
    let invite = re(&INVITE, r"(?i)\b(let me know|i['\x{2019}]?d (love|like) to (hear|know)|i would (love|like) to (hear|know)|tell me (about|what|how|if|your)|drop me a (line|note)|write (to )?me|send me (yours|a note|a link|an email)|hit reply|reply (by|via) (email|mail)|leave a comment|in the comments|share yours|get in touch)\b");
    let pitch = re(&PITCH, r"(?i)\b(subscribe|newsletter|sponsor|patreon|ko-fi|support (me|this|my)|buy me|paid members?|upgrade)\b");
    let last = sents.len();
    for (k, s) in sents.iter().enumerate().rev().take(6) {
        // "Did you like this post? Subscribe…" sets up a pitch, not a conversation
        if s.chars().count() < 12 || pitch.is_match(s) || (k + 1 < last && pitch.is_match(sents[k + 1])) {
            continue;
        }
        let asks = s.trim_end_matches(|c: char| "\u{201D}\u{2019}\"')".contains(c)).ends_with('?') && you.is_match(s);
        if asks || invite.is_match(s) {
            return plain(s, 220);
        }
    }
    String::new()
}

const TOO_LONG: &str = "The site took too long to answer.";
const NO_REACH: &str = "Couldn't reach the site";

/// A fetch that got no answer at all (no such site, no connection, or too slow), as opposed to one where the site
/// answered with something that isn't a feed.
pub fn never_answered(e: &str) -> bool {
    e == TOO_LONG || e.starts_with(NO_REACH)
}

/// Is this device offline, going by a feed check so far? Yes once `missed` feeds in a row gave no answer and none has
/// answered. One answer, even an error page, means the connection works and the quiet sites are the ones with trouble.
pub fn seems_offline(missed: usize, answered: usize, total: usize) -> bool {
    answered == 0 && missed >= total.clamp(4, 12)
}

pub(crate) async fn get(client: &reqwest::Client, url: &str) -> Result<(Vec<u8>, String, String), String> {
    let resp = client
        .get(url)
        .header(
            "Accept",
            "application/rss+xml, application/atom+xml, application/feed+json, application/xml;q=0.9, text/xml;q=0.9, text/html;q=0.5, */*;q=0.1",
        )
        .send()
        .await
        .map_err(|e| {
            if e.is_timeout() {
                TOO_LONG.to_string()
            } else if e.is_connect() {
                format!("{NO_REACH}. Check the address and your connection.")
            } else {
                format!("{NO_REACH} ({e}).")
            }
        })?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("The site answered with error {}.", status.as_u16()));
    }
    let final_url = resp.url().to_string();
    let ctype = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let body = resp.bytes().await.map_err(|_| "The site's answer was cut off. Try again.".to_string())?;
    if body.len() > MAX_BYTES {
        return Err("That feed is too large to read.".into());
    }
    Ok((body.to_vec(), final_url, ctype))
}

pub(crate) fn looks_like_html(body: &[u8], ctype: &str) -> bool {
    if ctype.starts_with("text/html") {
        return true;
    }
    let head = String::from_utf8_lossy(&body[..body.len().min(600)]).trim_start().to_ascii_lowercase();
    head.starts_with("<!doctype html") || head.starts_with("<html")
}

/// Find `<link rel="alternate" type="application/rss+xml" href="…">` in a web page.
pub fn discover(html: &str, base: &str) -> Option<String> {
    static LINK: OnceLock<Regex> = OnceLock::new();
    static ATTR: OnceLock<Regex> = OnceLock::new();
    let base = url::Url::parse(base).ok()?;
    let mut fallback = None;
    for tag in re(&LINK, r"(?is)<link\b[^>]*>").find_iter(html) {
        let mut rel = String::new();
        let mut typ = String::new();
        let mut href = String::new();
        for c in re(&ATTR, r#"(?is)([a-z-]+)\s*=\s*["']([^"']*)["']"#).captures_iter(tag.as_str()) {
            match c[1].to_ascii_lowercase().as_str() {
                "rel" => rel = c[2].to_ascii_lowercase(),
                "type" => typ = c[2].to_ascii_lowercase(),
                "href" => href = html_escape::decode_html_entities(&c[2]).to_string(),
                _ => {}
            }
        }
        if !rel.split_whitespace().any(|r| r == "alternate") || href.is_empty() {
            continue;
        }
        let url = base.join(&href).ok()?.to_string();
        match typ.as_str() {
            "application/rss+xml" | "application/atom+xml" => return Some(url),
            "application/feed+json" | "application/json" | "application/rdf+xml" if fallback.is_none() => {
                fallback = Some(url)
            }
            _ => {}
        }
    }
    fallback
}

/// Like `fetch`, but patient with YouTube, whose feeds answer "not found" on and off for channels that
/// exist (a known YouTube problem since late 2025): wait a moment and ask once more. The app reads YouTube only
/// through its feeds and API, never its web pages (YouTube's API policies don't allow reading the pages), so a
/// channel whose feed stays down waits for the next check.
pub async fn fetch_patient(client: &reqwest::Client, url: &str) -> Result<Fetched, String> {
    if crate::share::is_saved_feed(url) {
        return Ok(crate::share::empty_fetch(url));
    }
    if crate::watch::is_watch(url) {
        return crate::watch::fetch(client, url).await;
    }
    match fetch(client, url).await {
        Err(e) if url.contains("youtube.com/") => {
            // a passing hiccup: ask once more
            if e.contains("404") {
                tokio::time::sleep(Duration::from_millis(2500)).await;
                if let Ok(f) = fetch(client, url).await {
                    return Ok(f);
                }
                return Err(YOUTUBE_HICCUP.to_string());
            }
            Err(e)
        }
        // YouTube also answers some apps with a feed that has the channel's name but no videos, while the
        // same feed lists them in a browser: ask once more. A channel that really has no videos keeps its empty feed.
        Ok(f) if f.items.is_empty() && url.contains("youtube.com/") => {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            match fetch(client, url).await {
                Ok(again) if !again.items.is_empty() => Ok(again),
                _ => Ok(f),
            }
        }
        r => r,
    }
}

pub const YOUTUBE_HICCUP: &str = "YouTube isn't giving out a feed for this channel right now. Check that the address is a YouTube channel, or try again later.";

/// Fetch a feed, following a website address to the feed it advertises.
pub async fn fetch(client: &reqwest::Client, url: &str) -> Result<Fetched, String> {
    // a YouTube channel's page: go straight to its feed (the app doesn't read YouTube's pages)
    if is_youtube_page(url) {
        return match crate::youtube::channel_feed(client, url).await? {
            Some(feed) => {
                let (body, final_url, _) = get(client, &feed).await?;
                parse(&body, &final_url)
            }
            None => Err("That YouTube address isn't a channel. Paste the channel's address (youtube.com/@name or /channel/…).".into()),
        };
    }
    let page = match get(client, url).await {
        Ok(p) => p,
        // Nobody answered: the site is down, or this device can't look sites up. Trying the usual addresses there would
        // wait just as long each time, and eight of those a feed made the check look stuck (David, Jan 2).
        Err(e) if never_answered(&e) => return Err(e),
        // Big sites (The Atlantic, many newspapers) turn away apps at their web pages but welcome
        // readers at their feeds: look where feeds usually live before giving up.
        Err(e) => return usual_feeds(client, url).await.ok_or(if e.contains("403") || e.contains("401") {
            "The site doesn't let apps open its pages, and no feed turned up at the usual addresses. Try the feed's own address.".to_string()
        } else { e }),
    };
    let (mut body, mut final_url, ctype) = page;
    if looks_like_html(&body, &ctype) {
        let html = String::from_utf8_lossy(&body).to_string();
        match discover(&html, &final_url) {
            Some(found) => {
                let (b, u, _) = get(client, &found).await?;
                body = b;
                final_url = u;
            }
            None => {
                return usual_feeds(client, &final_url)
                    .await
                    .ok_or("That page doesn't list an RSS or Atom feed. Try the feed's own address.".to_string())
            }
        }
    }
    parse(&body, &final_url)
}

/// A page on youtube.com (a channel, a video, a /c/ address), as opposed to one of its feeds.
fn is_youtube_page(url: &str) -> bool {
    let host = url::Url::parse(url).ok().and_then(|u| u.host_str().map(|h| h.trim_start_matches("www.").trim_start_matches("m.").to_ascii_lowercase())).unwrap_or_default();
    host == "youtube.com" && !url.contains("/feeds/videos.xml")
}

/// Where to ask for a feed that stopped answering: its site, then the front door of the site and of the feed's own
/// address. Channels, watched pages and other addresses the app builds itself have nowhere else to look.
pub fn places_to_look(feed_url: &str, site: &str) -> Vec<String> {
    if crate::share::is_saved_feed(feed_url) || crate::watch::is_watch(feed_url) || feed_url.contains("youtube.com/") || feed_url.contains("news.google.com/") {
        return vec![];
    }
    let mut out: Vec<String> = Vec::new();
    let mut add = |u: String| if u != feed_url && !out.contains(&u) { out.push(u) };
    for u in [site, feed_url] {
        let Ok(p) = url::Url::parse(u) else { continue };
        if !matches!(p.scheme(), "http" | "https") || p.host_str().is_none() { continue }
        if u == site { add(p.to_string()); }
        if let Ok(door) = p.join("/") { add(door.to_string()); }
    }
    out
}

/// Where sites usually keep their feed, tried in order from the site's front door.
const USUAL_FEEDS: [&str; 8] = ["/feed/", "/feed/all/", "/rss/", "/rss.xml", "/feed.xml", "/atom.xml", "/index.xml", "/feeds/posts/default"];

/// Only for a site's address (its home page or a section), not a page deep inside it or a feed.
fn feed_candidates(url: &str) -> Vec<String> {
    let Ok(u) = url::Url::parse(url) else { return vec![] };
    if !matches!(u.scheme(), "http" | "https") || u.host_str().is_none() { return vec![] }
    let path = u.path().trim_end_matches('/');
    if path.split('/').filter(|p| !p.is_empty()).count() > 1 { return vec![] }
    let root = format!("{}://{}", u.scheme(), u.host_str().unwrap_or_default());
    USUAL_FEEDS.iter().map(|p| format!("{root}{p}")).collect()
}

async fn usual_feeds(client: &reqwest::Client, url: &str) -> Option<Fetched> {
    for c in feed_candidates(url) {
        let (body, final_url, ctype) = match get(client, &c).await {
            Ok(p) => p,
            Err(e) if never_answered(&e) => return None,
            Err(_) => continue,
        };
        if looks_like_html(&body, &ctype) { continue }
        if let Ok(f) = parse(&body, &final_url) {
            if !f.items.is_empty() { return Some(f) }
        }
    }
    None
}

/// Does the feed take tips? Podcasting 2.0's value tag (<podcast:value>, used by podcasts and some blogs) names who
/// gets paid, usually over Bitcoin's Lightning network (David, Nov 26: "I'm curious how many feeds I have accept
/// tips"). The app only notes it; it doesn't pay anyone.
pub fn tips_of(xml: &str) -> String {
    static VALUE: OnceLock<Regex> = OnceLock::new();
    static RECIP: OnceLock<Regex> = OnceLock::new();
    static ATTR: OnceLock<Regex> = OnceLock::new();
    let Some(v) = VALUE.get_or_init(|| Regex::new(r#"(?is)<podcast:value\b([^>]*)>(.*?)</podcast:value>"#).unwrap()).captures(xml) else { return String::new() };
    let attr = |tag: &str, name: &str| -> String {
        ATTR.get_or_init(|| Regex::new(r#"(?i)\b([a-z]+)\s*=\s*["']([^"']*)["']"#).unwrap())
            .captures_iter(tag).find(|c| c[1].eq_ignore_ascii_case(name)).map(|c| html_escape_off(&c[2])).unwrap_or_default()
    };
    let kind = attr(&v[1], "type");
    let mut names: Vec<String> = Vec::new();
    let mut address = String::new();
    for r in RECIP.get_or_init(|| Regex::new(r#"(?is)<podcast:valueRecipient\b([^>]*)/?>"#).unwrap()).captures_iter(&v[2]) {
        let (name, addr, t) = (attr(&r[1], "name"), attr(&r[1], "address"), attr(&r[1], "type"));
        if !name.is_empty() && names.len() < 6 && !names.contains(&name) { names.push(name); }
        if address.is_empty() && (t.eq_ignore_ascii_case("lnaddress") || addr.contains('@')) { address = addr; }
    }
    if names.is_empty() && address.is_empty() { return String::new() }
    serde_json::json!({ "kind": if kind.is_empty() { "lightning".to_string() } else { kind.to_lowercase() }, "names": names, "address": address }).to_string()
}
fn html_escape_off(s: &str) -> String {
    s.replace("&amp;", "&").replace("&quot;", "\"").replace("&#39;", "'").replace("&lt;", "<").replace("&gt;", ">")
}

/// One post in a conversation from feeds (source namespace): who, what, when, and the replies under it.
#[derive(Serialize, Clone, Debug, Default)]
pub struct ThreadPost {
    pub link: String,
    pub title: String,
    pub text: String,
    pub date: String,
    pub author: String,
    pub author_feed: String,
    pub ct: i64,
    pub replies: Vec<ThreadPost>,
}

/// Walk a conversation by its replies feeds: read the feed at `url`, then each reply's own replies feed, a level at a
/// time (at most 5 levels and 30 feeds, 6 at once). Nothing is stored; no account is needed.
pub async fn walk_thread(client: &reqwest::Client, url: &str) -> Result<Vec<ThreadPost>, String> {
    use futures::stream::{self, StreamExt};
    async fn level(client: &reqwest::Client, url: &str) -> Result<Vec<(ThreadPost, String)>, String> {
        let (body, final_url, _) = get(client, url).await?;
        let metas = source_meta(&String::from_utf8_lossy(&body));
        let f = parse(&body, &final_url)?;
        let mut out: Vec<(ThreadPost, String)> = f.items.into_iter().map(|p| {
            let m = metas.get(&p.link).cloned().unwrap_or_default();
            let untitled = p.title == "(untitled)" || p.summary.starts_with(p.title.trim_end_matches('…'));
            (ThreadPost { link: p.link, title: if untitled { String::new() } else { p.title }, text: p.summary, date: p.date,
                author: m.author, author_feed: m.author_feed, ct: p.comments.max(0), replies: vec![] }, p.thread)
        }).collect();
        out.sort_by(|a, b| a.0.date.cmp(&b.0.date)); // a conversation reads oldest first
        Ok(out)
    }
    let mut budget = 30usize;
    budget -= 1;
    let top = level(client, url).await?;
    let mut posts: Vec<ThreadPost> = Vec::new();
    let mut pending: Vec<(Vec<usize>, String)> = Vec::new();
    for (i, (p, t)) in top.into_iter().enumerate() {
        if !t.is_empty() { pending.push((vec![i], t)); }
        posts.push(p);
    }
    for _depth in 0..5 {
        if pending.is_empty() || budget == 0 { break }
        let take = pending.len().min(budget);
        budget -= take;
        let batch: Vec<(Vec<usize>, String)> = pending.drain(..).take(take).collect();
        let got: Vec<(Vec<usize>, Result<Vec<(ThreadPost, String)>, String>)> = stream::iter(batch)
            .map(|(path, u)| async move { let r = level(client, &u).await; (path, r) })
            .buffer_unordered(6).collect().await;
        for (path, r) in got {
            let Ok(kids) = r else { continue };
            let mut node = &mut posts[path[0]];
            for &i in &path[1..] { node = &mut node.replies[i]; }
            for (j, (k, t)) in kids.into_iter().enumerate() {
                if !t.is_empty() { let mut p2 = path.clone(); p2.push(j); pending.push((p2, t)); }
                node.replies.push(k);
            }
        }
    }
    Ok(posts)
}

pub fn parse(body: &[u8], base: &str) -> Result<Fetched, String> {
    let feed = feed_rs::parser::Builder::new()
        .base_uri(Some(base))
        .build()
        .parse(body)
        .map_err(|_| "This address isn't an RSS or Atom feed.".to_string())?;

    let title = feed.title.as_ref().map(|t| plain(&t.content, 120)).unwrap_or_default();
    let site = feed
        .links
        .iter()
        .find(|l| l.rel.as_deref().map_or(true, |r| r == "alternate") && !l.href.ends_with(".xml") && !l.href.contains("/feed"))
        .or_else(|| feed.links.iter().find(|l| l.rel.as_deref() != Some("self")))
        .map(|l| l.href.clone())
        .unwrap_or_default();

    let base_url = url::Url::parse(base).ok();
    let now = now_iso();
    let counts = comment_counts(&String::from_utf8_lossy(body));
    let metas = source_meta(&String::from_utf8_lossy(body));
    let items = feed
        .entries
        .iter()
        .map(|e| {
            let raw_link = e
                .links
                .iter()
                .find(|l| l.rel.as_deref().map_or(true, |r| r == "alternate"))
                .or_else(|| e.links.first())
                .map(|l| l.href.clone())
                .unwrap_or_default();
            let mut link = match (&base_url, raw_link.is_empty()) {
                (Some(b), false) => b.join(&raw_link).map(|u| u.to_string()).unwrap_or(raw_link.clone()),
                _ => raw_link.clone(),
            };
            // RSS: with no <link>, a guid that's a web address is the post's permalink (rss.chat posts)
            if link.is_empty() && (e.id.starts_with("https://") || e.id.starts_with("http://")) { link = e.id.clone(); }
            let mut body = e
                .summary
                .as_ref()
                .map(|s| s.content.clone())
                .or_else(|| e.content.as_ref().and_then(|c| c.body.clone()))
                .unwrap_or_default();
            // YouTube (and other video feeds) leave those empty and put the description in media:description
            let described = plain(&body, 10).is_empty() && {
                body = media_description(e);
                !body.is_empty()
            };
            let full = e.content.as_ref().and_then(|c| c.body.clone()).unwrap_or_default();
            let image = story_image(e, &format!("{full} {body}"), base_url.as_ref());
            let audio = story_audio(e);
            let shares = story_shares(&format!("{full} {body}"), &link);
            let mut links = story_links(&format!("{full} {body}"), &link);
            let paid = looks_paid(&format!("{full} {body}"));
            let summary = if described { plain_lines(&body, DESCRIPTION_CHARS) } else { plain(&body, SUMMARY_CHARS) };
            let mut title = e.title.as_ref().map(|t| plain(&t.content, 300)).unwrap_or_default();
            if title.is_empty() {
                title = if summary.is_empty() { "(untitled)".into() } else { plain(&summary, 90) };
            }
            let date = e
                .published
                .or(e.updated)
                .map(|d| d.format("%Y-%m-%dT%H:%M:%SZ").to_string())
                .unwrap_or_else(|| now.clone());
            // feed-rs makes up an id when a feed has none; prefer the link in that case.
            let key = if !link.is_empty() { link.clone() } else { e.id.clone() };
            let mut comments = [&raw_link, &link, &e.id].iter().find_map(|k| counts.get(k.as_str()).copied()).unwrap_or(-1);
            let meta = [&raw_link, &link, &e.id].iter().find_map(|k| metas.get(k.as_str()).cloned()).unwrap_or_default();
            if !meta.thread.is_empty() && meta.count > comments { comments = meta.count; }
            // a reply names what it answers: count it as a link, so the app's conversations find it
            if !meta.reply_to.is_empty() && !links.split(' ').any(|l| l == meta.reply_to) {
                links = if links.is_empty() { meta.reply_to.clone() } else { format!("{} {links}", meta.reply_to) };
            }
            let thread = meta.thread.clone();
            let reply = if meta.reply_to.is_empty() { String::new() } else { format!("{}\t{}\t{}", meta.reply_to, meta.reply_feed, meta.reply_title.replace('\t', " ")) };
            let tags = story_tags(e.categories.iter().map(|c| c.label.clone().unwrap_or_else(|| c.term.clone())));
            let videos = story_videos(&format!("{full} {body}"));
            let ask = reader_question(if full.is_empty() { &body } else { &full });
            ParsedItem { key, title, link, date, summary, image, audio, shares, paid, links, comments, tags, videos, thread, reply, ask }
        })
        .collect();
    Ok(Fetched { url: base.to_string(), title, site, items, tips: tips_of(&String::from_utf8_lossy(body)) })
}

/// A post's own topics, tidied: at most 8, each once (any case), no "Uncategorized" or catch-alls, tab-separated.
/// The YouTube videos a post shows (an embedded player) or links to, by id: how the app finds channels the
/// people you read share.
pub fn story_videos(html: &str) -> String {
    static YT: OnceLock<Regex> = OnceLock::new();
    let re = YT.get_or_init(|| Regex::new(r"(?:youtube(?:-nocookie)?\.com/(?:watch\?(?:[^\s\x22'<>]*?&(?:amp;)?)?v=|embed/|shorts/|live/|v/)|youtu\.be/)([A-Za-z0-9_-]{11})").unwrap());
    let mut ids: Vec<&str> = Vec::new();
    for c in re.captures_iter(html) {
        let id = c.get(1).map(|m| m.as_str()).unwrap_or_default();
        if !ids.contains(&id) && ids.len() < 10 {
            ids.push(id);
        }
    }
    ids.join(" ")
}

pub fn story_tags(raw: impl Iterator<Item = String>) -> String {
    let mut seen = std::collections::HashSet::new();
    let mut out: Vec<String> = Vec::new();
    for t in raw {
        let t = plain(&t, 60).replace(['\t', '\n'], " ").trim().trim_start_matches('#').trim().to_string();
        let k = t.to_lowercase();
        if t.is_empty() || t.chars().count() > 40 || t.starts_with("http") { continue }
        if ["uncategorized", "uncategorised", "general", "blog", "posts", "post", "misc", "other", "notes", "note", "articles", "article", "news"].contains(&k.as_str()) { continue }
        if seen.insert(k) { out.push(t) }
        if out.len() == 8 { break }
    }
    out.join("\t")
}

/// The outside page a post links to: the first link that isn't a mention, a hashtag, or the post's own site.
/// Bluesky's feeds only carry the shortened text ("kevquirk.com/blog/pure-c..."), so that start is kept instead.
pub fn story_shares(html: &str, own_link: &str) -> String {
    static A: OnceLock<Regex> = OnceLock::new();
    static BARE: OnceLock<Regex> = OnceLock::new();
    let own_host = url::Url::parse(own_link).ok().and_then(|u| u.host_str().map(|h| h.trim_start_matches("www.").to_string())).unwrap_or_default();
    let social = |h: &str| h == own_host || h.ends_with("bsky.app") || h.contains("mastodon") || h.ends_with(".social") || h == "t.co";
    for c in A.get_or_init(|| Regex::new(r#"(?is)<a\b([^>]*)>"#).unwrap()).captures_iter(html) {
        let attrs = &c[1];
        let low = attrs.to_ascii_lowercase();
        if low.contains("mention") || low.contains("hashtag") || low.contains("u-url") {
            continue;
        }
        let Some(h) = Regex::new(r#"(?i)href\s*=\s*["']([^"']+)["']"#).ok().and_then(|r| r.captures(attrs).map(|m| html_escape::decode_html_entities(&m[1]).to_string())) else { continue };
        let Ok(u) = url::Url::parse(&h) else { continue };
        if !matches!(u.scheme(), "http" | "https") || u.path().starts_with("/tags/") || u.path().starts_with("/hashtag/") {
            continue;
        }
        let host = u.host_str().unwrap_or("").trim_start_matches("www.").to_string();
        if !social(&host) {
            return u.to_string();
        }
    }
    let text = plain(html, 2000);
    for c in BARE.get_or_init(|| Regex::new(r"(?i)\b(?:https?://)?((?:[a-z0-9-]+\.)+[a-z]{2,}/[^\s<>\x22]*)").unwrap()).captures_iter(&text) {
        let frag = c[1].trim_end_matches(['…', '.', ',', ')', '!', '?']).trim_end_matches("...").to_string();
        let host = frag.split('/').next().unwrap_or("").trim_start_matches("www.").to_lowercase();
        if !social(&host) && frag.len() > host.len() + 1 {
            return frag;
        }
    }
    String::new()
}

/// Every outside page a post links to, in order, once each (up to 25), space-separated. Links to the post's own
/// site, social networks, tag pages and feeds are left out, so what's left is who the writer is talking about.
pub fn story_links(html: &str, own_link: &str) -> String {
    static A: OnceLock<Regex> = OnceLock::new();
    static HREF: OnceLock<Regex> = OnceLock::new();
    let host_of = |u: &url::Url| u.host_str().unwrap_or("").trim_start_matches("www.").to_lowercase();
    let own_host = url::Url::parse(own_link).ok().map(|u| host_of(&u)).unwrap_or_default();
    let skip = ["bsky.app", "twitter.com", "x.com", "t.co", "facebook.com", "instagram.com", "threads.net", "linkedin.com",
        "youtube.com", "youtu.be", "tiktok.com", "patreon.com", "ko-fi.com", "buymeacoffee.com", "paypal.com", "amazon.com",
        "feedburner.com", "gravatar.com", "wordpress.com", "creativecommons.org"];
    let mut out: Vec<String> = Vec::new();
    for c in A.get_or_init(|| Regex::new(r#"(?is)<a\b([^>]*)>"#).unwrap()).captures_iter(html) {
        let attrs = &c[1];
        let low = attrs.to_ascii_lowercase();
        if low.contains("mention") || low.contains("hashtag") || low.contains("rel=\"tag") {
            continue;
        }
        let Some(h) = HREF.get_or_init(|| Regex::new(r#"(?i)href\s*=\s*["']([^"']+)["']"#).unwrap())
            .captures(attrs).map(|m| html_escape::decode_html_entities(&m[1]).to_string()) else { continue };
        let Ok(mut u) = url::Url::parse(&h) else { continue };
        if !matches!(u.scheme(), "http" | "https") {
            continue;
        }
        let host = host_of(&u);
        let path = u.path().to_lowercase();
        if host.is_empty() || host == own_host || host.ends_with(".social") || host.contains("mastodon")
            || skip.iter().any(|s| host == *s || host.ends_with(&format!(".{s}")))
            || path.starts_with("/tag/") || path.starts_with("/tags/") || path.starts_with("/hashtag/") || path.ends_with("/feed/")
            || path.ends_with(".xml") || path.ends_with(".rss") || path.ends_with(".jpg") || path.ends_with(".png") || path.ends_with(".gif")
            || path.ends_with(".webp") || path.ends_with(".jpeg") {
            continue;
        }
        u.set_fragment(None);
        // tracking tails (utm_…) don't change which page it is
        let keep: Vec<(String, String)> = u.query_pairs().filter(|(k, _)| !k.starts_with("utm_")).map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
        if keep.is_empty() { u.set_query(None); } else { u.query_pairs_mut().clear().extend_pairs(keep); }
        let s = u.to_string();
        if !out.contains(&s) {
            out.push(s);
            if out.len() >= 25 { break; }
        }
    }
    out.join(" ")
}

/// A podcast episode's audio (an enclosure that's audio, or ends like an audio file), or else a video file the feed attaches.
fn story_audio(e: &feed_rs::model::Entry) -> String {
    for m in &e.media {
        for c in &m.content {
            let typ = c.content_type.as_ref().map(|t| t.to_string()).unwrap_or_default();
            let Some(u) = c.url.as_ref() else { continue };
            let p = u.path().to_ascii_lowercase();
            if !(u.scheme() == "https" || u.scheme() == "http") {
                continue;
            }
            if typ.starts_with("audio") || [".mp3", ".m4a", ".aac", ".ogg", ".opus"].iter().any(|x| p.ends_with(x)) {
                return u.to_string();
            }
            // a video file the feed attaches (a video podcast, a blog's own clip, a PeerTube video's stream, which
            // Apple's player plays as it is); "#video" tells the reader to show it
            let stream = typ.to_ascii_lowercase().contains("mpegurl") || p.ends_with(".m3u8");
            if typ.starts_with("video") || stream || [".mp4", ".m4v", ".mov", ".webm"].iter().any(|x| p.ends_with(x)) {
                let s = u.to_string();
                return if [".mp4", ".m4v", ".mov", ".webm"].iter().any(|x| p.ends_with(x)) { s } else { format!("{s}#video") };
            }
        }
    }
    String::new()
}

/// A picture for the story list: the feed's own thumbnail, an image attachment, or the first picture in the post.
fn story_image(e: &feed_rs::model::Entry, html: &str, base: Option<&url::Url>) -> String {
    static IMG: OnceLock<Regex> = OnceLock::new();
    let mut found: Option<String> = None;
    for m in &e.media {
        if let Some(t) = m.thumbnails.first() {
            found = Some(t.image.uri.clone());
            break;
        }
        if let Some(c) = m.content.iter().find(|c| {
            c.content_type.as_ref().map_or(false, |t| t.to_string().starts_with("image"))
                || c.url.as_ref().map_or(false, |u| {
                    let p = u.path().to_ascii_lowercase();
                    [".jpg", ".jpeg", ".png", ".webp", ".gif", ".avif"].iter().any(|x| p.ends_with(x))
                })
        }) {
            found = c.url.as_ref().map(|u| u.to_string());
            break;
        }
    }
    if found.is_none() {
        found = re(&IMG, r#"(?is)<img\b[^>]*?\bsrc\s*=\s*["']([^"']+)["']"#)
            .captures_iter(html)
            .map(|c| html_escape::decode_html_entities(&c[1]).to_string())
            // skip tracking pixels and emoji
            .find(|u| !u.contains("pixel") && !u.contains("emoji") && !u.contains("gravatar") && !u.starts_with("data:"));
    }
    let Some(u) = found else { return String::new() };
    let abs = match base {
        Some(b) => b.join(&u).map(|x| x.to_string()).unwrap_or(u),
        None => u,
    };
    if abs.starts_with("https://") || abs.starts_with("http://") { abs } else { String::new() }
}

/// Words instead of a web address ("walgreens pharmacy") mean a Google News search.
pub fn news_query(input: &str) -> Option<String> {
    let t = input.trim();
    if t.starts_with("http://") || t.starts_with("https://") {
        return None;
    }
    let looks_like_address = !t.contains(' ') && t.contains('.') && !t.ends_with('.');
    if looks_like_address || t.is_empty() {
        None
    } else {
        Some(t.to_string())
    }
}

pub fn google_news_url(query: &str) -> String {
    let mut u = url::Url::parse("https://news.google.com/rss/search").expect("static url");
    u.query_pairs_mut().append_pair("q", query).append_pair("hl", "en-US").append_pair("gl", "US").append_pair("ceid", "US:en");
    u.to_string()
}

pub fn item_id(feed_id: i64, key: &str) -> String {
    let mut h = Sha1::new();
    h.update(format!("{feed_id}|{key}").as_bytes());
    h.finalize().iter().take(8).map(|b| format!("{b:02x}")).collect()
}

pub fn to_new_items(feed_id: i64, items: &[ParsedItem]) -> Vec<NewItem> {
    items
        .iter()
        .map(|p| NewItem {
            id: item_id(feed_id, &p.key),
            title: p.title.clone(),
            link: p.link.clone(),
            date: p.date.clone(),
            summary: p.summary.clone(),
            image: p.image.clone(),
            audio: p.audio.clone(),
            shares: p.shares.clone(),
            paid: p.paid,
            links: p.links.clone(),
            comments: p.comments,
            tags: p.tags.clone(),
            videos: p.videos.clone(),
            thread: p.thread.clone(),
            reply: p.reply.clone(),
            ask: p.ask.clone(),
        })
        .collect()
}

#[cfg(test)]
mod tips_tests {
    use super::*;
    #[test]
    fn value_tag_found() {
        let xml = r#"<rss><channel><title>Show</title>
          <podcast:value type="lightning" method="keysend" suggested="0.00000005000">
            <podcast:valueRecipient name="Host &amp; Co" type="node" address="03ae9f" split="90"/>
            <podcast:valueRecipient name="App" type="lnaddress" address="tips@getalby.com" split="10" fee="true" />
          </podcast:value><item><title>A</title></item></channel></rss>"#;
        let t: serde_json::Value = serde_json::from_str(&tips_of(xml)).unwrap();
        assert_eq!(t["kind"], "lightning");
        assert_eq!(t["names"][0], "Host & Co");
        assert_eq!(t["address"], "tips@getalby.com");
        assert_eq!(tips_of("<rss><channel><title>No tips</title></channel></rss>"), "");
    }
}

#[cfg(test)]
mod tests {
    use super::reader_question;

    #[test]
    fn where_a_lost_feed_may_be() {
        assert_eq!(places_to_look("https://feeds.a.com/x", "https://a.com/blog/"), vec!["https://a.com/blog/", "https://a.com/", "https://feeds.a.com/"]);
        assert_eq!(places_to_look("https://a.com/feed", ""), vec!["https://a.com/"]);
        assert!(places_to_look("https://www.youtube.com/feeds/videos.xml?channel_id=UC1", "https://www.youtube.com/channel/UC1").is_empty());
        assert!(places_to_look("saved:pages", "").is_empty());
    }

    #[test]
    fn questions_for_readers() {
        assert_eq!(reader_question("<p>I switched to paper notebooks this year.</p><p>What are you reading this winter?</p>"), "What are you reading this winter?");
        assert_eq!(reader_question("<p>Long post. Let me know if you found a better way to do this.</p>"), "Let me know if you found a better way to do this.");
        assert_eq!(reader_question("<p>Why do cats knock things over? Nobody knows. Science is still out.</p>"), "");
        assert_eq!(reader_question("<p>Did you like this post? Subscribe to my newsletter!</p>"), "");
        assert_eq!(reader_question(""), "");
    }

    /// Counts the connections it gets, and closes each without a word.
    fn silent_site() -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (url, h) = (format!("http://{}/feed/", l.local_addr().unwrap()), hits.clone());
        std::thread::spawn(move || for c in l.incoming() {
            h.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            drop(c);
        });
        (url, hits)
    }

    #[test]
    fn a_silent_site_is_asked_once() {
        let (url, hits) = silent_site();
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let e = tauri::async_runtime::block_on(super::fetch(&client, &url)).err().unwrap();
        assert!(super::never_answered(&e), "{e}");
        let n = hits.load(std::sync::atomic::Ordering::SeqCst);
        assert!(n <= 2, "asked {n} times"); // never the eight usual addresses
    }

    #[test]
    fn a_slow_site_counts_as_no_answer() {
        // takes the connection and never says anything
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/feed/", l.local_addr().unwrap());
        let client = reqwest::Client::builder().no_proxy().timeout(std::time::Duration::from_millis(300)).build().unwrap();
        let t = std::time::Instant::now();
        let e = tauri::async_runtime::block_on(super::fetch(&client, &url)).err().unwrap();
        assert_eq!(e, super::TOO_LONG);
        assert!(t.elapsed().as_millis() < 1000, "{:?}", t.elapsed());
    }

    #[test]
    fn offline_only_when_nothing_answers() {
        assert!(!super::seems_offline(11, 0, 118));
        assert!(super::seems_offline(12, 0, 118));
        assert!(!super::seems_offline(40, 1, 118));
        assert!(super::seems_offline(5, 0, 5));
        assert!(!super::seems_offline(1, 0, 1)); // one feed you just added: its own trouble, said on the feed
        assert!(!super::never_answered("The site answered with error 404."));
    }

    #[test]
    fn usual_feed_places() {
        let c = super::feed_candidates("https://www.theatlantic.com/");
        assert!(c.contains(&"https://www.theatlantic.com/feed/all/".to_string()));
        assert_eq!(super::feed_candidates("https://example.com/2026/11/a-post")[..].len(), 0);
        assert_eq!(super::feed_candidates("https://example.com/blog")[0], "https://example.com/feed/");
    }

    #[test]
    fn comment_counts_from_feeds() {
        let rss = br#"<?xml version="1.0"?><rss version="2.0" xmlns:slash="http://purl.org/rss/1.0/modules/slash/"><channel><title>B</title><link>https://b.blog/</link>
            <item><title>One</title><link>https://b.blog/one/</link><guid>https://b.blog/?p=1</guid><comments>https://b.blog/one/#comments</comments><slash:comments>12</slash:comments></item>
            <item><title>Two</title><link>https://b.blog/two/</link></item></channel></rss>"#;
        let f = super::parse(rss, "https://b.blog/feed/").unwrap();
        assert_eq!(f.items[0].comments, 12);
        assert_eq!(f.items[1].comments, -1);
        let atom = br#"<feed xmlns="http://www.w3.org/2005/Atom" xmlns:thr="http://purl.org/syndication/thread/1.0"><title>A</title>
            <entry><title>X</title><id>tag:a,1</id><link rel="alternate" href="https://a.blog/x"/><link rel="replies" href="https://a.blog/x#c" thr:count="3"/><updated>2026-11-01T00:00:00Z</updated></entry></feed>"#;
        assert_eq!(super::parse(atom, "https://a.blog/feed").unwrap().items[0].comments, 3);
    }

    #[test]
    fn paid_posts() {
        assert!(super::looks_paid("<p>Intro…</p><p>Keep reading with a 7-day free trial</p>"));
        assert!(super::looks_paid("This post is for paid subscribers"));
        assert!(!super::looks_paid("<p>A free post about subscribers and members.</p>"));
    }

    use super::*;

    #[test]
    fn reads_post_topics() {
        let rss = br#"<rss version="2.0"><channel><title>B</title><link>https://b.blog/</link>
            <item><title>One</title><link>https://b.blog/one/</link><category>Photography</category><category>Uncategorized</category><category><![CDATA[Travel &amp; Food]]></category><category>photography</category></item>
            <item><title>Two</title><link>https://b.blog/two/</link></item></channel></rss>"#;
        let f = super::parse(rss, "https://b.blog/feed").unwrap();
        assert_eq!(f.items[0].tags, "Photography\tTravel & Food");
        assert_eq!(f.items[1].tags, "");
    }

    #[test]
    fn finds_youtube_videos_in_a_post() {
        let html = r#"<p>Look:</p><iframe src="https://www.youtube.com/embed/dQw4w9WgXcQ?feature=oembed"></iframe>
            <a href="https://youtu.be/S9dOX-Xtfbc?si=x">again</a> <a href="https://www.youtube.com/watch?app=desktop&amp;v=abcdefghijk">x</a>
            <a href="https://www.youtube.com/embed/dQw4w9WgXcQ">dup</a> <a href="https://www.youtube.com/@someone">channel</a>"#;
        assert_eq!(super::story_videos(html), "dQw4w9WgXcQ S9dOX-Xtfbc abcdefghijk");
        assert_eq!(super::story_videos("<p>no videos</p>"), "");
    }

    #[test]
    fn finds_the_pages_a_post_links_to() {
        let html = r#"<p>Replying to <a href="https://tracydurnell.com/2026/11/09/sunset/?utm_source=rss#more">Tracy</a>,
            see <a href="https://me.example/older/">my older post</a>, <a href="https://bsky.app/profile/x">x</a>,
            <a class="hashtag" href="https://a.b/tags/x">#x</a> and <a href='https://kottke.org/26/11/thing'>Jason</a>
            (<a href="https://tracydurnell.com/2026/11/09/sunset/">again</a>).</p>"#;
        assert_eq!(super::story_links(html, "https://me.example/new/"),
            "https://tracydurnell.com/2026/11/09/sunset/ https://kottke.org/26/11/thing");
    }

    #[test]
    fn finds_what_a_post_shares() {
        let toot = r#"<p>New post: Pure comments <a href="https://fosstodon.org/tags/indieweb" class="mention hashtag">#<span>indieweb</span></a> <a href="https://kevquirk.com/blog/pure-comments" rel="nofollow"><span class="invisible">https://</span>kevquirk.com/blog/pure-c<span class="invisible">omments</span></a> cc <a href="https://m.s/@jim" class="u-url mention">@jim</a></p>"#;
        assert_eq!(story_shares(toot, "https://fosstodon.org/@kev/1"), "https://kevquirk.com/blog/pure-comments");
        assert_eq!(story_shares("Wrote about feeds: jim-nielsen.com/blog/2026/fe...", "https://bsky.app/profile/jim/post/1"), "jim-nielsen.com/blog/2026/fe");
        assert_eq!(story_shares("Just a thought, no links. See bsky.app/profile/x", "https://bsky.app/profile/a/post/1"), "");
    }

    #[test]
    fn parses_rss_and_strips_html() {
        let xml = br#"<?xml version="1.0"?><rss version="2.0"><channel><title>Test &amp; Co</title><link>https://ex.com/</link>
        <item><title>First</title><link>/1</link><pubDate>Tue, 27 Oct 2026 10:00:00 GMT</pubDate>
        <description><![CDATA[<p>Hello <script>x()</script>world &amp; friends.</p>]]></description></item></channel></rss>"#;
        let f = parse(xml, "https://ex.com/feed").unwrap();
        assert_eq!(f.title, "Test & Co");
        assert_eq!(f.items[0].link, "https://ex.com/1");
        assert_eq!(f.items[0].summary, "Hello world & friends.");
        assert_eq!(f.items[0].date, "2026-10-27T10:00:00Z");
        assert_eq!(f.items[0].image, "");
    }

    #[test]
    fn youtube_descriptions_become_the_story_text() {
        // the shape of https://www.youtube.com/feeds/videos.xml?channel_id=…
        let xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<feed xmlns:yt="http://www.youtube.com/xml/schemas/2015" xmlns:media="http://search.yahoo.com/mrss/" xmlns="http://www.w3.org/2005/Atom">
 <title>Rosa Makes Things</title>
 <link rel="alternate" href="https://www.youtube.com/channel/UC123"/>
 <entry>
  <id>yt:video:abcdefghijk</id>
  <yt:videoId>abcdefghijk</yt:videoId>
  <title>Building a bookshelf</title>
  <link rel="alternate" href="https://www.youtube.com/watch?v=abcdefghijk"/>
  <published>2026-11-17T15:00:00+00:00</published>
  <media:group>
   <media:title>Building a bookshelf</media:title>
   <media:content url="https://www.youtube.com/v/abcdefghijk?version=3" type="application/x-shockwave-flash" width="640" height="390"/>
   <media:thumbnail url="https://i2.ytimg.com/vi/abcdefghijk/hqdefault.jpg" width="480" height="360"/>
   <media:description>Today I build a shelf   from scrap oak.



Chapters:
0:00 Intro
1:23 Cutting &amp; gluing

Tools: https://example.com/tools?a=1&amp;b=2</media:description>
  </media:group>
 </entry>
 <entry>
  <id>yt:video:zyxwvutsrqp</id>
  <title>A short</title>
  <link rel="alternate" href="https://www.youtube.com/shorts/zyxwvutsrqp"/>
  <published>2026-11-16T15:00:00+00:00</published>
  <media:group><media:description></media:description></media:group>
 </entry>
</feed>"#;
        let f = parse(xml, "https://www.youtube.com/feeds/videos.xml?channel_id=UC123").unwrap();
        assert_eq!(
            f.items[0].summary,
            "Today I build a shelf from scrap oak.\n\nChapters:\n0:00 Intro\n1:23 Cutting & gluing\n\nTools: https://example.com/tools?a=1&b=2"
        );
        assert_eq!(f.items[0].image, "https://i2.ytimg.com/vi/abcdefghijk/hqdefault.jpg");
        assert_eq!(f.items[1].summary, "");
        // a long description is cut at a word, keeping its lines
        let long = plain_lines(&format!("line one\n{}", "word ".repeat(2000)), DESCRIPTION_CHARS);
        assert!(long.starts_with("line one\nword") && long.ends_with("word…") && long.chars().count() <= DESCRIPTION_CHARS + 1);
    }

    #[test]
    fn finds_story_images() {
        let xml = br#"<?xml version="1.0"?><rss version="2.0" xmlns:media="http://search.yahoo.com/mrss/"><channel><title>T</title><link>https://ex.com/</link>
        <item><title>With thumb</title><link>https://ex.com/a</link><media:thumbnail url="https://cdn.ex.com/a.jpg"/></item>
        <item><title>With enclosure</title><link>https://ex.com/b</link><enclosure url="https://cdn.ex.com/b.png" type="image/png" length="1"/></item>
        <item><title>Inline</title><link>https://ex.com/c</link><description><![CDATA[<p><img src="/img/c.webp" alt=""> text</p>]]></description></item>
        </channel></rss>"#;
        let f = parse(xml, "https://ex.com/feed").unwrap();
        assert_eq!(f.items[0].image, "https://cdn.ex.com/a.jpg");
        assert_eq!(f.items[1].image, "https://cdn.ex.com/b.png");
        assert_eq!(f.items[2].image, "https://ex.com/img/c.webp");
    }

    #[test]
    fn reads_source_namespace_conversations() {
        let rss = br#"<?xml version="1.0"?><rss version="2.0" xmlns:source="https://source.scripting.com/"><channel><title>Dave Winer</title><link>http://scripting.com/</link>
          <item><description>&lt;p&gt;Reply to John.&lt;/p&gt;</description><pubDate>Thu, 29 Oct 2026 14:19:12 GMT</pubDate><guid>https://rss.chat/?id=575</guid>
            <source:inReplyTo feedUrl="https://rss.chat/users/JohnJohnston/rss.xml" feedTitle="John Johnston">https://rss.chat/?id=574</source:inReplyTo></item>
          <item><description>&lt;p&gt;Every user is a feed.&lt;/p&gt;</description><pubDate>Wed, 28 Oct 2026 16:29:13 GMT</pubDate><guid>https://rss.chat/?id=573</guid>
            <source:comments count="3" feedUrl="https://rss.chat/users/dave/comments/573.xml"/><source url="https://rss.chat/users/dave/rss.xml">Dave Winer</source></item>
        </channel></rss>"#;
        let f = parse(rss, "https://rss.chat/users/dave/rss.xml").unwrap();
        let reply = &f.items[0];
        assert_eq!(reply.link, "https://rss.chat/?id=575"); // the guid is the permalink
        assert!(reply.links.split(' ').any(|l| l == "https://rss.chat/?id=574"));
        assert_eq!(reply.reply, "https://rss.chat/?id=574\thttps://rss.chat/users/JohnJohnston/rss.xml\tJohn Johnston");
        let post = &f.items[1];
        assert_eq!(post.thread, "https://rss.chat/users/dave/comments/573.xml");
        assert_eq!(post.comments, 3);
        let m = source_meta(std::str::from_utf8(rss).unwrap());
        assert_eq!(m["https://rss.chat/?id=573"].author, "Dave Winer");
    }

    #[test]
    fn parses_atom() {
        let xml = br#"<?xml version="1.0"?><feed xmlns="http://www.w3.org/2005/Atom"><title>A</title><id>x</id>
        <link href="https://ex.com/blog/"/><entry><title>One</title><id>a1</id>
        <link rel="alternate" href="https://ex.com/a1"/><updated>2026-10-26T12:00:00Z</updated><summary>Sum</summary></entry></feed>"#;
        let f = parse(xml, "https://ex.com/atom.xml").unwrap();
        assert_eq!(f.items.len(), 1);
        assert_eq!(f.items[0].link, "https://ex.com/a1");
        assert_eq!(f.site, "https://ex.com/blog/");
    }

    #[test]
    fn finds_feed_in_page() {
        let html = r#"<html><head><link rel="alternate" type="application/rss+xml" title="RSS" href="/feed/"></head></html>"#;
        assert_eq!(discover(html, "https://ex.com/about").as_deref(), Some("https://ex.com/feed/"));
    }

    #[test]
    fn spots_news_searches() {
        assert_eq!(news_query("walgreens pharmacy").as_deref(), Some("walgreens pharmacy"));
        assert_eq!(news_query("bitcoin").as_deref(), Some("bitcoin"));
        assert_eq!(news_query("adactio.com"), None);
        assert_eq!(news_query("https://ex.com/feed"), None);
        assert!(google_news_url("walgreens pharmacy").contains("q=walgreens+pharmacy"));
    }

    #[test]
    fn trims_long_text() {
        let s = plain(&"word ".repeat(400), 50);
        assert!(s.ends_with('…') && s.chars().count() <= 51);
    }
}

// ------------------------------------------------------------------ pictures from the story's web page

/// The first video a blog post shows in its own words: a YouTube player (as its watch address) or a video file.
/// Never asks YouTube itself: its pages aren't read.
pub async fn page_video(client: &reqwest::Client, link: &str) -> Option<String> {
    let base = url::Url::parse(link).ok()?;
    let host = base.host_str()?.trim_start_matches("www.").to_lowercase();
    if ["youtube.com", "youtu.be", "youtube-nocookie.com"].iter().any(|h| host == *h || host.ends_with(&format!(".{h}"))) {
        return None;
    }
    let mut resp = client.get(link).timeout(Duration::from_secs(12)).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let final_url = resp.url().clone();
    let mut buf: Vec<u8> = Vec::new();
    while let Ok(Some(chunk)) = resp.chunk().await {
        buf.extend_from_slice(&chunk);
        if buf.len() > 1_500_000 {
            break;
        }
    }
    pick_page_video(&String::from_utf8_lossy(&buf), &final_url)
}

pub fn pick_page_video(html: &str, base: &url::Url) -> Option<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r#"(?is)<iframe\b[^>]*?\bsrc\s*=\s*["']?(?:https?:)?//(?:www\.)?youtube(?:-nocookie)?\.com/embed/([A-Za-z0-9_-]{11})|<video\b[^>]*?\ssrc\s*=\s*["']([^"']+)["']"#).unwrap());
    // the post itself, past the page's header and menus
    let from = ["class=\"entry-content", "entry-content", "<article", "<main"].iter().find_map(|m| html.find(m)).unwrap_or(0);
    let c = re.captures(&html[from..])?;
    if let Some(id) = c.get(1) {
        return Some(format!("https://www.youtube.com/watch?v={}", id.as_str()));
    }
    let src = html_escape::decode_html_entities(c.get(2)?.as_str()).to_string();
    base.join(&src).ok().filter(|u| u.scheme() == "https").map(|u| u.to_string())
}

/// The picture a web page offers for sharing (og:image, twitter:image or image_src), if any.
/// Only reads the top of the page, where those tags live.
pub async fn page_image(client: &reqwest::Client, link: &str) -> Option<String> {
    let base = url::Url::parse(link).ok()?;
    // Google News links lead to a redirect page whose picture is Google's logo.
    if base.host_str().map_or(true, |h| h.ends_with("news.google.com")) {
        return None;
    }
    let mut resp = client.get(link).timeout(Duration::from_secs(12)).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let is_html = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map_or(true, |t| t.contains("html"));
    if !is_html {
        return None;
    }
    let final_url = resp.url().clone();
    let mut buf: Vec<u8> = Vec::new();
    while let Ok(Some(chunk)) = resp.chunk().await {
        buf.extend_from_slice(&chunk);
        if buf.len() > 400_000 || find_ci(&buf, b"</head>") {
            break;
        }
    }
    let html = String::from_utf8_lossy(&buf);
    pick_page_image(&html, &final_url)
}

fn find_ci(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w.eq_ignore_ascii_case(needle))
}

pub fn pick_page_image(html: &str, base: &url::Url) -> Option<String> {
    static TAG: OnceLock<Regex> = OnceLock::new();
    static ATTR: OnceLock<Regex> = OnceLock::new();
    let tag = TAG.get_or_init(|| Regex::new(r"(?is)<(meta|link)\b[^>]*>").unwrap());
    let attr = ATTR.get_or_init(|| Regex::new(r#"(?is)([a-z][a-z:_-]*)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))"#).unwrap());
    // Best first: Open Graph, then Twitter, then the old image_src link.
    let mut found: [Option<String>; 3] = [None, None, None];
    for m in tag.captures_iter(html) {
        let kind = m[1].to_ascii_lowercase();
        let mut key = String::new();
        let mut value = String::new();
        for a in attr.captures_iter(&m[0]) {
            let name = a[1].to_ascii_lowercase();
            let v = a.get(2).or(a.get(3)).or(a.get(4)).map(|x| x.as_str()).unwrap_or("").trim().to_string();
            match (kind.as_str(), name.as_str()) {
                ("meta", "property" | "name" | "itemprop") | ("link", "rel") => key = v.to_ascii_lowercase(),
                ("meta", "content") | ("link", "href") => value = v,
                _ => {}
            }
        }
        if value.is_empty() {
            continue;
        }
        let slot = match key.as_str() {
            "og:image" | "og:image:url" | "og:image:secure_url" => 0,
            "twitter:image" | "twitter:image:src" => 1,
            "image_src" | "image" => 2,
            _ => continue,
        };
        if found[slot].is_none() {
            found[slot] = Some(value);
        }
    }
    let raw = found.into_iter().flatten().next()?;
    let raw = html_escape::decode_html_entities(&raw).to_string();
    let u = base.join(&raw).ok()?;
    (u.scheme() == "https" || u.scheme() == "http").then(|| u.to_string())
}

#[cfg(test)]
mod page_image_tests {
    use super::{pick_page_image, pick_page_video};

    #[test]
    fn finds_a_posts_video() {
        let base = url::Url::parse("https://e.com/a/").unwrap();
        let yt = r#"<header><video src="/top.mp4"></video></header><div class="entry-content wp"><p>Hi</p><iframe loading="lazy" title="Log" src="https://www.youtube.com/embed/VEx4KMzPegc?feature=oembed"></iframe></div>"#;
        assert_eq!(pick_page_video(yt, &base).as_deref(), Some("https://www.youtube.com/watch?v=VEx4KMzPegc"));
        assert_eq!(pick_page_video(r#"<article><video controls src="/v.mp4?a=1&amp;b=2"></video></article>"#, &base).as_deref(), Some("https://e.com/v.mp4?a=1&b=2"));
        assert_eq!(pick_page_video("<article><p><a href='https://youtu.be/VEx4KMzPegc'>a link</a></p></article>", &base), None);
    }
    #[test]
    fn picks_open_graph_and_resolves_relative() {
        let base = url::Url::parse("https://example.com/post/1").unwrap();
        let html = r#"<head><meta name="twitter:image" content="https://cdn.example.com/t.jpg">
            <meta content="/img/og.jpg?a=1&amp;b=2" property="og:image"></head>"#;
        assert_eq!(pick_page_image(html, &base).as_deref(), Some("https://example.com/img/og.jpg?a=1&b=2"));
        assert_eq!(pick_page_image("<head><link rel='image_src' href='//x.org/i.png'></head>", &base).as_deref(), Some("https://x.org/i.png"));
        assert_eq!(pick_page_image("<head><title>None</title></head>", &base), None);
    }
}
