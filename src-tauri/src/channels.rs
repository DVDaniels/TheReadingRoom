//! Find channels for Videos (David, Nov 30): video makers from the small web, not the big platforms' picks.
//! - "From personal sites": Marginalia finds personal sites about a topic; the app looks on each site's front page
//!   for a link to the owner's own YouTube or PeerTube channel.
//! - "On PeerTube": Sepia Search (sepiasearch.org, PeerTube's public search) finds channels on the topic.
//! Each channel comes with a few recent videos, so you can see what you'd get before following, and the address to
//! follow (a YouTube channel page, or a PeerTube channel's feed).

use regex::Regex;
use serde::Serialize;
use serde_json::Value;
use std::sync::OnceLock;
use std::time::Duration;

#[derive(Serialize, Debug, Clone, Default)]
pub struct Vid {
    pub title: String,
    pub url: String,
    pub image: String,
    pub date: String,
}

#[derive(Serialize, Debug, Clone, Default)]
pub struct Channel {
    /// "youtube" or "peertube"
    pub kind: String,
    pub name: String,
    /// The channel's own page
    pub url: String,
    /// What to follow: given to Add feed as it is
    pub follow: String,
    pub avatar: String,
    pub about: String,
    /// The personal site the channel was found on (small web); the PeerTube server otherwise
    pub site: String,
    pub followers: i64,
    pub videos: i64,
    pub recent: Vec<Vid>,
}

#[derive(Serialize, Debug, Clone, Default)]
pub struct Found {
    pub small: Vec<Channel>,
    pub small_error: String,
    pub peertube: Vec<Channel>,
    pub peertube_error: String,
}

fn re(cell: &'static OnceLock<Regex>, pat: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pat).unwrap())
}
fn st(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").to_string()
}

pub async fn find(client: &reqwest::Client, query: &str) -> Found {
    let (small, peer) = tokio::join!(from_small_web(client, query), on_peertube(client, query));
    let mut f = Found::default();
    match small {
        Ok(c) => f.small = c,
        Err(e) => f.small_error = e,
    }
    match peer {
        Ok(c) => f.peertube = c,
        Err(e) => f.peertube_error = e,
    }
    f
}

// ---- PeerTube, through Sepia Search

async fn on_peertube(client: &reqwest::Client, query: &str) -> Result<Vec<Channel>, String> {
    use futures::stream::{self, StreamExt};
    let v: Value = client
        .get("https://sepiasearch.org/api/v1/search/video-channels")
        .query(&[("search", query), ("count", "16")])
        .timeout(Duration::from_secs(12))
        .send()
        .await
        .map_err(|_| "Couldn’t reach PeerTube’s search.".to_string())?
        .json()
        .await
        .map_err(|_| "PeerTube’s search didn’t answer properly.".to_string())?;
    let list: Vec<Value> = v["data"].as_array().cloned().unwrap_or_default().into_iter().filter(|c| c["videosCount"].as_i64().unwrap_or(0) > 0).take(10).collect();
    let out: Vec<Channel> = stream::iter(list).map(|c| async move { peertube_channel(client, &c).await }).buffered(5).filter_map(|c| async move { c }).collect().await;
    Ok(out)
}

/// One PeerTube channel with its newest videos, read from its own server (which also gives the channel's number
/// there, needed for its feed). None when the server doesn't answer or has no videos to show.
async fn peertube_channel(client: &reqwest::Client, c: &Value) -> Option<Channel> {
    let host = st(c, "host");
    let name = st(c, "name");
    if host.is_empty() || name.is_empty() {
        return None;
    }
    let base = format!("https://{host}");
    let v: Value = client
        .get(format!("{base}/api/v1/video-channels/{name}/videos"))
        .query(&[("count", "3"), ("sort", "-publishedAt")])
        .timeout(Duration::from_secs(8))
        .send()
        .await
        .ok()?
        .json()
        .await
        .ok()?;
    let data = v["data"].as_array().cloned().unwrap_or_default();
    let id = data.iter().find_map(|x| x["channel"]["id"].as_i64())?;
    let abs = |p: String| if p.starts_with('/') { format!("{base}{p}") } else { p };
    let recent = data
        .iter()
        .map(|x| {
            let url = Some(st(x, "url")).filter(|u| u.starts_with("http")).unwrap_or_else(|| {
                let short = st(x, "shortUUID");
                if short.is_empty() { format!("{base}/videos/watch/{}", st(x, "uuid")) } else { format!("{base}/w/{short}") }
            });
            Vid { title: st(x, "name"), url, image: abs(st(x, "thumbnailPath")), date: st(x, "publishedAt") }
        })
        .collect();
    let avatar = c["avatars"].as_array().and_then(|a| a.iter().max_by_key(|x| x["width"].as_i64().unwrap_or(0)).cloned()).map(|a| {
        let u = st(&a, "fileUrl");
        if u.starts_with("http") { u } else { abs(st(&a, "path")) }
    });
    Some(Channel {
        kind: "peertube".into(),
        name: Some(st(c, "displayName")).filter(|n| !n.trim().is_empty()).unwrap_or(name.clone()),
        url: Some(st(c, "url")).filter(|u| u.starts_with("http")).unwrap_or(format!("{base}/c/{name}")),
        follow: format!("{base}/feeds/videos.xml?videoChannelId={id}"),
        avatar: avatar.unwrap_or_default(),
        about: st(c, "description").chars().take(220).collect(),
        site: host,
        followers: c["followersCount"].as_i64().unwrap_or(0),
        videos: c["videosCount"].as_i64().unwrap_or(0),
        recent,
    })
}

/// Something the app's own player can play for a PeerTube video page (https://server/w/<id> or
/// /videos/watch/<id>): its HLS stream (Apple plays these natively) or else a plain video file.
pub async fn peertube_stream(client: &reqwest::Client, page: &str) -> Result<String, String> {
    let u = url::Url::parse(page).map_err(|_| "That isn't a PeerTube video.".to_string())?;
    let host = u.host_str().ok_or("That isn't a PeerTube video.")?.to_string();
    let path: Vec<&str> = u.path().trim_matches('/').split('/').collect();
    let id = match path.as_slice() {
        ["w", id] | ["videos", "watch", id] => id.to_string(),
        _ => return Err("That isn't a PeerTube video.".into()),
    };
    let v: Value = client
        .get(format!("https://{host}/api/v1/videos/{id}"))
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .map_err(|_| format!("Couldn’t reach {host}."))?
        .json()
        .await
        .map_err(|_| format!("{host} didn’t say how to play this video."))?;
    if let Some(hls) = v["streamingPlaylists"].as_array().and_then(|a| a.iter().find_map(|p| p["playlistUrl"].as_str().map(str::to_string))) {
        return Ok(hls);
    }
    // a plain file: the one closest to 720p
    let mut files: Vec<(i64, String)> = v["files"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .filter_map(|f| f["fileUrl"].as_str().map(|u| (f["resolution"]["id"].as_i64().unwrap_or(0), u.to_string())))
        .collect();
    files.sort_by_key(|(r, _)| (r - 720).abs());
    files.into_iter().next().map(|(_, u)| u).ok_or_else(|| format!("{host} has no version of this video the app can play."))
}

// ---- Personal sites (Marginalia) that link to their own channel

async fn from_small_web(client: &reqwest::Client, query: &str) -> Result<Vec<Channel>, String> {
    use futures::stream::{self, StreamExt};
    // a few words that bring up the sites of people who make videos about the topic
    let (mut sites, _) = crate::topics::blogs_about(client, &format!("{query} videos"), 1).await?;
    if sites.len() < 6 {
        if let Ok((more, _)) = crate::topics::blogs_about(client, query, 1).await {
            sites.extend(more);
        }
    }
    let mut seen = std::collections::HashSet::new();
    let sites: Vec<String> = sites.into_iter().map(|b| b.site).filter(|s| seen.insert(s.clone())).take(24).collect();
    let found: Vec<(String, String)> = stream::iter(sites)
        .map(|site| async move { channel_on_site(client, &site).await.map(|c| (site, c)) })
        .buffer_unordered(8)
        .filter_map(|x| async move { x })
        .collect()
        .await;
    let mut seen = std::collections::HashSet::new();
    let found: Vec<(String, String)> = found.into_iter().filter(|(_, c)| seen.insert(c.to_lowercase())).take(8).collect();
    let out: Vec<Channel> = stream::iter(found).map(|(site, url)| async move { site_channel(client, &site, &url).await }).buffered(3).filter_map(|c| async move { c }).collect().await;
    Ok(out)
}

/// The owner's own channel, linked from their front page: a YouTube channel, or a PeerTube channel.
async fn channel_on_site(client: &reqwest::Client, site: &str) -> Option<String> {
    let r = client.get(format!("https://{site}/")).timeout(Duration::from_secs(6)).send().await.ok()?;
    if !r.status().is_success() {
        return None;
    }
    let bytes = r.bytes().await.ok()?;
    let html = String::from_utf8_lossy(&bytes[..bytes.len().min(1_500_000)]).to_string();
    channel_link(&html)
}

/// The first link to a channel in a page (not a single video, not YouTube's own pages).
pub fn channel_link(html: &str) -> Option<String> {
    static YT: OnceLock<Regex> = OnceLock::new();
    static PT: OnceLock<Regex> = OnceLock::new();
    let yt = re(&YT, r#"https?://(?:www\.|m\.)?youtube\.com/(@[A-Za-z0-9._-]{3,}|channel/UC[A-Za-z0-9_-]{22}|c/[A-Za-z0-9._-]+|user/[A-Za-z0-9._-]+)"#);
    if let Some(m) = yt.captures_iter(html).find(|c| !["@youtube", "c/youtube", "user/youtube"].contains(&c[1].to_lowercase().as_str())) {
        return Some(format!("https://www.youtube.com/{}", &m[1]));
    }
    // PeerTube: /video-channels/name or /c/name on a server whose name says it's for video
    let pt = re(&PT, r#"https://([a-z0-9.-]+\.[a-z]{2,})/(?:video-channels|c)/([A-Za-z0-9_.-]+)"#);
    pt.captures_iter(html)
        .find(|c| ["tube", "video", "peertube", "vids"].iter().any(|w| c[1].contains(w)))
        .map(|c| format!("https://{}/c/{}", &c[1], &c[2]))
}

async fn site_channel(client: &reqwest::Client, site: &str, url: &str) -> Option<Channel> {
    if url.contains("youtube.com/") {
        // the channel's own feed (its page names it); never the channel's web page itself
        let f = crate::feeds::fetch(client, url).await.ok()?;
        let recent: Vec<Vid> = f.items.iter().take(3).map(|i| Vid { title: i.title.clone(), url: i.link.clone(), image: i.image.clone(), date: i.date.clone() }).collect();
        if recent.is_empty() {
            return None;
        }
        return Some(Channel {
            kind: "youtube".into(),
            name: if f.title.trim().is_empty() { url.rsplit('/').next().unwrap_or("").to_string() } else { f.title.clone() },
            url: url.to_string(),
            follow: url.to_string(),
            site: site.to_string(),
            recent,
            ..Default::default()
        });
    }
    // a PeerTube channel linked from the site: read it from its server like the ones Sepia finds
    let (host, name) = url.trim_start_matches("https://").split_once("/c/")?;
    let c = serde_json::json!({ "host": host, "name": name, "url": url });
    let mut ch = peertube_channel(client, &c).await?;
    ch.site = site.to_string();
    Some(ch)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn finds_channel_links() {
        assert_eq!(channel_link(r#"<a href="https://www.youtube.com/@woodbyjo">YouTube</a>"#).as_deref(), Some("https://www.youtube.com/@woodbyjo"));
        assert_eq!(channel_link(r#"<a href="https://youtube.com/channel/UCabcdefghijklmnopqrstuv">x</a>"#).as_deref(), Some("https://www.youtube.com/channel/UCabcdefghijklmnopqrstuv"));
        assert_eq!(channel_link(r#"<a href="https://www.youtube.com/watch?v=dQw4w9WgXcQ">a video</a>"#), None);
        assert_eq!(channel_link(r#"<a href="https://www.youtube.com/@YouTube">YouTube</a>"#), None);
        assert_eq!(channel_link(r#"<a href="https://tube.example.org/c/jo_makes">PeerTube</a>"#).as_deref(), Some("https://tube.example.org/c/jo_makes"));
        assert_eq!(channel_link(r#"<a href="https://shop.example.com/c/sale">shop</a>"#), None);
    }
}
