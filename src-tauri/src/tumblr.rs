//! Tumblr as a home for Writing (The Reading Room Plus), and as a place to copy posts to.
//!
//! - Connect: Tumblr's own sign-in page opens in your browser; you sign in there and approve the app. Tumblr then
//!   sends you to readingroomapp.com/connect/tumblr/, which shows a code to copy back into the app (the page only
//!   shows the code; it keeps nothing). The app trades the code for a sign-in that is kept in the Keychain, like
//!   the other accounts, and renews it by itself.
//! - When Tumblr is your home (no WordPress or Micropub site connected), Writing's commands (site_note, site_post, site_posts…)
//!   come here: Notes, Posts and Weeknotes become text posts on your Tumblr blog, drafts go to Tumblr's drafts,
//!   and "notes" and "weeknotes" are tags, standing in for WordPress's categories.
//! - Your Tumblr: followers and the notes (likes and reblogs) on your recent posts. Tumblr doesn't give apps
//!   visits or search numbers.
//!
//! Tumblr's post ids are too big for the app's interface to hold exactly (JavaScript numbers), so each one gets a
//! small number of its own here, remembered with the sign-in.

use crate::social::{call, client, explain, photo_bytes, secret_delete, secret_get, secret_set, social_accounts, st, with_json, Accounts, CardPicture, SiteNote};
use serde_json::{json, Value};
use std::sync::OnceLock;
use std::time::Duration;
use tokio::sync::Mutex;

const API: &str = "https://api.tumblr.com/v2";
const REDIRECT: &str = "https://readingroomapp.com/connect/tumblr/";
const SCOPES: &str = "basic write offline_access";
const KEY: &str = "tumblr";
const IDS: &str = "tumblr.ids";
/// The tags that stand in for WordPress's Notes and Weeknotes categories, with the ids the interface uses for them
const TAGS: [(i64, &str, &str); 2] = [(1, "notes", "Notes"), (2, "weeknotes", "Weeknotes")];

/// Tumblr's API, or a pretend one while testing.
fn base() -> String {
    #[cfg(test)]
    if let Ok(u) = tests::SERVER.try_with(|u| u.clone()) {
        return u;
    }
    API.into()
}

fn app_key() -> Result<(&'static str, &'static str), String> {
    let k = option_env!("TUMBLR_KEY").unwrap_or("").trim();
    let s = option_env!("TUMBLR_SECRET").unwrap_or("").trim();
    if k.is_empty() || s.is_empty() {
        return Err("This version of the app can't connect to Tumblr yet.".into());
    }
    Ok((k, s))
}

/// Tumblr is where Writing posts: it's connected and no WordPress or Micropub site is (those stay home when both are).
pub fn is_home() -> bool {
    secret_get("wordpress").is_none() && secret_get("micropub").is_none() && secret_get(KEY).is_some()
}

/// The connected blog, for the accounts list: its name, title and address.
pub fn account() -> Option<Value> {
    let s = secret_get(KEY)?;
    Some(json!({ "blog": st(&s, "blog"), "handle": st(&s, "blog"), "name": st(&s, "title"), "site": st(&s, "url"), "blogs": s["blogs"].clone() }))
}

// ------------------------------------------------------------------ connecting

fn pending() -> &'static Mutex<Option<String>> {
    static P: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    P.get_or_init(|| Mutex::new(None))
}

/// Step one: the Tumblr page where you sign in and approve the app.
#[tauri::command]
pub async fn tumblr_begin() -> Result<String, String> {
    let (key, _) = app_key()?;
    let state = format!("rr{}", chrono::Utc::now().timestamp_millis());
    *pending().lock().await = Some(state.clone());
    let mut u = url::Url::parse("https://www.tumblr.com/oauth2/authorize").map_err(|e| e.to_string())?;
    u.query_pairs_mut()
        .append_pair("client_id", key)
        .append_pair("response_type", "code")
        .append_pair("scope", SCOPES)
        .append_pair("state", &state)
        .append_pair("redirect_uri", REDIRECT);
    Ok(u.to_string())
}

/// Step two: the code readingroomapp.com showed after you approved the app (the whole address works too).
#[tauri::command]
pub async fn tumblr_finish(code: String) -> Result<Accounts, String> {
    let (key, secret) = app_key()?;
    let code = code_from(&code);
    if code.is_empty() {
        return Err("Paste the code from the page that opened after you approved the app.".into());
    }
    let tok = call(client().post(format!("{API}/oauth2/token")).form(&[
        ("grant_type", "authorization_code"), ("code", code.as_str()), ("client_id", key), ("client_secret", secret), ("redirect_uri", REDIRECT),
    ]))
    .await
    .map_err(|e| if e.0 == 400 || e.0 == 401 { "That code didn't work. Codes work once and only for a few minutes: press Connect Tumblr again.".to_string() } else { explain(e) })?;
    let token = st(&tok, "access_token");
    if token.is_empty() {
        return Err("Tumblr didn't send a sign-in back. Try again.".into());
    }
    let info = call(client().get(format!("{API}/user/info")).bearer_auth(&token)).await.map_err(explain)?;
    let blogs: Vec<Value> = info["response"]["user"]["blogs"].as_array().cloned().unwrap_or_default().iter()
        .filter(|b| b["admin"].as_bool().unwrap_or(true))
        .map(|b| json!({ "blog": st(b, "name"), "title": st(b, "title"), "url": st(b, "url"), "primary": b["primary"].as_bool().unwrap_or(false) }))
        .collect();
    let first = blogs.iter().find(|b| b["primary"].as_bool().unwrap_or(false)).or(blogs.first()).cloned().ok_or("Your Tumblr account has no blog to post to.")?;
    secret_set(KEY, &json!({
        "token": token, "refresh": st(&tok, "refresh_token"), "expires": expires_at(&tok),
        "blog": st(&first, "blog"), "title": st(&first, "title"), "url": st(&first, "url"), "blogs": blogs,
    }))?;
    *pending().lock().await = None;
    Ok(social_accounts())
}

/// Post to another of your Tumblr blogs (when the account has more than one).
#[tauri::command(async)]
pub fn tumblr_pick_blog(blog: String) -> Result<Accounts, String> {
    let mut s = secret_get(KEY).ok_or("Connect Tumblr first.")?;
    let b = s["blogs"].as_array().and_then(|a| a.iter().find(|b| st(b, "blog") == blog)).cloned().ok_or("That blog isn't on your Tumblr account.")?;
    s["blog"] = json!(st(&b, "blog"));
    s["title"] = json!(st(&b, "title"));
    s["url"] = json!(st(&b, "url"));
    secret_set(KEY, &s)?;
    Ok(social_accounts())
}

#[tauri::command(async)]
pub fn tumblr_disconnect() -> Accounts {
    secret_delete(KEY);
    secret_delete(IDS);
    *ids().lock().unwrap_or_else(|e| e.into_inner()) = (None, false);
    social_accounts()
}

/// The code alone, from the code or the whole address it came in (…/connect/tumblr/?code=…&state=…).
fn code_from(input: &str) -> String {
    let t = input.trim();
    if let Ok(u) = url::Url::parse(t) {
        if let Some((_, c)) = u.query_pairs().find(|(k, _)| k == "code") {
            return c.trim().to_string();
        }
    }
    t.trim_start_matches("code=").split('&').next().unwrap_or("").trim().to_string()
}

fn expires_at(tok: &Value) -> i64 {
    chrono::Utc::now().timestamp() + tok["expires_in"].as_i64().unwrap_or(2400)
}

/// A sign-in that's good for the next minute, renewed with the refresh token when it's about to run out.
async fn token(force: bool) -> Result<(String, String), String> {
    #[cfg(test)]
    if tests::SERVER.try_with(|_| ()).is_ok() {
        return Ok(("t".into(), "me".into()));
    }
    let mut s = secret_get(KEY).ok_or("Connect Tumblr first.")?;
    let fresh = s["expires"].as_i64().unwrap_or(0) > chrono::Utc::now().timestamp() + 60;
    if fresh && !force {
        return Ok((st(&s, "token"), st(&s, "blog")));
    }
    let refresh = st(&s, "refresh");
    if refresh.is_empty() {
        return Err("Your Tumblr sign-in ran out. Connect Tumblr again in Settings › Connections.".into());
    }
    let (key, secret) = app_key()?;
    let tok = call(client().post(format!("{API}/oauth2/token")).form(&[
        ("grant_type", "refresh_token"), ("refresh_token", refresh.as_str()), ("client_id", key), ("client_secret", secret),
    ]))
    .await
    .map_err(|e| if e.0 == 400 || e.0 == 401 { "Tumblr signed the app out. Connect Tumblr again in Settings › Connections.".to_string() } else { explain(e) })?;
    s["token"] = json!(st(&tok, "access_token"));
    let next = st(&tok, "refresh_token");
    if !next.is_empty() {
        s["refresh"] = json!(next);
    }
    s["expires"] = json!(expires_at(&tok));
    secret_set(KEY, &s)?;
    Ok((st(&s, "token"), st(&s, "blog")))
}

/// Call Tumblr's API for your blog ("{blog}" in the path is your blog's name). A refused sign-in is renewed once.
async fn api(method: reqwest::Method, path: &str, body: Option<&Value>) -> Result<Value, String> {
    for attempt in 0..2 {
        let (tok, blog) = token(attempt > 0).await?;
        let mut req = client().request(method.clone(), format!("{}{}", base(), path.replace("{blog}", &blog))).bearer_auth(&tok);
        if let Some(b) = body {
            req = with_json(req, b);
        }
        match call(req).await {
            Ok(v) => return Ok(v["response"].clone()),
            Err(e) if e.0 == 401 && attempt == 0 => continue,
            Err(e) => return Err(tumblr_fail(e)),
        }
    }
    Err("Tumblr didn't accept the sign-in.".into())
}

fn tumblr_fail(e: (u16, String)) -> String {
    let v: Value = serde_json::from_str(&e.1).unwrap_or(Value::Null);
    let said = v["errors"][0]["detail"].as_str().or(v["meta"]["msg"].as_str()).unwrap_or("").to_string();
    match e.0 {
        401 | 403 => "Tumblr didn't accept the sign-in. Connect Tumblr again in Settings › Connections.".into(),
        404 => "Tumblr couldn't find that post. It may have been deleted on Tumblr.".into(),
        429 => "Tumblr says to slow down. Try again in a few minutes.".into(),
        _ if !said.is_empty() && said != "Bad Request" => format!("Tumblr said: {said}"),
        _ => explain(e),
    }
}

// ------------------------------------------------------------------ post ids the interface can hold

/// The ids, kept in memory and saved to the Keychain once after a batch (flush), not once per post.
fn ids() -> &'static std::sync::Mutex<(Option<Value>, bool)> {
    static M: OnceLock<std::sync::Mutex<(Option<Value>, bool)>> = OnceLock::new();
    M.get_or_init(|| std::sync::Mutex::new((None, false)))
}

fn with_ids<T>(f: impl FnOnce(&mut Value, &mut bool) -> T) -> T {
    let mut g = ids().lock().unwrap_or_else(|e| e.into_inner());
    let (m, dirty) = &mut *g;
    let m = m.get_or_insert_with(|| secret_get(IDS).unwrap_or_else(|| json!({ "next": 1000, "ids": {} })));
    f(m, dirty)
}

/// Save new ids, if any were made.
fn flush_ids() {
    let todo = with_ids(|m, dirty| std::mem::take(dirty).then(|| m.clone()));
    if let Some(m) = todo {
        let _ = secret_set(IDS, &m);
    }
}

/// The small number the interface uses for a Tumblr post id (made the first time it's seen).
fn local_id(tumblr_id: &str) -> i64 {
    if tumblr_id.is_empty() {
        return 0;
    }
    with_ids(|m, dirty| {
        if let Some(n) = m["ids"][tumblr_id].as_i64() {
            return n;
        }
        let n = m["next"].as_i64().unwrap_or(1000);
        m["next"] = json!(n + 1);
        m["ids"][tumblr_id] = json!(n);
        *dirty = true;
        // keep the newest 600, so the list stays small
        if let Some(o) = m["ids"].as_object_mut() {
            if o.len() > 600 {
                let mut all: Vec<(String, i64)> = o.iter().map(|(k, v)| (k.clone(), v.as_i64().unwrap_or(0))).collect();
                all.sort_by_key(|(_, v)| *v);
                for (k, _) in all.iter().take(o.len() - 600) {
                    o.remove(k);
                }
            }
        }
        n
    })
}

fn tumblr_id(local: i64) -> Result<String, String> {
    with_ids(|m, _| m["ids"].as_object().and_then(|o| o.iter().find(|(_, v)| v.as_i64() == Some(local)).map(|(k, _)| k.clone())))
        .ok_or_else(|| "The app lost track of that Tumblr post. Open Writing again to reload your posts.".to_string())
}

// ------------------------------------------------------------------ your words as Tumblr blocks (NPF)

/// "[words](https://…)" and bare addresses become links, **bold** and *italic* their own formatting, `code` and
/// ~~struck~~ words are kept as words; offsets count characters, as Tumblr's blocks do.
fn text_block(p: &str, subtype: Option<&str>) -> Value {
    static MD: OnceLock<regex::Regex> = OnceLock::new();
    let md = MD.get_or_init(|| regex::Regex::new(r#"\[([^\]\n]{1,300})\]\((https?://[^\s<>"()]+)\)|https?://[^\s<>"]+[^\s<>".,;:!?)\]]|\*\*([^*\s](?:[^*\n]*[^*\s])?)\*\*|\*([^*\s](?:[^*\n]*[^*\s])?)\*|~~([^~\n]+)~~|`([^`\n]+)`"#).unwrap());
    let mut text = String::new();
    let mut marks = Vec::new();
    let mut last = 0;
    for c in md.captures_iter(p) {
        let m = c.get(0).unwrap();
        text.push_str(&p[last..m.start()]);
        let start = text.chars().count();
        let (words, mark) = if let (Some(w), Some(u)) = (c.get(1), c.get(2)) {
            (w.as_str(), json!({ "type": "link", "url": u.as_str() }))
        } else if let Some(b) = c.get(3) {
            (b.as_str(), json!({ "type": "bold" }))
        } else if let Some(i) = c.get(4) {
            (i.as_str(), json!({ "type": "italic" }))
        } else if let Some(x) = c.get(5) {
            (x.as_str(), json!({ "type": "strikethrough" }))
        } else if let Some(x) = c.get(6) {
            (x.as_str(), Value::Null)
        } else {
            (m.as_str(), json!({ "type": "link", "url": m.as_str() }))
        };
        text.push_str(words);
        if let Some(o) = mark.as_object() {
            let mut f = json!({ "start": start, "end": start + words.chars().count() });
            for (k, v) in o {
                f[k] = v.clone();
            }
            marks.push(f);
        }
        last = m.end();
    }
    text.push_str(&p[last..]);
    let mut b = json!({ "type": "text", "text": text });
    if let Some(s) = subtype {
        b["subtype"] = json!(s);
    }
    if !marks.is_empty() {
        b["formatting"] = json!(marks);
    }
    b
}

/// A title (as a heading, since Tumblr text posts have none of their own), then the words as the Writing tab's
/// editor saves them (Markdown): "#" headings, "-" and "1." list items, "> " quotes, words with links, bold and
/// italic, and a paragraph that's only a web address as a link card.
fn blocks(title: &str, text: &str) -> Vec<Value> {
    static HEAD: OnceLock<regex::Regex> = OnceLock::new();
    let head = HEAD.get_or_init(|| regex::Regex::new(r"^#{1,6}[ \t]+(.+?)(?:[ \t]+#+)?$").unwrap());
    static ITEM: OnceLock<regex::Regex> = OnceLock::new();
    let item = ITEM.get_or_init(|| regex::Regex::new(r"^[ \t]*(?:([-*+])|\d{1,3}[.)])[ \t]+(.*)$").unwrap());
    static RULE: OnceLock<regex::Regex> = OnceLock::new();
    let rule = RULE.get_or_init(|| regex::Regex::new(r"^(?:-[ \t]*){3,}$|^(?:\*[ \t]*){3,}$|^(?:_[ \t]*){3,}$").unwrap());
    let mut out = Vec::new();
    if !title.trim().is_empty() {
        out.push(json!({ "type": "text", "subtype": "heading1", "text": title.trim() }));
    }
    fn flush(out: &mut Vec<Value>, para: &mut Vec<&str>, quote: &mut Vec<&str>) {
        if !quote.is_empty() {
            out.push(text_block(&quote.join("\n"), Some("quote")));
            quote.clear();
        }
        if para.is_empty() {
            return;
        }
        let p = para.join("\n");
        para.clear();
        let p = p.trim();
        if let Some((alt, url)) = md_image(p) {
            // `![words](address)`: a picture (Weeknotes' links); Tumblr fetches it from the address
            out.push(json!({ "type": "image", "media": [{ "url": url }], "alt_text": alt }));
        } else if p.starts_with("http") && !p.contains(char::is_whitespace) {
            out.push(json!({ "type": "link", "url": p }));
        } else if !p.is_empty() {
            out.push(text_block(p, None));
        }
    }
    let (mut para, mut quote): (Vec<&str>, Vec<&str>) = (Vec::new(), Vec::new());
    for line in text.trim().lines() {
        let t = line.trim();
        if t.is_empty() || t.eq_ignore_ascii_case("<!--more-->") {
            flush(&mut out, &mut para, &mut quote);
        } else if let Some(c) = head.captures(t) {
            flush(&mut out, &mut para, &mut quote);
            out.push(text_block(c[1].trim(), Some("heading2")));
        } else if rule.is_match(t) {
            flush(&mut out, &mut para, &mut quote);
        } else if t.starts_with('>') {
            if !para.is_empty() {
                let q = std::mem::take(&mut quote);
                flush(&mut out, &mut para, &mut Vec::new());
                quote = q;
            }
            quote.push(t.trim_start_matches('>').trim_start());
        } else if let Some(c) = item.captures(line) {
            flush(&mut out, &mut para, &mut quote);
            out.push(text_block(c[2].trim(), Some(if c.get(1).is_some() { "unordered-list-item" } else { "ordered-list-item" })));
        } else {
            if !quote.is_empty() {
                flush(&mut out, &mut Vec::new(), &mut quote);
            }
            para.push(line);
        }
    }
    flush(&mut out, &mut para, &mut quote);
    out
}

/// `![words](https://…)` on its own: a picture's description and address.
fn md_image(p: &str) -> Option<(String, String)> {
    static IMG: OnceLock<regex::Regex> = OnceLock::new();
    let c = IMG.get_or_init(|| regex::Regex::new(r#"^!\[([^\]\n]{0,1000})\]\((https?://[^\s<>"()]+)\)$"#).unwrap()).captures(p.trim())?;
    Some((c[1].trim().to_string(), c[2].to_string()))
}

/// Back from Tumblr's blocks to the way you write in the app: the first heading is the title.
fn words_of(content: &Value) -> (String, String, bool) {
    let mut title = String::new();
    let mut paras = Vec::new();
    let mut simple = true;
    let mut list_run = false;
    for (i, b) in content.as_array().cloned().unwrap_or_default().iter().enumerate() {
        let was_list = std::mem::replace(&mut list_run, false);
        match st(b, "type").as_str() {
            "text" => {
                let mut t = st(b, "text");
                // links back to [words](address), from the end so the offsets stay right
                let mut f: Vec<Value> = b["formatting"].as_array().cloned().unwrap_or_default().into_iter().filter(|f| matches!(st(f, "type").as_str(), "link" | "bold" | "italic" | "strikethrough")).collect();
                f.sort_by_key(|f| std::cmp::Reverse(f["start"].as_u64().unwrap_or(0)));
                for l in f {
                    let chars: Vec<char> = t.chars().collect();
                    let (s, e) = (l["start"].as_u64().unwrap_or(0) as usize, l["end"].as_u64().unwrap_or(0) as usize);
                    if s < e && e <= chars.len() {
                        let words: String = chars[s..e].iter().collect();
                        let url = st(&l, "url");
                        let rep = match st(&l, "type").as_str() {
                            "bold" => format!("**{words}**"),
                            "italic" => format!("*{words}*"),
                            "strikethrough" => format!("~~{words}~~"),
                            _ if words == url => url,
                            _ => format!("[{words}]({url})"),
                        };
                        t = format!("{}{}{}", chars[..s].iter().collect::<String>(), rep, chars[e..].iter().collect::<String>());
                    }
                }
                match st(b, "subtype").as_str() {
                    "heading1" if i == 0 && title.is_empty() => title = t,
                    "heading1" | "heading2" => paras.push(format!("## {t}")),
                    "heading3" => paras.push(format!("### {t}")),
                    "quote" | "indented" => paras.push(t.lines().map(|l| format!("> {l}")).collect::<Vec<_>>().join("\n")),
                    // list items one under another stay one list
                    k @ ("unordered-list-item" | "ordered-list-item") => {
                        let mark = if k == "ordered-list-item" { "1. " } else { "- " };
                        let line = format!("{mark}{}", t.replace('\n', " "));
                        match paras.last_mut() {
                            Some(prev) if prev.starts_with(mark) && was_list => { prev.push('\n'); prev.push_str(&line) }
                            _ => paras.push(line),
                        }
                        list_run = true;
                        continue;
                    }
                    _ => paras.push(t),
                }
            }
            "link" => paras.push(st(b, "url")),
            // one picture with no link or caption: back to `![words](address)`
            "image" if b["media"].as_array().is_some_and(|m| !m.is_empty()) && b["attribution"].is_null() && st(b, "caption").is_empty()
                && b["media"][0]["url"].as_str().is_some_and(|u| u.starts_with("http") && !u.contains(['(', ')', ' '])) && !st(b, "alt_text").contains([']', '\n']) =>
                paras.push(format!("![{}]({})", st(b, "alt_text"), b["media"][0]["url"].as_str().unwrap_or(""))),
            _ => simple = false, // photos, video, audio…: keep writing those on Tumblr
        }
    }
    (title, paras.join("\n\n"), simple)
}

/// A post as the Writing tab lists it, the same shape as a WordPress one.
fn item(p: &Value) -> Value {
    let (title, text, _) = words_of(&p["content"]);
    let excerpt: String = (if text.is_empty() { st(p, "summary") } else { text }).replace('\n', " ").chars().take(240).collect();
    let tags: Vec<String> = p["tags"].as_array().map(|a| a.iter().filter_map(|t| t.as_str().map(str::to_lowercase)).collect()).unwrap_or_default();
    let cats: Vec<i64> = TAGS.iter().filter(|(_, slug, _)| tags.iter().any(|t| t == slug)).map(|(id, _, _)| *id).collect();
    let image = p["content"].as_array().and_then(|a| a.iter().find(|b| st(b, "type") == "image"))
        .and_then(|b| b["media"].as_array().and_then(|m| m.first()).map(|m| st(m, "url"))).unwrap_or_default();
    let when = chrono::DateTime::from_timestamp(p["timestamp"].as_i64().unwrap_or(0), 0).unwrap_or_default().format("%Y-%m-%dT%H:%M:%S").to_string();
    let status = match st(p, "state").as_str() { "draft" => "draft", "queued" | "queue" => "future", "private" => "private", _ => "publish" };
    json!({
        "id": local_id(&st(p, "id_string")),
        "title": if title.is_empty() { st(p, "summary").lines().next().unwrap_or("").chars().take(120).collect::<String>() } else { title },
        "excerpt": excerpt.trim(),
        "date": when, "modified": when,
        "link": st(p, "post_url"),
        "status": status,
        "categories": cats,
        "image": image,
        "notes": p["note_count"].as_i64().unwrap_or(0),
    })
}

fn post_url(blog_url: &str, id: &str) -> String {
    format!("{}/post/{id}", blog_url.trim_end_matches('/'))
}

/// Make or change a post. A photo goes first, with its description, sent with the post.
async fn save(id: Option<&str>, content: Vec<Value>, tags: &[&str], photo: &str, alt: &str, draft: bool) -> Result<SiteNote, String> {
    save_as(id, content, tags, photo, alt, if draft { "draft" } else { "published" }, None).await
}

/// save, with Tumblr's other states: "published", "draft", or "queue" (with `publish_on`, a scheduled post).
async fn save_as(id: Option<&str>, content: Vec<Value>, tags: &[&str], photo: &str, alt: &str, state: &str, publish_on: Option<&str>) -> Result<SiteNote, String> {
    let draft = state != "published";
    let s = secret_get(KEY).ok_or("Connect Tumblr first.")?;
    let tid = deliver(id, content, tags, photo, alt, state, publish_on).await?;
    let id = local_id(&tid);
    flush_ids();
    Ok(SiteNote { url: if draft { String::new() } else { post_url(&st(&s, "url"), &tid) }, id, ..Default::default() })
}

/// A picture sent along with a post, under the name its block gives it ("identifier").
struct Part {
    name: &'static str,
    mime: String,
    bytes: Vec<u8>,
}

/// Send the post and give back its id. A link card's picture goes as an address (the copy on your site). If Tumblr
/// turns that away, or takes the post but leaves the picture out, the picture itself is sent for the card; if that
/// doesn't work either, it goes above the card as a picture of its own. The note is posted whatever happens to it.
async fn deliver(id: Option<&str>, mut content: Vec<Value>, tags: &[&str], photo: &str, alt: &str, state: &str, publish_on: Option<&str>) -> Result<String, String> {
    let mut parts = Vec::new();
    if !photo.is_empty() {
        parts.push(Part { name: "photo", mime: "image/jpeg".into(), bytes: photo_bytes(photo)? });
        let mut img = json!({ "type": "image", "media": [{ "type": "image/jpeg", "identifier": "photo" }] });
        if !alt.trim().is_empty() {
            img["alt_text"] = json!(alt.trim());
        }
        // after the title, before the words
        let at = usize::from(content.first().is_some_and(|b| st(b, "subtype") == "heading1"));
        content.insert(at, img);
    }
    let body = |content: &[Value]| {
        let mut b = json!({ "content": content, "state": state, "tags": tags.join(",") });
        if let Some(at) = publish_on.filter(|a| !a.trim().is_empty()) {
            b["publish_on"] = json!(at.trim());
        }
        b
    };
    let card = content.iter().position(|b| st(b, "type") == "link" && b["poster"].is_array());
    let first = send(id, &body(&content), &parts).await;
    let Some(at) = card else { return first.map_err(tumblr_fail) };
    // after a post that went up without its picture, the tries below change that post; otherwise they make it
    let (mut tid, mut posted) = match first {
        Ok(t) => {
            if card_has_picture(&t).await {
                return Ok(t);
            }
            (Some(t), true)
        }
        // only when Tumblr says the post itself is wrong: nothing was posted, so trying again can't post it twice
        Err((400 | 415 | 422, _)) => (id.map(String::from), false),
        Err(e) => return Err(tumblr_fail(e)),
    };
    let mut media = content[at]["poster"][0].clone();
    let mut plain = content.clone();
    if let Some(o) = plain[at].as_object_mut() {
        o.remove("poster");
    }
    let mut tries = Vec::new();
    if let Some((bytes, _)) = crate::social::fetch_picture(&st(&media, "url")).await {
        parts.push(Part { name: "card", mime: st(&media, "type"), bytes });
        if let Some(o) = media.as_object_mut() {
            o.remove("url");
        }
        media["identifier"] = json!("card");
        let mut c = plain.clone();
        c[at]["poster"] = json!([media]);
        tries.push(c);
    }
    let mut above = plain.clone();
    above.insert(at, json!({ "type": "image", "media": [media], "alt_text": st(&plain[at], "title") }));
    tries.push(above);
    let last = tries.len() - 1;
    for (i, c) in tries.iter().enumerate() {
        if let Ok(t) = send(tid.as_deref(), &body(c), &parts).await {
            tid = Some(t.clone());
            posted = true;
            if i == last || card_has_picture(&t).await {
                return Ok(t);
            }
        }
    }
    match tid {
        Some(t) if posted => Ok(t),
        _ => {
            parts.retain(|p| p.name != "card");
            send(id, &body(&plain), &parts).await.map_err(tumblr_fail)
        }
    }
}

/// Whether the post's link card kept its picture. When Tumblr can't be asked, the post is left as it is.
async fn card_has_picture(tid: &str) -> bool {
    for wait in [0, 2] {
        tokio::time::sleep(Duration::from_secs(wait)).await;
        let Ok(p) = api(reqwest::Method::GET, &format!("/blog/{{blog}}/posts/{tid}?post_format=npf"), None).await else { return true };
        let p = if p["content"].is_array() { p } else { p["post"].clone() };
        let Some(blocks) = p["content"].as_array() else { return true };
        if blocks.iter().any(|b| st(b, "type") == "link" && b["poster"].as_array().is_some_and(|a| !a.is_empty())) {
            return true;
        }
    }
    false
}

/// One try at making (or, with an id, changing) a post: as JSON, or as a form when pictures go with it.
async fn send(id: Option<&str>, body: &Value, parts: &[Part]) -> Result<String, (u16, String)> {
    let path = match id { Some(i) => format!("/blog/{{blog}}/posts/{i}"), None => "/blog/{blog}/posts".into() };
    let method = if id.is_some() { reqwest::Method::PUT } else { reqwest::Method::POST };
    let text = body.to_string();
    let parts: Vec<&Part> = parts.iter().filter(|p| text.contains(&format!("\"identifier\":\"{}\"", p.name))).collect();
    for attempt in 0..2 {
        let (tok, blog) = token(attempt > 0).await.map_err(|e| (0, e))?;
        let mut req = client().request(method.clone(), format!("{}{}", base(), path.replace("{blog}", &blog))).bearer_auth(&tok);
        if parts.is_empty() {
            req = with_json(req, body);
        } else {
            // built by hand (as for Mastodon's photos): the post itself, and each picture as the part it names
            let boundary = format!("rr{}", chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0));
            let mut form = format!("--{boundary}\r\nContent-Disposition: form-data; name=\"json\"\r\nContent-Type: application/json\r\n\r\n{text}\r\n").into_bytes();
            for p in &parts {
                let ext = match p.mime.as_str() { "image/png" => "png", "image/gif" => "gif", "image/webp" => "webp", _ => "jpg" };
                form.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{0}\"; filename=\"{0}.{ext}\"\r\nContent-Type: {1}\r\n\r\n", p.name, p.mime).as_bytes());
                form.extend_from_slice(&p.bytes);
                form.extend_from_slice(b"\r\n");
            }
            form.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
            req = req.header("Content-Type", format!("multipart/form-data; boundary={boundary}")).body(form).timeout(Duration::from_secs(90));
        }
        match call(req).await {
            Ok(v) => {
                let r = &v["response"];
                return Ok([st(r, "id_string"), st(r, "id")].into_iter().find(|x| !x.is_empty()).or_else(|| id.map(String::from)).unwrap_or_default());
            }
            Err(e) if e.0 == 401 && attempt == 0 => continue,
            Err(e) => return Err(e),
        }
    }
    Err((401, String::new()))
}

// ------------------------------------------------------------------ Writing's commands, for Tumblr

/// site_note: a Note (tagged "notes"), Weeknotes (tagged "weeknotes"), a reply or a repost of a post you read.
pub async fn note(title: String, text: String, link: String, link_title: String, photo: String, alt: String, draft: bool, repost: bool, reply: bool, category: Option<String>, card: Option<CardPicture>) -> Result<SiteNote, String> {
    if title.trim().is_empty() && text.trim().is_empty() && link.trim().is_empty() && photo.is_empty() {
        return Err("Write something first.".into());
    }
    let mut content = blocks(&title, &text);
    if link.starts_with("http") {
        // the post you're answering or passing along, as a link card (with "In reply to" for a reply)
        if reply {
            content.insert(0, text_block(&format!("In reply to [{}]({link})", if link_title.trim().is_empty() { "this post" } else { link_title.trim() }), None));
        } else {
            content.push(link_card(&link, &link_title, card.as_ref()));
        }
    }
    let tag = match category.as_deref() { Some("weeknotes") => "weeknotes", _ if repost || reply => "", _ => "notes" };
    let tags: Vec<&str> = [tag].into_iter().filter(|t| !t.is_empty()).collect();
    let mut out = save(None, content, &tags, &photo, &alt, draft).await?;
    if !draft && (repost || reply) && link.starts_with("http") && out.url.starts_with("http") {
        match crate::webmention::send(client(), &out.url, &link).await {
            Ok(t) => out.told = Some(t),
            Err(e) => { out.told = Some(false); out.told_error = e; }
        }
    }
    Ok(out)
}

/// Writing to Tumblr when your home is another site ("Post to: Tumblr" or "Both"): a full post on Tumblr, not a
/// copy that links home. kind "post" is a post; "note" is tagged notes; "weeknotes" is tagged weeknotes.
#[tauri::command]
pub async fn tumblr_write(kind: String, title: String, text: String, photo: String, alt: String, draft: bool, link: Option<String>, link_title: Option<String>, link_image: Option<String>, card: Option<CardPicture>) -> Result<SiteNote, String> {
    match kind.as_str() {
        "post" => post(None, title, text, photo, alt, draft, Some("post".into())).await,
        _ => {
            let card = crate::social::card_picture(card, link_image.as_deref().unwrap_or("").trim()).await;
            note(title, text, link.unwrap_or_default(), link_title.unwrap_or_default(), photo, alt, draft, false, false, if kind == "weeknotes" { Some("weeknotes".into()) } else { None }, card).await
        }
    }
}

// ------------------------------------------------------------------ the Tumblr tab (David, Nov 26: "go into the
// tumblr tab and work the site from there")

/// Tags as you typed them ("blogging, indie web" or "#blogging #indie web"), cleaned, with the kind's tag first.
fn tag_list(kind: &str, tags: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if kind == "note" {
        out.push("notes".into());
    }
    for t in tags.iter().flat_map(|t| t.split(',')) {
        let t = t.trim().trim_start_matches('#').trim();
        if !t.is_empty() && !out.iter().any(|o| o.eq_ignore_ascii_case(t)) {
            out.push(t.chars().take(140).collect());
        }
    }
    out
}

/// Post from the Tumblr tab: a note (tagged "notes") or a post, with your tags, a photo, and when it goes up:
/// "published" now, "draft", "queue" (Tumblr's queue posts it at the times you set on Tumblr), or "schedule"
/// (`publish_on`, an RFC 3339 time).
#[tauri::command]
pub async fn tumblr_post(kind: String, title: String, text: String, photo: String, alt: String, tags: Vec<String>, when: String, publish_on: Option<String>) -> Result<SiteNote, String> {
    if title.trim().is_empty() && text.trim().is_empty() && photo.is_empty() {
        return Err("Write something first.".into());
    }
    let (state, at) = match when.as_str() {
        "draft" => ("draft", None),
        "queue" => ("queue", None),
        "schedule" => {
            let at = publish_on.filter(|a| chrono::DateTime::parse_from_rfc3339(a.trim()).is_ok()).ok_or("Pick a time to post it.")?;
            ("queue", Some(at))
        }
        _ => ("published", None),
    };
    let tags = tag_list(&kind, &tags);
    let refs: Vec<&str> = tags.iter().map(String::as_str).collect();
    save_as(None, blocks(&title, &text), &refs, &photo, &alt, state, at.as_deref()).await
}

/// Your posts for the Tumblr tab: "posts", "drafts" or "queue" (25 at a time; `page` from 1).
#[tauri::command]
pub async fn tumblr_list(which: String, page: Option<u32>) -> Result<Value, String> {
    let status = match which.as_str() { "drafts" => Some("draft".to_string()), "queue" => Some("future".to_string()), _ => None };
    posts(status, None, None, Some(25), None, page).await
}

/// Post a draft or a queued post now.
#[tauri::command]
pub async fn tumblr_publish(id: i64) -> Result<SiteNote, String> {
    publish(id).await
}

/// Delete a post from your Tumblr (the app asks first: Tumblr keeps no trash).
#[tauri::command]
pub async fn tumblr_delete(id: i64) -> Result<(), String> {
    delete(id).await
}

/// site_categories: Notes and Weeknotes, which are tags on Tumblr.
pub fn categories() -> Value {
    json!(TAGS.iter().map(|(id, slug, name)| json!({ "id": id, "name": name, "slug": slug, "count": 0 })).collect::<Vec<_>>())
}

/// site_posts: published posts (or only those tagged notes/weeknotes), drafts, or the queue.
pub async fn posts(status: Option<String>, categories: Option<Vec<i64>>, exclude: Option<Vec<i64>>, per_page: Option<u32>, after: Option<String>, page: Option<u32>) -> Result<Value, String> {
    let n = per_page.unwrap_or(30).clamp(1, 50);
    let offset = (page.unwrap_or(1).max(1) - 1) * n;
    let path = match status.as_deref() {
        Some("draft") => "/blog/{blog}/posts/draft?npf=true".to_string(),
        Some("future") => format!("/blog/{{blog}}/posts/queue?npf=true&limit={n}&offset={offset}"),
        _ => {
            let mut p = format!("/blog/{{blog}}/posts?npf=true&limit={n}&offset={offset}");
            if let Some(tag) = categories.as_ref().and_then(|c| c.first()).and_then(|c| TAGS.iter().find(|t| t.0 == *c)) {
                p.push_str(&format!("&tag={}", tag.1));
            }
            p
        }
    };
    let r = api(reqwest::Method::GET, &path, None).await?;
    let mut list: Vec<Value> = r["posts"].as_array().cloned().unwrap_or_default().iter().map(item).collect();
    if let Some(ex) = exclude.filter(|e| !e.is_empty()) {
        list.retain(|p| !p["categories"].as_array().is_some_and(|c| c.iter().any(|x| ex.contains(&x.as_i64().unwrap_or(0)))));
    }
    if let Some(a) = after.filter(|a| !a.trim().is_empty()) {
        list.retain(|p| st(p, "date").as_str() > a.trim());
    }
    if status.as_deref() == Some("draft") {
        // drafts come all at once from Tumblr (newest first); the app asks for them a page at a time
        list = list.into_iter().skip(offset as usize).take(n as usize).collect();
    }
    flush_ids();
    Ok(json!(list))
}

/// site_post_get: a post's words to keep writing in the app. Photos and videos make it `simple: false`.
pub async fn post_get(id: i64) -> Result<Value, String> {
    let s = secret_get(KEY).ok_or("Connect Tumblr first.")?;
    let tid = tumblr_id(id)?;
    let p = api(reqwest::Method::GET, &format!("/blog/{{blog}}/posts/{tid}?post_format=npf"), None).await?;
    let p = if p["content"].is_array() { p } else { p["post"].clone() };
    let (title, text, simple) = words_of(&p["content"]);
    let mut it = item(&p);
    it["title"] = json!(title);
    it["text"] = json!(text);
    it["simple"] = json!(simple);
    it["edit"] = json!(format!("https://www.tumblr.com/edit/{}/{tid}", st(&s, "blog")));
    Ok(it)
}

/// site_post_view: a post as it will look (the app's own preview of the words).
pub async fn post_view(id: i64) -> Result<Value, String> {
    let mut it = post_get(id).await?;
    let text = st(&it, "text");
    it["html"] = json!(crate::social::preview_for(&text));
    Ok(it)
}

/// site_post: a full post. Notes and Weeknotes made from a draft keep their tag.
pub async fn post(id: Option<i64>, title: String, text: String, photo: String, alt: String, draft: bool, kind: Option<String>) -> Result<SiteNote, String> {
    if title.trim().is_empty() && text.trim().is_empty() {
        return Err("Write something first.".into());
    }
    let tid = match id.filter(|i| *i > 0) { Some(i) => Some(tumblr_id(i)?), None => None };
    let tags: Vec<&str> = match kind.as_deref() { Some("note") => vec!["notes"], Some("weeknotes") => vec!["weeknotes"], _ => vec![] };
    save(tid.as_deref(), blocks(&title, &text), &tags, &photo, &alt, draft).await
}

/// site_post_publish: a draft on Tumblr goes up as it is.
pub async fn publish(id: i64) -> Result<SiteNote, String> {
    let s = secret_get(KEY).ok_or("Connect Tumblr first.")?;
    let tid = tumblr_id(id)?;
    let p = api(reqwest::Method::GET, &format!("/blog/{{blog}}/posts/{tid}?post_format=npf"), None).await?;
    let p = if p["content"].is_array() { p } else { p["post"].clone() };
    let mut body = json!({ "content": p["content"], "tags": p["tags"].as_array().map(|a| a.iter().filter_map(|t| t.as_str()).collect::<Vec<_>>().join(",")).unwrap_or_default(), "state": "published" });
    if p["layout"].is_array() {
        body["layout"] = p["layout"].clone();
    }
    api(reqwest::Method::PUT, &format!("/blog/{{blog}}/posts/{tid}"), Some(&body)).await?;
    Ok(SiteNote { url: post_url(&st(&s, "url"), &tid), id, ..Default::default() })
}

/// site_post_trash: Tumblr has no trash, so a deleted draft is gone for good (the app asks first and says so).
pub async fn delete(id: i64) -> Result<(), String> {
    let tid = tumblr_id(id)?;
    match api(reqwest::Method::POST, "/blog/{blog}/post/delete", Some(&json!({ "id": tid }))).await {
        Ok(_) => Ok(()),
        Err(e) if e.contains("couldn't find") => Ok(()),
        Err(e) => Err(e),
    }
}

/// Your blog's picture.
pub async fn avatar() -> String {
    secret_get(KEY).map(|s| format!("{API}/blog/{}/avatar/128", st(&s, "blog"))).unwrap_or_default()
}

/// People talking to you on Tumblr, for Conversations › You: replies on your posts, reblogs where someone added
/// words, mentions and asks. Likes, follows and plain reblogs are left out on purpose (David, Nov 25: "keep
/// conversations about people talking"). Empty when Tumblr isn't connected. Replying happens on Tumblr itself;
/// Tumblr doesn't let apps post replies.
#[tauri::command]
pub async fn tumblr_activity() -> Result<Vec<crate::social::SiteComment>, String> {
    let Some(s) = secret_get(KEY) else { return Ok(Vec::new()) };
    let me = st(&s, "blog");
    let types = ["reply", "reblog_with_content", "mention_in_reply", "mention_in_post", "ask"];
    let q: String = types.iter().map(|t| format!("types[]={t}&")).collect();
    let r = api(reqwest::Method::GET, &format!("/blog/{{blog}}/notifications?{q}rollups=false"), None).await?;
    Ok(activity_items(&r, &me))
}

fn activity_items(r: &Value, me: &str) -> Vec<crate::social::SiteComment> {
    let list = r["notifications"].as_array().cloned().unwrap_or_default();
    list.iter()
        .filter_map(|n| {
            let kind = st(n, "type");
            let from = st(n, "from_tumblelog_name");
            if from.is_empty() || from == me {
                return None;
            }
            let text = match kind.as_str() {
                "reply" | "mention_in_reply" => st(n, "reply_text"),
                "reblog_with_content" => st(n, "added_text"),
                _ => {
                    let t = st(n, "added_text");
                    if t.is_empty() { st(n, "reply_text") } else { t }
                }
            };
            let when = n["timestamp"].as_i64().and_then(|t| chrono::DateTime::from_timestamp(t, 0)).map(|d| d.to_rfc3339()).unwrap_or_default();
            let mine = id_str(&n["target_post_id"]);
            let theirs = id_str(&n["post_id"]);
            // where to answer: your post for replies, their post for reblogs and mentions, your inbox for asks
            let link = match kind.as_str() {
                "reply" if !mine.is_empty() => format!("https://www.tumblr.com/{me}/{mine}"),
                "ask" => format!("https://www.tumblr.com/blog/{me}/messages"),
                _ if !theirs.is_empty() => format!("https://www.tumblr.com/{from}/{theirs}"),
                _ if !mine.is_empty() => format!("https://www.tumblr.com/{me}/{mine}"),
                _ => format!("https://www.tumblr.com/{from}"),
            };
            Some(crate::social::SiteComment {
                id: 0,
                kind: format!("tumblr-{kind}"),
                name: from.clone(),
                url: format!("https://{from}.tumblr.com/"),
                avatar: format!("{API}/blog/{from}/avatar/64"),
                text: text.trim().to_string(),
                date: when,
                link,
                post_title: st(n, "target_post_summary").chars().take(90).collect(),
                ..Default::default()
            })
        })
        .collect()
}

/// Tumblr's ids come as numbers or strings; keep them as text so none are rounded.
fn id_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

/// Your Tumblr beside Your blog, when another site is home and Tumblr is connected too (null when it isn't connected).
#[tauri::command]
pub async fn tumblr_stats() -> Result<Value, String> {
    if secret_get(KEY).is_none() {
        return Ok(Value::Null);
    }
    stats().await
}

/// Your own numbers, for your Tumblr row in Café › You: followers and posts of the blog you post to, and how many
/// blogs you follow. One call; a number Tumblr doesn't send comes back as null.
#[tauri::command]
pub async fn tumblr_profile() -> Result<Value, String> {
    let s = secret_get(KEY).ok_or("Connect Tumblr first.")?;
    let info = api(reqwest::Method::GET, "/user/info", None).await?;
    Ok(profile_numbers(&info, &st(&s, "blog")))
}

fn profile_numbers(info: &Value, blog: &str) -> Value {
    let b = info["user"]["blogs"].as_array().and_then(|a| a.iter().find(|b| st(b, "name") == blog)).cloned().unwrap_or(Value::Null);
    json!({ "followers": b["followers"].as_i64(), "following": info["user"]["following"].as_i64(), "posts": b["posts"].as_i64() })
}

/// Your Tumblr, in Writing: followers and the notes (likes and reblogs) on your recent posts.
/// Tumblr doesn't give apps visits or search numbers; the panel says so.
pub async fn stats() -> Result<Value, String> {
    let s = secret_get(KEY).ok_or("Connect Tumblr first.")?;
    let info = api(reqwest::Method::GET, "/blog/{blog}/info", None).await?;
    let followers = api(reqwest::Method::GET, "/blog/{blog}/followers?limit=1", None).await.ok().and_then(|f| f["total_users"].as_i64());
    let r = api(reqwest::Method::GET, "/blog/{blog}/posts?npf=true&limit=20&notes_info=false", None).await?;
    let posts: Vec<Value> = r["posts"].as_array().cloned().unwrap_or_default().iter().map(item).collect();
    flush_ids();
    let total: i64 = posts.iter().map(|p| p["notes"].as_i64().unwrap_or(0)).sum();
    let mut top = posts.clone();
    top.sort_by_key(|p| std::cmp::Reverse(p["notes"].as_i64().unwrap_or(0)));
    top.retain(|p| p["notes"].as_i64().unwrap_or(0) > 0);
    top.truncate(5);
    Ok(json!({
        "kind": "tumblr",
        "site": st(&s, "blog"),
        "name": st(&info, "blog.title"),
        "url": st(&s, "url"),
        "followers": followers.or(info["blog"]["followers"].as_i64()),
        "posts": info["blog"]["posts"].as_i64().unwrap_or(0),
        "recentNotes": total,
        "recentCount": posts.len(),
        "top": top.iter().map(|p| json!({ "title": if st(p, "title").is_empty() { st(p, "excerpt") } else { st(p, "title") }, "link": st(p, "link"), "notes": p["notes"], "date": st(p, "date") })).collect::<Vec<_>>(),
    }))
}

/// A link as a card. With no title, only the address goes: Tumblr then reads the page itself and fills in the card's
/// title, words and picture (it does that only when nothing but the address is given).
/// With a title, Tumblr doesn't look, so the picture has to go along too ("poster").
fn link_card(link: &str, title: &str, pic: Option<&CardPicture>) -> Value {
    let mut card = json!({ "type": "link", "url": link });
    if !title.trim().is_empty() {
        card["title"] = json!(title.trim());
        if let Some(p) = pic {
            let mut m = json!({ "url": p.url, "type": p.mime });
            if p.width > 0 && p.height > 0 {
                m["width"] = json!(p.width);
                m["height"] = json!(p.height);
            }
            card["poster"] = json!([m]);
        }
    }
    card
}

/// A copy on Tumblr of a note you posted at home (the "Tumblr" choice beside Bluesky and Mastodon): your words,
/// the photo if there is one, and the link home as a card.
pub async fn share(text: &str, link: &str, title: &str, photo: &str, alt: &str, card: Option<CardPicture>) -> Result<String, String> {
    let mut content = blocks("", text);
    if link.starts_with("http") {
        content.push(link_card(link, title, card.as_ref()));
    }
    if content.is_empty() && photo.is_empty() {
        return Err("Write something first.".into());
    }
    let s = secret_get(KEY).ok_or("Connect Tumblr first.")?;
    let saved = save(None, content, &[], photo, alt, false).await?;
    Ok(if saved.url.is_empty() { st(&s, "url") } else { saved.url })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::{Arc, Mutex as StdMutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    tokio::task_local! { pub(super) static SERVER: String; }
    /// The start of a 1200×630 PNG and an 800×450 JPEG: enough to tell what they are.
    pub(crate) const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\x04\xb0\0\0\x02\x76\x08\x02\0\0\0";
    pub(crate) const JPEG: &[u8] = b"\xff\xd8\xff\xe0\0\x10JFIF\0\x01\x01\0\0\x01\0\x01\0\0\xff\xc0\0\x11\x08\x01\xc2\x03\x20\x03\x01\x11\0\x02\x11\0\x03\x11\0\xff\xd9";

    /// How the pretend Tumblr treats a card's picture
    #[derive(Clone, Copy, PartialEq)]
    enum Mood { Takes, RefusesAddress, DropsAddress, RefusesAll, DropsAll }

    /// A pretend Tumblr and a site with the two pictures. Gives back each post made or changed: the method, the
    /// content it was sent and the whole request, so the pictures in it can be looked for.
    async fn pretend(mood: Mood) -> (String, Arc<StdMutex<Vec<(String, Value, Vec<u8>)>>>) {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = format!("http://{}", l.local_addr().unwrap());
        let log = Arc::new(StdMutex::new(Vec::<(String, Value, Vec<u8>)>::new()));
        let seen = log.clone();
        tokio::spawn(async move {
            let mut kept = Value::Null;
            while let Ok((mut c, _)) = l.accept().await {
                let (mut raw, mut buf) = (Vec::new(), [0u8; 4096]);
                let (head, body) = loop {
                    let n = c.read(&mut buf).await.unwrap();
                    raw.extend_from_slice(&buf[..n]);
                    let Some(i) = raw.windows(4).position(|w| w == b"\r\n\r\n") else { continue };
                    let head = String::from_utf8_lossy(&raw[..i]).to_string();
                    let len = head.lines().find_map(|l| l.to_lowercase().strip_prefix("content-length: ").map(|n| n.parse::<usize>().unwrap())).unwrap_or(0);
                    if raw.len() >= i + 4 + len { break (head, raw[i + 4..].to_vec()); }
                };
                let (mut code, mut kind) = (200, "application/json");
                let out;
                if head.starts_with("GET /p.png") { kind = "image/png"; out = PNG.to_vec(); }
                else if head.starts_with("GET /p.jpg") { kind = "image/jpeg"; out = JPEG.to_vec(); }
                else if head.starts_with("GET ") { out = json!({ "response": { "content": kept } }).to_string().into_bytes(); }
                else {
                    let words = String::from_utf8_lossy(&body).to_string();
                    let start = words.find('{').unwrap();
                    let sent: Value = serde_json::Deserializer::from_str(&words[start..]).into_iter().next().unwrap().unwrap();
                    let poster = sent["content"].as_array().unwrap().iter().find_map(|b| b["poster"].get(0).cloned());
                    let address = poster.as_ref().is_some_and(|p| p["url"].is_string());
                    let bad = poster.is_some() && (mood == Mood::RefusesAll || (mood == Mood::RefusesAddress && address));
                    let drop = mood == Mood::DropsAll || (mood == Mood::DropsAddress && address);
                    seen.lock().unwrap().push((head.split(' ').next().unwrap().into(), sent["content"].clone(), body));
                    if bad { code = 400; out = br#"{"meta":{"status":400,"msg":"Bad Request"}}"#.to_vec(); }
                    else {
                        kept = sent["content"].clone();
                        if drop { for b in kept.as_array_mut().unwrap() { b.as_object_mut().unwrap().remove("poster"); } }
                        out = br#"{"response":{"id":"77"}}"#.to_vec();
                    }
                }
                c.write_all(format!("HTTP/1.1 {code} X\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", out.len()).as_bytes()).await.unwrap();
                c.write_all(&out).await.unwrap();
            }
        });
        (at, log)
    }

    async fn post_note(mood: Mood, file: &str) -> Vec<(String, Value, Vec<u8>)> {
        let (at, log) = pretend(mood).await;
        let pic = if file.is_empty() { None } else { crate::social::card_picture(None, &format!("{at}/{file}")).await };
        assert_eq!(pic.is_some(), !file.is_empty());
        let mut content = blocks("", "My words");
        content.push(link_card("https://a.example/post", "A post", pic.as_ref()));
        let id = SERVER.scope(at, deliver(None, content, &["notes"], "", "", "published", None)).await.unwrap();
        assert_eq!(id, "77");
        let v = log.lock().unwrap().clone();
        v
    }
    fn has(hay: &[u8], needle: &[u8]) -> bool { hay.windows(needle.len()).any(|w| w == needle) }

    #[tokio::test]
    async fn card_picture_png_and_jpeg() {
        for (file, mime, w, h) in [("p.png", "image/png", 1200, 630), ("p.jpg", "image/jpeg", 800, 450)] {
            let log = post_note(Mood::Takes, file).await;
            assert_eq!(log.len(), 1);
            let p = &log[0].1[1]["poster"];
            assert_eq!(p.as_array().unwrap().len(), 1);
            assert!(p[0]["url"].as_str().unwrap().ends_with(file));
            assert_eq!((p[0]["type"].as_str(), p[0]["width"].as_u64(), p[0]["height"].as_u64()), (Some(mime), Some(w), Some(h)));
        }
    }

    #[tokio::test]
    async fn card_without_a_picture_goes_as_before() {
        let log = post_note(Mood::Takes, "").await;
        assert_eq!(log.len(), 1);
        assert_eq!(log[0].1[1], json!({ "type": "link", "url": "https://a.example/post", "title": "A post" }));
    }

    #[tokio::test]
    async fn card_picture_is_sent_when_its_address_isnt_taken() {
        for (file, mime, bytes) in [("p.png", "image/png", PNG), ("p.jpg", "image/jpeg", JPEG)] {
            // refused: nothing went up, so the post is made again; dropped: the post that went up is changed
            for (mood, method) in [(Mood::RefusesAddress, "POST"), (Mood::DropsAddress, "PUT")] {
                let log = post_note(mood, file).await;
                assert_eq!(log.iter().map(|l| l.0.as_str()).collect::<Vec<_>>(), ["POST", method]);
                let p = &log[1].1[1]["poster"][0];
                assert_eq!((p["identifier"].as_str(), p["type"].as_str(), p["url"].is_null()), (Some("card"), Some(mime), true));
                assert!(has(&log[1].2, bytes) && has(&log[1].2, format!("name=\"card\"; filename=\"card.{}\"\r\nContent-Type: {mime}", &file[2..]).as_bytes()));
            }
        }
    }

    #[tokio::test]
    async fn card_picture_goes_above_when_the_card_wont_have_it() {
        for (mood, methods) in [(Mood::RefusesAll, ["POST", "POST", "POST"]), (Mood::DropsAll, ["POST", "PUT", "PUT"])] {
            let log = post_note(mood, "p.png").await;
            assert_eq!(log.iter().map(|l| l.0.as_str()).collect::<Vec<_>>(), methods);
            let c = &log[2].1;
            assert_eq!((c[1]["type"].as_str(), c[1]["media"][0]["identifier"].as_str(), c[2]["type"].as_str()), (Some("image"), Some("card"), Some("link")));
            assert!(c[2]["poster"].is_null() && has(&log[2].2, PNG));
        }
    }

    #[test]
    fn a_shared_story_sends_only_its_address() {
        assert_eq!(link_card("https://a.example/post", " ", None), json!({ "type": "link", "url": "https://a.example/post" }));
        assert_eq!(link_card("https://a.example/post", "Hello", None), json!({ "type": "link", "url": "https://a.example/post", "title": "Hello" }));
    }

    #[test]
    fn tags_as_typed() {
        let t = tag_list("note", &["#blogging, indie web".into(), "Notes".into(), "  ".into()]);
        assert_eq!(t, vec!["notes".to_string(), "blogging".into(), "indie web".into()]);
        assert_eq!(tag_list("post", &[]), Vec::<String>::new());
    }

    #[test]
    fn profile_is_the_blog_you_post_to() {
        let r = json!({ "user": { "following": 21, "blogs": [{ "name": "other", "followers": 9, "posts": 1 }, { "name": "daviddaniels", "followers": 5, "posts": 40 }] } });
        assert_eq!(profile_numbers(&r, "daviddaniels"), json!({ "followers": 5, "following": 21, "posts": 40 }));
        assert_eq!(profile_numbers(&r, "gone"), json!({ "followers": null, "following": 21, "posts": null }));
    }

    #[test]
    fn activity_keeps_people_talking() {
        let r = json!({ "notifications": [
            { "type": "reply", "timestamp": 1764100000, "from_tumblelog_name": "quietcorner", "target_post_id": "7712345678901234567", "reply_text": "What reader is this?", "target_post_summary": "Starting over" },
            { "type": "reblog_with_content", "timestamp": 1764090000, "from_tumblelog_name": "alexwalks", "post_id": 7712345678901234999u64, "added_text": "Same here." },
            { "type": "reply", "timestamp": 1764080000, "from_tumblelog_name": "daviddaniels", "reply_text": "me" }
        ]});
        let a = activity_items(&r, "daviddaniels");
        assert_eq!(a.len(), 2);
        assert_eq!(a[0].kind, "tumblr-reply");
        assert_eq!(a[0].link, "https://www.tumblr.com/daviddaniels/7712345678901234567");
        assert_eq!(a[0].post_title, "Starting over");
        assert_eq!(a[1].link, "https://www.tumblr.com/alexwalks/7712345678901234999");
        assert_eq!(a[1].text, "Same here.");
        assert!(a[1].date.starts_with("2025-11-25"));
    }

    #[test]
    fn markdown_lists_and_bold_go_to_blocks_and_back() {
        let b = blocks("", "## On the App Store\n- **1.4.1** is live\n- *My Day* next\n\n1. one\n2. two");
        assert_eq!(st(&b[0], "subtype"), "heading2");
        assert_eq!(st(&b[1], "subtype"), "unordered-list-item");
        assert_eq!(st(&b[1], "text"), "1.4.1 is live");
        assert_eq!(st(&b[1]["formatting"][0], "type"), "bold");
        assert_eq!(b[1]["formatting"][0]["end"].as_u64(), Some(5));
        assert_eq!(st(&b[2]["formatting"][0], "type"), "italic");
        assert_eq!(st(&b[3], "subtype"), "ordered-list-item");
        let (_, text, simple) = words_of(&json!(b));
        assert!(simple);
        assert_eq!(text, "## On the App Store\n\n- **1.4.1** is live\n- *My Day* next\n\n1. one\n1. two");
    }
    #[test]
    fn words_go_to_blocks_and_back() {
        let text = "Hello [Ben](https://ben.example/) and https://a.example/x.\n\n## Part two\n\n> quoted\n> lines\n\nhttps://card.example/post";
        let b = blocks("My title", text);
        assert_eq!(st(&b[0], "subtype"), "heading1");
        assert_eq!(st(&b[1], "text"), "Hello Ben and https://a.example/x.");
        assert_eq!(b[1]["formatting"][0]["start"], 6);
        assert_eq!(b[1]["formatting"][0]["end"], 9);
        assert_eq!(st(&b[2], "subtype"), "heading2");
        assert_eq!(st(&b[3], "subtype"), "quote");
        assert_eq!(st(&b[4], "type"), "link");
        let (t, w, simple) = words_of(&json!(b));
        assert_eq!(t, "My title");
        assert_eq!(w, text);
        assert!(simple);
    }

    #[test]
    fn code_from_address() {
        assert_eq!(code_from("https://readingroomapp.com/connect/tumblr/?code=abc123&state=rr1"), "abc123");
        assert_eq!(code_from("  abc123 "), "abc123");
    }
}
