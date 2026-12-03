//! Books you bring: EPUB and PDF files you already own (bought from a DRM-free shop, or your own).
//! An EPUB is turned into one page of sections, the same shape as a Standard Ebooks book, so it reads in
//! the same page-turning reader. A PDF is kept as it is and drawn page by page on the page (pdf.js).
//! Nothing here talks to the network.

use regex::Regex;
use std::collections::HashMap;
use std::io::{Cursor, Read};
use std::sync::OnceLock;

/// What kind of book file this is, by its first bytes
pub fn kind_of(bytes: &[u8]) -> Option<&'static str> {
    let head = &bytes[..bytes.len().min(1024)];
    if head.windows(5).any(|w| w == b"%PDF-") {
        Some("pdf")
    } else if bytes.starts_with(b"PK\x03\x04") {
        Some("epub")
    } else {
        None
    }
}

/// The book's id: the start of a hash of its bytes, so the same file added twice is one book
pub fn id_of(bytes: &[u8]) -> String {
    use sha1::{Digest, Sha1};
    let mut h = Sha1::new();
    h.update(bytes);
    h.finalize().iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// A book id as made above: 16 lowercase hex characters
pub fn safe_id(id: &str) -> bool {
    id.len() == 16 && id.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
}

#[derive(Debug)]
pub struct Epub {
    pub title: String,
    pub author: String,
    /// `<main>` holding one `<section>` per part of the book, pictures inside as data: addresses
    pub html: String,
    /// the cover picture as a data: address
    pub cover: Option<String>,
}

fn re(cell: &'static OnceLock<Regex>, pat: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pat).unwrap())
}

/// The attributes of one tag, names lowercased (`opf:role` → `opf:role`)
fn attrs(tag: &str) -> HashMap<String, String> {
    static A: OnceLock<Regex> = OnceLock::new();
    re(&A, r#"([A-Za-z_:][-A-Za-z0-9_:.]*)\s*=\s*(?:"([^"]*)"|'([^']*)')"#)
        .captures_iter(tag)
        .map(|c| (c[1].to_ascii_lowercase(), c.get(2).or(c.get(3)).map(|m| m.as_str()).unwrap_or("").to_string()))
        .collect()
}

fn unescape(s: &str) -> String {
    html_escape::decode_html_entities(s).to_string()
}

fn strip_tags(s: &str) -> String {
    static T: OnceLock<Regex> = OnceLock::new();
    let t = re(&T, r"(?s)<[^>]*>").replace_all(s, " ");
    unescape(&t.split_whitespace().collect::<Vec<_>>().join(" "))
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `href` from a file at `base` (a path inside the zip) → the path inside the zip, and the #part after it
fn resolve(base: &str, href: &str) -> (String, String) {
    let (path, frag) = match href.split_once('#') {
        Some((p, f)) => (p, f.to_string()),
        None => (href, String::new()),
    };
    let path = percent_decode(path.split('?').next().unwrap_or(""));
    if path.is_empty() {
        return (base.to_string(), frag);
    }
    let mut parts: Vec<&str> = if path.starts_with('/') { vec![] } else { base.split('/').collect() };
    if !path.starts_with('/') {
        parts.pop(); // the file name of the base
    }
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    (parts.join("/"), frag)
}

fn mime_by_ext(path: &str) -> &'static str {
    let p = path.to_ascii_lowercase();
    if p.ends_with(".png") {
        "image/png"
    } else if p.ends_with(".gif") {
        "image/gif"
    } else if p.ends_with(".svg") {
        "image/svg+xml"
    } else if p.ends_with(".webp") {
        "image/webp"
    } else {
        "image/jpeg"
    }
}

struct Zip<'a> {
    z: zip::ZipArchive<Cursor<&'a [u8]>>,
}

impl<'a> Zip<'a> {
    fn read(&mut self, name: &str) -> Option<Vec<u8>> {
        let mut f = self.z.by_name(name).ok()?;
        if f.size() > 200 * 1024 * 1024 {
            return None;
        }
        let mut v = Vec::with_capacity(f.size() as usize);
        f.read_to_end(&mut v).ok()?;
        Some(v)
    }
    fn text(&mut self, name: &str) -> Option<String> {
        self.read(name).map(|b| String::from_utf8_lossy(&b).into_owned())
    }
}

/// Turn an EPUB into one page of sections. Fails kindly on locked (DRM) books and on files that aren't books.
pub fn epub(bytes: &[u8]) -> Result<Epub, String> {
    use base64::Engine;
    let not_book = || "That file doesn’t look like an EPUB book.".to_string();
    let mut z = Zip { z: zip::ZipArchive::new(Cursor::new(bytes)).map_err(|_| not_book())? };

    // Locked books: Adobe's or Apple's DRM leaves these behind. (Font scrambling alone is fine.)
    let locked = z.read("META-INF/rights.xml").is_some()
        || z.read("META-INF/sinf.xml").is_some()
        || z.text("META-INF/encryption.xml").is_some_and(|e| {
            static C: OnceLock<Regex> = OnceLock::new();
            re(&C, r#"(?i)CipherReference[^>]*URI\s*=\s*["']([^"']+)["']"#)
                .captures_iter(&e)
                .any(|c| !Regex::new(r"(?i)\.(otf|ttf|woff2?)$").unwrap().is_match(&c[1]))
        });
    if locked {
        return Err("This book is locked with DRM, so only the app of the store that sold it can open it. Books from DRM-free shops open here.".into());
    }

    let container = z.text("META-INF/container.xml").ok_or_else(not_book)?;
    static FP: OnceLock<Regex> = OnceLock::new();
    let opf_path = re(&FP, r#"full-path\s*=\s*["']([^"']+)["']"#).captures(&container).map(|c| percent_decode(&c[1])).ok_or_else(not_book)?;
    let opf = z.text(&opf_path).ok_or_else(not_book)?;

    // metadata
    let dc = |name: &str| -> String {
        Regex::new(&format!(r"(?is)<dc:{name}\b[^>]*>(.*?)</dc:{name}>")).unwrap().captures(&opf).map(|c| strip_tags(&c[1])).unwrap_or_default()
    };
    let title = dc("title");
    let author = dc("creator");

    // manifest: id → (path, media type, properties)
    static ITEM: OnceLock<Regex> = OnceLock::new();
    let mut items: HashMap<String, (String, String, String)> = HashMap::new();
    for c in re(&ITEM, r"(?is)<(?:\w+:)?item\b([^>]*)>").captures_iter(&opf) {
        let a = attrs(&c[1]);
        if let (Some(id), Some(href)) = (a.get("id"), a.get("href")) {
            let (path, _) = resolve(&opf_path, &unescape(href));
            items.insert(id.clone(), (path, a.get("media-type").cloned().unwrap_or_default(), a.get("properties").cloned().unwrap_or_default()));
        }
    }
    let is_image = |path: &str| items.values().any(|(p, m, _)| p == path && m.starts_with("image/"));

    // spine: the reading order
    static REF: OnceLock<Regex> = OnceLock::new();
    let spine: Vec<String> = re(&REF, r"(?is)<(?:\w+:)?itemref\b([^>]*)>")
        .captures_iter(&opf)
        .filter_map(|c| attrs(&c[1]).get("idref").cloned())
        .filter_map(|id| items.get(&id).map(|(p, _, _)| p.clone()))
        .collect();
    if spine.is_empty() {
        return Err(not_book());
    }
    let index_of: HashMap<&str, usize> = spine.iter().enumerate().map(|(i, p)| (p.as_str(), i)).collect();

    // names of the parts, from the book's own table of contents (EPUB 3 nav, else EPUB 2 NCX)
    let mut names: HashMap<String, String> = HashMap::new();
    if let Some((nav, _, _)) = items.values().find(|(_, _, pr)| pr.split_whitespace().any(|x| x == "nav")) {
        let nav = nav.clone();
        if let Some(doc) = z.text(&nav) {
            static NA: OnceLock<Regex> = OnceLock::new();
            for c in re(&NA, r#"(?is)<a\b([^>]*)>(.*?)</a>"#).captures_iter(&doc) {
                if let Some(h) = attrs(&c[1]).get("href") {
                    let (p, _) = resolve(&nav, &unescape(h));
                    let label = strip_tags(&c[2]);
                    if !label.is_empty() {
                        names.entry(p).or_insert(label);
                    }
                }
            }
        }
    }
    if names.is_empty() {
        if let Some((ncx, _, _)) = items.values().find(|(_, m, _)| m == "application/x-dtbncx+xml") {
            let ncx = ncx.clone();
            if let Some(doc) = z.text(&ncx) {
                static NP: OnceLock<Regex> = OnceLock::new();
                for c in re(&NP, r#"(?is)<navLabel>\s*<text>(.*?)</text>\s*</navLabel>\s*<content\b([^>]*)>"#).captures_iter(&doc) {
                    if let Some(src) = attrs(&c[2]).get("src") {
                        let (p, _) = resolve(&ncx, &unescape(src));
                        let label = strip_tags(&c[1]);
                        if !label.is_empty() {
                            names.entry(p).or_insert(label);
                        }
                    }
                }
            }
        }
    }

    // the cover picture
    let cover_path = items
        .values()
        .find(|(_, m, pr)| m.starts_with("image/") && pr.split_whitespace().any(|x| x == "cover-image"))
        .map(|(p, _, _)| p.clone())
        .or_else(|| {
            static CM: OnceLock<Regex> = OnceLock::new();
            re(&CM, r"(?is)<meta\b([^>]*)>").captures_iter(&opf).find_map(|c| {
                let a = attrs(&c[1]);
                (a.get("name").map(|n| n == "cover").unwrap_or(false)).then(|| a.get("content").and_then(|id| items.get(id)).map(|(p, _, _)| p.clone())).flatten()
            })
        })
        .or_else(|| items.iter().find(|(id, (p, m, _))| m.starts_with("image/") && (id.to_lowercase().contains("cover") || p.to_lowercase().contains("cover"))).map(|(_, (p, _, _))| p.clone()));

    let mut pics: HashMap<String, String> = HashMap::new();
    let mut picture = |z: &mut Zip, path: &str| -> Option<String> {
        if let Some(d) = pics.get(path) {
            return Some(d.clone());
        }
        let b = z.read(path)?;
        let d = format!("data:{};base64,{}", mime_by_ext(path), base64::engine::general_purpose::STANDARD.encode(b));
        pics.insert(path.to_string(), d.clone());
        Some(d)
    };
    let cover = cover_path.as_deref().and_then(|p| picture(&mut z, p));

    static BODY: OnceLock<Regex> = OnceLock::new();
    static JUNK: OnceLock<Regex> = OnceLock::new();
    static LINK: OnceLock<Regex> = OnceLock::new();
    let mut out = String::from("<!doctype html><html><body><main>");
    for (i, path) in spine.iter().enumerate() {
        let Some(doc) = z.text(path) else { continue };
        let inner = re(&BODY, r"(?is)<body\b[^>]*>(.*)</body>").captures(&doc).map(|c| c[1].to_string()).unwrap_or(doc.clone());
        let inner = re(&JUNK, r"(?is)<(script|style)\b.*?</(script|style)>").replace_all(&inner, "");
        let inner = re(&LINK, r#"(?i)\b(src|href|xlink:href)\s*=\s*(?:"([^"]*)"|'([^']*)')"#).replace_all(&inner, |c: &regex::Captures| {
            let attr = &c[1];
            let raw = unescape(c.get(2).or(c.get(3)).map(|m| m.as_str()).unwrap_or(""));
            let lower = raw.to_ascii_lowercase();
            let keep = |v: &str| format!("{attr}=\"{}\"", html_escape::encode_double_quoted_attribute(v));
            if lower.starts_with("http:") || lower.starts_with("https:") || lower.starts_with("mailto:") {
                return keep(&raw);
            }
            if lower.starts_with("data:") {
                return keep(&raw);
            }
            // ids are made unique to their part (rr3-note1), since two parts of a book often reuse the same ones
            if let Some(f) = raw.strip_prefix('#') {
                return keep(&format!("#rr{i}-{f}"));
            }
            if lower.contains(':') {
                return format!("{attr}=\"#\""); // javascript: and friends
            }
            let (p, frag) = resolve(path, &raw);
            if attr != "href" || is_image(&p) {
                if let Some(d) = picture(&mut z, &p) {
                    return format!("{attr}=\"{d}\"");
                }
                return format!("{attr}=\"\"");
            }
            match index_of.get(p.as_str()) {
                Some(n) if !frag.is_empty() => keep(&format!("#rr{n}-{frag}")),
                Some(n) => keep(&format!("#rr-{n}")),
                None => format!("{attr}=\"#\""),
            }
        });
        static IDS: OnceLock<Regex> = OnceLock::new();
        let inner = re(&IDS, r#"(\s)id\s*=\s*(?:"([^"]*)"|'([^']*)')"#).replace_all(&inner, |c: &regex::Captures| {
            format!("{}id=\"rr{i}-{}\"", &c[1], c.get(2).or(c.get(3)).map(|m| m.as_str()).unwrap_or(""))
        });
        let mut name = names.get(path).cloned().unwrap_or_default();
        if name.is_empty() && i == 0 && strip_tags(&inner).is_empty() && (inner.contains("<img") || inner.contains("<image")) {
            name = "Cover".into();
        }
        out.push_str(&format!(
            "<section id=\"rr-{i}\" data-title=\"{}\">{inner}</section>",
            html_escape::encode_double_quoted_attribute(&name)
        ));
    }
    out.push_str("</main></body></html>");
    if !out.contains("<section") {
        return Err(not_book());
    }
    Ok(Epub { title, author, html: out, cover })
}

/// A PDF's title and author, when they're written plainly in the file (often they're not)
pub fn pdf_info(bytes: &[u8]) -> (String, String) {
    let text = String::from_utf8_lossy(&bytes[bytes.len().saturating_sub(256 * 1024)..]).into_owned();
    let get = |k: &str| {
        Regex::new(&format!(r"/{k}\s*\(((?:[^()\\]|\\.){{1,300}})\)"))
            .unwrap()
            .captures(&text)
            .map(|c| c[1].replace("\\(", "(").replace("\\)", ")").replace("\\\\", "\\"))
            .filter(|s| s.chars().all(|c| !c.is_control()) && !s.trim().is_empty())
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    };
    (get("Title"), get("Author"))
}

/// A nicer title from a file name: "the_great_book-v2.pdf" → "the great book v2"
pub fn title_from_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let base = base.rsplit_once('.').map(|(b, _)| b).unwrap_or(base);
    let t: String = base.chars().map(|c| if c == '_' || c == '-' { ' ' } else { c }).collect();
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.is_empty() { "Untitled".into() } else { t }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn make_epub(extra: &[(&str, &str)]) -> Vec<u8> {
        let mut buf = Cursor::new(Vec::new());
        {
            let mut w = zip::ZipWriter::new(&mut buf);
            let o = zip::write::SimpleFileOptions::default();
            let mut put = |n: &str, s: &str| {
                w.start_file(n, o).unwrap();
                w.write_all(s.as_bytes()).unwrap();
            };
            put("mimetype", "application/epub+zip");
            put("META-INF/container.xml", r#"<container><rootfiles><rootfile full-path="OEBPS/content.opf"/></rootfiles></container>"#);
            put("OEBPS/content.opf", r#"<package><metadata><dc:title>A Small &amp; Good Book</dc:title><dc:creator opf:role="aut">Jo Writer</dc:creator><meta name="cover" content="cov"/></metadata>
                <manifest><item id="cov" href="images/cover.jpg" media-type="image/jpeg"/><item id="c1" href="text/ch%201.xhtml" media-type="application/xhtml+xml"/><item id="c2" href="text/ch2.xhtml" media-type="application/xhtml+xml"/>
                <item id="nav" href="nav.xhtml" properties="nav" media-type="application/xhtml+xml"/></manifest>
                <spine><itemref idref="c1"/><itemref idref="c2"/></spine></package>"#);
            put("OEBPS/nav.xhtml", r#"<nav epub:type="toc"><ol><li><a href="text/ch%201.xhtml">One</a></li><li><a href="text/ch2.xhtml#top">Two <b>bold</b></a></li></ol></nav>"#);
            put("OEBPS/text/ch 1.xhtml", r#"<html><head><style>p{}</style></head><body><p>Hello <a href="ch2.xhtml#n1">note</a> <a href="javascript:alert(1)">x</a></p><img src="../images/cover.jpg"/></body></html>"#);
            put("OEBPS/text/ch2.xhtml", r#"<html><body><p id="n1">The note. <a href="ch%201.xhtml">back</a></p><script>bad()</script></body></html>"#);
            put("OEBPS/images/cover.jpg", "JPEGDATA");
            for (n, s) in extra {
                put(n, s);
            }
            w.finish().unwrap();
        }
        buf.into_inner()
    }

    #[test]
    fn reads_an_epub() {
        let b = make_epub(&[]);
        assert_eq!(kind_of(&b), Some("epub"));
        let e = epub(&b).unwrap();
        assert_eq!(e.title, "A Small & Good Book");
        assert_eq!(e.author, "Jo Writer");
        assert!(e.cover.as_deref().unwrap().starts_with("data:image/jpeg;base64,"));
        assert!(e.html.contains(r#"<section id="rr-0" data-title="One">"#), "{}", e.html);
        assert!(e.html.contains(r#"data-title="Two bold""#));
        assert!(e.html.contains(r##"href="#rr1-n1""##));
        assert!(e.html.contains(r#"<p id="rr1-n1">"#));
        assert!(e.html.contains(r##"href="#rr-0""##));
        assert!(e.html.contains(r#"src="data:image/jpeg;base64,"#));
        assert!(!e.html.contains("javascript:"));
        assert!(!e.html.contains("bad()"));
        assert!(!e.html.contains("<style"));
    }

    #[test]
    fn refuses_locked_books() {
        let b = make_epub(&[("META-INF/encryption.xml", r#"<encryption><EncryptedData><CipherData><CipherReference URI="OEBPS/text/ch2.xhtml"/></CipherData></EncryptedData></encryption>"#)]);
        assert!(epub(&b).unwrap_err().contains("DRM"));
        // scrambled fonts alone are fine
        let b = make_epub(&[("META-INF/encryption.xml", r#"<encryption><CipherReference URI="OEBPS/fonts/a.otf"/></encryption>"#)]);
        assert!(epub(&b).is_ok());
    }

    #[test]
    fn pdf_bits() {
        let pdf = b"%PDF-1.7\n1 0 obj << /Title (My \\(Big\\) Book) /Author (Ann) >> endobj";
        assert_eq!(kind_of(pdf), Some("pdf"));
        assert_eq!(pdf_info(pdf), ("My (Big) Book".to_string(), "Ann".to_string()));
        assert_eq!(title_from_name("the_great_book-v2.pdf"), "the great book v2");
        assert!(safe_id(&id_of(pdf)));
        assert_eq!(kind_of(b"hello"), None);
    }
}

