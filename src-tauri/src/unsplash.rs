//! Free photos from Unsplash for a note's featured image (David, Dec 18: "I can easily add a featured image to a
//! blog post on the blog using unsplash. Is there something similar I can use for posting notes from the app?").
//!
//! - Search runs on Unsplash's API with the app's own key (UNSPLASH_KEY, from the build); nobody signs in.
//! - Unsplash's rules (help.unsplash.com/api-guidelines): the picker shows Unsplash's own picture addresses
//!   (hotlinked), picking a photo tells Unsplash (its download_location), and the post credits the photographer
//!   and Unsplash with links back (utm_source = the app). Like Unsplash's own WordPress plugin, the picked photo is
//!   then copied to your site's Media Library, because a featured image has to live there.

use crate::social::client;
use serde_json::{json, Value};
use std::time::Duration;

const API: &str = "https://api.unsplash.com";
const UTM: &str = "utm_source=the_reading_room&utm_medium=referral";

fn app_key() -> Result<&'static str, String> {
    let k = option_env!("UNSPLASH_KEY").unwrap_or("").trim();
    if k.is_empty() {
        return Err("This version of the app can't search Unsplash yet.".into());
    }
    Ok(k)
}

fn st(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").to_string()
}

/// A link back to Unsplash, with the app named as Unsplash asks.
fn with_utm(url: &str) -> String {
    if url.is_empty() { return String::new(); }
    format!("{url}{}{UTM}", if url.contains('?') { '&' } else { '?' })
}

fn photo(p: &Value) -> Value {
    let raw = st(&p["urls"], "raw");
    let sep = if raw.contains('?') { '&' } else { '?' };
    let user = &p["user"];
    let alt = [st(p, "alt_description"), st(p, "description")].into_iter().find(|s| !s.trim().is_empty()).unwrap_or_default();
    json!({
        "id": st(p, "id"),
        "thumb": st(&p["urls"], "small"),
        // big enough for a featured image, as a JPEG (Unsplash resizes it on its side)
        "full": if raw.is_empty() { st(&p["urls"], "regular") } else { format!("{raw}{sep}w=2000&fm=jpg&q=82&fit=max") },
        "color": st(p, "color"),
        "width": p["width"].as_i64().unwrap_or(0), "height": p["height"].as_i64().unwrap_or(0),
        "alt": alt.trim(),
        "by": st(user, "name"),
        "by_url": with_utm(&st(&user["links"], "html")),
        "link": with_utm(&st(&p["links"], "html")),
        "dl": st(&p["links"], "download_location"),
    })
}

/// Search Unsplash's free photos (an empty search shows Unsplash's latest editorial picks). `orientation` is
/// landscape, portrait or squarish.
#[tauri::command]
pub async fn unsplash_search(query: String, orientation: Option<String>, page: Option<u32>) -> Result<Value, String> {
    let key = app_key()?;
    let q = query.trim();
    let page = page.unwrap_or(1).clamp(1, 50).to_string();
    let orient = orientation.filter(|o| matches!(o.as_str(), "landscape" | "portrait" | "squarish"));
    let mut params: Vec<(&str, String)> = vec![("per_page", "24".into()), ("page", page)];
    let path = if q.is_empty() { "/photos" } else {
        params.push(("query", q.to_string()));
        params.push(("content_filter", "high".into()));
        if let Some(o) = &orient { params.push(("orientation", o.clone())); }
        "/search/photos"
    };
    let resp = client().get(format!("{API}{path}")).query(&params)
        .header("Authorization", format!("Client-ID {key}")).header("Accept-Version", "v1")
        .timeout(Duration::from_secs(20)).send().await
        .map_err(|_| "Couldn't reach Unsplash. Check your connection.".to_string())?;
    match resp.status().as_u16() {
        200 => {}
        401 | 403 => return Err("Unsplash is busy right now. Try again in a little while.".into()),
        _ => return Err("Couldn't search Unsplash right now.".into()),
    }
    let v: Value = resp.json().await.map_err(|_| "Couldn't read Unsplash's answer.".to_string())?;
    let (list, pages) = if v.is_array() { (v.as_array().cloned().unwrap_or_default(), 50) } else {
        (v["results"].as_array().cloned().unwrap_or_default(), v["total_pages"].as_i64().unwrap_or(1))
    };
    Ok(json!({ "photos": list.iter().map(photo).collect::<Vec<_>>(), "pages": pages }))
}

/// The photo you picked, as a data address for the note (like a Flickr or device photo), after telling Unsplash
/// it was used (their download_location, which Unsplash requires).
#[tauri::command]
pub async fn unsplash_pick(url: String, dl: String) -> Result<String, String> {
    use base64::Engine;
    let key = app_key()?;
    let pic = url::Url::parse(&url).map_err(|_| "That isn't an Unsplash photo.".to_string())?;
    if pic.scheme() != "https" || pic.host_str() != Some("images.unsplash.com") {
        return Err("That isn't an Unsplash photo.".into());
    }
    if let Ok(d) = url::Url::parse(&dl) {
        if d.scheme() == "https" && d.host_str() == Some("api.unsplash.com") {
            let _ = client().get(d).header("Authorization", format!("Client-ID {key}")).header("Accept-Version", "v1")
                .timeout(Duration::from_secs(15)).send().await;
        }
    }
    let resp = client().get(pic).timeout(Duration::from_secs(60)).send().await.map_err(|_| "Couldn't get the photo from Unsplash.".to_string())?;
    if !resp.status().is_success() {
        return Err("Couldn't get the photo from Unsplash.".into());
    }
    let bytes = resp.bytes().await.map_err(|_| "Couldn't get the photo from Unsplash.".to_string())?;
    Ok(format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(&bytes)))
}

/// "Photo by <name> on Unsplash", with links, for the featured image's caption.
pub fn credit_html(c: &Value) -> Option<String> {
    let by = st(c, "by");
    if by.trim().is_empty() { return None; }
    let a = |href: &str, text: &str| if href.starts_with("https://") {
        format!("<a href=\"{}\">{}</a>", html_escape::encode_double_quoted_attribute(href), html_escape::encode_text(text))
    } else { html_escape::encode_text(text).to_string() };
    Some(format!("Photo by {} on {}", a(&st(c, "by_url"), by.trim()), a(&st(c, "link"), "Unsplash")))
}

/// The photo's own address on Unsplash's picture server, to hotlink in a post (only images.unsplash.com).
pub fn hotlink(c: &Value) -> Option<String> {
    let src = st(c, "src");
    let u = url::Url::parse(&src).ok()?;
    (u.scheme() == "https" && u.host_str() == Some("images.unsplash.com")).then_some(src)
}

/// The same credit as plain words, for sites that take only text (Micropub, Tumblr).
pub fn credit_text(c: &Value) -> Option<String> {
    let by = st(c, "by");
    if by.trim().is_empty() { return None; }
    let link = st(c, "link");
    Some(if link.is_empty() { format!("Photo by {} on Unsplash", by.trim()) } else { format!("Photo by {} on Unsplash: {link}", by.trim()) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credit_links_back_with_the_app_named() {
        let p = photo(&json!({ "id": "x1", "urls": { "raw": "https://images.unsplash.com/photo-1?ixid=a", "small": "https://images.unsplash.com/photo-1?w=400" },
            "user": { "name": "Ana <B>", "links": { "html": "https://unsplash.com/@ana" } }, "links": { "html": "https://unsplash.com/photos/x1", "download_location": "https://api.unsplash.com/photos/x1/download?ixid=a" },
            "alt_description": "snow on a fence" }));
        assert_eq!(st(&p, "full"), "https://images.unsplash.com/photo-1?ixid=a&w=2000&fm=jpg&q=82&fit=max");
        assert_eq!(st(&p, "by_url"), "https://unsplash.com/@ana?utm_source=the_reading_room&utm_medium=referral");
        let c = credit_html(&p).unwrap();
        assert!(c.starts_with("Photo by <a href=\"https://unsplash.com/@ana?utm_source=the_reading_room&amp;utm_medium=referral\">Ana &lt;B&gt;</a> on <a href="));
        assert_eq!(credit_text(&json!({ "by": "Ana" })).unwrap(), "Photo by Ana on Unsplash");
        assert!(credit_html(&json!({ "by": " " })).is_none());
        assert_eq!(hotlink(&json!({ "src": "https://images.unsplash.com/photo-1?w=1600" })).as_deref(), Some("https://images.unsplash.com/photo-1?w=1600"));
        assert!(hotlink(&json!({ "src": "https://evil.example/x.jpg" })).is_none());
    }
}
