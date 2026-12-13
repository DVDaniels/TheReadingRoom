//! The fediverse (Mastodon, Pixelfed, other WordPress sites with the ActivityPub plugin…): whether a post you're
//! replying to lives there, and its own address, so a reply posted to your WordPress site lands in that post's thread.
//!
//! Your site does the federating: the ActivityPub plugin sends a post that holds its Reply block
//! (`<!-- wp:activitypub/reply {"url":…} /-->`) with `inReplyTo` set to the block's address. The app only adds the
//! block, and only when your own site runs the plugin. Webmentions still go out as before, for blogs.
//!
//! Both answers are kept for as long as the app runs, per address, so the Reply sheet and the posting step ask once.

use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

const AS_JSON: &str = r#"application/activity+json, application/ld+json; profile="https://www.w3.org/ns/activitystreams""#;
/// What a post on the fediverse is (a Question is a poll)
const POST_TYPES: [&str; 3] = ["Note", "Article", "Question"];

fn cache() -> &'static Mutex<HashMap<String, Option<String>>> {
    static C: OnceLock<Mutex<HashMap<String, Option<String>>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

fn web(u: &str) -> bool {
    u.starts_with("https://") || u.starts_with("http://")
}

/// The post's own address from its ActivityPub JSON: its `url` (the page people open), else its `id`.
/// None when the JSON isn't a post.
pub fn address_of(v: &Value) -> Option<String> {
    let is_post = match &v["type"] {
        Value::String(t) => POST_TYPES.contains(&t.as_str()),
        Value::Array(a) => a.iter().any(|t| t.as_str().is_some_and(|t| POST_TYPES.contains(&t))),
        _ => false,
    };
    if !is_post {
        return None;
    }
    // `url` can be a string, a Link object, or a list of either (Pixelfed, Misskey): prefer a web page
    fn href(x: &Value) -> Option<(String, bool)> {
        match x {
            Value::String(s) => Some((s.clone(), true)),
            Value::Object(o) => o.get("href").and_then(Value::as_str).map(|h| (h.to_string(), o.get("mediaType").and_then(Value::as_str).map_or(true, |m| m.contains("html")))),
            _ => None,
        }
    }
    let urls: Vec<(String, bool)> = match &v["url"] {
        Value::Array(a) => a.iter().filter_map(href).collect(),
        x => href(x).into_iter().collect(),
    };
    urls.iter().find(|(u, html)| *html && web(u)).or_else(|| urls.iter().find(|(u, _)| web(u))).map(|(u, _)| u.clone())
        .or_else(|| v["id"].as_str().filter(|u| web(u)).map(String::from))
}

/// `<link rel="alternate" type="application/activity+json" href="…">` in a page's head, or the same in its Link header.
pub fn alternate_in(link_header: &str, html: &str, base: &url::Url) -> Option<String> {
    static TAG: OnceLock<regex::Regex> = OnceLock::new();
    static ATTR: OnceLock<regex::Regex> = OnceLock::new();
    static HDR: OnceLock<regex::Regex> = OnceLock::new();
    let attr = ATTR.get_or_init(|| regex::Regex::new(r#"(?is)([a-z:-]+)\s*=\s*["']([^"']*)["']"#).unwrap());
    let is_as = |t: &str| {
        let t = t.to_ascii_lowercase();
        t.contains("application/activity+json") || (t.contains("application/ld+json") && t.contains("activitystreams"))
    };
    let hdr = HDR.get_or_init(|| regex::Regex::new(r#"<([^>]*)>([^,<]*(?:"[^"]*"[^,<]*)*)"#).unwrap());
    for c in hdr.captures_iter(link_header) {
        let params = c[2].to_ascii_lowercase();
        if params.contains("alternate") && is_as(&params) {
            if let Ok(u) = base.join(c[1].trim()) {
                return Some(u.to_string());
            }
        }
    }
    for t in TAG.get_or_init(|| regex::Regex::new(r"(?is)<link\b[^>]*>").unwrap()).find_iter(html) {
        let a: HashMap<String, String> = attr.captures_iter(t.as_str())
            .map(|c| (c[1].to_ascii_lowercase(), html_escape::decode_html_entities(&c[2]).to_string()))
            .collect();
        let rel = a.get("rel").map(|r| r.to_ascii_lowercase()).unwrap_or_default();
        if rel.split_whitespace().any(|r| r == "alternate") && a.get("type").is_some_and(|t| is_as(t)) {
            if let Some(u) = a.get("href").and_then(|h| base.join(h.trim()).ok()) {
                return Some(u.to_string());
            }
        }
    }
    None
}

async fn as_json(client: &reqwest::Client, u: &str) -> Option<Value> {
    let r = client.get(u).header("Accept", AS_JSON).timeout(Duration::from_secs(15)).send().await.ok()?;
    if !r.status().is_success() {
        return None;
    }
    let kind = r.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_ascii_lowercase();
    if !kind.contains("json") {
        return None;
    }
    r.json().await.ok()
}

/// When `link` is a post on the fediverse, its own address (for Mastodon, `https://server/@someone/1135…`).
/// A post is on the fediverse when its page names an ActivityPub version, or asking for its address as
/// ActivityPub gives back a Note, Article or Question.
pub async fn post_address(client: &reqwest::Client, link: &str) -> Option<String> {
    let link = link.trim();
    if !web(link) {
        return None;
    }
    if let Some(known) = cache().lock().ok().and_then(|c| c.get(link).cloned()) {
        return known;
    }
    let found = look(client, link).await;
    if let Ok(mut c) = cache().lock() {
        if c.len() > 500 {
            c.clear();
        }
        c.insert(link.to_string(), found.clone());
    }
    found
}

async fn look(client: &reqwest::Client, link: &str) -> Option<String> {
    let page = url::Url::parse(link).ok()?;
    // the page first: Mastodon, and WordPress with the ActivityPub plugin, name their ActivityPub version there
    let mut alt = None;
    if let Ok(r) = client.get(link).timeout(Duration::from_secs(15)).send().await {
        let base = r.url().clone();
        let header = r.headers().get_all("link").iter().filter_map(|v| v.to_str().ok()).collect::<Vec<_>>().join(", ");
        let kind = r.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_ascii_lowercase();
        if kind.contains("activity+json") || kind.contains("ld+json") {
            if let Some(a) = r.json::<Value>().await.ok().as_ref().and_then(address_of) {
                return Some(a);
            }
        } else {
            let body = r.text().await.unwrap_or_default();
            let mut cut = body.len().min(400_000);
            while !body.is_char_boundary(cut) {
                cut -= 1;
            }
            alt = alternate_in(&header, &body[..cut], &base);
        }
    }
    if let Some(a) = &alt {
        if let Some(addr) = as_json(client, a).await.as_ref().and_then(address_of) {
            return Some(addr);
        }
        // a server that only answers signed requests still said it's ActivityPub: the page is the post
        return Some(page.to_string());
    }
    as_json(client, link).await.as_ref().and_then(address_of)
}

/// The plugin's Reply block, as the block editor saves it, to go at the top of a note.
pub fn reply_block(address: &str) -> String {
    // the block editor's own escaping for attributes inside a block comment
    let url = Value::String(address.to_string()).to_string()
        .replace("--", "\\u002d\\u002d").replace('<', "\\u003c").replace('>', "\\u003e").replace('&', "\\u0026");
    let attrs = format!(r#"{{"url":{url},"embedPost":true}}"#);
    format!("<!-- wp:activitypub/reply {attrs} /-->")
}

/// Whether a WordPress site runs the ActivityPub plugin (its REST routes answer). Kept per site while the app runs.
pub async fn site_federates(client: &reqwest::Client, site: &str) -> bool {
    static C: OnceLock<Mutex<HashMap<String, bool>>> = OnceLock::new();
    let site = site.trim().trim_end_matches('/').to_string();
    if !web(&site) {
        return false;
    }
    let c = C.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(b) = c.lock().ok().and_then(|m| m.get(&site).copied()) {
        return b;
    }
    let Ok(r) = client.get(format!("{site}/wp-json/activitypub/1.0")).header("Accept", "application/json").timeout(Duration::from_secs(15)).send().await else {
        return false; // not kept: try again next time
    };
    let yes = r.status().is_success() && r.json::<Value>().await.ok().is_some_and(|v| v["namespace"].as_str() == Some("activitypub/1.0") || v["routes"].is_object());
    if let Ok(mut m) = c.lock() {
        m.insert(site, yes);
    }
    yes
}

/// The site Writing posts to, when it's WordPress with the ActivityPub plugin: a connected WordPress site, or a
/// Micropub site that's WordPress underneath (its Micropub address is under /wp-json/).
pub async fn home_federates() -> bool {
    let client = crate::social::client();
    if let Some(s) = crate::social::secret_get("wordpress") {
        return site_federates(client, &crate::social::st(&s, "site")).await;
    }
    if crate::micropub::is_home() {
        if let Some(s) = crate::social::secret_get("micropub") {
            let mp = crate::social::st(&s, "micropub");
            if let Some((site, _)) = mp.split_once("/wp-json/") {
                return site_federates(client, site).await;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn address() {
        let m = json!({ "type": "Note", "id": "https://mastodon.social/users/x/statuses/1", "url": "https://mastodon.social/@x/1" });
        assert_eq!(super::address_of(&m).as_deref(), Some("https://mastodon.social/@x/1"));
        let no_url = json!({ "type": "Article", "id": "https://ex.blog/?p=5" });
        assert_eq!(super::address_of(&no_url).as_deref(), Some("https://ex.blog/?p=5"));
        let list = json!({ "type": ["Question"], "id": "https://a/1", "url": [{ "type": "Link", "mediaType": "application/activity+json", "href": "https://a/x" }, { "type": "Link", "mediaType": "text/html", "href": "https://a/p/1" }] });
        assert_eq!(super::address_of(&list).as_deref(), Some("https://a/p/1"));
        assert_eq!(super::address_of(&json!({ "type": "Person", "id": "https://a/u" })), None);
    }

    #[test]
    fn alternate() {
        let base = url::Url::parse("https://mastodon.social/@x/1").unwrap();
        let html = r#"<head><link href='https://mastodon.social/users/x/statuses/1' rel='alternate' type='application/activity+json'></head>"#;
        assert_eq!(super::alternate_in("", html, &base).as_deref(), Some("https://mastodon.social/users/x/statuses/1"));
        assert_eq!(super::alternate_in(r#"<https://ex.blog/feed/>; rel="alternate"; type="application/rss+xml""#, "<link rel='alternate' type='application/rss+xml' href='/feed'>", &base), None);
        let hdr = r#"<https://ex.blog/wp-json/>; rel="https://api.w.org/", <https://ex.blog/?p=5>; rel="alternate"; type="application/activity+json""#;
        assert_eq!(super::alternate_in(hdr, "", &base).as_deref(), Some("https://ex.blog/?p=5"));
    }

    #[test]
    fn block() {
        assert_eq!(super::reply_block("https://mastodon.social/@x/1"), r#"<!-- wp:activitypub/reply {"url":"https://mastodon.social/@x/1","embedPost":true} /-->"#);
        assert!(super::reply_block("https://a/?b=1&c=--").contains(r"\u0026c=\u002d\u002d"));
    }
}
