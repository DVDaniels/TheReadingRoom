// Free scanned books from the Library of Congress (loc.gov's "Selected Digitized Books", all out of copyright).
// Searched only when you ask; a scan is downloaded once, from tile.loc.gov, when you open it.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Scans run from 5 MB to about 200 MB; the biggest the Books tab keeps is 400 MB
const MOST: u64 = 400 * 1024 * 1024;
/// Raised to stop the download that's running
static RUN: AtomicU64 = AtomicU64::new(0);

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct LocBook {
    pub slug: String,
    pub title: String,
    pub author: String,
    pub year: String,
    pub published: String,
    pub pages: u32,
    pub cover: String,
    pub pdf: String,
    pub url: String,
}

#[derive(Serialize)]
pub struct Found {
    pub total: u64,
    pub more: bool,
    pub books: Vec<LocBook>,
}

/// A scan's own name on the shelf: always the same for the same scan, on every device
pub fn slug_of(pdf: &str) -> String {
    format!("local/{}", crate::mybooks::id_of(pdf.as_bytes()))
}

/// Only the Library's own file server, only a PDF
pub fn scan_address(u: &str) -> Option<url::Url> {
    let u = url::Url::parse(u).ok()?;
    (u.scheme() == "https" && u.host_str() == Some("tile.loc.gov") && u.port().is_none() && u.path().to_ascii_lowercase().ends_with(".pdf")).then_some(u)
}

/// "Thoreau, Henry David, 1817-1862." → "Henry David Thoreau"
pub fn author_name(raw: &str) -> String {
    let mut s = String::new();
    let mut depth = 0;
    for c in raw.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth = (depth - 1).max(0),
            _ if depth == 0 => s.push(c),
            _ => {}
        }
    }
    let s = s.replace("[from old catalog]", "");
    let s = s.split("http").next().unwrap_or("").replace(['[', ']'], "");
    let parts: Vec<&str> = s.split(',').map(str::trim).filter(|p| !p.is_empty()).collect();
    let tidy = |p: &str| {
        let p = p.trim().trim_end_matches([';', ':']);
        // keep the full stop of an initial ("F. B."), drop the one that ends the line
        let last = p.trim_end_matches('.').rsplit([' ', '.']).next().unwrap_or("");
        if p.ends_with('.') && last.chars().count() > 2 { p.trim_end_matches('.').to_string() } else { p.to_string() }
    };
    let Some(first) = parts.first() else { return String::new() };
    match parts.get(1) {
        Some(given) if !given.contains(|c: char| c.is_ascii_digit()) && !is_role(given) => format!("{} {}", tidy(given), tidy(first)).trim().to_string(),
        _ => tidy(first),
    }
}

fn is_role(p: &str) -> bool {
    let p = p.trim_end_matches('.').to_ascii_lowercase();
    ["ed", "editor", "tr", "translator", "comp", "compiler", "author", "joint author", "former owner", "printer", "publisher", "illustrator"].contains(&p.as_str())
}

/// "xii, 319 p., [33] leaves of plates" → 319
pub fn page_count(medium: &str) -> u32 {
    let b: Vec<char> = medium.chars().collect();
    let (mut best, mut i) = (0u32, 0);
    while i < b.len() {
        if !b[i].is_ascii_digit() { i += 1; continue; }
        let start = i;
        while i < b.len() && b[i].is_ascii_digit() { i += 1; }
        let n: u32 = b[start..i].iter().collect::<String>().parse().unwrap_or(0);
        // the number counts pages when "p." or "pages" comes before the next comma-separated run ends ("213, [1] p.")
        let rest: String = b[i..].iter().take(14).collect::<String>();
        let after = rest.trim_start_matches([']', ',', ' ', '[']).trim_start_matches(|c: char| c.is_ascii_digit()).trim_start_matches([']', ' ']);
        let is_p = after.starts_with('p') && !after.starts_with("pl") && !after.starts_with("po") && !after.starts_with("p. l") && !after.starts_with("p.l");
        if is_p && n > best && n < 10_000 { best = n; }
    }
    best
}

fn clean_title(t: &str) -> String {
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    let t = t.trim_end_matches([' ', ',', ';', ':', '/', '.', '=']).to_string();
    let t = t.replace(" : ", ": ").replace(" ; ", "; ");
    if t.chars().count() > 160 { format!("{}…", t.chars().take(157).collect::<String>().trim_end()) } else { t }
}

fn texts(v: &Value) -> Vec<&str> {
    match v {
        Value::String(s) => vec![s.as_str()],
        Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
        _ => vec![],
    }
}

/// The books in an answer from loc.gov. One with several volumes comes back as one book per volume.
pub fn parse(v: &Value) -> Found {
    let mut books: Vec<LocBook> = Vec::new();
    for r in v["results"].as_array().into_iter().flatten() {
        if r["access_restricted"].as_bool() == Some(true) { continue; }
        let item = &r["item"];
        let title = clean_title(r["title"].as_str().unwrap_or(""));
        let url = r["id"].as_str().unwrap_or("").replacen("http://", "https://", 1);
        if title.is_empty() || !url.starts_with("https://www.loc.gov/") { continue; }
        let names = { let n = texts(&item["contributors"]); if n.is_empty() { texts(&r["contributor"]) } else { n } };
        let author = names.iter().find(|n| !n.contains("(Library of Congress)")).map(|n| author_name(n)).unwrap_or_default();
        let year: String = r["date"].as_str().unwrap_or("").chars().take(4).filter(char::is_ascii_digit).collect();
        let published = texts(&item["created_published"]).first().map(|p| p.trim().trim_end_matches('.').replace(" : ", ": ").replace(" ; ", "; ")).unwrap_or_default();
        let pages = texts(&item["medium"]).iter().map(|m| page_count(m)).max().unwrap_or(0);
        let scans: Vec<(&str, &str)> = r["resources"].as_array().into_iter().flatten()
            .filter_map(|x| x["pdf"].as_str().filter(|p| scan_address(p).is_some()).map(|p| (p, x["image"].as_str().unwrap_or("")))).take(12).collect();
        let fallback = texts(&r["image_url"]).first().copied().unwrap_or("").split('#').next().unwrap_or("").to_string();
        for (i, (pdf, image)) in scans.iter().enumerate() {
            let slug = slug_of(pdf);
            if books.iter().any(|b| b.slug == slug) { continue; }
            let cover = if image.starts_with("https://tile.loc.gov/") { image.to_string() } else if fallback.starts_with("https://tile.loc.gov/") { fallback.clone() } else { String::new() };
            books.push(LocBook {
                slug,
                title: if scans.len() > 1 { format!("{title} (volume {} of {})", i + 1, scans.len()) } else { title.clone() },
                author: author.clone(), year: year.clone(), published: published.clone(),
                pages: if scans.len() > 1 { 0 } else { pages },
                cover, pdf: pdf.to_string(), url: url.clone(),
            });
        }
    }
    Found { total: v["pagination"]["of"].as_u64().unwrap_or(books.len() as u64), more: v["pagination"]["next"].is_string(), books }
}

/// loc.gov blocks an app for an hour past 20 searches a minute, so the page asks only when you press Return
pub async fn search(client: &reqwest::Client, q: &str, page: u32) -> Result<Found, String> {
    let q = q.trim();
    if q.chars().count() < 2 { return Err("Type a few letters to search for.".into()); }
    let sp = page.clamp(1, 50).to_string();
    let u = url::Url::parse_with_params("https://www.loc.gov/collections/selected-digitized-books/", &[
        ("fo", "json"), ("at", "results,pagination"), ("c", "24"), ("sp", sp.as_str()),
        ("fa", "online-format:pdf|access-restricted:false"), ("q", q),
    ]).map_err(|_| "Couldn’t search for that.".to_string())?;
    // A search there can take over half a minute
    let r = client.get(u).header("Accept", "application/json").timeout(Duration::from_secs(75)).send().await
        .map_err(|e| if e.is_timeout() { "The Library of Congress took too long to answer. Try again in a minute." } else { "Couldn’t reach the Library of Congress. Check your connection and try again." }.to_string())?;
    match r.status().as_u16() {
        200 => {}
        429 | 403 => return Err("The Library of Congress is asking for a pause between searches. Try again in an hour.".into()),
        s => return Err(format!("The Library of Congress answered with error {s}. Try again in a little while.")),
    }
    let v: Value = r.json().await.map_err(|_| "The Library of Congress’s answer didn’t come through. Try again in a little while.".to_string())?;
    Ok(parse(&v))
}

/// How big a scan is, in bytes, without downloading it
pub async fn size(client: &reqwest::Client, pdf: &str) -> Option<u64> {
    let r = client.get(scan_address(pdf)?).header("Range", "bytes=0-9").header("Accept-Encoding", "identity").send().await.ok()?;
    if let Some(n) = r.headers().get("content-range").and_then(|h| h.to_str().ok()).and_then(|h| h.rsplit('/').next()).and_then(|n| n.parse().ok()) { return Some(n); }
    r.content_length().filter(|n| *n > 1000)
}

pub fn stop() { RUN.fetch_add(1, Ordering::SeqCst); }

/// Download a scan, telling how far it is. Starting one stops the one before.
pub async fn download(client: &reqwest::Client, pdf: &str, mut tell: impl FnMut(u64, u64)) -> Result<Vec<u8>, String> {
    let run = RUN.fetch_add(1, Ordering::SeqCst) + 1;
    let u = scan_address(pdf).ok_or("That book can’t be found.")?;
    let cut = || "The download stopped partway. Check your connection and try again.".to_string();
    let mut r = client.get(u).header("Accept", "application/pdf").header("Accept-Encoding", "identity").timeout(Duration::from_secs(3600)).send().await
        .map_err(|_| "Couldn’t reach the Library of Congress. Check your connection and try again.".to_string())?;
    if !r.status().is_success() { return Err(format!("The Library of Congress answered with error {}. Try again in a little while.", r.status().as_u16())); }
    let total = r.content_length().unwrap_or(0);
    if total > MOST { return Err("This scan is too big to keep (over 400 MB).".into()); }
    let mut out: Vec<u8> = Vec::with_capacity(total as usize);
    let mut told = 0u64;
    tell(0, total);
    loop {
        // a connection that goes quiet for a minute is a lost one
        let part = tokio::time::timeout(Duration::from_secs(60), r.chunk()).await.map_err(|_| cut())?.map_err(|_| cut())?;
        if RUN.load(Ordering::SeqCst) != run { return Err("stopped".into()); }
        let Some(part) = part else { break };
        if (out.len() + part.len()) as u64 > MOST { return Err("This scan is too big to keep (over 400 MB).".into()); }
        out.extend_from_slice(&part);
        if out.len() as u64 - told > 700_000 { told = out.len() as u64; tell(told, total); }
    }
    if total > 0 && (out.len() as u64) < total { return Err(cut()); }
    if crate::mybooks::kind_of(&out) != Some("pdf") { return Err("The scan didn’t download in full. Try again.".into()); }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        for (raw, want) in [
            ("Thoreau, Henry David, 1817-1862.", "Henry David Thoreau"),
            ("Sanborn, F. B. (Franklin Benjamin), 1831-1917.", "F. B. Sanborn"),
            ("[Le Brun, Jean Munroe].", "Jean Munroe Le Brun"),
            ("Root, Amos Ives, 1839-1923. [from old catalog]", "Amos Ives Root"),
            ("Kneeland, John, 1821- editor http://id.loc.gov/vocabulary/relators/edt", "John Kneeland"),
            ("Harbison, J. S. (John S.)", "J. S. Harbison"),
            ("Lyon, D. Everett.", "D. Everett Lyon"),
            ("National bee-keepers' association. [from old catalog]", "National bee-keepers' association"),
            ("Homer.", "Homer"),
            ("", ""),
        ] { assert_eq!(author_name(raw), want, "{raw}"); }
    }

    #[test]
    fn pages() {
        for (m, n) in [("xii, 319 p., [33] leaves of plates : ill. ; 22 cm.", 319), ("341 p. 17 cm.", 341), ("1 v. cm.", 0), ("4 p.l., 213, [1] p., 1 l. illus. 20 cm.", 213),
            ("4 p. l., vii-xxviii, 292 p. 18 cm.", 292), ("viii, 462 pages, [13] leaves of plates portraits 20 cm", 462), ("xxviii p. incl. pl., 2 facsim. pl. 24 cm.", 0), ("vii, 126 p. port. 20 cm.", 126)] {
            assert_eq!(page_count(m), n, "{m}");
        }
    }

    #[test]
    fn only_the_library() {
        assert!(scan_address("https://tile.loc.gov/storage-services/public/a/a.pdf").is_some());
        for u in ["http://tile.loc.gov/a.pdf", "https://tile.loc.gov.example.com/a.pdf", "https://tile.loc.gov/a.html", "https://example.com/a.pdf", "file:///a.pdf", "https://tile.loc.gov:8443/a.pdf"] {
            assert!(scan_address(u).is_none(), "{u}");
        }
    }

    #[test]
    fn answer() {
        let v: Value = serde_json::json!({ "pagination": { "of": 2, "next": null }, "results": [
            { "id": "http://www.loc.gov/item/1/", "title": "Cape Cod,", "date": "1914", "image_url": ["https://tile.loc.gov/c.jpg#h=1"],
              "item": { "contributors": ["Thoreau, Henry David, 1817-1862."], "created_published": ["Boston, 1914."], "medium": ["xi, 336 p. 20 cm."] },
              "resources": [{ "pdf": "https://tile.loc.gov/a/a.pdf" }] },
            { "id": "http://www.loc.gov/item/2/", "title": "Works", "item": {}, "resources": [{ "pdf": "https://tile.loc.gov/v1.pdf" }, { "pdf": "https://tile.loc.gov/v2.pdf" }, { "image": "x" }] },
            { "id": "http://www.loc.gov/item/3/", "title": "Kept in the building", "access_restricted": true, "resources": [{ "pdf": "https://tile.loc.gov/r.pdf" }] },
            { "id": "http://www.loc.gov/item/4/", "title": "No scan", "resources": [] } ] });
        let f = parse(&v);
        assert_eq!(f.books.len(), 3);
        let b = &f.books[0];
        assert_eq!((b.title.as_str(), b.author.as_str(), b.pages, b.cover.as_str()), ("Cape Cod", "Henry David Thoreau", 336, "https://tile.loc.gov/c.jpg"));
        assert!(crate::mybooks::safe_id(b.slug.strip_prefix("local/").unwrap()));
        assert_eq!(f.books[2].title, "Works (volume 2 of 2)");
        assert!(!f.more);
    }

    /// Real answers and a real scan: `cargo test --lib locbooks -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn for_real() {
        let c = crate::feeds::client();
        let f = search(&c, "swiss thoreau", 1).await.unwrap();
        for b in f.books.iter().take(8) { println!("{b:?}"); }
        let b = f.books.iter().find(|b| b.title.contains("Swiss Thoreau")).unwrap();
        println!("size {:?}", size(&c, &b.pdf).await);
        let mut n = 0;
        let got = download(&c, &b.pdf, |_, _| n += 1).await.unwrap();
        println!("{} bytes, told {n} times", got.len());
        assert!(got.len() > 1_000_000);
    }
}
