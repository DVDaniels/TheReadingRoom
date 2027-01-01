//! Comments you leave on other people's blogs (David, Dec 16, 2026: "I got a comment on my site, then went to
//! the commenter's site and left a comment. I learned about the new comment over email."). Given the post's
//! address (or your comment's, ending in #comment-123), read the post's public comments so the app can show
//! who answered you. WordPress first: its public comment list (/wp-json/wp/v2/comments?post=…), which says
//! which comment each one answers; failing that, the post's own comment feed (…/feed/), which doesn't.
//! Only public, approved comments are read. Nothing is sent to the site but these reads.

use crate::feeds;
use regex::Regex;
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::Duration;

#[derive(Serialize, Default, Debug, Clone, PartialEq)]
pub struct Cm {
    pub id: i64,
    /// The comment it answers (0: none, or not known from a comment feed)
    pub parent: i64,
    pub name: String,
    /// The site they gave with their comment, when they gave one
    pub url: String,
    pub text: String,
    pub date: String,
    pub link: String,
    /// Written by the post's author
    pub writer: bool,
}

#[derive(Serialize, Default, Debug)]
pub struct Thread {
    /// The post's address, without your comment's part (#comment-…, ?unapproved=…)
    pub post: String,
    pub title: String,
    pub site_name: String,
    /// The post's author, when the site says
    pub writer_name: String,
    /// Your comment, from the address (#comment-123 or ?unapproved=123)
    pub cid: Option<i64>,
    /// "wp" (WordPress's comment list), "feed" (the post's comment feed) or "none" (comments the app can't read)
    pub how: String,
    pub comments: Vec<Cm>,
}

fn re(cell: &'static OnceLock<Regex>, pat: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pat).expect("regex"))
}

/// Your comment's number in an address: …#comment-123 (where WordPress lands you after you comment, and the
/// links in its emails) or ?unapproved=123 (while it waits for approval).
pub fn comment_id(u: &url::Url) -> Option<i64> {
    if let Some(n) = u.fragment().and_then(|f| f.strip_prefix("comment-")).and_then(|n| n.parse().ok()) {
        return Some(n);
    }
    u.query_pairs().find(|(k, _)| k == "unapproved" || k == "replytocom").and_then(|(_, v)| v.parse().ok())
}

/// The post's own address: no fragment, and none of the comment form's leftovers in the query.
pub fn post_url(u: &url::Url) -> url::Url {
    let mut p = u.clone();
    p.set_fragment(None);
    let keep: Vec<(String, String)> = u
        .query_pairs()
        .filter(|(k, _)| !matches!(k.as_ref(), "unapproved" | "moderation-hash" | "replytocom" | "utm_source" | "utm_medium" | "utm_campaign"))
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    if keep.is_empty() {
        p.set_query(None);
    } else {
        p.query_pairs_mut().clear().extend_pairs(keep);
    }
    p
}

/// Did the comment form just send you here? WordPress posts comments to wp-comments-post.php.
pub fn is_comment_post(u: &url::Url) -> bool {
    u.path().ends_with("/wp-comments-post.php")
}

fn attrs(tag: &str) -> HashMap<String, String> {
    static ATTR: OnceLock<Regex> = OnceLock::new();
    re(&ATTR, r#"(?is)([a-z:-]+)\s*=\s*["']([^"']*)["']"#)
        .captures_iter(tag)
        .map(|c| (c[1].to_ascii_lowercase(), html_escape::decode_html_entities(&c[2]).to_string()))
        .collect()
}

#[derive(Default, Debug, PartialEq)]
pub struct Page {
    /// WordPress's REST root (https://site/wp-json/ or https://site/?rest_route=/)
    pub api: Option<String>,
    /// posts or pages, and its number
    pub kind: String,
    pub id: Option<i64>,
    pub comment_feed: Option<String>,
    pub title: String,
    pub site_name: String,
    pub author: String,
}

/// What a post's page says about where its comments can be read.
pub fn scan(html: &str, page: &url::Url) -> Page {
    static LINK: OnceLock<Regex> = OnceLock::new();
    static META: OnceLock<Regex> = OnceLock::new();
    static TITLE: OnceLock<Regex> = OnceLock::new();
    static REST_ID: OnceLock<Regex> = OnceLock::new();
    static SHORT: OnceLock<Regex> = OnceLock::new();
    static BODY: OnceLock<Regex> = OnceLock::new();
    let head = match html.find("</head>") {
        Some(i) => &html[..i],
        None => &html[..html.len().min(200_000)],
    };
    let abs = |h: &str| page.join(h).ok().map(|u| u.to_string());
    let mut out = Page { kind: "posts".into(), ..Default::default() };
    let mut short: Option<i64> = None;
    let here = post_url(page).to_string();
    let mut feeds_seen: Vec<(String, String)> = Vec::new();
    for t in re(&LINK, r"(?is)<link\b[^>]*>").find_iter(head) {
        let a = attrs(t.as_str());
        let rel = a.get("rel").map(|s| s.to_ascii_lowercase()).unwrap_or_default();
        let href = a.get("href").cloned().unwrap_or_default();
        if href.is_empty() {
            continue;
        }
        let ty = a.get("type").map(|s| s.to_ascii_lowercase()).unwrap_or_default();
        if rel == "https://api.w.org/" {
            out.api = abs(&href);
        } else if rel.split_whitespace().any(|r| r == "alternate") && ty == "application/json" {
            if let Some(c) = re(&REST_ID, r"wp/v2/(posts|pages)/(\d+)").captures(&href) {
                out.kind = c[1].to_string();
                out.id = c[2].parse().ok();
            }
        } else if rel == "shortlink" {
            short = re(&SHORT, r"[?&]p(?:age_id)?=(\d+)").captures(&href).and_then(|c| c[1].parse().ok());
        } else if rel.split_whitespace().any(|r| r == "alternate") && (ty.contains("rss") || ty.contains("atom")) {
            if let Some(u) = abs(&href) {
                feeds_seen.push((u, a.get("title").cloned().unwrap_or_default()));
            }
        }
    }
    // The post's own comment feed: under the post's address (…/post/feed/), or titled "… Comments on …"
    let base = here.trim_end_matches('/');
    out.comment_feed = feeds_seen
        .iter()
        .find(|(u, _)| u.starts_with(base) && u.len() > base.len())
        .or_else(|| feeds_seen.iter().find(|(_, t)| t.to_ascii_lowercase().contains("comments on")))
        .map(|(u, _)| u.clone());
    if out.id.is_none() {
        out.id = short;
    }
    if out.id.is_none() {
        // <body class="… single postid-123 …"> or "page-id-123"
        if let Some(c) = re(&BODY, r#"(?is)<body\b[^>]*class=["'][^"']*\b(postid|page-id)-(\d+)"#).captures(html) {
            if &c[1] == "page-id" {
                out.kind = "pages".into();
            }
            out.id = c[2].parse().ok();
        }
    }
    let mut og = HashMap::new();
    for t in re(&META, r"(?is)<meta\b[^>]*>").find_iter(head) {
        let a = attrs(t.as_str());
        let k = a.get("property").or_else(|| a.get("name")).map(|s| s.to_ascii_lowercase()).unwrap_or_default();
        if let Some(v) = a.get("content") {
            og.entry(k).or_insert_with(|| v.trim().to_string());
        }
    }
    out.title = og.get("og:title").cloned().filter(|s| !s.is_empty()).unwrap_or_else(|| {
        re(&TITLE, r"(?is)<title[^>]*>(.*?)</title>").captures(head).map(|c| feeds::plain(&c[1], 200)).unwrap_or_default()
    });
    out.site_name = og.get("og:site_name").cloned().unwrap_or_default();
    out.author = og.get("author").or_else(|| og.get("article:author")).cloned().filter(|a| !a.starts_with("http")).unwrap_or_default();
    out
}

/// A REST address under WordPress's root, both kinds of root.
fn rest(api: &str, path: &str, query: &str) -> String {
    if api.contains("rest_route=") {
        format!("{}{}&{}", api, path, query)
    } else {
        format!("{}/{}?{}", api.trim_end_matches('/'), path, query)
    }
}

async fn json(client: &reqwest::Client, url: &str) -> Result<Value, String> {
    let r = client
        .get(url)
        .header("Accept", "application/json")
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|_| "Couldn't reach the site.".to_string())?;
    if !r.status().is_success() {
        return Err(format!("The site answered with error {}.", r.status().as_u16()));
    }
    r.json::<Value>().await.map_err(|_| "The site's answer wasn't readable.".to_string())
}

fn st(v: &Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or_default().to_string()
}

/// WordPress's comment list for a post, oldest first (up to 300).
pub fn wp_comments(list: &Value, post_author: i64) -> Vec<Cm> {
    list.as_array()
        .map(|a| {
            a.iter()
                .map(|c| {
                    let author = c.get("author").and_then(|x| x.as_i64()).unwrap_or(0);
                    let d = st(c, "date_gmt");
                    Cm {
                        id: c.get("id").and_then(|x| x.as_i64()).unwrap_or(0),
                        parent: c.get("parent").and_then(|x| x.as_i64()).unwrap_or(0),
                        name: st(c, "author_name"),
                        url: st(c, "author_url"),
                        text: feeds::plain(c.get("content").and_then(|x| x.get("rendered")).and_then(|x| x.as_str()).unwrap_or_default(), 600),
                        date: if d.is_empty() || d.ends_with('Z') { d } else { format!("{d}Z") },
                        link: st(c, "link"),
                        writer: author != 0 && author == post_author,
                    }
                })
                .filter(|c| c.id != 0)
                .collect()
        })
        .unwrap_or_default()
}

/// A post's comment feed (RSS or Atom). Each entry's link ends in #comment-123; WordPress titles them
/// "By: Name" (or "Comment on Post by Name").
pub fn feed_comments(body: &[u8]) -> Vec<Cm> {
    static BY: OnceLock<Regex> = OnceLock::new();
    let Ok(f) = feed_rs::parser::parse(body) else { return Vec::new() };
    let mut out: Vec<Cm> = f
        .entries
        .iter()
        .filter_map(|e| {
            let link = e.links.first().map(|l| l.href.clone()).unwrap_or_else(|| e.id.clone());
            let id = url::Url::parse(&link).ok().as_ref().and_then(comment_id)?;
            let title = e.title.as_ref().map(|t| t.content.clone()).unwrap_or_default();
            let name = e
                .authors
                .first()
                .map(|a| a.name.trim().to_string())
                .filter(|n| !n.is_empty())
                .or_else(|| re(&BY, r"(?i)(?:^by:?\s*|\bby\s+)(.+)$").captures(&title).map(|c| c[1].trim().to_string()))
                .unwrap_or_default();
            let text = e
                .content
                .as_ref()
                .and_then(|c| c.body.clone())
                .or_else(|| e.summary.as_ref().map(|s| s.content.clone()))
                .unwrap_or_default();
            let date = e.published.or(e.updated).map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)).unwrap_or_default();
            Some(Cm { id, parent: 0, name, url: String::new(), text: feeds::plain(&text, 600), date, link, writer: false })
        })
        .collect();
    out.sort_by(|a, b| a.date.cmp(&b.date));
    out
}

/// Read a post's public comments.
pub async fn thread(client: &reqwest::Client, url: &str) -> Result<Thread, String> {
    let u = url::Url::parse(url.trim()).map_err(|_| "That doesn't look like a web address.".to_string())?;
    if !matches!(u.scheme(), "http" | "https") {
        return Err("That doesn't look like a web address.".into());
    }
    let cid = comment_id(&u);
    let post = post_url(&u);
    let (body, final_url, _) = tokio::time::timeout(Duration::from_secs(25), feeds::get(client, post.as_str()))
        .await
        .map_err(|_| "The site took too long to answer.".to_string())??;
    let at = url::Url::parse(&final_url).map(|f| post_url(&f)).unwrap_or(post);
    let html = String::from_utf8_lossy(&body);
    let p = scan(&html, &at);
    let mut t = Thread { post: at.to_string(), title: p.title.clone(), site_name: p.site_name.clone(), writer_name: p.author.clone(), cid, how: "none".into(), comments: Vec::new() };
    // WordPress's comment list says which comment each one answers
    let api = p.api.clone().or_else(|| p.id.map(|_| format!("{}://{}/wp-json/", at.scheme(), at.host_str().unwrap_or_default())));
    if let (Some(api), Some(id)) = (api, p.id) {
        let post_author = match json(client, &rest(&api, &format!("wp/v2/{}/{}", p.kind, id), "_fields=author,title")).await {
            Ok(v) => {
                if t.title.is_empty() {
                    t.title = feeds::plain(v.get("title").and_then(|x| x.get("rendered")).and_then(|x| x.as_str()).unwrap_or_default(), 200);
                }
                v.get("author").and_then(|x| x.as_i64()).unwrap_or(0)
            }
            Err(_) => 0,
        };
        let mut all = Vec::new();
        let mut ok = false;
        for page in 1..=3 {
            let q = format!("post={id}&per_page=100&page={page}&orderby=date_gmt&order=asc&_fields=id,parent,author,author_name,author_url,date_gmt,content,link");
            match json(client, &rest(&api, "wp/v2/comments", &q)).await {
                Ok(v) => {
                    ok = true;
                    let got = wp_comments(&v, post_author);
                    let n = got.len();
                    all.extend(got);
                    if n < 100 {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        if ok {
            if t.writer_name.is_empty() {
                t.writer_name = all.iter().find(|c| c.writer).map(|c| c.name.clone()).unwrap_or_default();
            }
            t.how = "wp".into();
            t.comments = all;
            return Ok(t);
        }
    }
    // Otherwise the post's comment feed: who wrote what, but not whom they answered
    let feed = p.comment_feed.clone().or_else(|| p.id.map(|_| format!("{}/feed/", t.post.trim_end_matches('/'))));
    if let Some(f) = feed {
        if let Ok(Ok((b, _, _))) = tokio::time::timeout(Duration::from_secs(20), feeds::get(client, &f)).await {
            let got = feed_comments(&b);
            if !got.is_empty() || feed_rs::parser::parse(&b[..]).is_ok() {
                t.how = "feed".into();
                t.comments = got;
            }
        }
    }
    Ok(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_your_comment_in_the_address() {
        let u = url::Url::parse("https://a.example/soup/?unapproved=5530&moderation-hash=abc#comment-5530").unwrap();
        assert_eq!(comment_id(&u), Some(5530));
        assert_eq!(post_url(&u).as_str(), "https://a.example/soup/");
        let u = url::Url::parse("https://a.example/blogroll/#comment-4821").unwrap();
        assert_eq!(comment_id(&u), Some(4821));
        let u = url::Url::parse("https://a.example/?p=12&replytocom=7#respond").unwrap();
        assert_eq!(comment_id(&u), Some(7));
        assert_eq!(post_url(&u).as_str(), "https://a.example/?p=12");
        assert_eq!(comment_id(&url::Url::parse("https://a.example/post/#comments").unwrap()), None);
        assert!(is_comment_post(&url::Url::parse("https://a.example/wp-comments-post.php").unwrap()));
    }

    #[test]
    fn reads_a_wordpress_page() {
        let html = r#"<html><head><title>Soup &#8211; Jess</title>
<link rel="https://api.w.org/" href="https://jess.example/wp-json/" />
<link rel="alternate" title="JSON" type="application/json" href="https://jess.example/wp-json/wp/v2/posts/812" />
<link rel="alternate" type="application/rss+xml" title="Jess &raquo; Feed" href="https://jess.example/feed/" />
<link rel="alternate" type="application/rss+xml" title="Jess &raquo; Winter soup Comments Feed" href="https://jess.example/soup/feed/" />
<meta property="og:title" content="Winter soup season" /><meta property="og:site_name" content="Jess" />
</head><body class="post-template-default single postid-812"></body></html>"#;
        let p = scan(html, &url::Url::parse("https://jess.example/soup/#comment-9").unwrap());
        assert_eq!(p.api.as_deref(), Some("https://jess.example/wp-json/"));
        assert_eq!((p.kind.as_str(), p.id), ("posts", Some(812)));
        assert_eq!(p.comment_feed.as_deref(), Some("https://jess.example/soup/feed/"));
        assert_eq!(p.title, "Winter soup season");
        assert_eq!(p.site_name, "Jess");
        assert_eq!(rest("https://jess.example/wp-json/", "wp/v2/comments", "post=1"), "https://jess.example/wp-json/wp/v2/comments?post=1");
        assert_eq!(rest("https://jess.example/?rest_route=/", "wp/v2/comments", "post=1"), "https://jess.example/?rest_route=/wp/v2/comments&post=1");
        // a page found only by its body class
        let p = scan("<html><head></head><body class=\"page page-id-44\">", &url::Url::parse("https://b.example/about/").unwrap());
        assert_eq!((p.kind.as_str(), p.id), ("pages", Some(44)));
    }

    #[test]
    fn reads_wordpress_comments() {
        let v: Value = serde_json::from_str(r#"[
          {"id":10,"parent":0,"author":0,"author_name":"David","date_gmt":"2026-12-15T14:02:00","content":{"rendered":"<p>Parmesan rind?</p>"},"link":"https://j/#comment-10"},
          {"id":11,"parent":10,"author":1,"author_name":"Jess","author_url":"https://jess.example/","date_gmt":"2026-12-16T09:00:00","content":{"rendered":"<p>Always &amp; forever.</p>"},"link":"https://j/#comment-11"}]"#).unwrap();
        let c = wp_comments(&v, 1);
        assert_eq!(c.len(), 2);
        assert_eq!(c[1].parent, 10);
        assert!(c[1].writer && !c[0].writer);
        assert_eq!(c[1].text, "Always & forever.");
        assert_eq!((c[0].url.as_str(), c[1].url.as_str()), ("", "https://jess.example/"));
        assert_eq!(c[0].date, "2026-12-15T14:02:00Z");
    }

    #[test]
    fn reads_a_comment_feed() {
        let rss = br#"<?xml version="1.0"?><rss version="2.0" xmlns:dc="http://purl.org/dc/elements/1.1/"><channel><title>Comments on: Soup</title>
<item><title>By: Jess</title><link>https://j.example/soup/#comment-11</link><dc:creator><![CDATA[Jess]]></dc:creator><pubDate>Wed, 16 Dec 2026 09:00:00 +0000</pubDate><description><![CDATA[Always.]]></description></item>
<item><title>By: David</title><link>https://j.example/soup/#comment-10</link><pubDate>Tue, 15 Dec 2026 14:02:00 +0000</pubDate><description><![CDATA[Parmesan rind?]]></description></item>
</channel></rss>"#;
        let c = feed_comments(rss);
        assert_eq!(c.iter().map(|c| c.id).collect::<Vec<_>>(), vec![10, 11]);
        assert_eq!(c[0].name, "David");
        assert_eq!(c[1].name, "Jess");
        assert_eq!(c[1].text, "Always.");
    }
}
