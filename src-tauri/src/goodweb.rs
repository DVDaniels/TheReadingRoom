//! "The good web today" (David, Dec 11: "a positive portal to the internet"): a few good places on the open web,
//! picked fresh each day from public sources that need no account: Wikipedia's featured article and picture,
//! NASA's Astronomy Picture of the Day, and a highlighted painting from The Met's open collection.
//! Each part is fetched on its own; one that fails is just left out.
use serde_json::{json, Value};
use std::time::Duration;

async fn get_json(client: &reqwest::Client, url: &str) -> Option<Value> {
    let r = tokio::time::timeout(Duration::from_secs(20), crate::feeds::get(client, url)).await.ok()?.ok()?;
    serde_json::from_slice(&r.0).ok()
}
fn s(v: &Value, path: &[&str]) -> String {
    let mut c = v;
    for p in path {
        c = match c.get(*p) { Some(x) => x, None => return String::new() };
    }
    c.as_str().unwrap_or("").trim().to_string()
}
fn short(t: &str, n: usize) -> String {
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() <= n { return t; }
    let cut: String = t.chars().take(n).collect();
    let cut = cut.rsplit_once(' ').map(|(a, _)| a.to_string()).unwrap_or(cut);
    format!("{}…", cut.trim_end_matches(|c: char| ",;:.".contains(c)))
}

async fn wikipedia(client: &reqwest::Client, y: i32, m: u32, d: u32) -> Vec<Value> {
    let url = format!("https://en.wikipedia.org/api/rest_v1/feed/featured/{y}/{m:02}/{d:02}");
    let Some(v) = get_json(client, &url).await else { return vec![] };
    let mut out = vec![];
    if let Some(t) = v.get("tfa") {
        let title = s(t, &["titles", "normalized"]);
        let link = s(t, &["content_urls", "desktop", "page"]);
        if !title.is_empty() && link.starts_with("https://") {
            out.push(json!({ "kind": "wikipedia", "source": "Wikipedia · Today’s featured article", "title": title,
                "text": short(&s(t, &["extract"]), 220), "image": s(t, &["thumbnail", "source"]), "url": link }));
        }
    }
    if let Some(i) = v.get("image") {
        let link = s(i, &["file_page"]);
        let pic = s(i, &["thumbnail", "source"]);
        let text = s(i, &["description", "text"]);
        let text = regex::Regex::new(r"<[^>]+>").map(|re| re.replace_all(&text, "").to_string()).unwrap_or(text);
        if link.starts_with("https://") && pic.starts_with("https://") {
            out.push(json!({ "kind": "wikiimage", "source": "Wikimedia Commons · Picture of the day", "title": short(&text, 90),
                "text": "", "image": pic, "url": link }));
        }
    }
    out
}

async fn apod(client: &reqwest::Client) -> Option<Value> {
    let v = get_json(client, "https://api.nasa.gov/planetary/apod?api_key=DEMO_KEY&thumbs=true").await?;
    let date = s(&v, &["date"]); // 2026-12-11
    let parts: Vec<&str> = date.split('-').collect();
    if parts.len() != 3 || parts[0].len() != 4 { return None; }
    let page = format!("https://apod.nasa.gov/apod/ap{}{}{}.html", &parts[0][2..], parts[1], parts[2]);
    let image = if s(&v, &["media_type"]) == "image" { s(&v, &["url"]) } else { s(&v, &["thumbnail_url"]) };
    if !image.starts_with("https://") { return None; }
    Some(json!({ "kind": "nasa", "source": "NASA · Astronomy Picture of the Day", "title": s(&v, &["title"]),
        "text": short(&s(&v, &["explanation"]), 200), "image": image, "url": page }))
}

async fn met(client: &reqwest::Client, day: i64) -> Option<Value> {
    let list = get_json(client, "https://collectionapi.metmuseum.org/public/collection/v1/search?isHighlight=true&hasImages=true&q=painting").await?;
    let ids: Vec<i64> = list.get("objectIDs")?.as_array()?.iter().filter_map(|x| x.as_i64()).collect();
    if ids.is_empty() { return None; }
    // A different painting each day, the same one all day; try a few in case one has no picture
    for k in 0..4 {
        let id = ids[((day + k) as usize * 7919) % ids.len()];
        let Some(o) = get_json(client, &format!("https://collectionapi.metmuseum.org/public/collection/v1/objects/{id}")).await else { continue };
        let pic = s(&o, &["primaryImageSmall"]);
        let link = s(&o, &["objectURL"]);
        if !pic.starts_with("https://") || !link.starts_with("https://") { continue; }
        let by = [s(&o, &["artistDisplayName"]), s(&o, &["objectDate"])].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(", ");
        return Some(json!({ "kind": "met", "source": "The Met · Open Access", "title": s(&o, &["title"]), "text": by, "image": pic, "url": link }));
    }
    None
}

/// Today's places: `date` is the person's own day, "YYYY-MM-DD".
#[tauri::command]
pub async fn good_web(state: tauri::State<'_, crate::Shared>, date: String) -> Result<Vec<Value>, String> {
    let p: Vec<&str> = date.split('-').collect();
    let (Some(y), Some(m), Some(d)) = (p.first().and_then(|x| x.parse::<i32>().ok()), p.get(1).and_then(|x| x.parse::<u32>().ok()), p.get(2).and_then(|x| x.parse::<u32>().ok())) else {
        return Err("That isn't a date.".into());
    };
    let client = state.client.clone();
    let day = (y as i64) * 400 + (m as i64) * 31 + d as i64;
    let (w, n, a) = tokio::join!(wikipedia(&client, y, m, d), apod(&client), met(&client, day));
    let mut out = vec![];
    if let Some(n) = n { out.push(n); }
    out.extend(w);
    if let Some(a) = a { out.push(a); }
    Ok(out)
}
