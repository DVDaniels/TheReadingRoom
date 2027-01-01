//! Talking with people on Mastodon and Bluesky, from the reader.
//!
//! - Connect your own account: Bluesky with an App Password, Mastodon by approving the app on your server.
//!   What it takes to sign in is kept in the Keychain, never in the app's files or the sync folder. On Apple devices it
//!   goes in iCloud Keychain too, so connecting on one Mac, iPhone or iPad connects all of them.
//! - Post a story with your note, as a link card.
//! - Conversations: your recent link posts and the replies to them, replies and mentions, and replying back.
//! - Mute, block and report, through each network's own tools.
//!
//! The app talks straight to your Bluesky or Mastodon server; nothing passes through anyone else.

use serde::Serialize;
use serde_json::{json, Value};
use std::sync::OnceLock;
use std::time::Duration;
use tokio::sync::Mutex;

const SERVICE: &str = "com.daviddaniels.readingroom";
const OOB: &str = "urn:ietf:wg:oauth:2.0:oob";
const MASTO_SCOPES: &str = "read write:statuses write:media write:follows write:mutes write:blocks write:reports write:favourites";
/// Bluesky's own moderation service, which receives reports
const BSKY_MODERATION: &str = "did:plc:ar7c4by46qjdydhdevvrndac#atproto_labeler";
const BSKY_CHAT: &str = "did:web:api.bsky.chat#bsky_chat";
/// The interface looks for "messages need an App Password" to show how to make one.
const CHAT_NEEDS_PW: &str = "Bluesky's messages need an App Password that's allowed to read them. Make a new one in Bluesky under Settings › Privacy and security › App passwords, tick “Allow access to your direct messages”, and connect Bluesky again with it.";

pub(crate) fn client() -> &'static reqwest::Client {
    static C: OnceLock<reqwest::Client> = OnceLock::new();
    C.get_or_init(crate::feeds::client)
}

// ------------------------------------------------------------------ the Keychain

// Two copies of each sign-in:
// - this device's own Keychain (the keyring crate), as it has always been: the fallback
// - iCloud Keychain (synchronizable, data-protection keychain), so your other Apple devices get it
// Once a sign-in has been moved to iCloud Keychain, a "moved" mark is left on this device. From then on
// iCloud Keychain decides: if it no longer has the sign-in (you disconnected on another device), this
// device signs out too, rather than copying its old one back. If iCloud Keychain can't be read at all,
// the device's own copy is used, so nothing ever signs you out by surprise.

// My Day by The Reading Room keeps no sign-ins. On the Mac, the login keychain holds The Reading Room's under the
// same service name, and reading those from another app makes macOS ask for the keychain password, over and over
// (David, Dec 5). So the planner app never touches that keychain.
pub(crate) fn local_get(key: &str) -> Option<String> {
    if crate::sync::planner_only() {
        return None;
    }
    keyring::Entry::new(SERVICE, key).ok()?.get_password().ok()
}

pub(crate) fn local_set(key: &str, v: &str) -> Result<(), String> {
    if crate::sync::planner_only() {
        return Err("My Day doesn't keep sign-ins.".into());
    }
    keyring::Entry::new(SERVICE, key)
        .and_then(|e| e.set_password(v))
        .map_err(|e| e.to_string())
}

pub(crate) fn local_delete(key: &str) {
    if crate::sync::planner_only() {
        return;
    }
    if let Ok(e) = keyring::Entry::new(SERVICE, key) {
        let _ = e.delete_credential();
    }
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod icloud {
    use security_framework::passwords::{delete_generic_password_options, generic_password, set_generic_password_options, PasswordOptions};

    const NOT_FOUND: i32 = -25300; // errSecItemNotFound

    fn opts(key: &str) -> PasswordOptions {
        let mut o = PasswordOptions::new_generic_password(super::SERVICE, key);
        o.set_access_synchronized(Some(true));
        o.use_protected_keychain();
        o
    }

    /// Ok(Some) found, Ok(None) definitely not there, Err couldn't ask.
    pub fn get(key: &str) -> Result<Option<String>, ()> {
        match generic_password(opts(key)) {
            Ok(b) => Ok(String::from_utf8(b).ok()),
            Err(e) if e.code() == NOT_FOUND => Ok(None),
            Err(_) => Err(()),
        }
    }

    pub fn set(key: &str, v: &str) -> bool {
        set_generic_password_options(v.as_bytes(), opts(key)).is_ok()
    }

    pub fn delete(key: &str) {
        let _ = delete_generic_password_options(opts(key));
    }
}

#[cfg(not(any(target_os = "macos", target_os = "ios")))]
mod icloud {
    pub fn get(_: &str) -> Result<Option<String>, ()> { Err(()) }
    pub fn set(_: &str, _: &str) -> bool { false }
    pub fn delete(_: &str) {}
}

fn moved_mark(key: &str) -> String {
    format!("{key}.icloud")
}

/// Sign-ins whose "moved" mark this launch has already written.
fn marked() -> &'static std::sync::Mutex<std::collections::HashSet<String>> {
    static M: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> = std::sync::OnceLock::new();
    M.get_or_init(Default::default)
}

fn secret_raw(key: &str) -> Option<String> {
    let local = local_get(key);
    match icloud::get(key) {
        Ok(Some(v)) => {
            // keep this device's copy matching, so the fallback is never stale
            if local.as_deref() != Some(v.as_str()) {
                let _ = local_set(key, &v);
            }
            // the "moved" mark: written once per launch, not on every read (each write is a trip to the Keychain)
            if marked().lock().map(|mut m| m.insert(key.to_string())).unwrap_or(true) {
                let _ = local_set(&moved_mark(key), "1");
            }
            Some(v)
        }
        Ok(None) => {
            if local_get(&moved_mark(key)).is_some() {
                // it was in iCloud Keychain and has been removed there: disconnected on another device
                local_delete(key);
                local_delete(&moved_mark(key));
                if let Ok(mut m) = marked().lock() { m.remove(key); }
                None
            } else {
                // signed in before syncing existed: move it up, once
                let v = local?;
                if icloud::set(key, &v) && matches!(icloud::get(key), Ok(Some(ref back)) if *back == v) {
                    let _ = local_set(&moved_mark(key), "1");
                }
                Some(v)
            }
        }
        Err(()) => local,
    }
}

pub(crate) fn secret_get(key: &str) -> Option<Value> {
    serde_json::from_str(&secret_raw(key)?).ok()
}

pub(crate) fn secret_set(key: &str, v: &Value) -> Result<(), String> {
    let s = v.to_string();
    let here = local_set(key, &s);
    if icloud::set(key, &s) {
        let _ = local_set(&moved_mark(key), "1");
        return Ok(());
    }
    here.map_err(|e| format!("Couldn't save the sign-in to the Keychain ({e})."))
}

pub(crate) fn secret_delete(key: &str) {
    if let Ok(mut m) = marked().lock() { m.remove(key); }
    icloud::delete(key);
    local_delete(key);
    local_delete(&moved_mark(key));
}

// ------------------------------------------------------------------ small helpers

pub(crate) type Fail = (u16, String);

pub(crate) async fn call(req: reqwest::RequestBuilder) -> Result<Value, Fail> {
    let resp = req
        .timeout(Duration::from_secs(25))
        .send()
        .await
        .map_err(|_| (0, "Couldn't reach the server. Check your connection.".to_string()))?;
    let status = resp.status().as_u16();
    let text = resp.text().await.unwrap_or_default();
    if status >= 400 {
        return Err((status, text));
    }
    Ok(if text.trim().is_empty() { Value::Null } else { serde_json::from_str(&text).unwrap_or(Value::Null) })
}

pub(crate) fn with_json(req: reqwest::RequestBuilder, body: &Value) -> reqwest::RequestBuilder {
    req.header("Content-Type", "application/json").body(body.to_string())
}

/// A server's error, in words a person can use.
pub(crate) fn explain((status, body): Fail) -> String {
    if status == 0 {
        return body;
    }
    let v: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    let said = ["message", "error_description", "error"].iter().find_map(|k| v.get(k).and_then(|x| x.as_str())).unwrap_or("");
    match status {
        401 | 403 if said.is_empty() => "The server didn't accept the sign-in. Try connecting the account again.".into(),
        429 => "The server says to slow down. Try again in a few minutes.".into(),
        _ if !said.is_empty() => format!("The server said: {said}"),
        _ => format!("The server answered with error {status}."),
    }
}

pub(crate) fn st(v: &Value, path: &str) -> String {
    let mut cur = v;
    for k in path.split('.') {
        cur = match cur.get(k) {
            Some(x) => x,
            None => return String::new(),
        };
    }
    match cur {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

/// Mastodon posts come as HTML: keep the words and the paragraph breaks.
pub fn html_text(html: &str) -> String {
    let s = html.replace("<br>", "\n").replace("<br/>", "\n").replace("<br />", "\n").replace("</p>", "\n\n");
    static TAG: OnceLock<regex::Regex> = OnceLock::new();
    let s = TAG.get_or_init(|| regex::Regex::new(r"(?s)<[^>]*>").unwrap()).replace_all(&s, "");
    let s = html_escape::decode_html_entities(&s).to_string();
    s.lines().map(str::trim_end).collect::<Vec<_>>().join("\n").trim().to_string()
}

/// Bluesky only makes web addresses in a post clickable if the post says where they are.
pub fn link_facets(text: &str) -> Vec<Value> {
    static URL: OnceLock<regex::Regex> = OnceLock::new();
    URL.get_or_init(|| regex::Regex::new(r#"https?://[^\s<>"]+[^\s<>".,;:!?)\]]"#).unwrap())
        .find_iter(text)
        .map(|m| {
            json!({
                "index": { "byteStart": m.start(), "byteEnd": m.end() },
                "features": [{ "$type": "app.bsky.richtext.facet#link", "uri": m.as_str() }]
            })
        })
        .collect()
}

// ------------------------------------------------------------------ what the page gets

#[derive(Serialize, Clone, Debug, Default)]
pub struct Person {
    pub id: String,
    pub handle: String,
    pub name: String,
    pub avatar: String,
    pub url: String,
    /// What they say about themselves on their profile (for their page in Conversations)
    #[serde(skip_serializing_if = "String::is_empty")]
    pub bio: String,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Note {
    pub network: String,
    pub id: String,
    pub cid: String,
    pub url: String,
    pub author: Person,
    pub text: String,
    pub created_at: String,
    pub replies: i64,
    pub link: String,
    pub link_title: String,
    pub root_id: String,
    pub root_cid: String,
    pub parent_id: String,
    pub parent_cid: String,
    pub depth: usize,
    pub kind: String,
    pub link_description: String,
    /// The post's own picture (the first photo, or a still of its video), else its link card's
    pub image: String,
    pub image_alt: String,
    /// How many photos or videos the post carries itself. 0 when `image` is only the link card's picture.
    pub photos: usize,
    /// The post's own video, to play in the app (`image` is its still)
    pub video: String,
    /// The title a blog post arrives with on Mastodon: the first line of `text`
    pub heading: String,
    pub likes: i64,
    pub reposts: i64,
    /// Who reposted or boosted it into your timeline, if that's how it arrived
    pub via: String,
    /// The post it quotes (a Bluesky quote post, a Mastodon quote), with its own link card
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quote: Option<Box<Note>>,
}

// ------------------------------------------------------------------ Bluesky

#[derive(Clone)]
struct Bsky {
    pds: String,
    did: String,
    handle: String,
    jwt: String,
}

fn bsky_slot() -> &'static Mutex<Option<Bsky>> {
    static S: OnceLock<Mutex<Option<Bsky>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(None))
}

/// A handle or DID → the account's DID and the server (PDS) that holds it.
async fn bsky_resolve(who: &str) -> Result<(String, String), String> {
    let who = who.trim().trim_start_matches('@').to_lowercase();
    let did = if who.starts_with("did:") {
        who.clone()
    } else {
        let v = call(client().get("https://public.api.bsky.app/xrpc/com.atproto.identity.resolveHandle").query(&[("handle", &who)]))
            .await
            .map_err(|_| format!("Couldn't find the Bluesky account {who}. Check the handle, like name.bsky.social."))?;
        st(&v, "did")
    };
    let doc_url = if let Some(host) = did.strip_prefix("did:web:") {
        format!("https://{host}/.well-known/did.json")
    } else {
        format!("https://plc.directory/{did}")
    };
    let doc = call(client().get(&doc_url)).await.map_err(|_| "Couldn't look up where that Bluesky account lives.".to_string())?;
    let pds = doc
        .get("service")
        .and_then(|s| s.as_array())
        .and_then(|a| a.iter().find(|x| st(x, "id").ends_with("#atproto_pds")))
        .map(|x| st(x, "serviceEndpoint"))
        .filter(|s| s.starts_with("https://"))
        .ok_or("That Bluesky account doesn't say which server holds it.")?;
    Ok((did, pds.trim_end_matches('/').to_string()))
}

async fn bsky_login(handle: &str, password: &str) -> Result<Bsky, String> {
    let (did, pds) = bsky_resolve(handle).await?;
    let v = call(with_json(
        client().post(format!("{pds}/xrpc/com.atproto.server.createSession")),
        &json!({ "identifier": did, "password": password }),
    ))
    .await
    .map_err(|e| {
        if e.0 == 401 {
            "Bluesky didn't accept that App Password. Make a new one in Bluesky under Settings › Privacy and security › App passwords.".to_string()
        } else {
            explain(e)
        }
    })?;
    Ok(Bsky { pds, did: st(&v, "did"), handle: st(&v, "handle"), jwt: st(&v, "accessJwt") })
}

async fn bsky_session(fresh: bool) -> Result<Bsky, String> {
    let mut slot = bsky_slot().lock().await;
    if !fresh {
        if let Some(s) = slot.as_ref() {
            return Ok(s.clone());
        }
    }
    let saved = secret_get("bluesky").ok_or("Connect your Bluesky account first.")?;
    let s = bsky_login(&st(&saved, "did"), &st(&saved, "password")).await?;
    *slot = Some(s.clone());
    Ok(s)
}

/// One Bluesky request, signing in again once if the session ran out.
async fn bsky(get: bool, nsid: &str, query: &[(&str, String)], body: Option<Value>) -> Result<Value, String> {
    for attempt in 0..2 {
        let s = bsky_session(attempt == 1).await?;
        let url = format!("{}/xrpc/{nsid}", s.pds);
        let mut req = if get { client().get(&url).query(query) } else { client().post(&url) };
        req = req.bearer_auth(&s.jwt);
        if nsid == "com.atproto.moderation.createReport" {
            req = req.header("atproto-proxy", BSKY_MODERATION);
        }
        // Bluesky's private messages live on its chat service, reached through your own server
        if nsid.starts_with("chat.bsky.") {
            req = req.header("atproto-proxy", BSKY_CHAT);
        }
        if let Some(b) = &body {
            req = with_json(req, b);
        }
        match call(req).await {
            Ok(v) => return Ok(v),
            // an App Password made without "Allow access to your direct messages" can't open chats
            Err((code, body)) if nsid.starts_with("chat.bsky.") && (code == 400 || code == 401 || code == 403) && body.to_lowercase().contains("scope") => {
                return Err(CHAT_NEEDS_PW.into())
            }
            Err((code, body)) if attempt == 0 && (code == 401 || body.contains("ExpiredToken") || body.contains("InvalidToken")) => continue,
            Err(e) => return Err(explain(e)),
        }
    }
    Err("Bluesky wouldn't keep you signed in. Try connecting the account again.".into())
}

fn bsky_person(a: &Value) -> Person {
    let handle = st(a, "handle");
    Person {
        id: st(a, "did"),
        name: Some(st(a, "displayName")).filter(|n| !n.trim().is_empty()).unwrap_or_else(|| handle.clone()),
        avatar: st(a, "avatar"),
        url: format!("https://bsky.app/profile/{handle}"),
        handle: format!("@{handle}"),
        bio: clip_about(&st(a, "description")),
    }
}

fn bsky_web_url(uri: &str, handle: &str) -> String {
    let rkey = uri.rsplit('/').next().unwrap_or("");
    format!("https://bsky.app/profile/{}/post/{rkey}", handle.trim_start_matches('@'))
}

// ------------------------------------------------------------------ Bluesky messages (Chat)
// David, Nov 29: read and answer Bluesky's private messages in Chat (its own place in the sidebar).

fn chat_person(a: &Value) -> Value {
    let handle = st(a, "handle");
    json!({
        "did": st(a, "did"),
        "handle": handle,
        "name": Some(st(a, "displayName")).filter(|n| !n.trim().is_empty()).unwrap_or_else(|| handle.clone()),
        "avatar": st(a, "avatar"),
        "url": format!("https://bsky.app/profile/{handle}"),
        // you blocked them, or they blocked you, on Bluesky
        "blocked": !st(a, "viewer.blocking").is_empty() || a["viewer"]["blockedBy"].as_bool() == Some(true),
    })
}

fn chat_message(m: &Value, me: &str) -> Value {
    let deleted = st(m, "$type").ends_with("deletedMessageView");
    let sender = st(m, "sender.did");
    // a shared post or link comes as an embed; its address is enough to open it
    let embed = &m["embed"];
    let link = {
        let uri = st(embed, "record.uri");
        let handle = st(embed, "record.author.handle");
        if uri.starts_with("at://") && !handle.is_empty() { bsky_web_url(&uri, &handle) } else { String::new() }
    };
    let links: Vec<String> = m["facets"]
        .as_array()
        .map(|fs| fs.iter().flat_map(|f| f["features"].as_array().cloned().unwrap_or_default()).map(|x| st(&x, "uri")).filter(|u| u.starts_with("http")).collect())
        .unwrap_or_default();
    json!({
        "id": st(m, "id"),
        "text": if deleted { String::new() } else { st(m, "text") },
        "deleted": deleted,
        "mine": sender == me,
        "sender": sender,
        "at": st(m, "sentAt"),
        "post": link,
        "links": links,
    })
}

/// Your Bluesky chats, newest first: who it's with, the last message and how many you haven't read.
#[tauri::command]
pub async fn bsky_chats(cursor: Option<String>) -> Result<Value, String> {
    let me = bsky_session(false).await?.did;
    let mut q = vec![("limit", "40".to_string())];
    if let Some(c) = cursor.filter(|c| !c.is_empty()) {
        q.push(("cursor", c));
    }
    let v = bsky(true, "chat.bsky.convo.listConvos", &q, None).await?;
    let chats: Vec<Value> = v["convos"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|c| chat_item(c, &me))
        .collect();
    Ok(json!({ "chats": chats, "cursor": st(&v, "cursor"), "me": me }))
}

fn chat_item(c: &Value, me: &str) -> Value {
    let members: Vec<Value> = c["members"].as_array().cloned().unwrap_or_default().iter().filter(|m| st(m, "did") != me).map(chat_person).collect();
    json!({
        "id": st(c, "id"),
        "with": members,
        "last": if c["lastMessage"].is_object() { chat_message(&c["lastMessage"], me) } else { Value::Null },
        "unread": c["unreadCount"].as_i64().unwrap_or(0),
        "muted": c["muted"].as_bool().unwrap_or(false),
        "request": st(c, "status") == "request",
        // a chat with only people you've blocked (or who blocked you): the app leaves it out
        "blocked": !members.is_empty() && members.iter().all(|m| m["blocked"].as_bool() == Some(true)),
    })
}

/// People to start a chat with: Bluesky's suggestions as you type a name or handle, or (nothing typed) the people
/// you follow. Each says who they take messages from ("all", "following" or "none"), as they set it on Bluesky.
#[tauri::command]
pub async fn bsky_chat_people(q: String) -> Result<Vec<Value>, String> {
    let s = bsky_session(false).await?;
    let q = q.trim().trim_start_matches('@').to_string();
    let v = if q.is_empty() {
        bsky(true, "app.bsky.graph.getFollows", &[("actor", s.did.clone()), ("limit", "50".to_string())], None).await?["follows"].clone()
    } else {
        bsky(true, "app.bsky.actor.searchActorsTypeahead", &[("q", q), ("limit", "12".to_string())], None).await?["actors"].clone()
    };
    Ok(v.as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .filter(|a| st(a, "did") != s.did)
        .map(|a| {
            let mut p = chat_person(a);
            let allow = st(a, "associated.chat.allowIncoming");
            p["allow"] = json!(if allow.is_empty() { "following".to_string() } else { allow });
            p["follows_you"] = json!(!st(a, "viewer.followedBy").is_empty());
            p
        })
        .collect())
}

/// Open the chat with someone, starting it if there isn't one yet. Bluesky only allows it when they take messages
/// from you; otherwise it says why, in plain words.
#[tauri::command]
pub async fn bsky_chat_start(did: String, handle: Option<String>) -> Result<Value, String> {
    let me = bsky_session(false).await?.did;
    let who = handle.filter(|h| !h.is_empty()).map(|h| format!("@{h}")).unwrap_or_else(|| "This person".into());
    let q = [("members", did.clone())];
    match bsky(true, "chat.bsky.convo.getConvoAvailability", &q, None).await {
        Ok(v) if v["canChat"].as_bool() == Some(false) => {
            return Err(format!("{who} doesn’t take messages from you on Bluesky. People choose who can message them: everyone, people they follow, or no one."));
        }
        Ok(v) if v["convo"].is_object() => return Ok(chat_item(&v["convo"], &me)),
        _ => {}
    }
    match bsky(true, "chat.bsky.convo.getConvoForMembers", &q, None).await {
        Ok(v) => Ok(chat_item(&v["convo"], &me)),
        Err(e) if e.to_lowercase().contains("disabled") || e.to_lowercase().contains("block") || e.to_lowercase().contains("not allowed") => {
            Err(format!("{who} doesn’t take messages from you on Bluesky."))
        }
        Err(e) => Err(e),
    }
}

/// Can you message this person on Bluesky, and the chat you already have with them. Nothing is started or sent: the
/// writer card asks this before it offers a private message.
#[tauri::command]
pub async fn bsky_chat_reach(handle: String) -> Result<Value, String> {
    let me = bsky_session(false).await?.did;
    let p = bsky(true, "app.bsky.actor.getProfile", &[("actor", handle.trim().trim_start_matches('@').to_string())], None).await?;
    let did = st(&p, "did");
    if did.is_empty() {
        return Err("That Bluesky account couldn't be found.".into());
    }
    let chat = match bsky(true, "chat.bsky.convo.getConvoAvailability", &[("members", did)], None).await {
        Ok(v) => Some(v),
        Err(e) if e == CHAT_NEEDS_PW => None,
        Err(e) => return Err(e),
    };
    Ok(chat_reach(&p, chat.as_ref(), &me))
}

/// `chat`: what Bluesky says about chatting with them, or None when your App Password doesn't allow messages
fn chat_reach(p: &Value, chat: Option<&Value>, me: &str) -> Value {
    let person = chat_person(p);
    let blocked = person["blocked"].as_bool() == Some(true) || st(p, "did") == me;
    let convo = chat.filter(|v| v["convo"].is_object()).map(|v| chat_item(&v["convo"], me));
    json!({
        "can": !blocked && chat.is_some_and(|v| v["canChat"].as_bool() == Some(true)),
        "needs_pw": chat.is_none(),
        "chat": if blocked { None } else { convo },
        "person": person,
    })
}

/// One chat's messages, oldest first, with older ones a page at a time.
#[tauri::command]
pub async fn bsky_chat_messages(id: String, cursor: Option<String>) -> Result<Value, String> {
    let me = bsky_session(false).await?.did;
    let mut q = vec![("convoId", id.clone()), ("limit", "50".to_string())];
    if let Some(c) = cursor.filter(|c| !c.is_empty()) {
        q.push(("cursor", c));
    }
    let v = bsky(true, "chat.bsky.convo.getMessages", &q, None).await?;
    let mut list: Vec<Value> = v["messages"].as_array().cloned().unwrap_or_default().iter().map(|m| chat_message(m, &me)).collect();
    list.reverse();
    Ok(json!({ "messages": list, "cursor": st(&v, "cursor") }))
}

/// Mark a chat read on Bluesky, so it's read in the Bluesky app too.
#[tauri::command]
pub async fn bsky_chat_read(id: String) -> Result<(), String> {
    bsky(false, "chat.bsky.convo.updateRead", &[], Some(json!({ "convoId": id }))).await.map(|_| ())
}

/// Leave a chat: it goes from your list on Bluesky too (Bluesky's "Leave conversation"). Your messages stay with the
/// other person.
#[tauri::command]
pub async fn bsky_chat_leave(id: String) -> Result<(), String> {
    bsky(false, "chat.bsky.convo.leaveConvo", &[], Some(json!({ "convoId": id }))).await.map(|_| ())
}

/// Answer in a chat. Answering a message request accepts it first, the way it does in Bluesky.
#[tauri::command]
pub async fn bsky_chat_send(id: String, text: String, request: Option<bool>, post_uri: Option<String>, post_cid: Option<String>) -> Result<Value, String> {
    // a Bluesky post sent along shows as the post itself in the chat
    let post = post_uri.filter(|u| u.starts_with("at://")).zip(post_cid.filter(|c| !c.is_empty()));
    let mut text = text.trim().to_string();
    if text.is_empty() {
        match &post {
            Some((uri, _)) => text = bsky_web_url(uri, uri.trim_start_matches("at://").split('/').next().unwrap_or("")),
            None => return Err("Write something first.".into()),
        }
    }
    if text.chars().count() > 1000 {
        return Err("Bluesky messages can be up to 1,000 characters.".into());
    }
    if request.unwrap_or(false) {
        let _ = bsky(false, "chat.bsky.convo.acceptConvo", &[], Some(json!({ "convoId": id }))).await;
    }
    let me = bsky_session(false).await?.did;
    let mut message = json!({ "text": text });
    let facets = link_facets(&text);
    if !facets.is_empty() {
        message["facets"] = json!(facets);
    }
    if let Some((uri, cid)) = post {
        message["embed"] = json!({ "$type": "app.bsky.embed.record", "record": { "uri": uri, "cid": cid } });
    }
    let m = bsky(false, "chat.bsky.convo.sendMessage", &[], Some(json!({ "convoId": id, "message": message }))).await?;
    Ok(chat_message(&m, &me))
}

/// Labels Bluesky (or the writer) puts on posts whose pictures shouldn't be shown without asking
fn bsky_hidden(post: &Value) -> bool {
    post["labels"].as_array().is_some_and(|l| l.iter().any(|x| matches!(st(x, "val").as_str(), "porn" | "sexual" | "nudity" | "graphic-media" | "gore" | "!hide" | "!warn")))
}

/// The photos or video a Bluesky post carries itself: the first one's address and description, and how many there are
fn bsky_media(embed: &Value) -> (String, String, usize) {
    let media = if embed["media"].is_object() { &embed["media"] } else { embed };
    if let Some(first) = media["images"].as_array().and_then(|a| a.first()) {
        return (st(first, "thumb"), st(first, "alt"), media["images"].as_array().map_or(0, Vec::len));
    }
    let still = st(media, "thumbnail"); // a video's
    let n = usize::from(!still.is_empty());
    (still, st(media, "alt"), n)
}

/// A video a Bluesky post carries itself: its stream's address
fn bsky_video(embed: &Value) -> String {
    let media = if embed["media"].is_object() { &embed["media"] } else { embed };
    Some(st(media, "playlist")).filter(|u| u.starts_with("https://")).unwrap_or_default()
}

/// The link card or first picture of a Bluesky embed view (external, images, or the media half of recordWithMedia)
fn bsky_card(embed: &Value) -> (String, String, String, String) {
    let ext = if embed["external"].is_object() { &embed["external"] } else { &embed["media"]["external"] };
    let pic = bsky_media(embed).0;
    let thumb = Some(st(ext, "thumb")).filter(|x| !x.is_empty()).unwrap_or(pic);
    (st(ext, "uri"), st(ext, "title"), st(ext, "description"), thumb)
}

/// The post a Bluesky post quotes (app.bsky.embed.record / recordWithMedia), when it can be seen: not one that was
/// deleted, or whose author blocks you or keeps it to signed-in people. Lists and feeds quoted this way are skipped.
fn bsky_quote(embed: &Value) -> Option<Box<Note>> {
    let t = st(embed, "$type");
    let rec = if t.starts_with("app.bsky.embed.recordWithMedia") {
        &embed["record"]["record"]
    } else if t.starts_with("app.bsky.embed.record") {
        &embed["record"]
    } else {
        return None;
    };
    if st(rec, "$type") != "app.bsky.embed.record#viewRecord" {
        return None;
    }
    let author = bsky_person(&rec["author"]);
    let uri = st(rec, "uri");
    let inner = rec["embeds"].as_array().and_then(|a| a.first()).cloned().unwrap_or(Value::Null);
    let (link, link_title, link_description, mut image) = bsky_card(&inner);
    if bsky_hidden(rec) { image.clear(); }
    Some(Box::new(Note {
        network: "bluesky".into(),
        url: bsky_web_url(&uri, &author.handle),
        id: uri,
        cid: st(rec, "cid"),
        text: st(&rec["value"], "text"),
        created_at: st(&rec["value"], "createdAt"),
        link,
        link_title,
        link_description,
        image,
        author,
        kind: "quote".into(),
        ..Default::default()
    }))
}

fn bsky_note(post: &Value, kind: &str) -> Note {
    let author = bsky_person(&post["author"]);
    let rec = &post["record"];
    let uri = st(post, "uri");
    let hidden = bsky_hidden(post);
    let (photo, image_alt, photos) = if hidden { Default::default() } else { bsky_media(&post["embed"]) };
    let card_pic = if hidden { String::new() } else { bsky_card(&post["embed"]).3 };
    Note {
        network: "bluesky".into(),
        url: bsky_web_url(&uri, &author.handle),
        id: uri,
        cid: st(post, "cid"),
        text: st(rec, "text"),
        created_at: st(rec, "createdAt"),
        replies: post.get("replyCount").and_then(|x| x.as_i64()).unwrap_or(0),
        likes: post.get("likeCount").and_then(|x| x.as_i64()).unwrap_or(0),
        reposts: post.get("repostCount").and_then(|x| x.as_i64()).unwrap_or(0),
        link: Some(st(post, "embed.external.uri")).filter(|x| !x.is_empty()).unwrap_or_else(|| st(post, "embed.media.external.uri")),
        link_title: Some(st(post, "embed.external.title")).filter(|x| !x.is_empty()).unwrap_or_else(|| st(post, "embed.media.external.title")),
        link_description: Some(st(post, "embed.external.description")).filter(|x| !x.is_empty()).unwrap_or_else(|| st(post, "embed.media.external.description")),
        image: if photo.is_empty() { card_pic } else { photo },
        image_alt,
        photos,
        video: if hidden { String::new() } else { bsky_video(&post["embed"]) },
        quote: bsky_quote(&post["embed"]),
        root_id: st(rec, "reply.root.uri"),
        root_cid: st(rec, "reply.root.cid"),
        parent_id: st(rec, "reply.parent.uri"),
        parent_cid: st(rec, "reply.parent.cid"),
        author,
        kind: kind.into(),
        ..Default::default()
    }
}

async fn bsky_post(text: &str, link: &str, title: &str, description: &str, image: &str) -> Result<String, String> {
    let s = bsky_session(false).await?;
    if link.is_empty() {
        if text.is_empty() {
            return Err("Write something first.".into());
        }
        let mut record = json!({ "$type": "app.bsky.feed.post", "text": text, "langs": ["en"],
            "createdAt": chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string() });
        let facets = link_facets(text);
        if !facets.is_empty() {
            record["facets"] = Value::Array(facets);
        }
        let v = bsky(false, "com.atproto.repo.createRecord", &[], Some(json!({ "repo": s.did, "collection": "app.bsky.feed.post", "record": record }))).await?;
        return Ok(bsky_web_url(&st(&v, "uri"), &s.handle));
    }
    let mut external = json!({ "uri": link, "title": title, "description": description });
    // The story's picture on the card (Bluesky takes pictures up to about 1 MB)
    if image.starts_with("http") {
        if let Ok(resp) = client().get(image).timeout(Duration::from_secs(15)).send().await {
            let ctype = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("image/jpeg").to_string();
            if ctype.starts_with("image/") {
                if let Ok(bytes) = resp.bytes().await {
                    if !bytes.is_empty() && bytes.len() < 950_000 {
                        let up = client()
                            .post(format!("{}/xrpc/com.atproto.repo.uploadBlob", s.pds))
                            .bearer_auth(&s.jwt)
                            .header("Content-Type", ctype)
                            .body(bytes.to_vec());
                        if let Ok(v) = call(up).await {
                            external["thumb"] = v["blob"].clone();
                        }
                    }
                }
            }
        }
    }
    let mut record = json!({
        "$type": "app.bsky.feed.post",
        "text": text,
        "createdAt": chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
        "embed": { "$type": "app.bsky.embed.external", "external": external },
        "langs": ["en"],
    });
    let facets = link_facets(text);
    if !facets.is_empty() {
        record["facets"] = Value::Array(facets);
    }
    let v = bsky(false, "com.atproto.repo.createRecord", &[], Some(json!({ "repo": s.did, "collection": "app.bsky.feed.post", "record": record }))).await?;
    Ok(bsky_web_url(&st(&v, "uri"), &s.handle))
}

// ------------------------------------------------------------------ Mastodon

// Gab (David, Nov 26): Gab runs a version of Mastodon, so the Mastodon code serves it too, as a second account kept
// apart from your Mastodon one. MASTO_KEY says which account the Mastodon code is working for ("mastodon" unless a
// Gab call set it); NO_BSKY lets the Gab pass of "everything" commands skip Bluesky, which the first pass did.
tokio::task_local! {
    static MASTO_KEY: &'static str;
    static NO_BSKY: bool;
}
/// Which Mastodon-style account the code is working for: "mastodon" or "gab".
pub(crate) fn masto_key() -> &'static str {
    MASTO_KEY.try_with(|k| *k).unwrap_or("mastodon")
}
fn masto_label() -> &'static str {
    if masto_key() == "gab" { "Gab" } else { "Mastodon" }
}
/// Is Bluesky connected (and not skipped by the Gab pass)? It once called itself here instead of reading the sign-in,
/// which spun for ever in the release build: every Bluesky/Mastodon request hung (Nov 25–28).
fn bsky_on() -> bool {
    !NO_BSKY.try_with(|b| *b).unwrap_or(false) && secret_get("bluesky").is_some()
}
/// Run an "everything" command again for your Gab account (Mastodon parts only), if Gab is connected.
async fn on_gab<F: std::future::Future>(f: F) -> Option<F::Output> {
    if secret_get("gab").is_none() || MASTO_KEY.try_with(|_| ()).is_ok() {
        return None;
    }
    Some(NO_BSKY.scope(true, MASTO_KEY.scope("gab", f)).await)
}
fn merge_conv(mut a: Conversations, b: Option<Conversations>) -> Conversations {
    if let Some(b) = b {
        a.posts.extend(b.posts);
        a.replies.extend(b.replies);
        a.errors.extend(b.errors);
        a.posts.sort_by(|x, y| y.created_at.cmp(&x.created_at));
        a.replies.sort_by(|x, y| y.created_at.cmp(&x.created_at));
    }
    a
}

fn masto_saved() -> Result<Value, String> {
    secret_get(masto_key()).ok_or_else(|| format!("Connect your {} account first.", masto_label()))
}

async fn masto(method: reqwest::Method, path: &str, query: &[(&str, String)], body: Option<Value>) -> Result<Value, String> {
    let m = masto_saved()?;
    let mut req = client().request(method, format!("https://{}{path}", st(&m, "instance"))).query(query).bearer_auth(st(&m, "token"));
    if let Some(b) = &body {
        req = with_json(req, b);
    }
    call(req).await.map_err(|e| {
        if e.0 == 401 { format!("Your {} server signed the app out. Connect the account again.", masto_label()) } else { explain(e) }
    })
}

/// One page of a Mastodon list, and the max_id for the next page (from the Link header), if there's more.
async fn masto_page(path: &str, query: &[(&str, String)]) -> Result<(Value, Option<String>), String> {
    let m = masto_saved()?;
    let resp = client().get(format!("https://{}{path}", st(&m, "instance"))).query(query).bearer_auth(st(&m, "token"))
        .timeout(Duration::from_secs(25)).send().await.map_err(|_| "Couldn't reach your Mastodon server.".to_string())?;
    if !resp.status().is_success() { return Err(format!("Mastodon answered {}", resp.status().as_u16())); }
    let next = resp.headers().get("link").and_then(|v| v.to_str().ok()).and_then(next_max_id);
    let v = resp.json::<Value>().await.unwrap_or(Value::Null);
    Ok((v, next))
}

/// The max_id in a Link header's rel="next" address.
fn next_max_id(link: &str) -> Option<String> {
    link.split(',').find(|p| p.contains("rel=\"next\""))
        .and_then(|p| p.split(['<', '>']).nth(1))
        .and_then(|u| url::Url::parse(u).ok())
        .and_then(|u| u.query_pairs().find(|(k, _)| k == "max_id").map(|(_, v)| v.to_string()))
}

fn masto_person(a: &Value) -> Person {
    let acct = st(a, "acct");
    Person {
        id: st(a, "id"),
        name: Some(st(a, "display_name")).filter(|n| !n.trim().is_empty()).unwrap_or_else(|| acct.clone()),
        avatar: st(a, "avatar_static"),
        url: st(a, "url"),
        handle: format!("@{acct}"),
        bio: clip_about(&html_text(&st(a, "note"))),
    }
}

/// A Mastodon post's words, and the title when it's a blog post that came over the fediverse. Mastodon turns that title
/// into a bold first paragraph with blank lines after it: here it's a line of its own, right above the words, and
/// there's never more than one empty line in a row.
fn masto_text(html: &str) -> (String, String) {
    static HEAD: OnceLock<regex::Regex> = OnceLock::new();
    static GAPS: OnceLock<regex::Regex> = OnceLock::new();
    let head = HEAD.get_or_init(|| regex::Regex::new(r"(?is)^\s*(?:<p>\s*<strong>([^<]+)</strong>\s*</p>|<h[1-6][^>]*>([^<]+)</h[1-6]>)").unwrap());
    let tidy = |t: &str| GAPS.get_or_init(|| regex::Regex::new(r"\n(?:[^\S\n]*\n){2,}").unwrap()).replace_all(&html_text(t), "\n\n").to_string();
    if let Some(c) = head.captures(html) {
        let title = html_text(c.get(1).or_else(|| c.get(2)).map_or("", |m| m.as_str()));
        let body = tidy(&html[c[0].len()..]);
        if !title.is_empty() && !body.is_empty() {
            return (format!("{title}\n{body}"), title);
        }
    }
    (tidy(html), String::new())
}

/// The photos or video a Mastodon post carries itself: the first one's preview and description, and how many there are
fn masto_media_of(s: &Value) -> (String, String, usize) {
    let shown: Vec<&Value> = s["media_attachments"].as_array()
        .map(|a| a.iter().filter(|m| matches!(st(m, "type").as_str(), "image" | "gifv" | "video") && !st(m, "preview_url").is_empty()).collect())
        .unwrap_or_default();
    shown.first().map(|m| (st(m, "preview_url"), st(m, "description"), shown.len())).unwrap_or_default()
}

fn masto_note(s: &Value, kind: &str) -> Note {
    // marked sensitive by its writer: Mastodon hides the pictures until you ask, so none here
    let hidden = s["sensitive"].as_bool().unwrap_or(false);
    let (photo, image_alt, photos) = if hidden { Default::default() } else { masto_media_of(s) };
    // plays in the app when the video is what `image` shows (the first one)
    let video = s["media_attachments"].as_array().filter(|_| !hidden)
        .and_then(|a| a.iter().find(|m| st(m, "preview_url") == photo && matches!(st(m, "type").as_str(), "video" | "gifv")))
        .map(|m| st(m, "url")).filter(|u| u.starts_with("https://")).unwrap_or_default();
    let (text, heading) = masto_text(&st(s, "content"));
    Note {
        network: masto_key().into(),
        id: st(s, "id"),
        url: st(s, "url"),
        author: masto_person(&s["account"]),
        text,
        heading,
        video,
        created_at: st(s, "created_at"),
        replies: s.get("replies_count").and_then(|x| x.as_i64()).unwrap_or(0),
        likes: s.get("favourites_count").and_then(|x| x.as_i64()).unwrap_or(0),
        reposts: s.get("reblogs_count").and_then(|x| x.as_i64()).unwrap_or(0),
        link: st(s, "card.url"),
        link_title: st(s, "card.title"),
        link_description: st(s, "card.description"),
        image: if hidden { String::new() } else if photo.is_empty() { st(s, "card.image") } else { photo },
        image_alt,
        photos,
        parent_id: st(s, "in_reply_to_id"),
        kind: kind.into(),
        // Mastodon 4.5 quotes: shown only once the quoted person allowed it
        quote: s["quote"]["quoted_status"].is_object().then(|| s["quote"]["state"].as_str().map_or(true, |x| x == "accepted"))
            .filter(|ok| *ok).map(|_| Box::new(masto_note(&s["quote"]["quoted_status"], "quote"))),
        ..Default::default()
    }
}

/// "mastodon.social", "https://mastodon.social/", "@me@mastodon.social" → "mastodon.social"
pub fn masto_host(input: &str) -> String {
    let t = input.trim().trim_start_matches("https://").trim_start_matches("http://");
    let t = t.split('/').next().unwrap_or("");
    let t = t.rsplit('@').next().unwrap_or(t);
    t.to_lowercase()
}

// ------------------------------------------------------------------ commands: accounts

#[derive(Serialize, Default)]
pub struct Accounts {
    bluesky: Option<Value>,
    mastodon: Option<Value>,
    /// your Gab account (Gab runs a version of Mastodon; kept apart from your Mastodon account)
    gab: Option<Value>,
    /// your own WordPress site, for notes
    wordpress: Option<Value>,
    /// every WordPress site you've connected ({site, name, active}); the active one is `wordpress`
    wordpress_sites: Vec<Value>,
    /// your Tumblr blog: Writing's home when no WordPress or Micropub site is connected, else a place to copy posts to
    tumblr: Option<Value>,
    /// your Micro.blog, Pika or other IndieWeb site (Micropub): Writing's home when no WordPress site is connected
    micropub: Option<Value>,
    /// your YouTube channel (Plus: manage it from Videos)
    youtube: Option<Value>,
    /// your Flickr account, for the Flickr tab (photos from your contacts, your photos, uploads)
    flickr: Option<Value>,
    /// where Writing, notes, replies and reposts go: the WordPress site, else the Tumblr blog ({kind, site, name})
    site: Option<Value>,
}

#[tauri::command(async)]
pub fn social_accounts() -> Accounts {
    Accounts {
        bluesky: secret_get("bluesky").map(|v| json!({ "handle": format!("@{}", st(&v, "handle")) })),
        mastodon: secret_get("mastodon").map(|v| json!({ "handle": format!("@{}@{}", st(&v, "acct"), st(&v, "instance")) })),
        gab: secret_get("gab").map(|v| json!({ "handle": format!("@{}", st(&v, "acct")), "instance": st(&v, "instance") })),
        wordpress: secret_get("wordpress").map(|v| json!({ "site": st(&v, "site"), "name": st(&v, "name"), "user": st(&v, "user"), "wpcom": wp_is_com(&v) })),
        wordpress_sites: wp_sites_list(),
        tumblr: crate::tumblr::account(),
        site: secret_get("wordpress")
            .map(|v| json!({ "kind": "wordpress", "site": st(&v, "site"), "name": st(&v, "name") }))
            .or_else(|| crate::micropub::account().map(|m| json!({ "kind": "micropub", "site": st(&m, "site"), "name": st(&m, "name"), "service": st(&m, "service") })))
            .or_else(|| crate::tumblr::account().map(|t| json!({ "kind": "tumblr", "site": st(&t, "site").trim_end_matches('/'), "name": st(&t, "name"), "blog": st(&t, "blog") }))),
        micropub: crate::micropub::account(),
        youtube: crate::ychannel::account(),
        flickr: crate::flickr::account(),
    }
}

#[tauri::command]
pub async fn bsky_connect(handle: String, password: String) -> Result<Accounts, String> {
    let password = password.trim().to_string();
    if handle.trim().is_empty() || password.is_empty() {
        return Err("Type your Bluesky handle and an App Password.".into());
    }
    let s = bsky_login(&handle, &password).await?;
    secret_set("bluesky", &json!({ "did": s.did, "handle": s.handle, "password": password }))?;
    *bsky_slot().lock().await = Some(s);
    Ok(social_accounts())
}

fn masto_pending() -> &'static Mutex<Option<Value>> {
    static P: OnceLock<Mutex<Option<Value>>> = OnceLock::new();
    P.get_or_init(|| Mutex::new(None))
}

/// Step one: register the app with your server and return the page where you approve it.
#[tauri::command]
pub async fn masto_begin(server: String) -> Result<String, String> {
    let host = masto_host(&server);
    if !host.contains('.') {
        return Err("Type your Mastodon server, like mastodon.social.".into());
    }
    let app = call(with_json(
        client().post(format!("https://{host}/api/v1/apps")),
        &json!({ "client_name": "The Reading Room", "redirect_uris": OOB, "scopes": MASTO_SCOPES, "website": "https://readingroomapp.com/" }),
    ))
    .await
    .map_err(|e| if e.0 == 0 { format!("Couldn't reach {host}. Check the server name.") } else { explain(e) })?;
    let (id, secret) = (st(&app, "client_id"), st(&app, "client_secret"));
    if id.is_empty() {
        return Err(if masto_key() == "gab" { "Gab didn't let the app register. Gab may not allow outside apps right now.".to_string() } else { format!("{host} didn't let the app register. It may not be a Mastodon server.") });
    }
    *masto_pending().lock().await = Some(json!({ "instance": host, "client_id": id, "client_secret": secret, "slot": masto_key() }));
    let mut u = url::Url::parse(&format!("https://{host}/oauth/authorize")).map_err(|e| e.to_string())?;
    u.query_pairs_mut()
        .append_pair("client_id", &id)
        .append_pair("scope", MASTO_SCOPES)
        .append_pair("redirect_uri", OOB)
        .append_pair("response_type", "code");
    Ok(u.to_string())
}

/// Step two: the code your server showed after you approved the app.
#[tauri::command]
pub async fn masto_finish(code: String) -> Result<Accounts, String> {
    let p = masto_pending().lock().await.clone().ok_or("Start again: type your server and press Continue.")?;
    let host = st(&p, "instance");
    let tok = call(with_json(
        client().post(format!("https://{host}/oauth/token")),
        &json!({ "grant_type": "authorization_code", "code": code.trim(), "client_id": st(&p, "client_id"),
                 "client_secret": st(&p, "client_secret"), "redirect_uri": OOB, "scope": MASTO_SCOPES }),
    ))
    .await
    .map_err(|e| if e.0 == 400 || e.0 == 401 { "That code didn't work. Copy the whole code from the page and try again.".to_string() } else { explain(e) })?;
    let token = st(&tok, "access_token");
    let me = call(client().get(format!("https://{host}/api/v1/accounts/verify_credentials")).bearer_auth(&token)).await.map_err(explain)?;
    let slot = if st(&p, "slot") == "gab" { "gab" } else { "mastodon" };
    secret_set(slot, &json!({ "instance": host, "token": token, "acct": st(&me, "acct"), "id": st(&me, "id") }))?;
    *masto_pending().lock().await = None;
    Ok(social_accounts())
}

#[tauri::command]
pub async fn social_disconnect(network: String) -> Accounts {
    secret_delete(&network);
    if network == "wordpress" {
        let mut others = wp_others();
        if !others.is_empty() {
            let next = others.remove(0);
            if secret_set("wordpress", &next).is_ok() {
                let _ = wp_others_set(&others);
            }
        }
    }
    if network == "bluesky" {
        *bsky_slot().lock().await = None;
    }
    social_accounts()
}

// ------------------------------------------------------------------ commands: posting and conversations

#[derive(Serialize)]
pub struct Posted {
    network: String,
    url: String,
    error: String,
    /// posted, but not quite as asked (a photo the server wouldn't take)
    warning: String,
}

/// Post a story with your note to the networks you chose.
#[tauri::command]
pub async fn social_post(networks: Vec<String>, text: String, link: String, title: String, description: String, image: String) -> Vec<Posted> {
    let mut out = Vec::new();
    for n in networks {
        let r = match n.as_str() {
            "bluesky" => bsky_post(text.trim(), &link, &title, &description, &image).await,
            "mastodon" | "gab" => MASTO_KEY.scope(if n == "gab" { "gab" } else { "mastodon" }, async {
                let status = if link.is_empty() { text.trim().to_string() } else if text.trim().is_empty() { link.clone() } else { format!("{}\n\n{link}", text.trim()) };
                masto(reqwest::Method::POST, "/api/v1/statuses", &[], Some(json!({ "status": status, "visibility": "public" })))
                    .await
                    .map(|v| st(&v, "url"))
            }).await,
            // a story shared from the Share menu: your words, and the story as a card that Tumblr fills in from its page
            "tumblr" => crate::tumblr::share(text.trim(), &link, "", "", "", None).await,
            _ => Err("Unknown network.".into()),
        };
        out.push(match r {
            Ok(url) => Posted { network: n, url, error: String::new(), warning: String::new() },
            Err(error) => Posted { network: n, url: String::new(), error, warning: String::new() },
        });
    }
    out
}

#[derive(Serialize, Default)]
pub struct Conversations {
    posts: Vec<Note>,
    replies: Vec<Note>,
    errors: Vec<String>,
}

/// Your recent posts that share a link (with their reply counts), and replies and mentions to you.
async fn social_conversations_one() -> Conversations {
    let mut c = Conversations::default();
    if bsky_on() {
        match bsky_conversations().await {
            Ok((p, r)) => {
                c.posts.extend(p);
                c.replies.extend(r);
            }
            Err(e) => c.errors.push(format!("Bluesky: {e}")),
        }
    }
    if masto_saved().is_ok() {
        match masto_conversations().await {
            Ok((p, r)) => {
                c.posts.extend(p);
                c.replies.extend(r);
            }
            Err(e) => c.errors.push(format!("{}: {e}", masto_label())),
        }
    }
    c.posts.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    c.replies.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    c
}

async fn bsky_conversations() -> Result<(Vec<Note>, Vec<Note>), String> {
    let s = bsky_session(false).await?;
    let feed = bsky(true, "app.bsky.feed.getAuthorFeed", &[("actor", s.did.clone()), ("filter", "posts_no_replies".into()), ("limit", "50".into())], None).await?;
    let posts = feed["feed"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter(|x| x.get("reason").is_none()) // not reposts
                .map(|x| bsky_note(&x["post"], "post"))
                .collect()
        })
        .unwrap_or_default();
    let notes = bsky(true, "app.bsky.notification.listNotifications", &[("limit", "50".into())], None).await?;
    let said: Vec<&Value> = notes["notifications"].as_array()
        .map(|a| a.iter().filter(|x| matches!(st(x, "reason").as_str(), "reply" | "mention" | "quote")).collect())
        .unwrap_or_default();
    // a notification has the words but no pictures: get the posts themselves, 25 at a time (the most it allows)
    let mut full = std::collections::HashMap::new();
    for few in said.chunks(25) {
        let uris: Vec<(&str, String)> = few.iter().map(|x| ("uris", st(x, "uri"))).collect();
        if let Ok(v) = bsky(true, "app.bsky.feed.getPosts", &uris, None).await {
            for p in v["posts"].as_array().cloned().unwrap_or_default() {
                full.insert(st(&p, "uri"), p);
            }
        }
    }
    let replies = said
        .iter()
        .map(|x| {
            let bare = json!({ "uri": x["uri"], "cid": x["cid"], "author": x["author"], "record": x["record"] });
            let mut n = bsky_note(full.get(&st(x, "uri")).unwrap_or(&bare), &st(x, "reason"));
            n.created_at = Some(st(x, "record.createdAt")).filter(|d| !d.is_empty()).unwrap_or_else(|| st(x, "indexedAt"));
            n
        })
        .collect();
    Ok((posts, replies))
}

async fn masto_conversations() -> Result<(Vec<Note>, Vec<Note>), String> {
    let m = masto_saved()?;
    let id = st(&m, "id");
    let list = masto(reqwest::Method::GET, &format!("/api/v1/accounts/{id}/statuses"),
        &[("exclude_replies", "true".into()), ("exclude_reblogs", "true".into()), ("limit", "40".into())], None).await?;
    let posts = list
        .as_array()
        .map(|a| {
            a.iter()
                .map(|s| masto_note(s, "post"))
                .collect()
        })
        .unwrap_or_default();
    let notes = masto(reqwest::Method::GET, "/api/v1/notifications", &[("types[]", "mention".into()), ("limit", "40".into())], None).await?;
    let replies = notes
        .as_array()
        .map(|a| {
            a.iter()
                .filter(|x| x.get("status").is_some_and(|s| s.is_object()))
                .map(|x| masto_note(&x["status"], if st(x, "status.in_reply_to_id").is_empty() { "mention" } else { "reply" }))
                .collect()
        })
        .unwrap_or_default();
    Ok((posts, replies))
}

/// The replies under one of your posts, in conversation order, each with how deep it sits.
#[tauri::command]
pub async fn social_thread(network: String, id: String) -> Result<Vec<Note>, String> {
    if network == "gab" && MASTO_KEY.try_with(|_| ()).is_err() {
        return MASTO_KEY.scope("gab", Box::pin(social_thread("mastodon".into(), id))).await;
    }
    if network == "bluesky" {
        let t = bsky(true, "app.bsky.feed.getPostThread", &[("uri", id.clone()), ("depth", "8".into()), ("parentHeight", "0".into())], None).await?;
        let root = &t["thread"]["post"];
        let (root_id, root_cid) = (st(root, "uri"), st(root, "cid"));
        let mut out = Vec::new();
        fn walk(node: &Value, depth: usize, root: (&str, &str), out: &mut Vec<Note>) {
            let mut kids: Vec<&Value> = node["replies"].as_array().map(|a| a.iter().filter(|r| r.get("post").is_some()).collect()).unwrap_or_default();
            kids.sort_by_key(|r| st(&r["post"], "record.createdAt"));
            for r in kids {
                let mut n = bsky_note(&r["post"], "reply");
                n.depth = depth;
                n.root_id = root.0.into();
                n.root_cid = root.1.into();
                out.push(n);
                walk(r, depth + 1, root, out);
            }
        }
        walk(&t["thread"], 1, (&root_id, &root_cid), &mut out);
        Ok(out)
    } else {
        let ctx = masto(reqwest::Method::GET, &format!("/api/v1/statuses/{id}/context"), &[], None).await?;
        let all: Vec<Note> = ctx["descendants"].as_array().map(|a| a.iter().map(|s| masto_note(s, "reply")).collect()).unwrap_or_default();
        Ok(order_thread(&id, all))
    }
}

/// The whole conversation a post belongs to, from the post that started it down through every reply,
/// yours included, in conversation order. The first note is the one that started it (depth 0).
#[tauri::command]
pub async fn social_whole(network: String, id: String, root: String) -> Result<Vec<Note>, String> {
    if network == "gab" && MASTO_KEY.try_with(|_| ()).is_err() {
        return MASTO_KEY.scope("gab", Box::pin(social_whole("mastodon".into(), id, root))).await;
    }
    if network == "bluesky" {
        let top = if root.is_empty() { id.clone() } else { root };
        let t = bsky(true, "app.bsky.feed.getPostThread", &[("uri", top), ("depth", "40".into()), ("parentHeight", "0".into())], None).await?;
        let first = &t["thread"]["post"];
        if first.is_null() {
            return Err("Bluesky couldn't find that conversation. It may have been deleted.".into());
        }
        let (root_id, root_cid) = (st(first, "uri"), st(first, "cid"));
        let mut head = bsky_note(first, "post");
        head.root_id = root_id.clone();
        head.root_cid = root_cid.clone();
        let mut out = vec![head];
        fn walk(node: &Value, depth: usize, root: (&str, &str), out: &mut Vec<Note>) {
            let mut kids: Vec<&Value> = node["replies"].as_array().map(|a| a.iter().filter(|r| r.get("post").is_some()).collect()).unwrap_or_default();
            kids.sort_by_key(|r| st(&r["post"], "record.createdAt"));
            for r in kids {
                let mut n = bsky_note(&r["post"], "reply");
                n.depth = depth;
                n.root_id = root.0.into();
                n.root_cid = root.1.into();
                out.push(n);
                walk(r, depth + 1, root, out);
            }
        }
        walk(&t["thread"], 1, (&root_id, &root_cid), &mut out);
        Ok(out)
    } else {
        // find where it started, then everything under that
        let ctx = masto(reqwest::Method::GET, &format!("/api/v1/statuses/{id}/context"), &[], None).await?;
        let top_id = ctx["ancestors"].as_array().and_then(|a| a.first()).map(|s| st(s, "id")).unwrap_or_else(|| id.clone());
        let first = masto(reqwest::Method::GET, &format!("/api/v1/statuses/{top_id}"), &[], None).await?;
        let all_ctx = if top_id == id { ctx } else { masto(reqwest::Method::GET, &format!("/api/v1/statuses/{top_id}/context"), &[], None).await? };
        let all: Vec<Note> = all_ctx["descendants"].as_array().map(|a| a.iter().map(|s| masto_note(s, "reply")).collect()).unwrap_or_default();
        let mut out = vec![masto_note(&first, "post")];
        out.extend(order_thread(&top_id, all));
        Ok(out)
    }
}

/// Put replies under their parents, depth first.
pub fn order_thread(root: &str, all: Vec<Note>) -> Vec<Note> {
    fn add(parent: &str, depth: usize, all: &[Note], out: &mut Vec<Note>) {
        let mut kids: Vec<&Note> = all.iter().filter(|n| n.parent_id == parent).collect();
        kids.sort_by(|a, b| a.created_at.cmp(&b.created_at));
        for k in kids {
            let mut n = k.clone();
            n.depth = depth;
            let id = n.id.clone();
            out.push(n);
            if depth < 12 {
                add(&id, depth + 1, all, out);
            }
        }
    }
    let mut out = Vec::new();
    add(root, 1, &all, &mut out);
    out
}

/// Answer a reply (or reply to your own post) on its network.
#[tauri::command]
pub async fn social_reply(network: String, text: String, parent_id: String, parent_cid: String, root_id: String, root_cid: String) -> Result<String, String> {
    if network == "gab" && MASTO_KEY.try_with(|_| ()).is_err() {
        return MASTO_KEY.scope("gab", Box::pin(social_reply("mastodon".into(), text, parent_id, parent_cid, root_id, root_cid))).await;
    }
    let text = text.trim().to_string();
    if text.is_empty() {
        return Err("Write something first.".into());
    }
    if network == "bluesky" {
        let s = bsky_session(false).await?;
        let (root_id, root_cid) = if root_id.is_empty() { (parent_id.clone(), parent_cid.clone()) } else { (root_id, root_cid) };
        let mut record = json!({
            "$type": "app.bsky.feed.post", "text": text, "langs": ["en"],
            "createdAt": chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
            "reply": { "root": { "uri": root_id, "cid": root_cid }, "parent": { "uri": parent_id, "cid": parent_cid } },
        });
        let facets = link_facets(&text);
        if !facets.is_empty() {
            record["facets"] = Value::Array(facets);
        }
        let v = bsky(false, "com.atproto.repo.createRecord", &[], Some(json!({ "repo": s.did, "collection": "app.bsky.feed.post", "record": record }))).await?;
        Ok(bsky_web_url(&st(&v, "uri"), &s.handle))
    } else {
        let v = masto(reqwest::Method::POST, "/api/v1/statuses", &[], Some(json!({ "status": text, "in_reply_to_id": parent_id, "visibility": "public" }))).await?;
        Ok(st(&v, "url"))
    }
}

#[derive(Serialize, Debug, Default)]
pub struct Resolved {
    network: String,
    id: String,
    cid: String,
    root_id: String,
    root_cid: String,
    handle: String,
    name: String,
    text: String,
}

/// A post on the web (bsky.app/profile/x/post/y, or a Mastodon post anywhere) as a post your connected account
/// can reply to, so Write back answers it from the app instead of a website you'd have to sign in to.
#[tauri::command]
pub async fn social_resolve(url: String) -> Result<Resolved, String> {
    static BSKY: OnceLock<regex::Regex> = OnceLock::new();
    if let Some(c) = BSKY.get_or_init(|| regex::Regex::new(r"bsky\.app/profile/([^/]+)/post/([A-Za-z0-9]+)").unwrap()).captures(&url) {
        if secret_get("bluesky").is_none() { return Err("Connect Bluesky to reply from the app.".into()); }
        let (who, rkey) = (c[1].to_string(), c[2].to_string());
        let did = if who.starts_with("did:") { who } else { bsky_resolve(&who).await?.0 };
        let uri = format!("at://{did}/app.bsky.feed.post/{rkey}");
        let v = bsky(true, "app.bsky.feed.getPosts", &[("uris", uri.clone())], None).await?;
        let p = v["posts"].as_array().and_then(|a| a.first()).cloned().ok_or("That Bluesky post couldn't be found.")?;
        let root = &p["record"]["reply"]["root"];
        let a = bsky_person(&p["author"]);
        return Ok(Resolved { network: "bluesky".into(), id: st(&p, "uri"), cid: st(&p, "cid"), root_id: st(root, "uri"), root_cid: st(root, "cid"),
            handle: a.handle, name: a.name, text: st(&p, "record.text") });
    }
    if MASTO_KEY.try_with(|_| ()).is_err() {
        if let Some(g) = secret_get("gab") {
            let host = st(&g, "instance");
            if !host.is_empty() && url::Url::parse(&url).ok().and_then(|u| u.host_str().map(|h| h.trim_start_matches("www.") == host.trim_start_matches("www."))).unwrap_or(false) {
                return MASTO_KEY.scope("gab", Box::pin(social_resolve(url))).await;
            }
        }
    }
    if masto_saved().is_err() { return Err(format!("Connect {} to reply from the app.", masto_label())); }
    let v = masto(reqwest::Method::GET, "/api/v2/search", &[("q", url.clone()), ("type", "statuses".into()), ("resolve", "true".into()), ("limit", "1".into())], None).await?;
    let p = v["statuses"].as_array().and_then(|a| a.first()).cloned().ok_or("That post couldn't be found from your Mastodon server.")?;
    let a = masto_person(&p["account"]);
    Ok(Resolved { network: masto_key().into(), id: st(&p, "id"), handle: a.handle, name: a.name, text: html_text(&st(&p, "content")), ..Default::default() })
}

/// Mute or block someone, or report a post, with the network's own tools.
#[tauri::command]
pub async fn social_moderate(network: String, action: String, person: String, post_id: String, post_cid: String, reason: String) -> Result<(), String> {
    if network == "gab" && MASTO_KEY.try_with(|_| ()).is_err() {
        return MASTO_KEY.scope("gab", Box::pin(social_moderate("mastodon".into(), action, person, post_id, post_cid, reason))).await;
    }
    match (network.as_str(), action.as_str()) {
        ("bluesky", "mute") => bsky(false, "app.bsky.graph.muteActor", &[], Some(json!({ "actor": person }))).await.map(|_| ()),
        ("bluesky", "block") => {
            let s = bsky_session(false).await?;
            let record = json!({ "$type": "app.bsky.graph.block", "subject": person, "createdAt": chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string() });
            bsky(false, "com.atproto.repo.createRecord", &[], Some(json!({ "repo": s.did, "collection": "app.bsky.graph.block", "record": record }))).await.map(|_| ())
        }
        // An account itself (a spam follower) when there's no post
        ("bluesky", "report") if post_id.is_empty() => bsky(false, "com.atproto.moderation.createReport", &[], Some(json!({
            "reasonType": if reason == "spam" { "com.atproto.moderation.defs#reasonSpam" } else { "com.atproto.moderation.defs#reasonOther" },
            "reason": if reason == "spam" { "Spam account" } else { reason.as_str() },
            "subject": { "$type": "com.atproto.admin.defs#repoRef", "did": person },
        }))).await.map(|_| ()),
        ("bluesky", "report") => bsky(false, "com.atproto.moderation.createReport", &[], Some(json!({
            "reasonType": "com.atproto.moderation.defs#reasonOther", "reason": reason,
            "subject": { "$type": "com.atproto.repo.strongRef", "uri": post_id, "cid": post_cid },
        }))).await.map(|_| ()),
        ("mastodon", "mute") => masto(reqwest::Method::POST, &format!("/api/v1/accounts/{person}/mute"), &[], Some(json!({}))).await.map(|_| ()),
        ("mastodon", "block") => masto(reqwest::Method::POST, &format!("/api/v1/accounts/{person}/block"), &[], Some(json!({}))).await.map(|_| ()),
        ("mastodon", "report") => {
            let ids: Vec<&str> = if post_id.is_empty() { vec![] } else { vec![post_id.as_str()] };
            let mut body = json!({ "account_id": person, "status_ids": ids, "comment": if reason == "spam" { "Spam account" } else { reason.as_str() }, "forward": true });
            if reason == "spam" { body["category"] = json!("spam"); }
            masto(reqwest::Method::POST, "/api/v1/reports", &[], Some(body)).await.map(|_| ())
        }
        _ => Err("That can't be done here.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_can_be_messaged_on_bluesky() {
        let p = json!({ "did": "did:b", "handle": "ben.example", "displayName": "Ben" });
        let convo = json!({ "id": "c1", "members": [{ "did": "did:me", "handle": "me.example" }, p.clone()], "unreadCount": 1, "status": "request" });
        let r = chat_reach(&p, Some(&json!({ "canChat": true, "convo": convo })), "did:me");
        assert_eq!((r["can"].as_bool(), st(&r, "chat.id"), r["chat"]["request"].as_bool()), (Some(true), "c1".into(), Some(true)));
        assert_eq!(r["chat"]["with"].as_array().unwrap().len(), 1);
        // they don't take messages from you, and there's no chat yet
        let r = chat_reach(&p, Some(&json!({ "canChat": false })), "did:me");
        assert!(r["can"] == false && r["chat"].is_null() && r["needs_pw"] == false);
        // your App Password doesn't allow messages
        let r = chat_reach(&p, None, "did:me");
        assert!(r["can"] == false && r["needs_pw"] == true);
        // you blocked them, or it's you
        let b = json!({ "did": "did:b", "handle": "ben.example", "viewer": { "blocking": "at://x" } });
        assert!(chat_reach(&b, Some(&json!({ "canChat": true })), "did:me")["can"] == false);
        assert!(chat_reach(&p, Some(&json!({ "canChat": true })), "did:b")["can"] == false);
    }

    #[test]
    fn weeknotes_pictures_and_players_go_and_come_back() {
        let text = "## What I read\n\n[A post](https://kev.example/p) — Kev\n\n![](https://kev.example/a.jpg?w=800&h=1)\n\n> The start of it.\n\n[A video](https://www.youtube.com/watch?v=abcdefghijk) — Jo\n\nhttps://www.youtube.com/watch?v=abcdefghijk";
        let html = note_html(text);
        assert!(html.contains("<!-- wp:image -->\n<figure class=\"wp-block-image\"><img src=\"https://kev.example/a.jpg?w=800&amp;h=1\" alt=\"\"/></figure>"));
        assert!(html.contains("<!-- wp:embed"));
        let back = html_text(&media_lines(&html));
        assert!(back.contains("![](https://kev.example/a.jpg?w=800&h=1)"), "{back}");
        assert!(back.contains("\nhttps://www.youtube.com/watch?v=abcdefghijk"), "{back}");
        assert!(!media_lines(&html).contains("<figure"));
        // one with a caption stays for WordPress
        let cap = "<!-- wp:image -->\n<figure class=\"wp-block-image\"><img src=\"https://x.example/a.jpg\" alt=\"\"/><figcaption>Hi</figcaption></figure>\n<!-- /wp:image -->";
        assert!(media_lines(cap).contains("<figure"));
    }

    #[test]
    fn mastodon_html_becomes_text() {
        assert_eq!(html_text("<p>Hi <span class=\"h-card\"><a href=\"x\">@<span>kev</span></a></span> &amp; all</p><p>Second<br>line</p>"), "Hi @kev & all\n\nSecond\nline");
    }

    #[test]
    fn links_get_facets_with_byte_offsets() {
        let f = link_facets("Read “this”: https://kev.example/post. Nice");
        assert_eq!(f.len(), 1);
        let start = f[0]["index"]["byteStart"].as_u64().unwrap() as usize;
        let end = f[0]["index"]["byteEnd"].as_u64().unwrap() as usize;
        assert_eq!(&"Read “this”: https://kev.example/post. Nice"[start..end], "https://kev.example/post");
    }

    #[test]
    fn server_names_are_tidied() {
        assert_eq!(masto_host("https://Mastodon.Social/about"), "mastodon.social");
        assert_eq!(masto_host("@me@fosstodon.org"), "fosstodon.org");
    }

    #[test]
    fn threads_nest_under_parents() {
        let n = |id: &str, parent: &str, at: &str| Note { id: id.into(), parent_id: parent.into(), created_at: at.into(), ..Default::default() };
        let out = order_thread("root", vec![n("b", "root", "2"), n("c", "a", "3"), n("a", "root", "1"), n("x", "elsewhere", "0")]);
        let got: Vec<(String, usize)> = out.iter().map(|n| (n.id.clone(), n.depth)).collect();
        assert_eq!(got, vec![("a".into(), 1), ("c".into(), 2), ("b".into(), 1)]);
    }
}


// ------------------------------------------------------------------ Conversations: you, your followers, and what people share

#[derive(Serialize, Default, Debug)]
pub struct Profile {
    network: String,
    handle: String,
    name: String,
    avatar: String,
    url: String,
    followers: i64,
    following: i64,
    posts: i64,
}

/// Your own profile on each connected network, with follower, following and post counts.
async fn social_profiles_one() -> Vec<Profile> {
    let mut out = Vec::new();
    if bsky_on() {
        if let Ok(s) = bsky_session(false).await {
            if let Ok(p) = bsky(true, "app.bsky.actor.getProfile", &[("actor", s.did.clone())], None).await {
                let n = |k: &str| p.get(k).and_then(|x| x.as_i64()).unwrap_or(0);
                out.push(Profile {
                    network: "bluesky".into(), handle: format!("@{}", st(&p, "handle")),
                    name: Some(st(&p, "displayName")).filter(|x| !x.trim().is_empty()).unwrap_or_else(|| st(&p, "handle")),
                    avatar: st(&p, "avatar"), url: format!("https://bsky.app/profile/{}", st(&p, "handle")),
                    followers: n("followersCount"), following: n("followsCount"), posts: n("postsCount"),
                });
            }
        }
    }
    if let Ok(m) = masto_saved() {
        if let Ok(p) = masto(reqwest::Method::GET, "/api/v1/accounts/verify_credentials", &[], None).await {
            let n = |k: &str| p.get(k).and_then(|x| x.as_i64()).unwrap_or(0);
            out.push(Profile {
                network: masto_key().into(), handle: format!("@{}@{}", st(&p, "acct"), st(&m, "instance")),
                name: Some(st(&p, "display_name")).filter(|x| !x.trim().is_empty()).unwrap_or_else(|| st(&p, "acct")),
                avatar: st(&p, "avatar_static"), url: st(&p, "url"),
                followers: n("followers_count"), following: n("following_count"), posts: n("statuses_count"),
            });
        }
    }
    out
}

/// The first web address in a bit of text, if it looks like someone's own site (not a social network).
pub fn own_site(text: &str) -> String {
    static URL: OnceLock<regex::Regex> = OnceLock::new();
    let skip = ["bsky.app", "mastodon", "twitter.com", "x.com", "instagram.com", "threads.net", "facebook.com", "linkedin.com",
        "youtube.com", "tiktok.com", "linktr.ee", "github.com", "patreon.com", "ko-fi.com", "buymeacoffee.com", "paypal", "venmo"];
    // Without https:// in front, only addresses ending like a website count ("St.Louis" isn't one)
    let tlds = ["com", "net", "org", "blog", "io", "dev", "me", "co", "uk", "ca", "au", "de", "fr", "nl", "info", "xyz", "page", "site",
        "website", "online", "ink", "pub", "life", "world", "space", "studio", "design", "photo", "photography", "art", "us", "eu", "ie", "nz"];
    URL.get_or_init(|| regex::Regex::new(r#"(?i)\b(https?://)?((?:[a-z0-9-]+\.)+[a-z]{2,})(/[^\s<>"]*)?"#).unwrap())
        .captures_iter(text)
        .filter(|c| c.get(1).is_some() || tlds.contains(&c[2].rsplit('.').next().unwrap_or("").to_lowercase().as_str()))
        .map(|c| c[2].to_lowercase())
        .find(|h| !skip.iter().any(|s| h.contains(s)) && !h.ends_with(".social") && h.contains('.'))
        .map(|h| format!("https://{h}/"))
        .unwrap_or_default()
}

#[derive(Serialize, Debug)]
pub struct Follower {
    network: String,
    person: Person,
    followed_at: String,
    following: bool,
    blog: String,
}

/// People who followed you lately, whether you follow them back, and their blog if they have one.
async fn social_followers_one() -> Vec<Follower> {
    let mut out = Vec::new();
    if bsky_on() {
        if let Ok(v) = bsky(true, "app.bsky.notification.listNotifications", &[("limit", "60".into()), ("reasons", "follow".into())], None).await {
            for x in v["notifications"].as_array().cloned().unwrap_or_default() {
                if st(&x, "reason") != "follow" {
                    continue;
                }
                let a = &x["author"];
                out.push(Follower {
                    network: "bluesky".into(), person: bsky_person(a), followed_at: st(&x, "indexedAt"),
                    following: bsky_following(a), blog: bsky_blog(a),
                });
            }
        }
    }
    if masto_saved().is_ok() {
        if let Ok(v) = masto(reqwest::Method::GET, "/api/v1/notifications", &[("types[]", "follow".into()), ("limit", "40".into())], None).await {
            let list = v.as_array().cloned().unwrap_or_default();
            let ids: Vec<(&str, String)> = list.iter().map(|x| ("id[]", st(x, "account.id"))).collect();
            let rel = if ids.is_empty() { Value::Null } else { masto(reqwest::Method::GET, "/api/v1/accounts/relationships", &ids, None).await.unwrap_or(Value::Null) };
            for x in &list {
                let a = &x["account"];
                let id = st(a, "id");
                let following = rel.as_array().and_then(|r| r.iter().find(|r| st(r, "id") == id)).and_then(|r| r.get("following")).and_then(|f| f.as_bool()).unwrap_or(false);
                out.push(Follower { network: masto_key().into(), person: masto_person(a), followed_at: st(x, "created_at"), following, blog: masto_blog(a) });
            }
        }
    }
    out.sort_by(|a, b| b.followed_at.cmp(&a.followed_at));
    out
}

/// A Bluesky account's own site: a handle on their own domain, or an address in their bio.
fn bsky_blog(a: &Value) -> String {
    let handle = st(a, "handle");
    if !handle.ends_with(".bsky.social") && handle.contains('.') && !handle.ends_with(".bsky.team") { format!("https://{handle}/") } else { own_site(&st(a, "description")) }
}
fn bsky_following(a: &Value) -> bool {
    a.get("viewer").and_then(|v| v.get("following")).map(|f| f.is_string()).unwrap_or(false)
}
/// A Mastodon account's own site: a verified website field first, then any site in their fields or bio.
fn masto_blog(a: &Value) -> String {
    let fields = a.get("fields").and_then(|f| f.as_array()).cloned().unwrap_or_default();
    let verified = fields.iter().find(|f| !st(f, "verified_at").is_empty()).map(|f| own_site(&html_text(&st(f, "value")))).unwrap_or_default();
    let any = fields.iter().map(|f| own_site(&html_text(&st(f, "value")))).find(|u| !u.is_empty()).unwrap_or_default();
    [verified, any, own_site(&html_text(&st(a, "note")))].into_iter().find(|u| !u.is_empty()).unwrap_or_default()
}

#[derive(Serialize, Debug)]
pub struct SiteAccounts {
    site: String,
    links: Vec<crate::reply::Link>,
    /// The site's own icon (its apple-touch-icon or the largest icon it lists), for the writer's face
    icon: String,
    /// How the site describes its writer: their h-card note, else the page's description
    about: String,
}

/// One tidy paragraph, at most about 300 characters, cut at a word.
pub fn clip_about(t: &str) -> String {
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() <= 300 { return t; }
    let cut: String = t.chars().take(300).collect();
    format!("{}…", cut.rsplit_once(' ').map(|(a, _)| a).unwrap_or(&cut).trim_end_matches(|c: char| c == ',' || c == ';' || c == ':'))
}

/// How a personal site describes the person: the bio in their h-card (p-note) if they have one, else the page's
/// own description. Leaves out the stock lines blogging tools fill in.
pub fn site_about(html: &str) -> String {
    let head = &html[..html.len().min(400_000)];
    static NOTE: OnceLock<regex::Regex> = OnceLock::new();
    let mut note = String::new();
    if let Some(c) = NOTE.get_or_init(|| regex::Regex::new(r#"(?is)<([a-z0-9]+)\b[^>]*\bclass\s*=\s*["'][^"']*\bp-note\b[^"']*["'][^>]*>"#).unwrap()).captures(head) {
        let tag = c[1].to_lowercase();
        let rest = &head[c.get(0).unwrap().end()..];
        let end = rest.to_lowercase().find(&format!("</{tag}>")).unwrap_or(rest.len().min(2000));
        note = html_text(&rest[..end.min(4000)]);
    }
    let picked = [note, crate::share::meta(head, &["description", "og:description"])]
        .into_iter()
        .map(|t| clip_about(&t))
        .find(|t| {
            let l = t.to_lowercase();
            t.chars().count() >= 12 && !l.contains("just another wordpress") && !l.contains("lorem ipsum") && !l.starts_with("welcome to my")
        })
        .unwrap_or_default();
    picked
}

/// The best picture a site gives for itself: an apple-touch-icon, else the largest rel="icon" (SVG counts as
/// large), else /favicon.ico is left to the app to skip (too small to use as a face).
pub fn site_icon(html: &str, base: &url::Url) -> String {
    static LINK: OnceLock<regex::Regex> = OnceLock::new();
    static ATTR: OnceLock<regex::Regex> = OnceLock::new();
    let attr = |tag: &str, name: &str| -> String {
        ATTR.get_or_init(|| regex::Regex::new(r#"(?is)([a-z-]+)\s*=\s*("([^"]*)"|'([^']*)')"#).unwrap())
            .captures_iter(tag)
            .find(|c| c[1].eq_ignore_ascii_case(name))
            .map(|c| c.get(3).or(c.get(4)).map(|m| m.as_str().to_string()).unwrap_or_default())
            .unwrap_or_default()
    };
    let head = &html[..html.len().min(200_000)];
    let mut best: Option<(i64, String)> = None;
    for m in LINK.get_or_init(|| regex::Regex::new(r#"(?is)<link\b[^>]*>"#).unwrap()).find_iter(head) {
        let tag = m.as_str();
        let rel = attr(tag, "rel").to_lowercase();
        let href = html_escape::decode_html_entities(&attr(tag, "href")).to_string();
        if href.is_empty() || href.starts_with("data:") { continue; }
        let size = attr(tag, "sizes").split(|c: char| c == 'x' || c == 'X').next().and_then(|n| n.trim().parse::<i64>().ok()).unwrap_or(0);
        let score = if rel.contains("apple-touch-icon") { 1000 + size.max(180) }
            else if rel.split_whitespace().any(|r| r == "icon") { if href.to_lowercase().ends_with(".svg") { 900 } else { size } }
            else { continue };
        // tiny favicons look like smudges at face size
        if score < 64 { continue; }
        if let Ok(u) = base.join(&href) {
            if matches!(u.scheme(), "http" | "https") && best.as_ref().map_or(true, |(b, _)| score > *b) { best = Some((score, u.to_string())); }
        }
    }
    best.map(|(_, u)| u).unwrap_or_default()
}

/// The Mastodon and Bluesky accounts people list on their own sites (rel="me" links, fediverse:creator),
/// so their blog, toots and skeets can be known as one person, and you can follow them there.
#[tauri::command]
pub async fn site_accounts(sites: Vec<String>) -> Vec<SiteAccounts> {
    use futures::stream::{self, StreamExt};
    stream::iter(sites.into_iter().take(200))
        .map(|site| async move {
            let mut o = crate::reply::Options::default();
            let (mut icon, mut about) = (String::new(), String::new());
            if let Ok(page) = url::Url::parse(&site) {
                if let Ok(Ok((body, final_url, _))) = tokio::time::timeout(Duration::from_secs(12), crate::feeds::get(client(), &site)).await {
                    let base = url::Url::parse(&final_url).unwrap_or(page);
                    let html = String::from_utf8_lossy(&body);
                    crate::reply::scan(&html, &base, &mut o);
                    icon = site_icon(&html, &base);
                    about = site_about(&html);
                }
            }
            SiteAccounts { site, links: o.social, icon, about }
        })
        .buffer_unordered(6)
        .collect()
        .await
}

#[derive(Serialize, Debug)]
pub struct Lookup {
    url: String,
    network: String,
    person: Person,
    following: bool,
}

/// Find people's accounts from their profile addresses, and whether you already follow them.
/// Bluesky in batches of 25; Mastodon one by one, through your own server so they can be followed.
async fn social_lookup_one(urls: Vec<String>) -> Vec<Lookup> {
    let mut out = Vec::new();
    let bsky_urls: Vec<(String, String)> = urls.iter()
        .filter_map(|u| u.split("bsky.app/profile/").nth(1).map(|h| (u.clone(), h.trim_end_matches('/').split('/').next().unwrap_or("").to_lowercase())))
        .filter(|(_, h)| !h.is_empty())
        .collect();
    if bsky_on() {
        for chunk in bsky_urls.chunks(25) {
            let q: Vec<(&str, String)> = chunk.iter().map(|(_, h)| ("actors", h.clone())).collect();
            if let Ok(v) = bsky(true, "app.bsky.actor.getProfiles", &q, None).await {
                for p in v["profiles"].as_array().cloned().unwrap_or_default() {
                    let (h, did) = (st(&p, "handle").to_lowercase(), st(&p, "did"));
                    if let Some((u, _)) = chunk.iter().find(|(_, x)| *x == h || *x == did) {
                        out.push(Lookup { url: u.clone(), network: "bluesky".into(), person: bsky_person(&p), following: bsky_following(&p) });
                    }
                }
            }
        }
    }
    if let Ok(m) = masto_saved() {
        let mine = st(&m, "instance").trim_start_matches("https://").trim_end_matches('/').to_lowercase();
        static ACCT: OnceLock<regex::Regex> = OnceLock::new();
        let re = ACCT.get_or_init(|| regex::Regex::new(r"(?i)^https?://([^/]+)/@([A-Za-z0-9_.]+)/?$").unwrap());
        let wanted: Vec<(String, String)> = urls.iter().filter(|u| !u.contains("bsky.app/"))
            .filter_map(|u| re.captures(u).map(|c| (u.clone(), if c[1].to_lowercase() == mine { c[2].to_string() } else { format!("{}@{}", &c[2], &c[1]) })))
            .take(40).collect();
        let mut found: Vec<(String, Value)> = Vec::new();
        for (u, acct) in wanted {
            let a = if acct.contains('@') {
                masto(reqwest::Method::GET, "/api/v2/search", &[("q", format!("@{acct}")), ("type", "accounts".into()), ("resolve", "true".into()), ("limit", "1".into())], None).await
                    .ok().and_then(|v| v["accounts"].as_array().and_then(|a| a.first().cloned()))
            } else {
                masto(reqwest::Method::GET, "/api/v1/accounts/lookup", &[("acct", acct)], None).await.ok()
            };
            if let Some(a) = a.filter(|a| !st(a, "id").is_empty()) {
                found.push((u, a));
            }
        }
        if !found.is_empty() {
            let ids: Vec<(&str, String)> = found.iter().map(|(_, a)| ("id[]", st(a, "id"))).collect();
            let rel = masto(reqwest::Method::GET, "/api/v1/accounts/relationships", &ids, None).await.unwrap_or(Value::Null);
            for (u, a) in &found {
                let id = st(a, "id");
                let r = rel.as_array().and_then(|r| r.iter().find(|r| st(r, "id") == id));
                let following = r.map(|r| r.get("following").and_then(|f| f.as_bool()).unwrap_or(false) || r.get("requested").and_then(|f| f.as_bool()).unwrap_or(false)).unwrap_or(false);
                out.push(Lookup { url: u.clone(), network: masto_key().into(), person: masto_person(a), following });
            }
        }
    }
    out
}

#[derive(Serialize, Debug)]
pub struct FollowedBlog {
    network: String,
    person: Person,
    blog: String,
}

/// People you follow on Bluesky and Mastodon who keep a site of their own, so you can read them here.
async fn social_following_blogs_one() -> Vec<FollowedBlog> {
    let mut out = Vec::new();
    if bsky_on() {
        if let Ok(s) = bsky_session(false).await {
            let mut cursor = String::new();
            for _ in 0..10 {
                let mut q = vec![("actor", s.did.clone()), ("limit", "100".to_string())];
                if !cursor.is_empty() { q.push(("cursor", cursor.clone())); }
                let Ok(v) = bsky(true, "app.bsky.graph.getFollows", &q, None).await else { break };
                for a in v["follows"].as_array().cloned().unwrap_or_default() {
                    let blog = bsky_blog(&a);
                    if !blog.is_empty() { out.push(FollowedBlog { network: "bluesky".into(), person: bsky_person(&a), blog }); }
                }
                cursor = st(&v, "cursor");
                if cursor.is_empty() { break; }
            }
        }
    }
    if masto_saved().is_ok() {
        if let Ok(me) = masto(reqwest::Method::GET, "/api/v1/accounts/verify_credentials", &[], None).await {
            let path = format!("/api/v1/accounts/{}/following", st(&me, "id"));
            let mut max_id: Option<String> = None;
            for _ in 0..13 {
                let mut q = vec![("limit", "80".to_string())];
                if let Some(m) = &max_id { q.push(("max_id", m.clone())); }
                let Ok((v, next)) = masto_page(&path, &q).await else { break };
                for a in v.as_array().cloned().unwrap_or_default() {
                    let blog = masto_blog(&a);
                    if !blog.is_empty() { out.push(FollowedBlog { network: masto_key().into(), person: masto_person(&a), blog }); }
                }
                match next { Some(n) if Some(&n) != max_id.as_ref() => max_id = Some(n), _ => break }
            }
        }
    }
    // Once per site, even when you follow them on both
    let mut seen = std::collections::HashSet::new();
    out.retain(|f| seen.insert(f.blog.trim_end_matches('/').trim_start_matches("https://").trim_start_matches("www.").to_lowercase()));
    out
}

/// Follow someone back.
#[tauri::command]
pub async fn social_follow(network: String, person: String) -> Result<(), String> {
    if network == "gab" && MASTO_KEY.try_with(|_| ()).is_err() {
        return MASTO_KEY.scope("gab", Box::pin(social_follow("mastodon".into(), person))).await;
    }
    if network == "bluesky" {
        let s = bsky_session(false).await?;
        let record = json!({ "$type": "app.bsky.graph.follow", "subject": person, "createdAt": chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string() });
        bsky(false, "com.atproto.repo.createRecord", &[], Some(json!({ "repo": s.did, "collection": "app.bsky.graph.follow", "record": record }))).await.map(|_| ())
    } else {
        match masto(reqwest::Method::POST, &format!("/api/v1/accounts/{person}/follow"), &[], Some(json!({}))).await {
            Ok(_) => Ok(()),
            Err(e) => Err(masto_refused(e, "write:follows", "Following", "follow them").await),
        }
    }
}

/// One line of a Mastodon profile's table ("Website", "Pronouns"…)
#[derive(Serialize, Debug, Default, PartialEq)]
pub struct ProfileField {
    name: String,
    value: String,
    url: String,
    verified: bool,
}

/// Someone's profile, for the sheet that opens from their name in a conversation (David, Jan 1).
#[derive(Serialize, Debug, Default)]
pub struct PersonProfile {
    network: String,
    person: Person,
    /// What they say about themselves, whole and with its line breaks (Person's own bio is clipped)
    about: String,
    fields: Vec<ProfileField>,
    blog: String,
    followers: i64,
    following_count: i64,
    posts: i64,
    following: bool,
    /// You asked to follow and they haven't said yes yet
    requested: bool,
    /// They approve each follower themselves
    locked: bool,
    follows_you: bool,
    recent: Vec<Note>,
}

fn masto_fields(a: &Value) -> Vec<ProfileField> {
    static HREF: OnceLock<regex::Regex> = OnceLock::new();
    let href = HREF.get_or_init(|| regex::Regex::new(r#"(?i)href="(https?://[^"]+)""#).unwrap());
    a["fields"].as_array().map(|l| l.iter().map(|f| {
        let html = st(f, "value");
        ProfileField {
            name: html_text(&st(f, "name")),
            value: html_text(&html),
            url: href.captures(&html).map(|c| c[1].replace("&amp;", "&")).unwrap_or_default(),
            verified: !st(f, "verified_at").is_empty(),
        }
    }).filter(|f| !f.value.is_empty()).collect()).unwrap_or_default()
}

fn bsky_profile(p: &Value, feed: &Value) -> PersonProfile {
    let n = |k: &str| p.get(k).and_then(|x| x.as_i64()).unwrap_or(0);
    PersonProfile {
        network: "bluesky".into(), person: bsky_person(p), about: st(p, "description").trim().into(), blog: bsky_blog(p),
        followers: n("followersCount"), following_count: n("followsCount"), posts: n("postsCount"),
        following: bsky_following(p), follows_you: p["viewer"]["followedBy"].is_string(),
        // "reason" marks something they reposted, or their pinned post out of its place
        recent: feed["feed"].as_array().map(|l| l.iter().filter(|x| x["reason"].is_null()).take(5).map(|x| bsky_note(&x["post"], "post")).collect()).unwrap_or_default(),
        ..Default::default()
    }
}

fn masto_profile(a: &Value, rel: &Value, posts: &Value) -> PersonProfile {
    let n = |k: &str| a.get(k).and_then(|x| x.as_i64()).unwrap_or(0);
    let is = |k: &str| rel[0][k].as_bool().unwrap_or(false);
    PersonProfile {
        network: masto_key().into(), person: masto_person(a), about: html_text(&st(a, "note")).trim().into(), fields: masto_fields(a), blog: masto_blog(a),
        followers: n("followers_count"), following_count: n("following_count"), posts: n("statuses_count"),
        following: is("following"), requested: is("requested"), locked: a["locked"].as_bool().unwrap_or(false), follows_you: is("followed_by"),
        recent: posts.as_array().map(|l| l.iter().take(5).map(|s| masto_note(s, "post")).collect()).unwrap_or_default(),
    }
}

/// Someone's profile and their latest posts (no replies or reposts).
#[tauri::command]
pub async fn social_person(network: String, person: String) -> Result<PersonProfile, String> {
    if network == "gab" && MASTO_KEY.try_with(|_| ()).is_err() {
        return MASTO_KEY.scope("gab", Box::pin(social_person("mastodon".into(), person))).await;
    }
    if network == "bluesky" {
        let who = [("actor", person.clone())];
        let list = [("actor", person), ("filter", "posts_no_replies".to_string()), ("limit", "20".to_string())];
        let (p, feed) = tokio::join!(
            bsky(true, "app.bsky.actor.getProfile", &who, None),
            bsky(true, "app.bsky.feed.getAuthorFeed", &list, None),
        );
        Ok(bsky_profile(&p?, &feed.unwrap_or(Value::Null)))
    } else {
        if person.is_empty() || !person.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Err("That profile couldn't be found.".into());
        }
        let (path, posts_path) = (format!("/api/v1/accounts/{person}"), format!("/api/v1/accounts/{person}/statuses"));
        let ids = [("id[]", person.clone())];
        let list = [("exclude_replies", "true".to_string()), ("exclude_reblogs", "true".to_string()), ("limit", "5".to_string())];
        let (a, rel, posts) = tokio::join!(
            masto(reqwest::Method::GET, &path, &[], None),
            masto(reqwest::Method::GET, "/api/v1/accounts/relationships", &ids, None),
            masto(reqwest::Method::GET, &posts_path, &list, None),
        );
        Ok(masto_profile(&a?, &rel.unwrap_or(Value::Null), &posts.unwrap_or(Value::Null)))
    }
}

#[cfg(test)]
mod person_tests {
    use super::*;

    #[test]
    fn mastodon_profile() {
        let a = json!({ "id": "7", "acct": "reg@example.social", "display_name": "Reg", "url": "https://example.social/@reg", "locked": true,
            "note": "<p>Reader.</p><p>Walker.</p>", "followers_count": 12, "following_count": 3, "statuses_count": 400,
            "fields": [{ "name": "Blog", "value": "<a href=\"https://reg.example.org/?a=1&amp;b=2\" rel=\"me\">reg.example.org</a>", "verified_at": "2026-01-01" },
                { "name": "Pronouns", "value": "they/them", "verified_at": null }, { "name": "Empty", "value": "" }] });
        let p = masto_profile(&a, &json!([{ "id": "7", "following": false, "requested": true, "followed_by": true }]), &json!([{ "id": "1", "content": "<p>Hi</p>", "account": a }]));
        assert_eq!((p.followers, p.following_count, p.posts), (12, 3, 400));
        assert!(p.requested && p.follows_you && p.locked && !p.following);
        assert!(p.about.contains('\n') && p.about.ends_with("Walker."));
        assert_eq!(p.fields.len(), 2);
        assert_eq!(p.fields[0], ProfileField { name: "Blog".into(), value: "reg.example.org".into(), url: "https://reg.example.org/?a=1&b=2".into(), verified: true });
        assert_eq!(p.blog, "https://reg.example.org/");
        assert_eq!(p.recent[0].text, "Hi");
        // the lists not answering doesn't lose the profile
        assert!(masto_profile(&a, &Value::Null, &Value::Null).recent.is_empty());
    }

    #[test]
    fn bluesky_profile() {
        let p = json!({ "did": "did:plc:a", "handle": "rosa.bsky.social", "description": "Writes.\nWalks.", "followersCount": 5, "viewer": { "followedBy": "at://x" } });
        let post = |t: &str| json!({ "uri": format!("at://did:plc:a/app.bsky.feed.post/{t}"), "author": p, "record": { "text": t } });
        let feed = json!({ "feed": [{ "post": post("pin"), "reason": { "$type": "app.bsky.feed.defs#reasonPin" } }, { "post": post("one") }] });
        let r = bsky_profile(&p, &feed);
        assert!(r.follows_you && !r.following);
        assert_eq!(r.about, "Writes.\nWalks.");
        assert_eq!(r.recent.iter().map(|n| n.text.as_str()).collect::<Vec<_>>(), vec!["one"]);
    }
}

/// Posts from people you follow (your own and replies left out). The ones sharing something to read fill
/// "From people you follow"; the Neighborhood also shows the plain posts of the writers you read.
async fn social_shared_one() -> Conversations {
    let mut c = Conversations::default();
    if bsky_on() {
        match bsky_session(false).await {
            Ok(s) => match bsky(true, "app.bsky.feed.getTimeline", &[("limit", "100".into())], None).await {
                Ok(v) => {
                    for x in v["feed"].as_array().cloned().unwrap_or_default() {
                        let mut n = bsky_note(&x["post"], "shared");
                        if n.author.id == s.did || !st(&x, "reply.parent.uri").is_empty() {
                            continue;
                        }
                        if st(&x, "reason.$type").ends_with("reasonRepost") {
                            if st(&x, "reason.by.did") == s.did { continue; }
                            n.via = bsky_person(&x["reason"]["by"]).name;
                        }
                        c.posts.push(n);
                    }
                }
                Err(e) => c.errors.push(format!("Bluesky: {e}")),
            },
            Err(e) => c.errors.push(format!("Bluesky: {e}")),
        }
    }
    if let Ok(m) = masto_saved() {
        let me = st(&m, "id");
        // Mastodon gives 40 at a time; two pages keep it level with Bluesky's 100
        let mut page: Vec<Value> = Vec::new();
        let mut failed = None;
        for _ in 0..2 {
            let mut q = vec![("limit", "40".to_string())];
            if let Some(last) = page.last() { q.push(("max_id", st(last, "id"))); }
            match masto(reqwest::Method::GET, "/api/v1/timelines/home", &q, None).await {
                Ok(v) => {
                    let got = v.as_array().cloned().unwrap_or_default();
                    let more = got.len() == 40;
                    page.extend(got);
                    if !more { break; }
                }
                Err(e) => { if page.is_empty() { failed = Some(e); } break; }
            }
        }
        match failed.map_or(Ok(Value::Array(page)), Err) {
            Ok(v) => {
                for x in v.as_array().cloned().unwrap_or_default() {
                    let boosted = x.get("reblog").is_some_and(|r| r.is_object());
                    let inner = if boosted { &x["reblog"] } else { &x };
                    let mut n = masto_note(inner, "shared");
                    if n.author.id == me || !st(inner, "in_reply_to_id").is_empty() || st(&x, "account.id") == me {
                        continue;
                    }
                    if boosted {
                        n.via = masto_person(&x["account"]).name;
                    }
                    c.posts.push(n);
                }
            }
            Err(e) => c.errors.push(format!("Mastodon: {e}")),
        }
    }
    c.posts.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    c
}

/// People on Bluesky (and Mastodon, where its search allows) linking to your site.
async fn social_blog_mentions_one(domain: String) -> Vec<Note> {
    let domain = domain.trim().trim_start_matches("https://").trim_start_matches("http://").trim_start_matches("www.").trim_end_matches('/').to_lowercase();
    let mut out = Vec::new();
    if domain.is_empty() || !domain.contains('.') {
        return out;
    }
    if bsky_on() {
        if let Ok(s) = bsky_session(false).await {
            if let Ok(v) = bsky(true, "app.bsky.feed.searchPosts", &[("q", domain.clone()), ("domain", domain.clone()), ("sort", "latest".into()), ("limit", "40".into())], None).await {
                for p in v["posts"].as_array().cloned().unwrap_or_default() {
                    let n = bsky_note(&p, "mention");
                    if n.author.id != s.did {
                        out.push(n);
                    }
                }
            }
        }
    }
    if let Ok(m) = masto_saved() {
        let me = st(&m, "id");
        if let Ok(v) = masto(reqwest::Method::GET, "/api/v2/search", &[("q", domain.clone()), ("type", "statuses".into()), ("limit", "20".into())], None).await {
            for x in v["statuses"].as_array().cloned().unwrap_or_default() {
                let n = masto_note(&x, "mention");
                if n.author.id != me && (n.link.contains(&domain) || n.text.to_lowercase().contains(&domain)) {
                    out.push(n);
                }
            }
        }
    }
    out.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    out
}

/// The words of a search, lowercased, without # or @, for matching and hashtags.
pub fn search_words(q: &str) -> Vec<String> {
    q.split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase())
        .filter(|w| !w.is_empty())
        .collect()
}

/// What everyone is saying right now about something (an outage, the news): recent public posts on Bluesky and
/// Mastodon through your connected accounts, newest first. Mastodon's own search only finds posts on servers that
/// allow it, so its hashtags for the words are read too.
async fn social_search_one(query: String) -> Conversations {
    let mut c = Conversations::default();
    let q = query.trim().to_string();
    let words = search_words(&q);
    if words.is_empty() {
        return c;
    }
    let has_all = |t: &str| { let t = t.to_lowercase(); words.iter().all(|w| t.contains(w.as_str())) };
    if bsky_on() {
        match bsky_session(false).await {
            Ok(_) => match bsky(true, "app.bsky.feed.searchPosts", &[("q", q.clone()), ("sort", "latest".into()), ("limit", "60".into())], None).await {
                Ok(v) => {
                    for p in v["posts"].as_array().cloned().unwrap_or_default() {
                        c.posts.push(bsky_note(&p, "search"));
                    }
                }
                Err(e) => c.errors.push(format!("Bluesky: {e}")),
            },
            Err(e) => c.errors.push(format!("Bluesky: {e}")),
        }
    }
    if masto_saved().is_ok() {
        let mut got_any = false;
        let mut first_err = None;
        match masto(reqwest::Method::GET, "/api/v2/search", &[("q", q.clone()), ("type", "statuses".into()), ("resolve", "false".into()), ("limit", "40".into())], None).await {
            Ok(v) => {
                got_any = true;
                for x in v["statuses"].as_array().cloned().unwrap_or_default() {
                    c.posts.push(masto_note(&x, "search"));
                }
            }
            Err(e) => first_err = Some(e),
        }
        // Hashtags: each word, and all of them run together (#OutlookDown)
        let mut tags: Vec<String> = words.iter().filter(|w| w.chars().count() >= 3).take(3).cloned().collect();
        if words.len() > 1 { tags.push(words.concat()); }
        for tag in tags {
            if let Ok(v) = masto(reqwest::Method::GET, &format!("/api/v1/timelines/tag/{tag}"), &[("limit", "30".into())], None).await {
                got_any = true;
                for x in v.as_array().cloned().unwrap_or_default() {
                    let n = masto_note(&x, "search");
                    if has_all(&format!("{} {}", n.text, n.link_title)) || tag == words.concat() {
                        c.posts.push(n);
                    }
                }
            }
        }
        if !got_any {
            if let Some(e) = first_err { c.errors.push(format!("Mastodon: {e}")); }
        }
    }
    // one of each, newest first, boosts and replies included (a reply often has the news)
    let mut seen = std::collections::HashSet::new();
    c.posts.retain(|n| seen.insert(format!("{}:{}", n.network, n.id)));
    c.posts.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    c.posts.truncate(120);
    c
}

#[cfg(test)]
mod more_tests {
    use super::own_site;

    #[test]
    fn search_words_drop_marks() {
        assert_eq!(super::search_words("  #Outlook down! @msft365status "), vec!["outlook", "down", "msft365status"]);
        assert!(super::search_words(" # ! ").is_empty());
    }

    #[test]
    fn finds_how_a_site_describes_its_writer() {
        use super::site_about;
        let hcard = r#"<head><meta name="description" content="My blog"></head><div class="h-card"><p class="p-note">I make <b>websites</b> and   write about the web.</p></div>"#;
        assert_eq!(site_about(hcard), "I make websites and write about the web.");
        let meta = r#"<head><meta content="Sophie is a developer in London who writes about the web." name="description"></head>"#;
        assert_eq!(site_about(meta), "Sophie is a developer in London who writes about the web.");
        assert_eq!(site_about(r#"<meta name="description" content="Just another WordPress site">"#), "");
        assert!(super::clip_about(&"word ".repeat(100)).ends_with("word…"));
    }

    #[test]
    fn finds_a_persons_own_site_not_their_socials() {
        assert_eq!(own_site("Writer. Posts at https://rosa.example/blog and @rosa@mastodon.social"), "https://rosa.example/");
        assert_eq!(own_site("bsky.app/profile/x · linktr.ee/x"), "");
        assert_eq!(own_site("writing at samokafor.net"), "https://samokafor.net/");
        assert_eq!(own_site("Born in St.Louis, now in Mr.Smith's town"), "");
    }
}


// ------------------------------------------------------------------ your own site: notes, posted home first

/// The site's address, cleaned up: https:// and no trailing slash.
fn site_base(raw: &str) -> Result<String, String> {
    let raw = raw.trim().trim_end_matches('/');
    if raw.is_empty() {
        return Err("Type your site's address.".into());
    }
    let full = if raw.contains("://") { raw.to_string() } else { format!("https://{raw}") };
    let u = url::Url::parse(&full).map_err(|_| "That doesn't look like a web address.".to_string())?;
    if u.scheme() != "https" && u.scheme() != "http" {
        return Err("That doesn't look like a web address.".into());
    }
    Ok(full.trim_end_matches('/').to_string())
}

fn wp_fail(e: Fail) -> String {
    let v: Value = serde_json::from_str(&e.1).unwrap_or(Value::Null);
    let code = st(&v, "code");
    match (e.0, code.as_str()) {
        (_, "rest_not_logged_in") => "Your site didn't receive the sign-in. Some web hosts block it; your site needs the small “The Reading Room sign-in header” snippet.".into(),
        (401, _) | (403, "rest_cannot_create") | (_, "incorrect_password") | (_, "invalid_username") =>
            "Your site didn't accept that username and Application Password. Check both, or make a new Application Password.".into(),
        (404, "rest_no_route") | (404, "") => "Couldn't find WordPress's API at that address. Check the site address.".into(),
        _ => explain(e),
    }
}

/// Your blog's numbers for My Day: visitors, RSS readers and search traffic, from your own WordPress site
/// (the one connected for Notes). The site answers at /wp-json/reading-room/v1/stats when it has the small
/// "The Reading Room stats" snippet; a site without it (or no site connected) gives null, and My Day hides the panel.
#[tauri::command]
pub async fn blog_stats() -> Result<Value, String> {
    if crate::micropub::is_home() {
        return Ok(Value::Null); // Micropub sites have no stats to share
    }
    if crate::tumblr::is_home() {
        return crate::tumblr::stats().await;
    }
    let Some(s) = secret_get("wordpress") else { return Ok(Value::Null) };
    if wp_is_com(&s) {
        return Ok(Value::Null); // no plugins on free WordPress.com sites, so no stats snippet
    }
    let site = st(&s, "site");
    let req = wp_auth(client().get(format!("{site}/wp-json/reading-room/v1/stats")), &st(&s, "user"), &st(&s, "password"));
    match call(req).await {
        Ok(mut v) => {
            if !v.is_object() {
                return Ok(Value::Null);
            }
            let host = url::Url::parse(&site).ok().and_then(|u| u.host_str().map(|h| h.trim_start_matches("www.").to_string())).unwrap_or_default();
            if st(&v, "site").is_empty() {
                v["site"] = json!(host);
            }
            Ok(v)
        }
        Err(e) if e.0 == 404 => Ok(Value::Null),
        Err(e) => Err(wp_fail(e)),
    }
}

/// The sign-in, also sent as X-Reading-Room-Auth: some hosts (IONOS among them) drop the Authorization header
/// before WordPress sees it. A small snippet on the site hands this one to WordPress instead.
fn wp_auth(req: reqwest::RequestBuilder, user: &str, pass: &str) -> reqwest::RequestBuilder {
    use base64::Engine;
    let token = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}"));
    req.basic_auth(user, Some(pass)).header("X-Reading-Room-Auth", format!("Basic {token}"))
}

// ---- WordPress.com sites signed in with "Sign in with WordPress.com" (David, Nov 30: free WordPress.com blogs can't
// make the Application Passwords self-hosted WordPress uses). They keep a token instead of a password, and the same
// /wp/v2 calls go through WordPress.com's public API: /wp/v2/posts → public-api.wordpress.com/wp/v2/sites/{id}/posts.
pub(crate) fn wp_is_com(s: &Value) -> bool {
    !st(s, "token").is_empty()
}
fn wp_url(s: &Value, path: &str) -> String {
    if wp_is_com(s) {
        let id = s["blog_id"].as_i64().map(|n| n.to_string()).unwrap_or_else(|| st(s, "blog_id"));
        // "/wp/v2/posts?x" → ns "wp/v2", rest "posts?x"
        let p = path.trim_start_matches('/');
        let mut parts = p.splitn(3, '/');
        let (a, b, rest) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        return format!("https://public-api.wordpress.com/{a}/{b}/sites/{id}/{rest}");
    }
    format!("{}/wp-json{path}", st(s, "site"))
}
fn wp_req(s: &Value, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
    let req = client().request(method, wp_url(s, path));
    if wp_is_com(s) { req.bearer_auth(st(s, "token")) } else { wp_auth(req, &st(s, "user"), &st(s, "password")) }
}

async fn wp_call(base: &str, user: &str, pass: &str, method: reqwest::Method, path: &str, body: Option<Value>) -> Result<Value, String> {
    let mut req = wp_auth(client().request(method, format!("{base}/wp-json{path}")), user, pass);
    if let Some(b) = &body {
        req = with_json(req, b);
    }
    call(req).await.map_err(wp_fail)
}

pub(crate) async fn wp(method: reqwest::Method, path: &str, body: Option<Value>) -> Result<Value, String> {
    let s = secret_get("wordpress").ok_or("Connect your site first.")?;
    let mut req = wp_req(&s, method, path);
    if let Some(b) = &body {
        req = with_json(req, b);
    }
    call(req).await.map_err(wp_fail)
}

#[derive(Serialize, Default, Clone)]
pub struct SiteComment {
    pub id: i64,
    pub kind: String,
    pub name: String,
    pub url: String,
    pub avatar: String,
    pub text: String,
    pub date: String,
    pub link: String,
    pub post_title: String,
    /// On your own site (Café › You › On your site): the post's id and address, the comment it answers,
    /// "hold" or "approved", and where a reply goes: "form" (a threaded comment), "webmention" (a note on your site
    /// plus a Webmention to `source`) or "fediverse" (a threaded comment the ActivityPub plugin carries back).
    /// Never the writer's email or IP address: they aren't even asked for (_fields).
    pub post: i64,
    pub post_link: String,
    pub parent: i64,
    pub status: String,
    pub route: String,
    pub source: String,
    /// The original, where it was written or pressed (a Bluesky post, say), and that place's name when it's known
    pub there: String,
    pub there_name: String,
}

#[derive(Serialize, Default)]
pub struct SiteComments {
    /// Recent approved comments and Webmentions (not yours, and not your own site mentioning itself)
    pub comments: Vec<SiteComment>,
    /// How many are waiting for you to approve them (the ones in `held`, plus any not read yet), and where to do that
    pub waiting: usize,
    pub admin: String,
    /// The comments waiting for approval, oldest last
    pub held: Vec<SiteComment>,
    /// The connected account can moderate comments (context=edit answered); when not, `why` says so for Settings
    pub moderate: bool,
    pub why: String,
}

/// A comment left on someone else's post, read from their site.
#[derive(Serialize, Debug, Default, Clone, PartialEq)]
pub struct PostComment {
    pub id: String,
    pub parent: String,
    pub name: String,
    pub url: String,
    pub avatar: String,
    pub text: String,
    pub date: String,
}

#[derive(Serialize, Debug, Default)]
pub struct PostComments {
    pub comments: Vec<PostComment>,
    /// Where to leave a comment on their site
    pub page: String,
    /// The site doesn't show its comments to apps (or has none we could find)
    pub found: bool,
}

/// The post's WordPress API address (WordPress puts it in every post's head), or its comments feed.
fn comment_sources(html: &str, base: &url::Url) -> (Option<String>, Option<String>) {
    static LINK: OnceLock<regex::Regex> = OnceLock::new();
    let re = LINK.get_or_init(|| regex::Regex::new(r#"(?is)<link\b[^>]*>"#).unwrap());
    let attr = |tag: &str, name: &str| -> String {
        let r = regex::Regex::new(&format!(r#"(?is)\b{name}\s*=\s*["']([^"']*)["']"#)).unwrap();
        r.captures(tag).map(|c| html_escape::decode_html_entities(&c[1]).to_string()).unwrap_or_default()
    };
    let (mut api, mut feed) = (None, None);
    for m in re.find_iter(html) {
        let t = m.as_str();
        if !attr(t, "rel").split_whitespace().any(|r| r.eq_ignore_ascii_case("alternate")) { continue }
        let (kind, href) = (attr(t, "type").to_lowercase(), attr(t, "href"));
        let Ok(u) = base.join(&href) else { continue };
        if kind == "application/json" && u.path().contains("/wp/v2/posts/") && api.is_none() { api = Some(u.to_string()); }
        if kind.contains("rss") || kind.contains("atom") {
            let title = attr(t, "title").to_lowercase();
            if (title.contains("comment") || u.path().contains("/comments/feed") || u.path().ends_with(&format!("{}feed/", base.path()))) && feed.is_none() && u.path() != "/comments/feed/" {
                feed = Some(u.to_string());
            }
        }
    }
    (api, feed)
}

/// Comments people left on a post: through WordPress's own API when the site has it, or its comments feed.
#[tauri::command]
pub async fn post_comments(url: String) -> Result<PostComments, String> {
    let base = url::Url::parse(&url).map_err(|_| "That post has no web address.".to_string())?;
    let mut out = PostComments { page: format!("{}#respond", url.split('#').next().unwrap_or(&url)), ..Default::default() };
    let Ok(Ok((body, final_url, _))) = tokio::time::timeout(Duration::from_secs(15), crate::feeds::get(client(), &url)).await else {
        return Err("Couldn't reach their site.".into());
    };
    let page_base = url::Url::parse(&final_url).unwrap_or(base);
    let (api, feed) = comment_sources(&String::from_utf8_lossy(&body), &page_base);
    if let Some(api) = api {
        if let Some(id) = api.rsplit('/').find(|s| !s.is_empty()).and_then(|s| s.split('?').next()).filter(|s| s.chars().all(|c| c.is_ascii_digit())) {
            let root = api.split("/wp/v2/").next().unwrap_or("").to_string();
            let q = format!("{root}/wp/v2/comments?post={id}&per_page=100&order=asc&_fields=id,parent,author_name,author_url,author_avatar_urls,date_gmt,content,type");
            if let Ok(v) = call(client().get(&q)).await {
                if let Some(list) = v.as_array() {
                    out.found = true;
                    for c in list {
                        let avatar = ["96", "48", "24"].iter().map(|k| st(&c["author_avatar_urls"], k)).find(|u| !u.is_empty()).unwrap_or_default();
                        out.comments.push(PostComment {
                            id: c["id"].to_string(), parent: c["parent"].as_i64().filter(|p| *p > 0).map(|p| p.to_string()).unwrap_or_default(),
                            name: st(c, "author_name"), url: st(c, "author_url"), avatar,
                            text: html_text(&st(&c["content"], "rendered")).trim().to_string(),
                            date: format!("{}Z", st(c, "date_gmt").trim_end_matches('Z')),
                        });
                    }
                    return Ok(out);
                }
            }
        }
    }
    if let Some(feed) = feed {
        if let Ok(Ok((body, final_url, _))) = tokio::time::timeout(Duration::from_secs(15), crate::feeds::get(client(), &feed)).await {
            if let Ok(f) = feed_rs::parser::Builder::new().base_uri(Some(&final_url)).build().parse(&body[..]) {
                out.found = true;
                let mut list: Vec<PostComment> = f.entries.iter().map(|e| PostComment {
                    id: e.id.clone(),
                    parent: String::new(),
                    name: e.authors.first().map(|a| a.name.clone()).or_else(|| e.title.as_ref().map(|t| t.content.trim_start_matches("By: ").to_string())).unwrap_or_default(),
                    url: e.authors.first().and_then(|a| a.uri.clone()).unwrap_or_default(),
                    avatar: String::new(),
                    text: html_text(&e.content.as_ref().and_then(|c| c.body.clone()).or_else(|| e.summary.as_ref().map(|s| s.content.clone())).unwrap_or_default()).trim().to_string(),
                    date: e.published.or(e.updated).map(|d| d.format("%Y-%m-%dT%H:%M:%SZ").to_string()).unwrap_or_default(),
                }).collect();
                list.sort_by(|a, b| a.date.cmp(&b.date));
                out.comments = list;
            }
        }
    }
    Ok(out)
}

/// What one writer likes: the posts their site marks as liked or bookmarked (h-entry u-like-of / u-bookmark-of),
/// on a Likes or Bookmarks page of their own site.
#[derive(Serialize, Clone, Debug)]
pub struct TheirLikes {
    pub site: String,
    pub page: String,
    pub links: Vec<String>,
}

const LIKE_PAGES: &[&str] = &["/likes/", "/liked-posts/", "/liked/", "/bookmarks/"];

/// The addresses a page marks as liked or bookmarked, in page order, up to 200.
fn liked_links(html: &str, base: &url::Url) -> Vec<String> {
    marked_links(html, base, &["u-like-of", "u-bookmark-of"])
}

/// The outside links on a page that carry one of these microformat classes, in order, once each.
fn marked_links(html: &str, base: &url::Url, classes: &[&str]) -> Vec<String> {
    static A: OnceLock<regex::Regex> = OnceLock::new();
    static CLS: OnceLock<regex::Regex> = OnceLock::new();
    static HREF: OnceLock<regex::Regex> = OnceLock::new();
    let a = A.get_or_init(|| regex::Regex::new(r#"(?is)<a\b[^>]*>"#).unwrap());
    let cls = CLS.get_or_init(|| regex::Regex::new(r#"(?is)\bclass\s*=\s*["']([^"']*)["']"#).unwrap());
    let href = HREF.get_or_init(|| regex::Regex::new(r#"(?is)\bhref\s*=\s*["']([^"']+)["']"#).unwrap());
    let mut out: Vec<String> = Vec::new();
    for tag in a.find_iter(html) {
        let t = tag.as_str();
        let Some(c) = cls.captures(t) else { continue };
        if !c[1].split_whitespace().any(|k| classes.contains(&k)) { continue }
        let Some(h) = href.captures(t) else { continue };
        let h = html_escape::decode_html_entities(&h[1]).to_string();
        let Ok(u) = base.join(&h) else { continue };
        if !matches!(u.scheme(), "http" | "https") || u.host_str() == base.host_str() { continue }
        let s = u.to_string();
        if !out.contains(&s) { out.push(s); }
        if out.len() >= 200 { break }
    }
    out
}

/// For each site, the posts it says it liked, read from its Likes (or Bookmarks) page. Sites without one are left out.
#[tauri::command]
pub async fn people_likes(sites: Vec<String>) -> Vec<TheirLikes> {
    use futures::stream::{self, StreamExt};
    let c = client().clone();
    stream::iter(sites.into_iter().take(80).map(|site| {
        let c = c.clone();
        async move {
            let base = url::Url::parse(&site).ok()?.join("/").ok()?;
            for p in LIKE_PAGES {
                let Ok(page) = base.join(p) else { continue };
                let got = tokio::time::timeout(Duration::from_secs(12), crate::feeds::get(&c, page.as_str())).await;
                let Ok(Ok((body, final_url, _))) = got else { continue };
                let html = String::from_utf8_lossy(&body);
                if !html.contains("u-like-of") && !html.contains("u-bookmark-of") { continue }
                let fin = url::Url::parse(&final_url).unwrap_or(page.clone());
                let links = liked_links(&html, &fin);
                if !links.is_empty() {
                    return Some(TheirLikes { site, page: final_url, links });
                }
            }
            None
        }
    }))
    .buffer_unordered(6)
    .filter_map(|x| async { x })
    .collect()
    .await
}

/// The fields asked for when reading your site's comments. Asking only for these keeps the writer's email and IP
/// address (which context=edit would otherwise send) from ever reaching the app.
const COMMENT_FIELDS: &str = "id,post,parent,author,author_name,author_url,author_avatar_urls,date_gmt,content,link,type,status,meta";

/// A WordPress call that also gives the X-WP-Total header (how many there are in all).
async fn wp_list(path: &str) -> Result<(Value, Option<usize>), Fail> {
    let s = secret_get("wordpress").ok_or((0, "Connect your site first.".to_string()))?;
    let resp = wp_req(&s, reqwest::Method::GET, path)
        .timeout(Duration::from_secs(25))
        .send()
        .await
        .map_err(|_| (0, "Couldn't reach your site. Check your connection.".to_string()))?;
    let code = resp.status().as_u16();
    let total = resp.headers().get("x-wp-total").and_then(|h| h.to_str().ok()).and_then(|t| t.trim().parse().ok());
    let text = resp.text().await.unwrap_or_default();
    if code >= 400 {
        return Err((code, text));
    }
    Ok((serde_json::from_str(&text).unwrap_or(Value::Null), total))
}

/// A comment's words as plain text with its paragraphs kept: comments come from strangers, so no HTML (and no
/// remote images) ever reaches the screen. Links keep their words.
pub(crate) fn comment_text(html: &str) -> String {
    static BLOCK: OnceLock<regex::Regex> = OnceLock::new();
    static BR: OnceLock<regex::Regex> = OnceLock::new();
    static DROP: OnceLock<regex::Regex> = OnceLock::new();
    static TAG: OnceLock<regex::Regex> = OnceLock::new();
    let rx = |c: &'static OnceLock<regex::Regex>, p: &str| c.get_or_init(|| regex::Regex::new(p).unwrap());
    let s = rx(&DROP, r"(?is)<(script|style|iframe|object|svg)\b.*?</(script|style|iframe|object|svg)>").replace_all(html, " ");
    let s = rx(&BR, r"(?i)<br\s*/?>").replace_all(&s, "\n");
    let s = rx(&BLOCK, r"(?i)</(p|div|li|blockquote|h[1-6]|pre)>").replace_all(&s, "\n\n");
    let s = rx(&TAG, r"(?s)<[^>]*>").replace_all(&s, "");
    let s = html_escape::decode_html_entities(&s);
    crate::feeds::plain_lines(&s, 6000)
}

fn host_of(u: &str) -> String {
    url::Url::parse(u).ok().and_then(|u| u.host_str().map(|h| h.trim_start_matches("www.").to_ascii_lowercase())).unwrap_or_default()
}

/// The social network an address is on, by its name. Bridgy's own pages (brid.gy/like/bluesky/…) say which one they
/// carry, and send you on to it.
fn network_of(address: &str) -> Option<&'static str> {
    let u = url::Url::parse(address).ok().filter(|u| matches!(u.scheme(), "http" | "https"))?;
    let path: Vec<&str> = u.path().split('/').filter(|p| !p.is_empty()).collect();
    let host = host_of(address);
    let named = |n: &str| match n {
        "bluesky" | "bsky.app" => Some("Bluesky"),
        "mastodon" => Some("Mastodon"),
        "flickr" | "flickr.com" => Some("Flickr"),
        "github" | "github.com" => Some("GitHub"),
        "reddit" | "reddit.com" => Some("Reddit"),
        _ => None,
    };
    if host == "brid.gy" {
        return path.get(1).and_then(|n| named(n));
    }
    let number = |p: Option<&&str>| p.is_some_and(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()));
    // a Mastodon post: /@kev/123 or /users/kev/statuses/123, on whichever server
    let mastodon = (path.first().is_some_and(|p| p.starts_with('@')) && number(path.get(1)))
        || (path.first() == Some(&"users") && path.get(2) == Some(&"statuses") && number(path.get(3)));
    if mastodon { Some("Mastodon") } else { named(&host) }
}

/// The address behind a comment's own "Read it there" link.
fn read_it_there(html: &str) -> String {
    static A: OnceLock<regex::Regex> = OnceLock::new();
    static HREF: OnceLock<regex::Regex> = OnceLock::new();
    let a = A.get_or_init(|| regex::Regex::new(r"(?is)<a\b([^>]*)>(.*?)</a>").unwrap());
    let href = HREF.get_or_init(|| regex::Regex::new(r#"(?is)\bhref\s*=\s*["']([^"']+)["']"#).unwrap());
    a.captures_iter(html)
        .filter(|c| comment_text(&c[2]).to_lowercase().starts_with("read it there"))
        .filter_map(|c| href.captures(&c[1]).map(|h| html_escape::decode_html_entities(h[1].trim()).to_string()))
        .find(|u| url::Url::parse(u).is_ok_and(|u| matches!(u.scheme(), "http" | "https")))
        .unwrap_or_default()
}

/// A comment's words without the filler: "Bridgy Response" (what Bridgy calls a like with no words) and the line
/// "via Bluesky · Read it there →", whose link is a button in the app. Gives back the place that line named, too.
fn without_filler(text: &str) -> (String, String) {
    static VIA: OnceLock<regex::Regex> = OnceLock::new();
    let via = VIA.get_or_init(|| regex::Regex::new(r"(?i)^(?:via\s+(.{1,40}?)\s*·\s*)?read it there\s*→?$").unwrap());
    let mut place = String::new();
    let mut lines: Vec<&str> = text.trim().lines().collect();
    if let Some(c) = lines.last().and_then(|l| via.captures(l.trim())) {
        place = c.get(1).map(|m| m.as_str().to_string()).unwrap_or_default();
        lines.pop();
    }
    let words = lines.join("\n").trim().to_string();
    (if words.eq_ignore_ascii_case("bridgy response") { String::new() } else { words }, place)
}

/// One comment from your site, read with context=edit. None for your own comments, and for your own site mentioning
/// itself (on Dec 15, 2026 daviddaniels.com had 263 of those among 416 approved: they'd bury the real ones).
fn own_comment(c: &Value, me: i64, home: &str) -> Option<SiteComment> {
    if me != 0 && c["author"].as_i64() == Some(me) {
        return None;
    }
    let kind = Some(st(c, "type")).filter(|t| !t.is_empty()).unwrap_or_else(|| "comment".into());
    let source = st(c, "meta.webmention_source_url");
    let url = st(c, "author_url");
    // a mention, pingback or trackback from your own site
    if kind != "comment" && !home.is_empty() && (host_of(&source) == home || (source.is_empty() && host_of(&url) == home)) {
        return None;
    }
    let protocol = st(c, "meta.protocol").to_ascii_lowercase();
    let route = if protocol == "activitypub" { "fediverse" } else if !source.is_empty() || protocol == "webmention" { "webmention" } else { "form" };
    let link = st(c, "link");
    let avatars = &c["author_avatar_urls"];
    let html = st(c, "content.rendered");
    let (text, place) = without_filler(&comment_text(&html));
    // the original: its own link first, then the comment's address or Bridgy's page when those are on a known network
    let there = Some(read_it_there(&html)).filter(|u| !u.is_empty() && (home.is_empty() || host_of(u) != home))
        .or_else(|| [&link, &source].into_iter().find(|u| network_of(u).is_some()).cloned())
        .unwrap_or_default();
    let there_name = if there.is_empty() { String::new() } else { network_of(&there).map(String::from).unwrap_or(place) };
    Some(SiteComment {
        there,
        there_name,
        id: c["id"].as_i64().unwrap_or(0),
        kind,
        name: st(c, "author_name"),
        url,
        avatar: ["96", "48", "24"].iter().map(|k| st(avatars, k)).find(|u| !u.is_empty()).unwrap_or_default(),
        text,
        date: { let d = st(c, "date_gmt"); if d.is_empty() { d } else { format!("{d}Z") } },
        post_link: link.split('#').next().unwrap_or("").to_string(),
        link,
        post_title: String::new(),
        post: c["post"].as_i64().unwrap_or(0),
        parent: c["parent"].as_i64().unwrap_or(0),
        status: match st(c, "status").as_str() { "approved" | "approve" | "1" => "approved".into(), s => s.to_string() },
        route: route.into(),
        source,
    })
}

/// How many comments are waiting: the ones to show, plus those on pages (of 100) not read yet. WordPress's own total
/// also counts what own_comment leaves out, so Café said "1" over "No comments waiting" (David, Jan 1, 2027).
fn still_waiting(shown: usize, total: Option<usize>, pages_read: usize) -> usize {
    shown + total.unwrap_or(0).saturating_sub(pages_read * 100)
}

/// Your own site's comments for Café › You › On your site: the ones waiting for approval, and recent approved
/// comments and Webmentions (yours and your own site's self-mentions left out), with the post each is on.
/// Mentions, pingbacks and fediverse replies need type=all (the default list only has plain comments).
/// An account that can't moderate comments (401/403 on context=edit) gets moderate=false and the reason, and
/// the plain public list instead, as before.
#[tauri::command]
pub async fn site_comments() -> Result<SiteComments, String> {
    if crate::tumblr::is_home() || crate::micropub::is_home() {
        return Ok(SiteComments::default()); // replies there stay on Tumblr or your Micropub site
    }
    let s = secret_get("wordpress").ok_or("Connect your site first.")?;
    let home = host_of(&st(&s, "site"));
    let me = wp(reqwest::Method::GET, "/wp/v2/users/me", None).await.ok().map(|m| m["id"].as_i64().unwrap_or(0)).unwrap_or(0);
    let mut out = SiteComments { admin: format!("{}/wp-admin/edit-comments.php?comment_status=moderated", st(&s, "site")), ..Default::default() };
    let held_page = |page: usize| format!("/wp/v2/comments?status=hold&type=all&context=edit&per_page=100&page={page}&orderby=date&order=desc&_fields={COMMENT_FIELDS}");
    match wp_list(&held_page(1)).await {
        Ok((v, mut total)) => {
            out.moderate = true;
            let add = |v: &Value, held: &mut Vec<SiteComment>| held.extend(v.as_array().into_iter().flatten().filter_map(|c| own_comment(c, me, &home)));
            add(&v, &mut out.held);
            // your own site's mentions of itself are left out, so look further when they fill a page
            let mut read = 1;
            while read < 3 && out.held.len() < 50 && total.is_some_and(|t| t > read * 100) {
                let Ok((v, t)) = wp_list(&held_page(read + 1)).await else { break };
                add(&v, &mut out.held);
                total = t.or(total);
                read += 1;
            }
            out.waiting = still_waiting(out.held.len(), total, read);
            // recent approved ones: a few pages, since self-mentions can fill a whole page
            for page in 1..=3 {
                let path = format!("/wp/v2/comments?status=approve&type=all&context=edit&per_page=100&page={page}&orderby=date&order=desc&_fields={COMMENT_FIELDS}");
                let Ok((v, total)) = wp_list(&path).await else { break };
                let got = v.as_array().cloned().unwrap_or_default();
                out.comments.extend(got.iter().filter_map(|c| own_comment(c, me, &home)));
                if out.comments.len() >= 40 || got.len() < 100 || total.is_some_and(|t| t <= page * 100) {
                    break;
                }
            }
            out.comments.truncate(40);
        }
        Err((code, body)) => {
            out.why = match code {
                401 | 403 => "The account connected for your site can’t moderate comments, so On your site is hidden. Connect an Editor or Administrator account to answer comments from Café.".into(),
                _ => explain((code, body)),
            };
            if !matches!(code, 401 | 403) {
                return Err(out.why);
            }
            // the public list, as before (plain comments only)
            let list = wp(reqwest::Method::GET, "/wp/v2/comments?per_page=40&orderby=date&order=desc", None).await?;
            out.comments = list.as_array().map(|a| a.iter().filter_map(|c| own_comment(c, me, &home)).collect()).unwrap_or_default();
        }
    }
    add_titles(out.held.iter_mut().chain(out.comments.iter_mut()).collect()).await;
    Ok(out)
}

/// Give comments the titles and addresses of the posts they're on.
async fn add_titles(mut list: Vec<&mut SiteComment>) {
    // the posts' titles: all at once, then one by one (as a post, then as a page) for any the list left out
    // (David, Dec 15: comments on 2011 posts said "your post"), and last of all from the post's address
    let mut posts: Vec<i64> = list.iter().map(|c| c.post).filter(|p| *p != 0).collect();
    posts.sort_unstable();
    posts.dedup();
    let mut titles: std::collections::HashMap<i64, (String, String)> = std::collections::HashMap::new();
    use futures::StreamExt;
    let keep = |p: &Value, titles: &mut std::collections::HashMap<i64, (String, String)>| {
        let id = p["id"].as_i64().unwrap_or(0);
        let title = crate::feeds::plain(&st(p, "title.rendered"), 200);
        if id != 0 && !title.is_empty() { titles.insert(id, (title, st(p, "link"))); }
    };
    if !posts.is_empty() {
        let ids = posts.iter().take(100).map(|p| p.to_string()).collect::<Vec<_>>().join(",");
        if let Ok(v) = wp(reqwest::Method::GET, &format!("/wp/v2/posts?include={ids}&per_page=100&status=publish&_fields=id,title,link"), None).await {
            for p in v.as_array().cloned().unwrap_or_default() { keep(&p, &mut titles); }
        }
        let missing: Vec<i64> = posts.iter().copied().filter(|p| !titles.contains_key(p)).take(30).collect();
        let found: Vec<Value> = futures::stream::iter(missing.into_iter().map(|id| async move {
            for kind in ["posts", "pages"] {
                if let Ok(p) = wp(reqwest::Method::GET, &format!("/wp/v2/{kind}/{id}?_fields=id,title,link"), None).await {
                    return Some(p);
                }
            }
            None
        }))
        .buffer_unordered(6)
        .filter_map(|x| async { x })
        .collect()
        .await;
        for p in &found { keep(p, &mut titles); }
    }
    for c in list.iter_mut() {
        if let Some((title, link)) = titles.get(&c.post) {
            c.post_title = title.clone();
            if !link.is_empty() { c.post_link = link.clone(); }
        } else {
            c.post_title = title_from_address(&c.post_link);
        }
    }
}

/// Is a comment's (or mention's) address this person's: on their site, or their own fediverse profile?
/// `people` holds bare hosts ("kevquirk.com"), fediverse profiles ("fosstodon.org/@kev") and other whole addresses on
/// sites many people share ("bsky.app/profile/kev").
fn is_theirs(address: &str, people: &[String]) -> bool {
    let Ok(u) = url::Url::parse(address) else { return false };
    let host = host_of(address);
    let user = u.path().trim_matches('/').trim_start_matches('@').trim_start_matches("users/").to_ascii_lowercase();
    people.iter().any(|p| match p.split_once("/@") {
        Some((h, name)) => h == host && name == user,
        None if p.contains('/') => {
            let q = u.query().map(|q| format!("?{q}")).unwrap_or_default();
            format!("{host}{}{q}", u.path().trim_end_matches('/')).to_ascii_lowercase() == *p
        }
        None => *p == host,
    })
}

/// A comment with no website on it, signed with this (lowercase) name.
fn signed(c: &SiteComment, name: Option<&str>) -> bool {
    name.is_some_and(|n| c.url.is_empty() && c.source.is_empty() && c.name.trim().to_lowercase() == n)
}

/// Every comment and mention one person has left on your own site, and your answers to them there (kind "answer"),
/// for the card on their name. `people`: see is_theirs. `name`: for someone who left no website, the name they
/// signed (only comments without a website count). Searches your site's comments, so old ones are found too.
#[tauri::command]
pub async fn site_comments_with(people: Vec<String>, name: Option<String>) -> Result<Vec<SiteComment>, String> {
    if crate::tumblr::is_home() || crate::micropub::is_home() {
        return Ok(vec![]);
    }
    let s = secret_get("wordpress").ok_or("Connect your site first.")?;
    let home = host_of(&st(&s, "site"));
    let me = wp(reqwest::Method::GET, "/wp/v2/users/me", None).await.ok().and_then(|m| m["id"].as_i64()).unwrap_or(0);
    let people: Vec<String> = people.iter().map(|p| p.trim().trim_start_matches("www.").to_ascii_lowercase()).filter(|p| p.len() > 3).take(6).collect();
    let name = name.map(|n| n.trim().to_lowercase()).filter(|n| !n.is_empty());
    let mut out: Vec<SiteComment> = vec![];
    for p in people.iter().chain(name.iter()) {
        let q: String = url::form_urlencoded::byte_serialize(p.as_bytes()).collect();
        let (v, _) = wp_list(&format!("/wp/v2/comments?search={q}&status=approve&type=all&context=edit&per_page=100&orderby=date&order=desc&_fields={COMMENT_FIELDS}")).await.map_err(explain)?;
        for c in v.as_array().into_iter().flatten().filter_map(|c| own_comment(c, me, &home)) {
            if (is_theirs(&c.url, &people) || is_theirs(&c.source, &people) || signed(&c, name.as_deref())) && !out.iter().any(|x| x.id == c.id) {
                out.push(c);
            }
        }
    }
    if out.is_empty() {
        return Ok(out);
    }
    if me != 0 {
        let ids = out.iter().take(100).map(|c| c.id.to_string()).collect::<Vec<_>>().join(",");
        let (v, _) = wp_list(&format!("/wp/v2/comments?parent={ids}&author={me}&status=approve&context=edit&per_page=100&_fields={COMMENT_FIELDS}")).await.map_err(explain)?;
        out.extend(v.as_array().into_iter().flatten().filter_map(|c| own_comment(c, 0, "")).map(|mut c| { c.kind = "answer".into(); c }));
    }
    add_titles(out.iter_mut().collect()).await;
    out.sort_by(|a, b| b.date.cmp(&a.date));
    Ok(out)
}

// ------------------------------------------------------------------ you and one person

/// Does this Mastodon post answer or name the account `id` (an id on your own server)?
fn masto_speaks_to(s: &Value, id: &str) -> bool {
    !id.is_empty() && (st(s, "in_reply_to_account_id") == id || s["mentions"].as_array().is_some_and(|m| m.iter().any(|m| st(m, "id") == id)))
}

/// Does this Bluesky post answer, name or quote the account `did`?
fn bsky_speaks_to(post: &Value, did: &str) -> bool {
    let theirs = |uri: String| uri.strip_prefix("at://").and_then(|u| u.split('/').next()).is_some_and(|d| d == did);
    let rec = &post["record"];
    !did.is_empty() && (theirs(st(rec, "reply.parent.uri")) || theirs(st(rec, "embed.record.uri")) || theirs(st(rec, "embed.record.record.uri"))
        || rec["facets"].as_array().is_some_and(|f| f.iter().flat_map(|f| f["features"].as_array().into_iter().flatten()).any(|x| st(x, "did") == did)))
}

/// One account's newest posts, answers included, that speak to another account: up to `pages` pages back.
async fn masto_said(from: &str, to: &str, kind: &str, pages: usize) -> Result<Vec<Note>, String> {
    let path = format!("/api/v1/accounts/{from}/statuses");
    let (mut out, mut max_id) = (vec![], None::<String>);
    for _ in 0..pages {
        let mut q = vec![("exclude_reblogs", "true".to_string()), ("limit", "40".to_string())];
        if let Some(m) = &max_id { q.push(("max_id", m.clone())); }
        let (v, next) = masto_page(&path, &q).await?;
        // a private mention isn't shown on the card: only what the person's own server would show others
        out.extend(v.as_array().into_iter().flatten().filter(|s| st(s, "visibility") != "direct" && masto_speaks_to(s, to)).map(|s| masto_note(s, kind)));
        match next { Some(n) if Some(&n) != max_id.as_ref() => max_id = Some(n), _ => break }
    }
    Ok(out)
}
async fn bsky_said(from: &str, to: &str, kind: &str, pages: usize) -> Result<Vec<Note>, String> {
    let (mut out, mut cursor) = (vec![], String::new());
    for _ in 0..pages {
        let mut q = vec![("actor", from.to_string()), ("filter", "posts_with_replies".into()), ("limit", "100".into())];
        if !cursor.is_empty() { q.push(("cursor", cursor.clone())); }
        let v = bsky(true, "app.bsky.feed.getAuthorFeed", &q, None).await?;
        out.extend(v["feed"].as_array().into_iter().flatten().filter(|x| x.get("reason").is_none() && bsky_speaks_to(&x["post"], to)).map(|x| bsky_note(&x["post"], kind)));
        cursor = st(&v, "cursor");
        if cursor.is_empty() { break; }
    }
    Ok(out)
}

async fn social_between_one(urls: Vec<String>) -> Conversations {
    let mut out = Conversations::default();
    for who in social_lookup_one(urls).await {
        let id = who.person.id.clone();
        let (mine, theirs) = if who.network == "bluesky" {
            let me = match bsky_session(false).await { Ok(s) => s.did, Err(e) => { out.errors.push(format!("Bluesky: {e}")); continue } };
            if me == id { continue }
            futures::join!(bsky_said(&me, &id, "mine", 5), bsky_said(&id, &me, "theirs", 3))
        } else {
            let me = masto_saved().map(|m| st(&m, "id")).unwrap_or_default();
            if me.is_empty() || me == id { continue }
            futures::join!(masto_said(&me, &id, "mine", 8), masto_said(&id, &me, "theirs", 5))
        };
        for r in [mine, theirs] {
            match r {
                Ok(n) => out.replies.extend(n),
                Err(e) => out.errors.push(format!("{}: {e}", if who.network == "bluesky" { "Bluesky" } else { masto_label() })),
            }
        }
    }
    out.replies.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    out
}

/// What you and one person have said to each other on Mastodon, Gab and Bluesky, for the card on their name: in
/// `replies`, newest first, each with kind "mine" or "theirs". `urls` are their profile addresses. It reads your
/// newest few hundred posts and theirs, so very old talk can be missing.
#[tauri::command]
pub async fn social_between(urls: Vec<String>) -> Conversations {
    merge_conv(social_between_one(urls.clone()).await, on_gab(social_between_one(urls)).await)
}

#[cfg(test)]
mod between_tests {
    use super::*;
    #[test]
    fn knows_who_a_comment_is_from() {
        let p = vec!["kevquirk.com".to_string(), "fosstodon.org/@kev".to_string()];
        assert!(is_theirs("https://kevquirk.com/notes/1", &p) && is_theirs("https://www.kevquirk.com", &p));
        assert!(is_theirs("https://fosstodon.org/@Kev", &p) && is_theirs("https://fosstodon.org/users/kev", &p));
        let b = vec!["bsky.app/profile/kev.com".to_string(), "facebook.com/profile.php?id=7".to_string()];
        assert!(is_theirs("https://bsky.app/profile/Kev.com/", &b) && is_theirs("https://www.facebook.com/profile.php?id=7", &b));
        assert!(!is_theirs("https://bsky.app/profile/other.com", &b) && !is_theirs("https://facebook.com/profile.php?id=8", &b) && !is_theirs("https://kev.com/", &b));
        let c = |name: &str, url: &str| SiteComment { name: name.into(), url: url.into(), ..Default::default() };
        assert!(signed(&c("Mike ", ""), Some("mike")) && !signed(&c("Mike", "https://mike.com"), Some("mike")) && !signed(&c("Mike", ""), None));
        assert!(!is_theirs("https://fosstodon.org/@kevin", &p) && !is_theirs("https://notkevquirk.com/", &p) && !is_theirs("", &p));
    }
    #[test]
    fn knows_who_a_post_speaks_to() {
        assert!(masto_speaks_to(&json!({"in_reply_to_account_id":"7","mentions":[]}), "7"));
        assert!(masto_speaks_to(&json!({"in_reply_to_account_id":null,"mentions":[{"id":"7"}]}), "7"));
        assert!(!masto_speaks_to(&json!({"in_reply_to_account_id":"8","mentions":[{"id":"9"}]}), "7"));
        let p = |r: Value| json!({ "record": r });
        assert!(bsky_speaks_to(&p(json!({"reply":{"parent":{"uri":"at://did:plc:k/app.bsky.feed.post/1"}}})), "did:plc:k"));
        assert!(bsky_speaks_to(&p(json!({"facets":[{"features":[{"did":"did:plc:k"}]}]})), "did:plc:k"));
        assert!(bsky_speaks_to(&p(json!({"embed":{"record":{"uri":"at://did:plc:k/app.bsky.feed.post/1"}}})), "did:plc:k"));
        assert!(!bsky_speaks_to(&p(json!({"reply":{"parent":{"uri":"at://did:plc:kk/app.bsky.feed.post/1"}}})), "did:plc:k"));
    }
}

/// A post's title guessed from its address, for when your site won't say: ".../2011/05/air-show-photos/" → "Air show photos".
fn title_from_address(link: &str) -> String {
    let Ok(u) = url::Url::parse(link) else { return String::new() };
    let slug = u.path_segments().and_then(|s| s.filter(|p| !p.is_empty()).last()).unwrap_or("").to_string();
    if slug.is_empty() || slug.chars().all(|c| c.is_ascii_digit()) || slug.contains('.') {
        return String::new();
    }
    let words = urlencoding_decode(&slug).replace(['-', '_'], " ");
    let mut c = words.trim().chars();
    match c.next() { Some(f) => f.to_uppercase().chain(c).collect(), None => String::new() }
}
fn urlencoding_decode(s: &str) -> String {
    url::form_urlencoded::parse(s.as_bytes()).map(|(k, v)| if v.is_empty() { k.into_owned() } else { format!("{k}={v}") }).collect::<Vec<_>>().join("&")
}

#[derive(Serialize, Default)]
pub struct SiteVisit {
    /// The site answered with a real page (not an error or a domain-for-sale page): open `url`
    pub ok: bool,
    pub url: String,
    /// Its feed, when it has one: the app offers Follow
    pub feed: String,
    /// When it's gone: the Wayback Machine's copy from around the comment's year
    pub archive: String,
    pub why: String,
}

/// Before "Visit their site" opens a commenter's blog: is it still there, and does it have a feed? Many commenters
/// from years ago have let their domains lapse (David, Dec 15: comments from 2011), so a dead or parked site
/// offers the Wayback Machine's copy instead of an error page or someone selling the domain.
#[tauri::command]
pub async fn site_visit_check(url: String, year: Option<i32>) -> Result<SiteVisit, String> {
    let u = url::Url::parse(url.trim()).map_err(|_| "That isn't a web address.".to_string())?;
    if !matches!(u.scheme(), "http" | "https") {
        return Err("That isn't a web address.".into());
    }
    let year = year.filter(|y| (1996..=2100).contains(y)).map(|y| y.to_string()).unwrap_or_default();
    let archive = format!("https://web.archive.org/web/{year}/{}", u.as_str());
    let got = tokio::time::timeout(Duration::from_secs(12), crate::feeds::get(client(), u.as_str())).await;
    let (body, final_url) = match got {
        Ok(Ok((body, final_url, _))) => (body, final_url),
        Ok(Err(e)) => return Ok(SiteVisit { url: u.to_string(), archive, why: e, ..Default::default() }),
        Err(_) => return Ok(SiteVisit { url: u.to_string(), archive, why: "The site took too long to answer.".into(), ..Default::default() }),
    };
    let html = String::from_utf8_lossy(&body[..body.len().min(400_000)]).to_string();
    if is_parked(&html, &final_url) {
        return Ok(SiteVisit { url: final_url, archive, why: "That address is a domain-for-sale page now.".into(), ..Default::default() });
    }
    let feed = crate::feeds::discover(&html, &final_url).unwrap_or_default();
    Ok(SiteVisit { ok: true, url: final_url, feed, ..Default::default() })
}

/// A domain parked or for sale, rather than the writer's site.
fn is_parked(html: &str, final_url: &str) -> bool {
    let h = html.to_ascii_lowercase();
    let host = host_of(final_url);
    const HOSTS: [&str; 8] = ["sedo.com", "afternic.com", "dan.com", "hugedomains.com", "godaddy.com", "parkingcrew.net", "bodis.com", "undeveloped.com"];
    if HOSTS.iter().any(|p| host == *p || host.ends_with(&format!(".{p}"))) {
        return true;
    }
    const SAID: [&str; 9] = ["this domain is for sale", "this domain may be for sale", "domain is for sale", "buy this domain", "parkingcrew", "sedoparking",
        "the domain name is for sale", "window.park", "bodis.com"];
    h.len() < 60_000 && SAID.iter().any(|p| h.contains(p))
}

/// Approve, unapprove, mark as spam, or move to the trash a comment on your site; "untrash" and "unspam" are the
/// Undo. Nothing here deletes a comment for good: Trash is WordPress's DELETE without force, which only moves it
/// to the trash (30 days there).
#[tauri::command]
pub async fn site_comment_set(id: i64, status: String) -> Result<String, String> {
    if id <= 0 {
        return Err("That comment is missing.".into());
    }
    let status = status.trim().to_ascii_lowercase();
    let v = match status.as_str() {
        "trash" => wp(reqwest::Method::DELETE, &format!("/wp/v2/comments/{id}?_fields=id,status"), None).await?,
        "approved" | "hold" | "spam" | "unspam" | "untrash" => {
            wp(reqwest::Method::POST, &format!("/wp/v2/comments/{id}?_fields=id,status"), Some(json!({ "status": status }))).await?
        }
        _ => return Err("That isn't something a comment can be set to.".into()),
    };
    Ok(match st(&v, "status").as_str() { "approve" | "1" => "approved".into(), s if s.is_empty() => status, s => s.to_string() })
}

/// Answer a comment on your site with a threaded comment under your name (POST /wp/v2/comments, signed in, so
/// WordPress files it as yours). Plain words: WordPress makes the paragraphs and links when it shows comments. A comment still waiting is approved first: replying means it's welcome.
/// For a fediverse comment the ActivityPub plugin carries this reply back to the thread.
#[tauri::command]
pub async fn site_comment_reply(post: i64, parent: i64, text: String, approve: Option<bool>) -> Result<String, String> {
    if text.trim().is_empty() {
        return Err("Write something first.".into());
    }
    if post <= 0 || parent <= 0 {
        return Err("That comment is missing.".into());
    }
    if approve.unwrap_or(false) {
        wp(reqwest::Method::POST, &format!("/wp/v2/comments/{parent}?_fields=id,status"), Some(json!({ "status": "approved" }))).await?;
    }
    let c = wp(reqwest::Method::POST, "/wp/v2/comments?_fields=id,link,status", Some(json!({ "post": post, "parent": parent, "content": esc_html(text.trim()) }))).await?;
    Ok(st(&c, "link"))
}

#[derive(Serialize, Default)]
pub struct Liked {
    /// Your Likes page
    pub page: String,
    /// The post's site was told (it takes Webmentions)
    pub told: bool,
    /// Why it couldn't be told, if it tried and failed
    pub error: String,
}

const LIKES_START: &str = "<ul class=\"h-feed rr-likes\">";

/// Your Likes page: a page on your site listing the posts you liked, each marked up as a like (h-entry u-like-of),
/// so sites that take Webmentions can show your like. Made the first time; "likes" unless you already have a
/// page by that name that isn't this one.
async fn likes_page(create: bool) -> Result<Option<(i64, String, String)>, String> {
    for slug in ["likes", "liked-posts"] {
        let v = wp(reqwest::Method::GET, &format!("/wp/v2/pages?slug={slug}&context=edit&status=publish,draft,private"), None).await?;
        if let Some(p) = v.as_array().and_then(|a| a.first()) {
            let raw = st(p, "content.raw");
            if raw.contains(LIKES_START) {
                return Ok(Some((p["id"].as_i64().unwrap_or(0), st(p, "link"), raw)));
            }
            continue; // your own page by that name: leave it alone
        }
        if !create { return Ok(None); }
        let content = format!("<!-- wp:paragraph -->\n<p>Posts from other blogs that I liked.</p>\n<!-- /wp:paragraph -->\n\n<!-- wp:html -->\n{LIKES_START}\n</ul>\n<!-- /wp:html -->");
        let p = wp(reqwest::Method::POST, "/wp/v2/pages", Some(json!({ "title": "Likes", "slug": slug, "status": "publish", "content": content }))).await?;
        return Ok(Some((p["id"].as_i64().unwrap_or(0), st(&p, "link"), content)));
    }
    Err("Couldn't find a free name for your Likes page.".into())
}

/// The Likes page's content with this post's entry taken out, and put back at the top when liking (newest 300 kept).
fn likes_update(raw: &str, target: &str, title: &str, author: &str, on: bool, now: chrono::DateTime<chrono::Utc>) -> String {
    static LI: OnceLock<regex::Regex> = OnceLock::new();
    let href = format!("href=\"{}\"", html_escape::encode_double_quoted_attribute(target));
    let Some((head, tail)) = raw.split_once(LIKES_START) else { return raw.to_string() };
    let (list, rest) = tail.split_once("</ul>").unwrap_or((tail, ""));
    let mut entries: Vec<String> = LI.get_or_init(|| regex::Regex::new(r#"(?s)<li class="h-entry".*?</li>"#).unwrap())
        .find_iter(list).map(|m| m.as_str().to_string()).filter(|e| !e.contains(&href)).collect();
    if on {
        entries.insert(0, format!(
            "<li class=\"h-entry\">Liked <a class=\"u-like-of\" href=\"{}\">{}</a>{} · <time class=\"dt-published\" datetime=\"{}\">{}</time></li>",
            html_escape::encode_double_quoted_attribute(target), esc_html(if title.trim().is_empty() { target } else { title.trim() }),
            if author.trim().is_empty() { String::new() } else { format!(" by {}", esc_html(author.trim())) },
            now.format("%Y-%m-%dT%H:%M:%SZ"), now.format("%B %-d, %Y")));
    }
    entries.truncate(300);
    let items: String = entries.iter().map(|e| format!("\n{e}")).collect();
    format!("{head}{LIKES_START}{items}\n</ul>{rest}")
}

/// Like (or un-like) a post: add it to your Likes page on your site, then tell the post's site with a Webmention.
#[tauri::command]
pub async fn site_like(url: String, title: String, author: String, on: bool) -> Result<Liked, String> {
    if crate::tumblr::is_home() || crate::micropub::is_home() {
        return Err("Likes go on a Likes page on a WordPress site. Your site doesn't have one, so use Repost to pass a post along.".into());
    }
    let target = url::Url::parse(&url).map_err(|_| "That post has no web address.".to_string())?.to_string();
    let Some((id, link, raw)) = likes_page(on).await? else { return Ok(Liked::default()) };
    let body = likes_update(&raw, &target, &title, &author, on, chrono::Utc::now());
    wp(reqwest::Method::POST, &format!("/wp/v2/pages/{id}"), Some(json!({ "content": body, "status": "publish" }))).await?;
    // tell their site (an un-like is told too: their site sees the link is gone and takes the like down)
    let mut out = Liked { page: link.clone(), ..Default::default() };
    match crate::webmention::send(client(), &link, &target).await {
        Ok(t) => out.told = t,
        Err(e) => out.error = e,
    }
    Ok(out)
}

/// Like or un-like a post on Bluesky or Mastodon. On Bluesky, liking returns the like's own address,
/// which un-liking needs.
#[tauri::command]
pub async fn social_like(network: String, id: String, cid: String, on: bool, like_uri: Option<String>) -> Result<String, String> {
    if network == "gab" && MASTO_KEY.try_with(|_| ()).is_err() {
        return MASTO_KEY.scope("gab", Box::pin(social_like("mastodon".into(), id, cid, on, like_uri))).await;
    }
    if network == "bluesky" {
        let s = bsky_session(false).await?;
        if on {
            let record = json!({ "$type": "app.bsky.feed.like", "subject": { "uri": id, "cid": cid }, "createdAt": chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string() });
            let v = bsky(false, "com.atproto.repo.createRecord", &[], Some(json!({ "repo": s.did, "collection": "app.bsky.feed.like", "record": record }))).await?;
            return Ok(st(&v, "uri"));
        }
        let uri = like_uri.unwrap_or_default();
        let rkey = uri.rsplit('/').next().unwrap_or("").to_string();
        if rkey.is_empty() { return Err("Couldn't find that like to take back.".into()); }
        bsky(false, "com.atproto.repo.deleteRecord", &[], Some(json!({ "repo": s.did, "collection": "app.bsky.feed.like", "rkey": rkey }))).await?;
        return Ok(String::new());
    }
    let path = format!("/api/v1/statuses/{id}/{}", if on { "favourite" } else { "unfavourite" });
    match masto(reqwest::Method::POST, &path, &[], Some(json!({}))).await {
        Ok(_) => Ok(String::new()),
        Err(e) => Err(masto_refused(e, "write:favourites", "Favoriting", "favorite that post").await),
    }
}

/// What the app's Mastodon sign-in is allowed to do, as your server lists it (Mastodon 4.3 and later;
/// None when the server doesn't say).
async fn masto_scopes() -> Option<Vec<String>> {
    let v = masto(reqwest::Method::GET, "/api/v1/apps/verify_credentials", &[], None).await.ok()?;
    let list = v.get("scopes")?.as_array()?;
    Some(list.iter().filter_map(|x| x.as_str().map(String::from)).collect())
}

/// When Mastodon turns down an action: say "connect again" only if the sign-in really lacks the permission
/// (or the server said so); otherwise pass on what the server said, so reconnecting isn't suggested in vain.
async fn masto_refused(e: String, scope: &str, doing: &str, what: &str) -> String {
    if e.contains("signed the app out") { return e; }
    let parent = scope.split(':').next().unwrap_or("write");
    let lacks = match masto_scopes().await {
        Some(have) => !have.iter().any(|h| h == scope || h == parent),
        None => e.to_lowercase().contains("outside the authorized scopes"),
    };
    if lacks {
        format!("{doing} needs a newer permission. Disconnect Mastodon and connect it again (Mastodon & Bluesky in the sidebar), then try once more.")
    } else {
        format!("Your Mastodon server wouldn't {what}. {e}")
    }
}

/// Your picture from your WordPress profile (WordPress uses Gravatar), larger than WordPress's own 96 px.
/// "d=404" so a missing Gravatar fails to load (and the app falls back) instead of showing the grey silhouette.
#[tauri::command]
pub async fn site_avatar() -> String {
    if crate::micropub::is_home() {
        return String::new();
    }
    if crate::tumblr::is_home() {
        return crate::tumblr::avatar().await;
    }
    let Ok(me) = wp(reqwest::Method::GET, "/wp/v2/users/me", None).await else { return String::new() };
    let urls = &me["avatar_urls"];
    let best = ["96", "48", "24"].iter().map(|k| st(urls, k)).find(|u| !u.is_empty()).unwrap_or_default();
    let Ok(mut u) = url::Url::parse(&best) else { return String::new() };
    if u.host_str().is_some_and(|h| h.ends_with("gravatar.com")) {
        let keep: Vec<(String, String)> = u.query_pairs().filter(|(k, _)| k != "s" && k != "d").map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
        u.query_pairs_mut().clear().extend_pairs(keep).append_pair("s", "256").append_pair("d", "404");
    }
    u.to_string()
}

/// Connect your WordPress site with an Application Password (made in your WordPress profile).
#[tauri::command]
pub async fn site_connect(site: String, user: String, password: String) -> Result<Accounts, String> {
    let base = site_base(&site)?;
    let user = user.trim().to_string();
    let password = password.trim().to_string();
    if user.is_empty() || password.is_empty() {
        return Err("Type your WordPress username and the Application Password.".into());
    }
    let me = wp_call(&base, &user, &password, reqwest::Method::GET, "/wp/v2/users/me?context=edit", None).await?;
    let caps = &me["capabilities"];
    if !(caps["publish_posts"].as_bool().unwrap_or(false) || caps["administrator"].as_bool().unwrap_or(false)) {
        return Err("That WordPress user can't publish posts.".into());
    }
    let info = call(client().get(format!("{base}/wp-json/"))).await.unwrap_or(Value::Null);
    let name = Some(st(&info, "name")).filter(|n| !n.trim().is_empty()).unwrap_or_else(|| url::Url::parse(&base).ok().and_then(|u| u.host_str().map(String::from)).unwrap_or_default());
    wp_make_active(json!({ "site": base, "user": user, "password": password, "name": name }))?;
    Ok(social_accounts())
}

/// Connecting another site keeps the one you had: it waits with your other sites until you switch back.
fn wp_make_active(new: Value) -> Result<(), String> {
    let base = st(&new, "site");
    let mut others: Vec<Value> = wp_others().into_iter().filter(|o| st(o, "site") != base).collect();
    if let Some(cur) = secret_get("wordpress").filter(|c| st(c, "site") != base) {
        others.insert(0, cur);
    }
    secret_set("wordpress", &new)?;
    wp_others_set(&others)
}

// ---- Sign in with WordPress.com: WordPress.com's own sign-in page opens in your browser; you pick the blog and
// approve the app; WordPress.com sends you to readingroomapp.com/connect/wordpress/, which shows a code to paste back
// (like Tumblr). Works on every WordPress.com plan, free included. The token is kept in the Keychain with your sites.
const WPCOM_REDIRECT: &str = "https://readingroomapp.com/connect/wordpress/";
fn wpcom_key() -> Result<(&'static str, &'static str), String> {
    let k = option_env!("WPCOM_CLIENT_ID").unwrap_or("").trim();
    let s = option_env!("WPCOM_CLIENT_SECRET").unwrap_or("").trim();
    if k.is_empty() || s.is_empty() {
        return Err("This version of the app can't sign in to WordPress.com yet.".into());
    }
    Ok((k, s))
}

/// Step one: the WordPress.com page where you pick your blog and approve the app.
#[tauri::command]
pub async fn wpcom_begin() -> Result<String, String> {
    let (id, _) = wpcom_key()?;
    let mut u = url::Url::parse("https://public-api.wordpress.com/oauth2/authorize").map_err(|e| e.to_string())?;
    u.query_pairs_mut()
        .append_pair("client_id", id)
        .append_pair("redirect_uri", WPCOM_REDIRECT)
        .append_pair("response_type", "code");
    Ok(u.to_string())
}

/// Step two: the code readingroomapp.com showed (the whole address works too).
#[tauri::command]
pub async fn wpcom_finish(code: String) -> Result<Accounts, String> {
    let (id, secret) = wpcom_key()?;
    let t = code.trim();
    let code = url::Url::parse(t).ok().and_then(|u| u.query_pairs().find(|(k, _)| k == "code").map(|(_, c)| c.trim().to_string()))
        .unwrap_or_else(|| t.trim_start_matches("code=").split('&').next().unwrap_or("").trim().to_string());
    if code.is_empty() {
        return Err("Paste the code from the page that opened after you approved the app.".into());
    }
    let tok = call(client().post("https://public-api.wordpress.com/oauth2/token").form(&[
        ("client_id", id), ("client_secret", secret), ("redirect_uri", WPCOM_REDIRECT), ("code", code.as_str()), ("grant_type", "authorization_code"),
    ]))
    .await
    .map_err(|e| if e.0 == 400 || e.0 == 401 { "That code didn't work. Codes work once and only for a few minutes: press Sign in with WordPress.com again.".to_string() } else { explain(e) })?;
    let token = st(&tok, "access_token");
    let blog_id = tok["blog_id"].as_i64().or_else(|| st(&tok, "blog_id").parse().ok()).unwrap_or(0);
    if token.is_empty() || blog_id == 0 {
        return Err("WordPress.com didn't send a sign-in for a blog back. Try again, and pick your blog on its page.".into());
    }
    let info = call(client().get(format!("https://public-api.wordpress.com/rest/v1.1/sites/{blog_id}")).bearer_auth(&token)).await.map_err(explain)?;
    let site = Some(st(&info, "URL")).filter(|u| !u.is_empty()).unwrap_or_else(|| st(&tok, "blog_url")).trim_end_matches('/').to_string();
    let name = Some(st(&info, "name")).filter(|n| !n.trim().is_empty()).unwrap_or_else(|| site.trim_start_matches("https://").to_string());
    let me = call(client().get("https://public-api.wordpress.com/rest/v1.1/me").bearer_auth(&token)).await.unwrap_or(Value::Null);
    wp_make_active(json!({ "site": site, "name": name, "user": st(&me, "username"), "password": "", "token": token, "blog_id": blog_id, "kind": "wpcom" }))?;
    Ok(social_accounts())
}

// ---- More than one WordPress site (David, Nov 30: "build a way to have multiple wordpress sites")
// The site in "wordpress" is the one Writing, notes, stats and comments work with now, as before; your other sites
// wait in "wordpress_sites", in the Keychain too (iCloud Keychain on Apple devices), until you switch to one.
fn wp_others() -> Vec<Value> {
    secret_get("wordpress_sites").and_then(|v| v.as_array().cloned()).unwrap_or_default()
}
fn wp_others_set(list: &[Value]) -> Result<(), String> {
    if list.is_empty() {
        secret_delete("wordpress_sites");
        Ok(())
    } else {
        secret_set("wordpress_sites", &json!(list))
    }
}
fn wp_sites_list() -> Vec<Value> {
    let cur = secret_get("wordpress");
    let mut out: Vec<Value> = cur.iter().map(|v| json!({ "site": st(v, "site"), "name": st(v, "name"), "active": true, "wpcom": wp_is_com(v) })).collect();
    out.extend(wp_others().iter().map(|v| json!({ "site": st(v, "site"), "name": st(v, "name"), "active": false, "wpcom": wp_is_com(v) })));
    out
}

/// Make another of your WordPress sites the one Writing works with.
#[tauri::command]
pub async fn site_switch(site: String) -> Result<Accounts, String> {
    let mut others = wp_others();
    let Some(i) = others.iter().position(|o| st(o, "site") == site) else {
        return if secret_get("wordpress").is_some_and(|c| st(&c, "site") == site) { Ok(social_accounts()) } else { Err("That site isn't connected any more. Connect it again in Settings › Connections.".into()) };
    };
    let next = others.remove(i);
    if let Some(cur) = secret_get("wordpress") {
        others.insert(0, cur);
    }
    secret_set("wordpress", &next)?;
    wp_others_set(&others)?;
    Ok(social_accounts())
}

/// Forget one of your WordPress sites that isn't the one in use (Disconnect handles that one).
#[tauri::command]
pub async fn site_forget(site: String) -> Result<Accounts, String> {
    let others: Vec<Value> = wp_others().into_iter().filter(|o| st(o, "site") != site).collect();
    wp_others_set(&others)?;
    Ok(social_accounts())
}

#[derive(Serialize)]
#[derive(Default)]
pub struct SiteNote {
    pub url: String,
    pub id: i64,
    pub image: String,
    /// For a reply or a repost: whether the post's site took the Webmention (None when nothing was sent)
    pub told: Option<bool>,
    /// Why the Webmention didn't go through, when it didn't
    pub told_error: String,
    /// For a reply to a fediverse post: the post's address, when the note went with the ActivityPub Reply block
    pub thread: Option<String>,
    /// The linked post's picture as your site now has it, for the same note's link card on Tumblr
    pub card: Option<CardPicture>,
}

/// A picture for a link card on Tumblr: its address, real kind and size (0 when unknown).
#[derive(Serialize, serde::Deserialize, Default, Clone, Debug, PartialEq)]
pub struct CardPicture {
    pub url: String,
    #[serde(rename = "type")]
    pub mime: String,
    #[serde(default)]
    pub width: u64,
    #[serde(default)]
    pub height: u64,
}

impl CardPicture {
    /// From the picture itself: what it really is and how big, whatever its name or server says.
    fn read(url: &str, bytes: &[u8], said: &str) -> Self {
        let mime = match imagesize::image_type(bytes) {
            Ok(imagesize::ImageType::Png) => "image/png",
            Ok(imagesize::ImageType::Jpeg) => "image/jpeg",
            Ok(imagesize::ImageType::Gif) => "image/gif",
            Ok(imagesize::ImageType::Webp) => "image/webp",
            _ => said,
        };
        let (width, height) = imagesize::blob_size(bytes).map(|d| (d.width as u64, d.height as u64)).unwrap_or((0, 0));
        Self { url: url.into(), mime: mime.into(), width, height }
    }

    /// From WordPress's answer to the upload. WordPress can shrink or convert what it's sent, so its own numbers win.
    fn uploaded(m: &Value, bytes: &[u8], said: &str) -> Option<Self> {
        let url = st(m, "source_url");
        if !url.starts_with("http") {
            return None;
        }
        let mut c = Self::read(&url, bytes, said);
        let mime = st(m, "mime_type");
        if mime.starts_with("image/") {
            c.mime = mime;
        }
        if let (Some(w), Some(h)) = (m["media_details"]["width"].as_u64(), m["media_details"]["height"].as_u64()) {
            (c.width, c.height) = (w, h);
        }
        Some(c)
    }
}

/// The picture for a note's link card on Tumblr: the copy just put on your site, or else the linked post's own.
pub(crate) async fn card_picture(on_site: Option<CardPicture>, image: &str) -> Option<CardPicture> {
    if let Some(c) = on_site.filter(|c| c.url.starts_with("http")) {
        return Some(c);
    }
    if !image.starts_with("http") {
        return None;
    }
    let (bytes, kind) = fetch_picture(image).await?;
    Some(CardPicture::read(image, &bytes, &kind))
}

fn esc_html(s: &str) -> String {
    html_escape::encode_text(s).to_string()
}

/// More that WordPress shows as the thing itself when its address is on a line of its own in a post (Writing's Embed
/// button, David, Dec 6): a Bluesky post and a Flickr photo, besides the players above. Only for the words of a post,
/// so a note's link card and the copies on Bluesky and Mastodon stay as they were.
fn post_embed_block(url: &str) -> Option<String> {
    let u = url::Url::parse(url.trim()).ok()?;
    let host = u.host_str()?.trim_start_matches("www.").to_ascii_lowercase();
    let (slug, kind) = match host.as_str() {
        "bsky.app" if u.path().contains("/post/") => ("bluesky", "rich"),
        "flickr.com" if u.path().starts_with("/photos/") && u.path().len() > 8 => ("flickr", "photo"),
        "flic.kr" if u.path().starts_with("/p/") => ("flickr", "photo"),
        _ => return None,
    };
    let attrs = json!({ "url": url.trim(), "type": kind, "providerNameSlug": slug, "responsive": true });
    Some(format!(
        "<!-- wp:embed {attrs} -->\n<figure class=\"wp-block-embed is-type-{kind} is-provider-{slug} wp-block-embed-{slug}\"><div class=\"wp-block-embed__wrapper\">\n{}\n</div></figure>\n<!-- /wp:embed -->",
        esc_html(url.trim())
    ))
}

/// Services WordPress turns into a player by itself: (provider slug, embed type), if the address is one.
fn embeddable(url: &str) -> Option<(&'static str, &'static str)> {
    let u = url::Url::parse(url.trim()).ok()?;
    let host = u.host_str()?.trim_start_matches("www.").trim_start_matches("m.").to_ascii_lowercase();
    let path = u.path();
    match host.as_str() {
        "youtube.com" | "music.youtube.com" if path == "/watch" || path.starts_with("/shorts/") || path.starts_with("/live/") || path == "/playlist" => Some(("youtube", "video")),
        "youtu.be" if path.len() > 1 => Some(("youtube", "video")),
        "vimeo.com" if path.len() > 1 => Some(("vimeo", "video")),
        "open.spotify.com" if path.len() > 1 => Some(("spotify", "rich")),
        "soundcloud.com" if path.len() > 1 => Some(("soundcloud", "rich")),
        "tiktok.com" if path.contains("/video/") => Some(("tiktok", "video")),
        _ => None,
    }
}

/// A YouTube video's thumbnail picture, from its address.
fn video_thumb(url: &str) -> Option<String> {
    let u = url::Url::parse(url.trim()).ok()?;
    let host = u.host_str()?.trim_start_matches("www.").trim_start_matches("m.").to_ascii_lowercase();
    let id = match host.as_str() {
        "youtu.be" => u.path().trim_start_matches('/').split('/').next().map(String::from),
        "youtube.com" | "music.youtube.com" => {
            if u.path() == "/watch" {
                u.query_pairs().find(|(k, _)| k == "v").map(|(_, v)| v.to_string())
            } else {
                let mut seg = u.path().trim_start_matches('/').split('/');
                match seg.next() {
                    Some("shorts") | Some("live") | Some("embed") => seg.next().map(String::from),
                    _ => None,
                }
            }
        }
        _ => None,
    }?;
    let ok = !id.is_empty() && id.len() <= 20 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    ok.then(|| format!("https://img.youtube.com/vi/{id}/hqdefault.jpg"))
}

/// Whether a post you made on your site is gone (deleted or in the trash): its page answers "not found".
/// Anything else, including no answer, counts as still there.
#[tauri::command]
pub async fn site_post_gone(url: String) -> bool {
    if !url.starts_with("http") {
        return false;
    }
    match client().get(url.trim()).timeout(Duration::from_secs(15)).send().await {
        Ok(r) => matches!(r.status().as_u16(), 404 | 410),
        Err(_) => false,
    }
}

/// The post one of your reposts passes along, read from the repost's own page (its u-repost-of link).
#[tauri::command]
pub async fn site_repost_of(url: String) -> Option<String> {
    let base = url::Url::parse(url.trim()).ok().filter(|u| matches!(u.scheme(), "http" | "https"))?;
    let (body, _, _) = tokio::time::timeout(Duration::from_secs(15), crate::feeds::get(client(), base.as_str())).await.ok()?.ok()?;
    marked_links(&String::from_utf8_lossy(&body), &base, &["u-repost-of"]).into_iter().next()
}

/// A video's title from its site (YouTube or Vimeo), for a card that plays it.
async fn video_name(url: &str) -> Option<String> {
    let endpoint = match embeddable(url)?.0 {
        "youtube" => "https://www.youtube.com/oembed",
        "vimeo" => "https://vimeo.com/api/oembed.json",
        _ => return None,
    };
    let v: Value = client().get(endpoint).query(&[("url", url.trim()), ("format", "json")]).timeout(Duration::from_secs(10)).send().await.ok()?.json().await.ok()?;
    let t = v["title"].as_str()?.trim();
    (!t.is_empty()).then(|| t.to_string())
}

/// The video a note is about: the one attached, or else the first one on a line of its own.
fn note_video(text: &str, attached: &str) -> Option<String> {
    if embeddable(attached).is_some() {
        return Some(attached.trim().to_string());
    }
    text.lines().map(str::trim).find(|l| !l.contains(' ') && embeddable(l).is_some()).map(String::from)
}

/// An embed block: WordPress shows the video or player itself, not a link.
fn embed_block(url: &str) -> Option<String> {
    let (slug, kind) = embeddable(url)?;
    let url = url.trim();
    let aspect = if kind == "video" { " wp-embed-aspect-16-9 wp-has-aspect-ratio" } else { "" };
    let attrs = json!({
        "url": url, "type": kind, "providerNameSlug": slug, "responsive": true,
        "className": aspect.trim(),
    });
    let mut attrs = attrs;
    if aspect.is_empty() {
        attrs.as_object_mut().unwrap().remove("className");
    }
    Some(format!(
        "<!-- wp:embed {attrs} -->\n<figure class=\"wp-block-embed is-type-{kind} is-provider-{slug} wp-block-embed-{slug}{aspect}\"><div class=\"wp-block-embed__wrapper\">\n{}\n</div></figure>\n<!-- /wp:embed -->",
        esc_html(url)
    ))
}

/// A post's pictures and players, as the app wrote them, back to lines: `![words](address)` and the video's address.
/// One with a caption or a link round it stays as it is, so the post opens in WordPress instead.
fn media_lines(raw: &str) -> String {
    // pictures and players the app wrote (Weeknotes' links) come back the way they were written, a line each:
    // `![words](address)` and the video's address. One with a caption or a link round it stays for WordPress.
    static IMGB: OnceLock<regex::Regex> = OnceLock::new();
    let imgb = IMGB.get_or_init(|| regex::Regex::new(r#"(?s)<!--\s*wp:image(?:\s+\{[^}]*\})?\s*-->\s*<figure class="wp-block-image[^"]*">\s*<img\s([^>]*?)/?>\s*</figure>\s*<!--\s*/wp:image\s*-->"#).unwrap());
    static EMBB: OnceLock<regex::Regex> = OnceLock::new();
    let embb = EMBB.get_or_init(|| regex::Regex::new(r#"(?s)<!--\s*wp:embed\s+\{[^}]*\}\s*-->\s*<figure class="wp-block-embed[^"]*">\s*<div class="wp-block-embed__wrapper">\s*(https?://[^\s<]+)\s*</div>\s*</figure>\s*<!--\s*/wp:embed\s*-->"#).unwrap());
    static ATTR: OnceLock<regex::Regex> = OnceLock::new();
    let attr = ATTR.get_or_init(|| regex::Regex::new(r#"\b(src|alt)="([^"]*)""#).unwrap());
    let raw = imgb.replace_all(raw, |c: &regex::Captures| {
        let (mut src, mut alt) = (String::new(), String::new());
        for a in attr.captures_iter(&c[1]) {
            let v = html_escape::decode_html_entities(&a[2]).to_string();
            if &a[1] == "src" { src = v } else { alt = v }
        }
        if src.is_empty() || src.contains(['(', ')', ' ']) || alt.contains([']', '\n']) {
            return c[0].to_string();
        }
        format!("<!-- wp:paragraph -->\n<p>![{}]({})</p>\n<!-- /wp:paragraph -->", html_escape::encode_text(&alt), html_escape::encode_text(&src))
    }).to_string();
    embb.replace_all(&raw, |c: &regex::Captures| format!("<!-- wp:paragraph -->\n<p>{}</p>\n<!-- /wp:paragraph -->", &c[1])).to_string()
}

/// A picture on a line of its own, written `![description](https://…)`, as an image block. Weeknotes use it for the
/// featured picture of each post you link to (David, Nov 29: "more of the description … and the featured images").
fn image_block(line: &str) -> Option<String> {
    static IMG: OnceLock<regex::Regex> = OnceLock::new();
    let re = IMG.get_or_init(|| regex::Regex::new(r#"^!\[([^\]\n]{0,1000})\]\((https?://[^\s<>"()]+)\)$"#).unwrap());
    let c = re.captures(line.trim())?;
    let src = html_escape::encode_double_quoted_attribute(&c[2]);
    let alt = html_escape::encode_double_quoted_attribute(c[1].trim());
    Some(format!("<!-- wp:image -->\n<figure class=\"wp-block-image\"><img src=\"{src}\" alt=\"{alt}\"/></figure>\n<!-- /wp:image -->"))
}

/// A note's or post's words as WordPress blocks. What you write is Markdown, as the Writing tab's editor saves it
/// (David, Dec 6: pasted Markdown went on his site as "## " and "**", so the editor shows formatting and this
/// understands all of it): `#`–`######` headings (a `#` in the words is a section heading, h2, since the post's
/// title is the h1), `-`/`*`/`+` and `1.` lists, `>` quotes, `---` a rule, **bold**, *italic*, `code`, ~~struck~~,
/// [words](https://…) links and bare addresses. Lines one under the other stay together (a line break); a blank
/// line starts a new paragraph. A YouTube (or Vimeo, Spotify…) address on a line of its own becomes the player, and
/// `![words](address)` on a line of its own a picture.
pub(crate) fn note_html(text: &str) -> String {
    static URL: OnceLock<regex::Regex> = OnceLock::new();
    let re = URL.get_or_init(|| regex::Regex::new(r#"https?://[^\s<>"]+[^\s<>".,;:!?)\]]"#).unwrap());
    static HEAD: OnceLock<regex::Regex> = OnceLock::new();
    let head = HEAD.get_or_init(|| regex::Regex::new(r"^(#{1,6})[ \t]+(.+?)(?:[ \t]+#+)?[ \t]*$").unwrap());
    static ITEM: OnceLock<regex::Regex> = OnceLock::new();
    let item = ITEM.get_or_init(|| regex::Regex::new(r"^[ \t]*(?:([-*+])|(\d{1,3})[.)])[ \t]+(.*)$").unwrap());
    static RULE: OnceLock<regex::Regex> = OnceLock::new();
    let rule = RULE.get_or_init(|| regex::Regex::new(r"^[ \t]*(?:-[ \t]*){3,}$|^[ \t]*(?:\*[ \t]*){3,}$|^[ \t]*(?:_[ \t]*){3,}$").unwrap());

    let mut out: Vec<String> = Vec::new();
    let mut words: Vec<&str> = Vec::new();
    let mut quote: Vec<&str> = Vec::new();
    // an open list: ordered or not, its items
    let mut list: Option<(bool, Vec<String>)> = None;
    fn flush_words(out: &mut Vec<String>, words: &mut Vec<&str>, re: &regex::Regex) {
        if !words.is_empty() && !words.join("").trim().is_empty() {
            out.push(para(&words.join("\n"), re));
        }
        words.clear();
    }
    fn flush_quote(out: &mut Vec<String>, quote: &mut Vec<&str>, re: &regex::Regex) {
        if !quote.is_empty() && !quote.join("").trim().is_empty() {
            let inner = para(&quote.join("\n"), re);
            out.push(format!("<!-- wp:quote -->\n<blockquote class=\"wp-block-quote\">{inner}</blockquote>\n<!-- /wp:quote -->"));
        }
        quote.clear();
    }
    fn flush_list(out: &mut Vec<String>, list: &mut Option<(bool, Vec<String>)>) {
        if let Some((ordered, items)) = list.take() {
            let items: Vec<String> = items.iter().filter(|i| !i.trim().is_empty())
                .map(|i| format!("<!-- wp:list-item -->\n<li>{i}</li>\n<!-- /wp:list-item -->")).collect();
            if items.is_empty() {
                return;
            }
            let (tag, attrs) = if ordered { ("ol", " {\"ordered\":true}") } else { ("ul", "") };
            out.push(format!("<!-- wp:list{attrs} -->\n<{tag} class=\"wp-block-list\">{}</{tag}>\n<!-- /wp:list -->", items.join("\n")));
        }
    }
    let lines: Vec<&str> = text.trim().lines().collect();
    let mut last_blank = false;
    for (n, line) in lines.iter().enumerate() {
        let t = line.trim();
        if t.is_empty() {
            // a blank line between two items of the same list keeps the list going
            let next = lines[n + 1..].iter().find(|l| !l.trim().is_empty());
            let goes_on = match (&list, next.and_then(|l| item.captures(l))) {
                (Some((ordered, _)), Some(c)) => *ordered == c.get(2).is_some(),
                _ => false,
            };
            flush_words(&mut out, &mut words, re);
            flush_quote(&mut out, &mut quote, re);
            if !goes_on {
                flush_list(&mut out, &mut list);
            }
            last_blank = true;
            continue;
        }
        let was_blank = std::mem::replace(&mut last_blank, false);
        // "<!--more-->": where the excerpt stops on your home page and in feeds (Writing's Read more button)
        if t.eq_ignore_ascii_case("<!--more-->") {
            flush_words(&mut out, &mut words, re);
            flush_quote(&mut out, &mut quote, re);
            flush_list(&mut out, &mut list);
            out.push("<!-- wp:more -->\n<!--more-->\n<!-- /wp:more -->".into());
            continue;
        }
        if let Some(c) = head.captures(t) {
            flush_words(&mut out, &mut words, re);
            flush_quote(&mut out, &mut quote, re);
            flush_list(&mut out, &mut list);
            let level = c[1].len().max(2);
            let h = inline(c[2].trim(), re);
            if !h.trim().is_empty() {
                out.push(if level == 2 {
                    format!("<!-- wp:heading -->\n<h2 class=\"wp-block-heading\">{h}</h2>\n<!-- /wp:heading -->")
                } else {
                    format!("<!-- wp:heading {{\"level\":{level}}} -->\n<h{level} class=\"wp-block-heading\">{h}</h{level}>\n<!-- /wp:heading -->")
                });
            }
            continue;
        }
        if rule.is_match(line) {
            flush_words(&mut out, &mut words, re);
            flush_quote(&mut out, &mut quote, re);
            flush_list(&mut out, &mut list);
            out.push("<!-- wp:separator -->\n<hr class=\"wp-block-separator has-alpha-channel-opacity\"/>\n<!-- /wp:separator -->".into());
            continue;
        }
        // lines starting with ">" are a quote (from the post you're answering, say)
        if t.starts_with('>') {
            flush_words(&mut out, &mut words, re);
            flush_list(&mut out, &mut list);
            quote.push(t.trim_start_matches('>').trim_start());
            continue;
        }
        if let Some(c) = item.captures(line) {
            flush_words(&mut out, &mut words, re);
            flush_quote(&mut out, &mut quote, re);
            let ordered = c.get(2).is_some();
            if list.as_ref().is_some_and(|(o, _)| *o != ordered) {
                flush_list(&mut out, &mut list);
            }
            list.get_or_insert_with(|| (ordered, Vec::new())).1.push(inline(c[3].trim(), re));
            continue;
        }
        // a line right under a list item goes on with that item
        if let Some((_, items)) = list.as_mut().filter(|_| !was_blank) {
            if let Some(last) = items.last_mut() {
                last.push_str("<br>");
                last.push_str(&inline(t, re));
                continue;
            }
        }
        flush_quote(&mut out, &mut quote, re);
        flush_list(&mut out, &mut list);
        // a line that's only a playable address becomes a player; the lines around it stay words
        match embed_block(line).or_else(|| post_embed_block(line)).filter(|_| !t.contains(' ')).or_else(|| image_block(line)) {
            Some(block) => {
                flush_words(&mut out, &mut words, re);
                out.push(block);
            }
            None => words.push(line),
        }
    }
    flush_words(&mut out, &mut words, re);
    flush_quote(&mut out, &mut quote, re);
    flush_list(&mut out, &mut list);
    out.join("\n")
}

/// One line's (or paragraph's) words as HTML: links first ([words](https://…), how a reply mentions someone, their
/// name linking to their site so the Webmention plugin tells them; and bare addresses), then **bold**, *italic*,
/// `code` and ~~struck~~ in the words between them.
fn inline(p: &str, re: &regex::Regex) -> String {
    static MD: OnceLock<regex::Regex> = OnceLock::new();
    let md = MD.get_or_init(|| regex::Regex::new(r#"\[([^\]\n]{1,300})\]\((https?://[^\s<>"()]+)\)"#).unwrap());
    // links are set aside while the words are formatted, so a * or _ in an address stays as it is
    let mut links: Vec<String> = Vec::new();
    let hold = |html: String, links: &mut Vec<String>| -> String {
        links.push(html);
        format!("\u{E000}{}\u{E001}", links.len() - 1)
    };
    let mut held = String::new();
    let mut last = 0;
    for c in md.captures_iter(p) {
        let m = c.get(0).unwrap();
        held.push_str(&p[last..m.start()]);
        let u = html_escape::encode_double_quoted_attribute(&c[2]);
        let words = emphasis(&esc_html(&c[1]));
        held.push_str(&hold(format!("<a class=\"u-mention\" href=\"{u}\">{words}</a>"), &mut links));
        last = m.end();
    }
    held.push_str(&p[last..]);
    let mut text = String::new();
    let mut last = 0;
    for m in re.find_iter(&held.clone()) {
        text.push_str(&held[last..m.start()]);
        let u = html_escape::encode_double_quoted_attribute(m.as_str());
        text.push_str(&hold(format!("<a href=\"{u}\">{}</a>", esc_html(m.as_str())), &mut links));
        last = m.end();
    }
    text.push_str(&held[last..]);
    let html = emphasis(&esc_html(&text));
    static HELD: OnceLock<regex::Regex> = OnceLock::new();
    HELD.get_or_init(|| regex::Regex::new("\u{E000}(\\d+)\u{E001}").unwrap())
        .replace_all(&html, |c: &regex::Captures| links.get(c[1].parse::<usize>().unwrap_or(usize::MAX)).cloned().unwrap_or_default())
        .to_string()
}

/// **bold** (or __bold__), *italic* (or _italic_), `code` and ~~struck~~, in words already made safe for HTML.
fn emphasis(t: &str) -> String {
    static RES: OnceLock<Vec<(regex::Regex, &'static str)>> = OnceLock::new();
    let res = RES.get_or_init(|| {
        [
            (r"`([^`\n]+)`", "<code>$1</code>"),
            (r"\*\*([^*\s](?:[^*\n]*[^*\s])?)\*\*", "<strong>$1</strong>"),
            (r"(^|[^\w])__([^_\s](?:[^_\n]*[^_\s])?)__([^\w]|$)", "$1<strong>$2</strong>$3"),
            (r"(^|[^*\w])\*([^*\s](?:[^*\n]*[^*\s])?)\*", "$1<em>$2</em>"),
            (r"(^|[^\w])_([^_\s](?:[^_\n]*[^_\s])?)_([^\w]|$)", "$1<em>$2</em>$3"),
            (r"~~([^~\n]+)~~", "<s>$1</s>"),
        ]
        .into_iter()
        .map(|(r, to)| (regex::Regex::new(r).unwrap(), to))
        .collect()
    });
    let mut s = t.to_string();
    for (re, to) in res {
        // twice, for marks right next to each other ("_a_ _b_") that one pass leaves
        for _ in 0..2 {
            s = re.replace_all(&s, *to).to_string();
        }
    }
    s
}

fn para(p: &str, re: &regex::Regex) -> String {
    format!("<!-- wp:paragraph -->\n<p>{}</p>\n<!-- /wp:paragraph -->", inline(p.trim(), re).replace('\n', "<br>\n"))
}

/// The Notes category's id, made the first time.
async fn notes_category() -> Result<i64, String> {
    site_category("notes", "Notes", "Short notes, posted from The Reading Room.").await
}

/// A category on your site by its slug, made when it isn't there yet.
async fn site_category(slug: &str, name: &str, description: &str) -> Result<i64, String> {
    let found = wp(reqwest::Method::GET, &format!("/wp/v2/categories?slug={slug}"), None).await?;
    if let Some(id) = found.as_array().and_then(|a| a.first()).and_then(|c| c["id"].as_i64()) {
        return Ok(id);
    }
    let made = wp(reqwest::Method::POST, "/wp/v2/categories", Some(json!({ "name": name, "slug": slug, "description": description }))).await?;
    made["id"].as_i64().ok_or_else(|| format!("Couldn't make the {name} category on your site."))
}

pub(crate) fn photo_bytes(photo: &str) -> Result<Vec<u8>, String> {
    use base64::Engine;
    let b64 = photo.split_once(',').map(|(_, b)| b).unwrap_or(photo);
    base64::engine::general_purpose::STANDARD.decode(b64.trim()).map_err(|_| "Couldn't read that photo.".to_string())
}

/// A picture for the words of a post (Writing's Picture button, David, Dec 6: "how would I insert a picture into the
/// post besides having a featured image?"): the photo, made small enough by the page, goes in your site's Media
/// Library, and its address comes back for an `![description](address)` line, which posts as an image block.
#[tauri::command]
pub async fn site_upload_picture(photo: String) -> Result<String, String> {
    let bytes = photo_bytes(&photo)?;
    let name = format!("picture-{}.jpg", chrono::Utc::now().format("%Y%m%d-%H%M%S"));
    site_upload_file(bytes, &name, "image/jpeg").await
}

/// Put a file on your WordPress site (its Media Library) and give back its address, so a note can link to it.
/// Used for a book you wrote or may share: readers of the note can download it.
pub async fn site_upload_file(bytes: Vec<u8>, name: &str, mime: &str) -> Result<String, String> {
    if crate::micropub::is_home() || crate::tumblr::is_home() {
        return Err("Sending a file to your site works with a WordPress site. Share the link instead.".into());
    }
    let s = secret_get("wordpress").ok_or("Connect your site first.")?;
    let safe: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '-' }).collect();
    let up = wp_req(&s, reqwest::Method::POST, "/wp/v2/media")
        .header("Content-Type", mime)
        .header("Content-Disposition", format!("attachment; filename=\"{safe}\""))
        .body(bytes)
        .timeout(Duration::from_secs(180));
    match call(up).await {
        Ok(m) => {
            let url = st(&m, "source_url");
            if url.starts_with("http") { Ok(url) } else { Err("Your site took the file but didn't say where it is. Look in its Media Library.".into()) }
        }
        Err(e) => {
            let v: Value = serde_json::from_str(&e.1).unwrap_or(Value::Null);
            if st(&v, "code") == "rest_upload_sideload_error" || st(&v, "message").to_lowercase().contains("file type") {
                Err(if mime.contains("epub") {
                    "Your site doesn’t accept EPUB files yet. WordPress blocks them until a plugin allows them (for example “File Upload Types by WPForms”: add epub, application/epub+zip). Then try again.".into()
                } else { "Your site doesn’t accept this kind of file.".into() })
            } else { Err(wp_fail(e)) }
        }
    }
}

/// Post a note to your own site: the words, an optional photo (in the note and as its featured image, with its
/// description), and an optional link. Notes go in the Notes category; `category: "weeknotes"` puts a post in a
/// Weeknotes category instead (made when missing), so weeknotes sit with the blog's posts; `featured_only` keeps a
/// photo as the featured image only. A draft stays on your
/// site, unpublished.
#[tauri::command]
pub async fn site_note(title: Option<String>, text: String, link: String, link_title: String, photo: String, alt: String, draft: bool, link_image: Option<String>, link_site: Option<String>, repost: Option<bool>, reply: Option<bool>, category: Option<String>, featured_only: Option<bool>, credit: Option<Value>) -> Result<SiteNote, String> {
    // a photo picked from Unsplash carries its credit ("Photo by … on Unsplash"); sites that take only words get it as a line
    let credit = credit.filter(|c| !c.is_null());
    let text = match (credit.as_ref().and_then(crate::unsplash::credit_text), crate::micropub::is_home() || crate::tumblr::is_home()) {
        (Some(line), true) if !photo.is_empty() => format!("{}\n\n{line}", text.trim_end()),
        _ => text,
    };
    if crate::micropub::is_home() {
        let _ = (link_image, link_site, featured_only);
        return crate::micropub::note(title.unwrap_or_default(), text, link.clone(), link_title, photo, alt, draft, repost.unwrap_or(false), reply.unwrap_or(false), category).await;
    }
    if crate::tumblr::is_home() {
        let _ = (link_site, featured_only);
        // a reply names the post in its words, so only the others have a card to put the picture on
        let card = if reply.unwrap_or(false) { None } else { card_picture(None, link_image.as_deref().unwrap_or("").trim()).await };
        return crate::tumblr::note(title.unwrap_or_default(), text, link.clone(), link_title, photo, alt, draft, repost.unwrap_or(false), reply.unwrap_or(false), category, card).await;
    }
    let repost = repost.unwrap_or(false) && link.starts_with("http");
    // a reply answers the post's author (u-in-reply-to); a repost passes it along; otherwise the note is about it (a bookmark)
    let card_kind = if repost { CardKind::Repost } else if reply.unwrap_or(false) && link.starts_with("http") { CardKind::Reply } else { CardKind::Bookmark };
    if text.trim().is_empty() && photo.is_empty() && !repost {
        return Err("Write something first.".into());
    }
    let s = secret_get("wordpress").ok_or("Connect your site first.")?;
    let cat = match category.as_deref().map(str::trim) {
        Some("weeknotes") => site_category("weeknotes", "Weeknotes", "What happened, what I made and what I read each week.").await?,
        // RSS Club: posts only feed readers see (your site's plugin keeps them off the front page)
        Some("rss-club") => site_category("rss-club", "RSS Club", "Posts only for people who follow the feed.").await?,
        _ => notes_category().await?,
    };
    let mut html = note_html(&text);
    let mut thread = None;
    // a reply to a post on Mastodon (or elsewhere on the fediverse) starts with the ActivityPub plugin's Reply
    // block, so your site sends it into that post's thread; the u-in-reply-to card and Webmention below still go out
    if card_kind == CardKind::Reply && crate::fedi::home_federates().await {
        if let Some(addr) = crate::fedi::post_address(client(), &link).await {
            html = format!("{}\n\n{html}", crate::fedi::reply_block(&addr));
            thread = Some(addr);
        }
    }
    let (mut media_id, mut image) = (0i64, String::new());
    let mut card = None;
    if !photo.is_empty() {
        let bytes = photo_bytes(&photo)?;
        let name = format!("note-{}.jpg", chrono::Utc::now().format("%Y%m%d-%H%M%S"));
        let up = wp_req(&s, reqwest::Method::POST, "/wp/v2/media")
            .header("Content-Type", "image/jpeg")
            .header("Content-Disposition", format!("attachment; filename=\"{name}\""))
            .body(bytes)
            .timeout(Duration::from_secs(90));
        let m = call(up).await.map_err(wp_fail)?;
        media_id = m["id"].as_i64().unwrap_or(0);
        image = st(&m, "source_url");
        let caption = credit.as_ref().and_then(crate::unsplash::credit_html);
        if media_id > 0 && (!alt.trim().is_empty() || caption.is_some()) {
            let mut meta = json!({});
            if !alt.trim().is_empty() { meta["alt_text"] = json!(alt.trim()); }
            if let Some(c) = &caption { meta["caption"] = json!(c); }
            let _ = wp(reqwest::Method::POST, &format!("/wp/v2/media/{media_id}"), Some(meta)).await;
        }
        // `featured_only`: the photo is just the post's featured image (weeknotes, Unsplash photos), not also in the words
        if !image.is_empty() && !featured_only.unwrap_or(false) {
            // an image block with "click to enlarge" on, so readers can see the photo full size (and its credit, if it has one)
            let cap = caption.as_ref().map(|c| format!("<figcaption class=\"wp-element-caption\">{c}</figcaption>")).unwrap_or_default();
            // an Unsplash photo in the words is hotlinked from Unsplash, as its API rules ask (the featured image has
            // to be a copy in your Media Library, which is what Unsplash's own WordPress plugin does too)
            let shown = credit.as_ref().and_then(crate::unsplash::hotlink).unwrap_or_else(|| image.clone());
            html.push_str(&format!(
                "\n<!-- wp:image {{\"id\":{media_id},\"sizeSlug\":\"large\",\"linkDestination\":\"none\",\"lightbox\":{{\"enabled\":true}},\"className\":\"note-photo\"}} -->\n<figure class=\"wp-block-image size-large note-photo\"><img src=\"{}\" alt=\"{}\" class=\"wp-image-{media_id}\"/>{cap}</figure>\n<!-- /wp:image -->",
                html_escape::encode_double_quoted_attribute(&shown),
                html_escape::encode_double_quoted_attribute(alt.trim())
            ));
        } else if let Some(c) = &caption {
            // featured image only: the credit still goes at the end of the note, as Unsplash asks
            html.push_str(&format!("\n<!-- wp:paragraph {{\"className\":\"photo-credit\",\"fontSize\":\"small\"}} -->\n<p class=\"photo-credit has-small-font-size\">{c}</p>\n<!-- /wp:paragraph -->"));
        }
    }
    // a video you're writing about plays right in the post (unless the note already shows it)
    if let Some(block) = embed_block(&link).filter(|_| !html.contains(&format!("\"url\":\"{}\"", link.trim()))) {
        // a repost or reply of a video still says so (u-repost-of / u-in-reply-to), then the player
        if card_kind != CardKind::Bookmark {
            let label = if link_title.trim().is_empty() { link.clone() } else { link_title.trim().to_string() };
            html.push('\n');
            html.push_str(&video_kind_line(&link, &label, link_site.as_deref().unwrap_or(""), card_kind));
        }
        html.push('\n');
        html.push_str(&block);
    } else if link.starts_with("http") && embeddable(&link).is_none() {
        let label = if link_title.trim().is_empty() { link.clone() } else { link_title.trim().to_string() };
        let site = link_site.unwrap_or_default().trim().to_string();
        let pic_url = link_image.unwrap_or_default().trim().to_string();
        // the post's own picture, copied to your Media Library (credited to its site), for a card and the featured image
        let mut pic = (0i64, String::new());
        if pic_url.starts_with("http") {
            if let Some((bytes, kind)) = fetch_picture(&pic_url).await {
                let ext = match kind.as_str() { "image/png" => "png", "image/webp" => "webp", "image/gif" => "gif", _ => "jpg" };
                let name = format!("note-link-{}.{ext}", chrono::Utc::now().format("%Y%m%d-%H%M%S"));
                let up = wp_req(&s, reqwest::Method::POST, "/wp/v2/media")
                    .header("Content-Type", &kind)
                    .header("Content-Disposition", format!("attachment; filename=\"{name}\""))
                    .body(bytes.clone())
                    .timeout(Duration::from_secs(90));
                if let Ok(m) = call(up).await {
                    let id = m["id"].as_i64().unwrap_or(0);
                    if id > 0 {
                        let credit = if site.is_empty() { label.clone() } else { site.clone() };
                        let _ = wp(reqwest::Method::POST, &format!("/wp/v2/media/{id}"), Some(json!({
                            "caption": format!("Photo: <a href=\"{}\">{}</a>", html_escape::encode_double_quoted_attribute(&link), esc_html(&credit)),
                            "alt_text": format!("Photo from “{}”", label),
                        }))).await;
                    }
                    pic = (id, st(&m, "source_url"));
                    card = CardPicture::uploaded(&m, &bytes, &kind);
                }
            }
        }
        html.push('\n');
        html.push_str(&link_card(&link, &label, &site, &pic.1, card_kind));
        if media_id == 0 && pic.0 > 0 {
            media_id = pic.0; // your own photo, if you added one, stays the featured image
        }
    }
    // a title is optional: without one, the site shows the note's first words
    let title = title.unwrap_or_default().trim().to_string();
    let mut post = json!({ "title": title, "content": html, "status": if draft { "draft" } else { "publish" }, "categories": [cat] });
    if media_id > 0 {
        post["featured_media"] = json!(media_id);
    }
    let p = wp(reqwest::Method::POST, "/wp/v2/posts", Some(post)).await?;
    let mut out = SiteNote { url: st(&p, "link"), id: p["id"].as_i64().unwrap_or(0), image, thread, card, ..Default::default() };
    // a published reply or repost tells the post's site with a Webmention, as a like does
    // (if your site's own Webmention plugin sends one too, their site counts it once)
    if !draft && matches!(card_kind, CardKind::Reply | CardKind::Repost) && out.url.starts_with("http") {
        match crate::webmention::send(client(), &out.url, &link).await {
            Ok(t) => out.told = Some(t),
            Err(e) => { out.told = Some(false); out.told_error = e; }
        }
    }
    Ok(out)
}

// ---- Writing (Plus): your site's posts, drafts and categories, and full posts written in the app

/// Your site's categories, for the Writing tab's folders and the category picker (empty ones too).
#[tauri::command]
pub async fn site_categories() -> Result<Value, String> {
    if crate::micropub::is_home() {
        return Ok(crate::micropub::categories());
    }
    if crate::tumblr::is_home() {
        return Ok(crate::tumblr::categories());
    }
    let v = wp(reqwest::Method::GET, "/wp/v2/categories?per_page=100&orderby=name&_fields=id,name,slug,count", None).await?;
    let list: Vec<Value> = v.as_array().cloned().unwrap_or_default().into_iter()
        .map(|c| json!({ "id": c["id"].as_i64().unwrap_or(0), "name": html_escape::decode_html_entities(&st(&c, "name")).to_string(), "slug": st(&c, "slug"), "count": c["count"].as_i64().unwrap_or(0) }))
        .collect();
    Ok(json!(list))
}

/// A post as the Writing tab lists it: title, first words, dates, address, categories and its picture.
fn writing_item(p: &Value) -> Value {
    let title = html_escape::decode_html_entities(&st(p, "title.rendered")).to_string();
    let excerpt: String = html_text(&st(p, "excerpt.rendered")).replace('\n', " ").chars().take(240).collect();
    let image = p["_embedded"]["wp:featuredmedia"][0].clone();
    let pic = ["medium_large", "medium", "large"].iter()
        .map(|s| image["media_details"]["sizes"][*s]["source_url"].as_str().unwrap_or("").to_string())
        .find(|u| !u.is_empty())
        .unwrap_or_else(|| st(&image, "source_url"));
    json!({
        "id": p["id"].as_i64().unwrap_or(0),
        "title": title.trim(),
        "excerpt": excerpt.trim().trim_end_matches("[…]").trim_end_matches("[&hellip;]").trim(),
        "date": st(p, "date_gmt"),
        "modified": st(p, "modified_gmt"),
        "link": st(p, "link"),
        "status": st(p, "status"),
        "categories": p["categories"].clone(),
        "image": pic,
    })
}

/// Posts on your site for the Writing tab: drafts or published ones, in some categories or outside them, newest
/// first. Drafts need the sign-in (an Application Password for an account that can edit posts).
#[tauri::command]
pub async fn site_posts(status: Option<String>, categories: Option<Vec<i64>>, exclude: Option<Vec<i64>>, per_page: Option<u32>, after: Option<String>, page: Option<u32>) -> Result<Value, String> {
    if crate::micropub::is_home() {
        return crate::micropub::posts(status, categories, exclude, per_page, after, page).await;
    }
    if crate::tumblr::is_home() {
        return crate::tumblr::posts(status, categories, exclude, per_page, after, page).await;
    }
    let status = match status.as_deref() { Some("draft") => "draft", Some("future") => "future", _ => "publish" };
    let join = |v: &Vec<i64>| v.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(",");
    let mut q = format!("/wp/v2/posts?status={status}&per_page={}&orderby={}&_embed=wp:featuredmedia&context=edit",
        per_page.unwrap_or(30).clamp(1, 100), if status == "draft" { "modified" } else { "date" });
    if let Some(c) = categories.filter(|c| !c.is_empty()) { q.push_str(&format!("&categories={}", join(&c))); }
    if let Some(c) = exclude.filter(|c| !c.is_empty()) { q.push_str(&format!("&categories_exclude={}", join(&c))); }
    if let Some(n) = page.filter(|n| *n > 1) { q.push_str(&format!("&page={n}")); }
    if let Some(a) = after.filter(|a| !a.trim().is_empty()) { q.push_str(&format!("&after={}", url::form_urlencoded::byte_serialize(a.trim().as_bytes()).collect::<String>())); }
    let v = wp(reqwest::Method::GET, &q, None).await?;
    Ok(json!(v.as_array().map(|a| a.iter().map(writing_item).collect::<Vec<_>>()).unwrap_or_default()))
}

/// A post's formatting back to the Markdown the Writing tab's editor reads: bold, italic, code and struck words,
/// lists (an item a line) and rules. Headings, quotes and links are done where this is called.
fn md_marks(html: &str) -> String {
    static RES: OnceLock<Vec<(regex::Regex, &'static str)>> = OnceLock::new();
    let res = RES.get_or_init(|| {
        [
            (r"(?is)<(?:strong|b)(?:\s[^>]*)?>(.*?)</(?:strong|b)>", "**$1**"),
            (r"(?is)<(?:em|i)(?:\s[^>]*)?>(.*?)</(?:em|i)>", "*$1*"),
            (r"(?is)<code(?:\s[^>]*)?>(.*?)</code>", "`$1`"),
            (r"(?is)<(?:s|del|strike)(?:\s[^>]*)?>(.*?)</(?:s|del|strike)>", "~~$1~~"),
            (r"(?is)<hr[^>]*>", "<p>---</p>"),
        ]
        .into_iter()
        .map(|(r, to)| (regex::Regex::new(r).unwrap(), to))
        .collect()
    });
    let mut s = html.to_string();
    for (re, to) in res {
        s = re.replace_all(&s, *to).to_string();
    }
    static LIST: OnceLock<regex::Regex> = OnceLock::new();
    let list = LIST.get_or_init(|| regex::Regex::new(r"(?is)<(ul|ol)(?:\s[^>]*)?>(.*?)</(?:ul|ol)>").unwrap());
    static LI: OnceLock<regex::Regex> = OnceLock::new();
    let li = LI.get_or_init(|| regex::Regex::new(r"(?is)<li(?:\s[^>]*)?>(.*?)</li>").unwrap());
    list.replace_all(&s, |c: &regex::Captures| {
        let ordered = c[1].eq_ignore_ascii_case("ol");
        let items: Vec<String> = li.captures_iter(&c[2]).enumerate()
            .map(|(i, l)| format!("{}{}", if ordered { format!("{}. ", i + 1) } else { "- ".into() }, html_text(&l[1]).replace('\n', " ").trim()))
            .collect();
        format!("<p>{}</p>", items.join("<br>"))
    }).to_string()
}

/// A post to keep writing in the app: its words as plain paragraphs when the post is only words (paragraphs,
/// headings, quotes, links). A post with pictures, galleries or other blocks says `simple: false`, and the app
/// opens it in WordPress instead, so nothing in it gets lost.
#[tauri::command]
pub async fn site_post_get(id: i64) -> Result<Value, String> {
    if crate::micropub::is_home() {
        return crate::micropub::post_get(id).await;
    }
    if crate::tumblr::is_home() {
        return crate::tumblr::post_get(id).await;
    }
    let s = secret_get("wordpress").ok_or("Connect your site first.")?;
    let p = wp(reqwest::Method::GET, &format!("/wp/v2/posts/{id}?context=edit&_embed=wp:featuredmedia"), None).await?;
    let raw = st(&p, "content.raw");
    let raw = media_lines(&raw);
    // the Read more break back to its line (html_text would drop it as a comment)
    static MORE: OnceLock<regex::Regex> = OnceLock::new();
    let raw = MORE.get_or_init(|| regex::Regex::new(r"(?s)(?:<!--\s*wp:more[^>]*-->\s*)?<!--more(?:\s[^>]*)?-->(?:\s*<!--\s*/wp:more\s*-->)?").unwrap())
        .replace_all(&raw, "<p>\u{E002}MORE\u{E002}</p>").to_string();
    static BLOCK: OnceLock<regex::Regex> = OnceLock::new();
    let re = BLOCK.get_or_init(|| regex::Regex::new(r"<!--\s*wp:([a-z0-9/-]+)").unwrap());
    let simple = re.captures_iter(&raw).all(|c| matches!(&c[1], "paragraph" | "heading" | "quote" | "list" | "list-item" | "separator" | "more"))
        && !["<img", "<figure", "<iframe", "<video", "<table", "[gallery"].iter().any(|t| raw.contains(t));
    // headings back to "## ", quotes back to "> ", lists to "- " and "1. ", bold and italic to ** and *, paragraphs
    // apart by a blank line: the Markdown the Writing tab's editor reads
    static H: OnceLock<regex::Regex> = OnceLock::new();
    let h = H.get_or_init(|| regex::Regex::new(r"(?is)<h([1-6])[^>]*>(.*?)</h[1-6]>").unwrap());
    static Q: OnceLock<regex::Regex> = OnceLock::new();
    let q = Q.get_or_init(|| regex::Regex::new(r"(?is)<blockquote[^>]*>(.*?)</blockquote>").unwrap());
    static A: OnceLock<regex::Regex> = OnceLock::new();
    let a = A.get_or_init(|| regex::Regex::new(r#"(?is)<a\s[^>]*href="([^"]+)"[^>]*>(.*?)</a>"#).unwrap());
    // a link with its own words comes back as [words](address), the way it was written, so it stays a link when saved
    // again (David, Nov 22: Weeknotes' links turned into "title (https://…)" after Keep writing)
    let t = a.replace_all(&raw, |c: &regex::Captures| {
        let (href, words) = (html_escape::decode_html_entities(&c[1]).to_string(), html_text(&c[2]));
        if words == href {
            href
        } else if !words.is_empty() && words.chars().count() <= 80 && !words.contains(['[', ']', '\n']) && !href.contains(['(', ')']) {
            format!("[{}]({})", html_escape::encode_text(&words), href)
        } else {
            format!("{} ({})", &c[2], href)
        }
    }).to_string();
    let t = md_marks(&t);
    let t = h.replace_all(&t, |c: &regex::Captures| format!("<p>{} {}</p>", "#".repeat(c[1].parse::<usize>().unwrap_or(2).max(2)), html_text(&c[2]).replace('\n', " "))).to_string();
    let t = q.replace_all(&t, |c: &regex::Captures| format!("<p>{}</p>", html_text(&c[1]).lines().map(|l| format!("> {l}")).collect::<Vec<_>>().join("\n"))).to_string();
    let text = html_text(&t).replace("\u{E002}MORE\u{E002}", "<!--more-->");
    let mut item = writing_item(&p);
    item["title"] = json!(st(&p, "title.raw"));
    item["text"] = json!(text);
    item["simple"] = json!(simple);
    item["featured_media"] = p["featured_media"].clone();
    item["edit"] = json!(format!("{}/wp-admin/post.php?post={id}&action=edit", st(&s, "site")));
    Ok(item)
}

/// Preview: the words you're writing as they'll go on your site (the same HTML Post sends), cleaned like an
/// article so the app can show them. A player block shows as a link to the video, since players don't run here.
#[tauri::command(async)]
pub fn site_preview(text: String) -> String {
    let base = secret_get("wordpress").map(|s| st(&s, "site")).unwrap_or_default();
    preview_html(&note_html(&text), &base)
}

/// The app's preview of words written for your site, without a site's address (for Tumblr).
pub(crate) fn preview_for(text: &str) -> String {
    preview_html(&note_html(text), "")
}

fn preview_html(html: &str, base: &str) -> String {
    static EMBED: OnceLock<regex::Regex> = OnceLock::new();
    let re = EMBED.get_or_init(|| regex::Regex::new(r#"(?s)<figure class="wp-block-embed[^"]*"><div class="wp-block-embed__wrapper">\s*(https?://[^\s<]+)\s*</div>(?:<figcaption[^>]*>.*?</figcaption>)?</figure>"#).unwrap());
    let html = re.replace_all(html, |c: &regex::Captures| format!(r#"<p><a href="{0}">▶ {0}</a></p>"#, &c[1]));
    crate::article::clean(&html, if base.is_empty() { "https://example.invalid/" } else { base })
}

/// Preview a post that's already on your site (a draft, usually): its title, featured image and the words and
/// pictures as WordPress shows them, cleaned like an article.
#[tauri::command]
pub async fn site_post_view(id: i64) -> Result<Value, String> {
    if crate::micropub::is_home() {
        return crate::micropub::post_view(id).await;
    }
    if crate::tumblr::is_home() {
        return crate::tumblr::post_view(id).await;
    }
    let s = secret_get("wordpress").ok_or("Connect your site first.")?;
    let p = wp(reqwest::Method::GET, &format!("/wp/v2/posts/{id}?context=edit&_embed=wp:featuredmedia"), None).await?;
    let mut item = writing_item(&p);
    let title = st(&p, "title.raw");
    item["title"] = json!(if title.is_empty() { html_text(&st(&p, "title.rendered")) } else { title });
    let rendered = st(&p, "content.rendered");
    let html = if rendered.trim().is_empty() { note_html(&html_text(&st(&p, "content.raw"))) } else { rendered };
    item["html"] = json!(preview_html(&html, &st(&s, "site")));
    item["edit"] = json!(format!("{}/wp-admin/post.php?post={id}&action=edit", st(&s, "site")));
    Ok(item)
}

/// Write a full post on your site from the app: a title, the words (paragraphs, "## " headings, "> " quotes,
/// links and players, as for notes), categories you pick and an optional featured image. A draft stays on your
/// site unpublished; `id` updates a post you're still writing. Notes and Weeknotes go through site_note.
#[tauri::command]
pub async fn site_post(id: Option<i64>, title: String, text: String, categories: Vec<i64>, photo: String, alt: String, draft: bool, kind: Option<String>) -> Result<SiteNote, String> {
    if crate::micropub::is_home() {
        let _ = categories;
        return crate::micropub::post(id, title, text, photo, alt, draft, kind).await;
    }
    if crate::tumblr::is_home() {
        let _ = categories;
        return crate::tumblr::post(id, title, text, photo, alt, draft, kind).await;
    }
    if title.trim().is_empty() && text.trim().is_empty() {
        return Err("Write something first.".into());
    }
    let s = secret_get("wordpress").ok_or("Connect your site first.")?;
    // a draft you're finishing in the app can become a Note or Weeknotes: its category, made when missing
    let mut categories = categories;
    match kind.as_deref() {
        Some("note") => categories.push(site_category("notes", "Notes", "Short notes, posted from The Reading Room.").await?),
        Some("weeknotes") => categories.push(site_category("weeknotes", "Weeknotes", "What happened, what I made and what I read each week.").await?),
        _ => {}
    }
    categories.sort_unstable();
    categories.dedup();
    let mut post = json!({ "title": title.trim(), "content": note_html(&text), "status": if draft { "draft" } else { "publish" } });
    // a draft being finished always gets its categories, so moving it out of Notes or Weeknotes sticks
    if !categories.is_empty() || id.is_some_and(|i| i > 0) {
        post["categories"] = json!(categories);
    }
    let mut image = String::new();
    if !photo.is_empty() {
        let bytes = photo_bytes(&photo)?;
        let name = format!("post-{}.jpg", chrono::Utc::now().format("%Y%m%d-%H%M%S"));
        let up = wp_req(&s, reqwest::Method::POST, "/wp/v2/media")
            .header("Content-Type", "image/jpeg")
            .header("Content-Disposition", format!("attachment; filename=\"{name}\""))
            .body(bytes)
            .timeout(Duration::from_secs(90));
        let m = call(up).await.map_err(wp_fail)?;
        let media_id = m["id"].as_i64().unwrap_or(0);
        image = st(&m, "source_url");
        if media_id > 0 {
            if !alt.trim().is_empty() {
                let _ = wp(reqwest::Method::POST, &format!("/wp/v2/media/{media_id}"), Some(json!({ "alt_text": alt.trim() }))).await;
            }
            post["featured_media"] = json!(media_id);
        }
    }
    let path = match id.filter(|i| *i > 0) { Some(i) => format!("/wp/v2/posts/{i}"), None => "/wp/v2/posts".into() };
    let p = wp(reqwest::Method::POST, &path, Some(post)).await?;
    Ok(SiteNote { url: st(&p, "link"), id: p["id"].as_i64().unwrap_or(0), image, ..Default::default() })
}

/// Move a post on your site to WordPress's Trash (Delete in the Drafts folder). It isn't erased: it stays in
/// Posts › Trash in WordPress, where you can restore it, until WordPress empties the trash (after 30 days).
#[tauri::command]
pub async fn site_post_trash(id: i64) -> Result<(), String> {
    if crate::micropub::is_home() {
        return crate::micropub::delete(id).await;
    }
    if crate::tumblr::is_home() {
        return crate::tumblr::delete(id).await;
    }
    let s = secret_get("wordpress").ok_or("Connect your site first.")?;
    let req = wp_req(&s, reqwest::Method::DELETE, &format!("/wp/v2/posts/{id}"));
    match call(req).await {
        Ok(_) => Ok(()),
        Err(e) => {
            // Already in the Trash, or deleted for good, on the site (say, in WordPress itself): it's gone either way.
            let code = serde_json::from_str::<Value>(&e.1).map(|v| st(&v, "code")).unwrap_or_default();
            if matches!(code.as_str(), "rest_already_trashed" | "rest_post_invalid_id") || e.0 == 410 { Ok(()) } else { Err(wp_fail(e)) }
        }
    }
}

/// Bring a post back out of the Trash as a draft (Undo after Delete).
#[tauri::command]
pub async fn site_post_restore(id: i64) -> Result<(), String> {
    if crate::micropub::is_home() {
        return crate::micropub::undelete(id).await;
    }
    if crate::tumblr::is_home() {
        return Err("Tumblr doesn't keep deleted drafts, so this one can't come back.".into());
    }
    wp(reqwest::Method::POST, &format!("/wp/v2/posts/{id}"), Some(json!({ "status": "draft" }))).await?;
    Ok(())
}

/// Publish a draft that's on your site as it is (Post now in the Drafts folder).
#[tauri::command]
pub async fn site_post_publish(id: i64) -> Result<SiteNote, String> {
    if crate::micropub::is_home() {
        return crate::micropub::publish(id).await;
    }
    if crate::tumblr::is_home() {
        return crate::tumblr::publish(id).await;
    }
    let p = wp(reqwest::Method::POST, &format!("/wp/v2/posts/{id}"), Some(json!({ "status": "publish" }))).await?;
    Ok(SiteNote { url: st(&p, "link"), id, ..Default::default() })
}

/// Download a post's picture to put on your site: an image under 10 MB, or nothing.
pub(crate) async fn fetch_picture(url: &str) -> Option<(Vec<u8>, String)> {
    let resp = client().get(url).timeout(Duration::from_secs(30)).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let kind = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    if !matches!(kind.as_str(), "image/jpeg" | "image/jpg" | "image/png" | "image/webp" | "image/gif") {
        return None;
    }
    let bytes = resp.bytes().await.ok()?;
    if bytes.is_empty() || bytes.len() > 10_000_000 {
        return None;
    }
    Some((bytes.to_vec(), if kind == "image/jpg" { "image/jpeg".into() } else { kind }))
}

/// What a note's link card says about the post it points to.
#[derive(Clone, Copy, PartialEq, Debug)]
enum CardKind {
    /// a note about the post, for your own readers (u-bookmark-of)
    Bookmark,
    /// the post passed along to your readers (u-repost-of), with a "Reposted" line
    Repost,
    /// your answer to the post's author (u-in-reply-to), so their site can show it as a comment
    Reply,
}

/// A card for the post a note is about: its picture (if any), title and site, all one link to it. The class tells
/// sites that take Webmentions what the note is: a bookmark (u-bookmark-of), a repost (u-repost-of, with a
/// "Reposted" line) or a reply (u-in-reply-to), so the post's site can show it as the right kind of response.
fn link_card(link: &str, title: &str, site: &str, image: &str, kind: CardKind) -> String {
    let href = html_escape::encode_double_quoted_attribute(link);
    let (kind, lead) = match kind {
        CardKind::Repost => ("u-repost-of", "<span style=\"display:block;font-size:.8em;opacity:.7;margin-bottom:.2em\">↻ Reposted</span>"),
        CardKind::Reply => ("u-in-reply-to", ""),
        CardKind::Bookmark => ("u-bookmark-of", ""),
    };
    let pic = if image.is_empty() {
        String::new()
    } else {
        format!("<img class=\"u-photo\" src=\"{}\" alt=\"\" style=\"display:block;width:100%;height:auto;margin:0;aspect-ratio:auto\">", html_escape::encode_double_quoted_attribute(image))
    };
    let from = if site.is_empty() { String::new() } else { format!("<span class=\"p-author h-card\" style=\"display:block;font-size:.85em;opacity:.7;margin-top:.2em\">{}</span>", esc_html(site)) };
    format!(
        "<!-- wp:html -->\n<a class=\"note-link note-card {kind} h-cite\" href=\"{href}\" style=\"display:block;border:1px solid rgba(128,128,128,.35);border-radius:12px;overflow:hidden;text-decoration:none;color:inherit\">{pic}<span style=\"display:block;padding:.75em 1em\">{lead}<strong class=\"p-name\">→ {}</strong>{from}</span></a>\n<!-- /wp:html -->",
        esc_html(title)
    )
}

/// For a video note that's a repost or a reply: one line saying so, marked for Webmentions, above the player.
fn video_kind_line(link: &str, title: &str, site: &str, kind: CardKind) -> String {
    let href = html_escape::encode_double_quoted_attribute(link);
    let (class, cls, lead) = match kind {
        CardKind::Repost => ("u-repost-of", "note-repost", "↻ Reposted"),
        CardKind::Reply => ("u-in-reply-to", "note-reply", "↩ In reply to"),
        CardKind::Bookmark => ("u-bookmark-of", "note-bookmark", "→"),
    };
    let from = if site.trim().is_empty() { String::new() } else { format!(" · {}", esc_html(site.trim())) };
    format!(
        "<!-- wp:paragraph {{\"className\":\"{cls}\"}} -->\n<p class=\"{cls}\">{lead} <a class=\"{class} h-cite\" href=\"{href}\">{}</a>{from}</p>\n<!-- /wp:paragraph -->",
        esc_html(title)
    )
}

/// Shorten words to fit a network's limit with room for the link home, ending on a word.
fn fit(text: &str, room: usize) -> String {
    let t = text.trim();
    if t.chars().count() <= room {
        return t.to_string();
    }
    let cut: String = t.chars().take(room.saturating_sub(1)).collect();
    let cut = match cut.rfind(char::is_whitespace) {
        Some(i) if i > room / 2 => cut[..i].to_string(),
        _ => cut,
    };
    format!("{}…", cut.trim_end())
}

async fn masto_media(bytes: &[u8], alt: &str) -> Result<String, String> {
    let m = masto_saved()?;
    let boundary = format!("rr{}", chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0));
    let mut body = Vec::new();
    body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"description\"\r\n\r\n{}\r\n", alt.trim()).as_bytes());
    body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"photo.jpg\"\r\nContent-Type: image/jpeg\r\n\r\n").as_bytes());
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let req = client()
        .post(format!("https://{}/api/v2/media", st(&m, "instance")))
        .bearer_auth(st(&m, "token"))
        .header("Content-Type", format!("multipart/form-data; boundary={boundary}"))
        .body(body)
        .timeout(Duration::from_secs(90));
    let v = call(req).await.map_err(explain)?;
    let id = st(&v, "id");
    // big pictures are processed after the upload; wait for them before posting
    if v["url"].is_null() {
        for _ in 0..15 {
            tokio::time::sleep(Duration::from_secs(1)).await;
            if let Ok(x) = masto(reqwest::Method::GET, &format!("/api/v1/media/{id}"), &[], None).await {
                if !x["url"].is_null() {
                    break;
                }
            }
        }
    }
    Ok(id)
}

/// The words of a copy, then each link on its own line, shortened to fit `limit`.
/// `link_cost` is what a link counts as (Mastodon counts every link as 23); None counts its letters.
fn copy_with_links(text: &str, links: &[&str], limit: usize, link_cost: Option<usize>) -> String {
    let links: Vec<&str> = links.iter().copied().filter(|l| !l.trim().is_empty()).collect();
    let used: usize = links.iter().map(|l| link_cost.unwrap_or_else(|| l.chars().count()) + 2).sum();
    let words = fit(text, limit.saturating_sub(used));
    std::iter::once(words.as_str()).chain(links.iter().copied()).filter(|p| !p.trim().is_empty()).collect::<Vec<_>>().join("\n\n")
}

/// Share copies of a note you posted on your site: the words (shortened if needed), the photo attached
/// with its description, and the link home. A note about a video gets the video's picture on its Bluesky
/// card (still linking home), and on Mastodon the video's address, so its preview shows the video.
/// A note about someone's post gets that post as its card (Bluesky) or first link (Mastodon), with the
/// link home to the note in the words.
#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn social_share_note(networks: Vec<String>, text: String, link: String, title: String, photo: String, alt: String, video: Option<String>, video_title: Option<String>, about: Option<String>, about_title: Option<String>, about_site: Option<String>, about_image: Option<String>, card: Option<CardPicture>) -> Vec<Posted> {
    let bytes = if photo.is_empty() { None } else { photo_bytes(&photo).ok() };
    let video = note_video(&text, video.as_deref().unwrap_or("")).filter(|v| v != &link);
    // the post your note is about (not a video, which has its own way): the copy's card shows it,
    // and the link home to your note goes in the words, so your words aren't shown twice
    let about = about.map(|a| a.trim().to_string()).filter(|a| a.starts_with("http") && a != &link && video.is_none());
    let thumb = video.as_deref().and_then(video_thumb).or_else(|| video_thumb(&link)).unwrap_or_default();
    // on Mastodon the video's address goes before the link home (the first link makes the preview),
    // unless your words already include it
    let masto_video = video.clone().filter(|v| !text.contains(v.as_str()));
    let mut out = Vec::new();
    for n in networks {
        let mut warn = String::new();
        let r: Result<String, String> = match n.as_str() {
            "bluesky" => async {
                let s = bsky_session(false).await?;
                if let Some(b) = &bytes {
                    // a photo takes the place of a card, so the post you wrote about goes in the words too
                    let full = copy_with_links(&text, &[about.as_deref().unwrap_or(""), &link], 300, None);
                    let up = client()
                        .post(format!("{}/xrpc/com.atproto.repo.uploadBlob", s.pds))
                        .bearer_auth(&s.jwt)
                        .header("Content-Type", "image/jpeg")
                        .body(b.clone())
                        .timeout(Duration::from_secs(60));
                    let blob = call(up).await.map_err(explain)?;
                    let mut record = json!({
                        "$type": "app.bsky.feed.post", "text": full, "langs": ["en"],
                        "createdAt": chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
                        "embed": { "$type": "app.bsky.embed.images", "images": [{ "alt": alt.trim(), "image": blob["blob"] }] },
                    });
                    let facets = link_facets(&full);
                    if !facets.is_empty() {
                        record["facets"] = Value::Array(facets);
                    }
                    let v = bsky(false, "com.atproto.repo.createRecord", &[], Some(json!({ "repo": s.did, "collection": "app.bsky.feed.post", "record": record }))).await?;
                    Ok(bsky_web_url(&st(&v, "uri"), &s.handle))
                } else if let Some(v) = video.as_deref() {
                    // a video: the card is the video itself, so it plays right in the post; the link home goes in the words
                    let words = fit(&text, if link.is_empty() { 300 } else { 300 - link.chars().count() - 2 });
                    let full = if link.is_empty() { words } else if words.is_empty() { link.clone() } else { format!("{words}\n\n{link}") };
                    let named = match video_title.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
                        Some(t) => t.to_string(),
                        None => video_name(v).await.unwrap_or_default(),
                    };
                    bsky_post(&full, v, &named, "", &thumb).await
                } else if let Some(a) = about.as_deref() {
                    // a note about someone's post: the card is their post; the link home to your note goes in the words
                    let full = copy_with_links(&text, &[&link], 300, None);
                    let named = about_title.as_deref().map(str::trim).filter(|t| !t.is_empty()).unwrap_or(a);
                    bsky_post(&full, a, named, about_site.as_deref().unwrap_or("").trim(), about_image.as_deref().unwrap_or("")).await
                } else {
                    // no photo: the words, and a card for the note on your site
                    let words = fit(&text, 300);
                    bsky_post(&words, &link, &title, &fit(&text, 200), &thumb).await
                }
            }
            .await,
            "mastodon" | "gab" => MASTO_KEY.scope(if n == "gab" { "gab" } else { "mastodon" }, async {
                // the first link makes the preview: the video, else the post your note is about, then the link home
                let about_link = about.as_deref().filter(|a| !text.contains(*a));
                let links: Vec<&str> = masto_video.as_deref().or(about_link).into_iter().chain(Some(link.as_str())).collect();
                let status = copy_with_links(&text, &links, 500, Some(23)); // Mastodon counts every link as 23
                let mut body = json!({ "status": status, "visibility": "public" });
                if let Some(b) = &bytes {
                    // if the server won't take the photo, post the words and link anyway, and say why
                    match masto_media(b, &alt).await {
                        Ok(id) => body["media_ids"] = json!([id]),
                        Err(e) => {
                            warn = if e.contains("scope") {
                                "Posted without the photo: your Mastodon connection doesn't allow pictures yet. Disconnect Mastodon and connect it again to allow them.".into()
                            } else {
                                format!("Posted without the photo: {e}")
                            };
                        }
                    }
                }
                masto(reqwest::Method::POST, "/api/v1/statuses", &[], Some(body)).await.map(|v| st(&v, "url"))
            })
            .await,
            // a copy on Tumblr when your home is a WordPress site: your words, the photo, and the link home as a card
            "tumblr" => {
                // the note's own photo is already in the copy; otherwise the card gets the linked post's picture
                let card = if photo.is_empty() { card_picture(card.clone(), about_image.as_deref().unwrap_or("").trim()).await } else { None };
                crate::tumblr::share(&text, &link, &title, &photo, &alt, card).await
            }
            _ => Err("Unknown network.".into()),
        };
        out.push(match r {
            Ok(url) => Posted { network: n, url, error: String::new(), warning: warn },
            Err(error) => Posted { network: n, url: String::new(), error, warning: String::new() },
        });
    }
    out
}

#[cfg(test)]
mod note_tests {
    use super::*;
    #[test]
    fn copies_put_each_link_on_its_own_line() {
        let note = "https://daviddaniels.com/notes/the-faa/";
        let post = "https://viewfromthewing.com/faa-floppy-disks/";
        let m = copy_with_links("Title\n\nWords.", &[post, note], 500, Some(23));
        assert_eq!(m, format!("Title\n\nWords.\n\n{post}\n\n{note}"));
        assert_eq!(copy_with_links("Hi", &["", note], 300, None), format!("Hi\n\n{note}"));
        assert_eq!(copy_with_links("", &[note], 300, None), note);
        let long = "word ".repeat(100);
        let b = copy_with_links(&long, &[note], 300, None);
        assert!(b.chars().count() <= 300 && b.ends_with(note), "{b}");
    }
    #[test]
    fn notes_become_paragraphs_with_links() {
        let h = note_html("Hello <you> & me\nsecond line\n\nSee https://example.com/a?b=1&c=2.");
        assert_eq!(h, "<!-- wp:paragraph -->\n<p>Hello &lt;you&gt; &amp; me<br>\nsecond line</p>\n<!-- /wp:paragraph -->\n<!-- wp:paragraph -->\n<p>See <a href=\"https://example.com/a?b=1&amp;c=2\">https://example.com/a?b=1&amp;c=2</a>.</p>\n<!-- /wp:paragraph -->");
    }
    #[test]
    fn long_notes_are_shortened_on_a_word() {
        assert_eq!(fit("short", 10), "short");
        let f = fit("one two three four five six", 15);
        assert!(f.chars().count() <= 15 && f.ends_with('…'), "{f}");
        assert_eq!(f, "one two three…");
    }
}

#[cfg(test)]
mod quote_tests {
    use super::*;

    #[test]
    fn card_picture_says_what_it_really_is() {
        use super::CardPicture;
        let (png, jpeg) = (crate::tumblr::tests::PNG, crate::tumblr::tests::JPEG);
        // a server that calls a PNG a JPEG doesn't fool it
        let c = CardPicture::read("https://a.example/p", png, "image/jpeg");
        assert_eq!((c.mime.as_str(), c.width, c.height), ("image/png", 1200, 630));
        let c = CardPicture::read("https://a.example/p", jpeg, "image/png");
        assert_eq!((c.mime.as_str(), c.width, c.height), ("image/jpeg", 800, 450));
        // WordPress shrank it: its own size and address are used
        let m = serde_json::json!({ "source_url": "https://s.example/note-link-scaled.png", "mime_type": "image/png", "media_details": { "width": 600, "height": 315 } });
        let c = CardPicture::uploaded(&m, png, "image/png").unwrap();
        assert_eq!(serde_json::to_value(&c).unwrap(), serde_json::json!({ "url": "https://s.example/note-link-scaled.png", "type": "image/png", "width": 600, "height": 315 }));
        assert!(CardPicture::uploaded(&serde_json::json!({}), png, "image/png").is_none());
    }

    #[test]
    fn bluesky_quote_with_link_card() {
        let post = json!({
            "uri": "at://did:plc:a/app.bsky.feed.post/1", "cid": "c1",
            "author": { "did": "did:plc:a", "handle": "vhbelvadi.com", "displayName": "V.H. Belvadi" },
            "record": { "text": "A wonderful contribution", "createdAt": "2026-12-05T09:29:00Z" },
            "embed": { "$type": "app.bsky.embed.record#view", "record": {
                "$type": "app.bsky.embed.record#viewRecord", "uri": "at://did:plc:b/app.bsky.feed.post/2", "cid": "c2",
                "author": { "did": "did:plc:b", "handle": "joshuamorris.info", "displayName": "Joshua Morris" },
                "value": { "text": "My reply to the December IndieWeb Carnival", "createdAt": "2026-12-05T09:00:00Z" },
                "embeds": [{ "$type": "app.bsky.embed.external#view", "external": { "uri": "https://joshuamorris.info/x/", "title": "I can value the work.", "description": "Four words", "thumb": "https://cdn/t.jpg" } }]
            } }
        });
        let n = bsky_note(&post, "post");
        let q = n.quote.expect("quoted post");
        assert_eq!(q.author.handle, "@joshuamorris.info");
        assert_eq!(q.text, "My reply to the December IndieWeb Carnival");
        assert_eq!(q.link, "https://joshuamorris.info/x/");
        assert_eq!(q.link_title, "I can value the work.");
        assert!(q.url.contains("bsky.app/profile/joshuamorris.info/post/2"));
        // a deleted or blocked quote shows nothing
        let gone = json!({ "uri": "at://x/app.bsky.feed.post/3", "author": {}, "record": {}, "embed": { "$type": "app.bsky.embed.record#view", "record": { "$type": "app.bsky.embed.record#viewNotFound" } } });
        assert!(bsky_note(&gone, "post").quote.is_none());
    }

    #[test]
    fn bluesky_pictures() {
        let post = |embed: Value, label: &str| bsky_note(&json!({ "uri": "at://a/app.bsky.feed.post/1", "author": {}, "record": {}, "embed": embed, "labels": [{ "val": label }] }), "post");
        let two = json!({ "$type": "app.bsky.embed.images#view", "images": [{ "thumb": "https://cdn/1.jpg", "alt": "A lake" }, { "thumb": "https://cdn/2.jpg", "alt": "" }] });
        let n = post(two.clone(), "");
        assert_eq!((n.image.as_str(), n.image_alt.as_str(), n.photos), ("https://cdn/1.jpg", "A lake", 2));
        let n = post(json!({ "$type": "app.bsky.embed.recordWithMedia#view", "media": two }), "");
        assert_eq!((n.image.as_str(), n.photos), ("https://cdn/1.jpg", 2));
        let n = post(json!({ "$type": "app.bsky.embed.video#view", "thumbnail": "https://cdn/v.jpg" }), "");
        assert_eq!((n.image.as_str(), n.photos), ("https://cdn/v.jpg", 1));
        // a link card's picture isn't the post's own photo
        let card = json!({ "$type": "app.bsky.embed.external#view", "external": { "uri": "https://e/f", "title": "F", "thumb": "https://cdn/c.jpg" } });
        let n = post(card.clone(), "");
        assert_eq!((n.image.as_str(), n.link.as_str(), n.photos), ("https://cdn/c.jpg", "https://e/f", 0));
        assert_eq!(post(two, "nudity").image, "");
        assert_eq!(post(card, "graphic-media").image, "");
    }

    #[test]
    fn mastodon_pictures() {
        let toot = |sensitive: bool, media: Value| masto_note(&json!({ "id": "1", "account": {}, "sensitive": sensitive, "media_attachments": media, "card": { "url": "https://e/f", "image": "https://m/card.jpg" } }), "post");
        let two = json!([{ "type": "audio", "preview_url": "https://m/a.png" }, { "type": "image", "preview_url": "https://m/1.jpg", "description": "A lake" }, { "type": "video", "preview_url": "https://m/2.jpg", "description": null }]);
        let n = toot(false, two.clone());
        assert_eq!((n.image.as_str(), n.image_alt.as_str(), n.photos), ("https://m/1.jpg", "A lake", 2));
        assert_eq!((toot(false, json!([])).image.as_str(), toot(false, json!([])).photos), ("https://m/card.jpg", 0));
        assert_eq!(toot(true, two).image, "");
    }

    #[test]
    fn mastodon_blog_post_title_sits_on_its_words() {
        let (text, heading) = masto_text("<p><strong>The Yule Log</strong></p>\n\n<p>A tradition.</p><p><a href=\"https://e/f\">https://e/f</a></p>");
        assert_eq!((text.as_str(), heading.as_str()), ("The Yule Log\nA tradition.\n\nhttps://e/f", "The Yule Log"));
        assert_eq!(masto_text("<p>One</p>\n\n\n<p>Two</p>"), ("One\n\nTwo".into(), String::new()));
        assert_eq!(masto_text("<p><strong>Only this</strong></p>"), ("Only this".into(), String::new()));
    }

    #[test]
    fn videos_to_play() {
        let toot = |sensitive: bool| masto_note(&json!({ "id": "1", "account": {}, "sensitive": sensitive, "media_attachments": [{ "type": "video", "preview_url": "https://m/v.jpg", "url": "https://m/v.mp4" }] }), "post").video;
        assert_eq!((toot(false).as_str(), toot(true).as_str()), ("https://m/v.mp4", ""));
        let b = bsky_note(&json!({ "uri": "at://a/app.bsky.feed.post/1", "author": {}, "record": {}, "embed": { "$type": "app.bsky.embed.video#view", "thumbnail": "https://cdn/v.jpg", "playlist": "https://video/p.m3u8" } }), "post");
        assert_eq!(b.video, "https://video/p.m3u8");
    }

    #[test]
    fn mastodon_quote() {
        let s = json!({ "id": "1", "content": "<p>Yes</p>", "account": { "acct": "a@b" },
            "quote": { "state": "accepted", "quoted_status": { "id": "2", "content": "<p>Original</p>", "account": { "acct": "c@d" }, "card": { "url": "https://e/f", "title": "F" } } } });
        let q = masto_note(&s, "post").quote.expect("quoted toot");
        assert_eq!(q.text, "Original");
        assert_eq!(q.link_title, "F");
    }
}

#[cfg(test)]
mod embed_tests {
    use super::*;

    #[test]
    fn video_addresses_become_players() {
        let h = note_html("Worth a watch.\nhttps://www.youtube.com/watch?v=dQw4w9WgXcQ\n\nMore at https://youtu.be/abc in a sentence.");
        assert!(h.contains("<!-- wp:embed {"));
        assert!(h.contains("\"providerNameSlug\":\"youtube\""));
        assert!(h.contains("<p>Worth a watch.</p>"));
        // inside a sentence it stays a link
        assert!(h.contains("<a href=\"https://youtu.be/abc\">"));
        assert_eq!(h.matches("wp:embed {").count(), 1);
        assert!(embed_block("https://open.spotify.com/episode/x").unwrap().contains("is-type-rich"));
        assert!(embeddable("https://www.youtube.com/@someone").is_none());
        assert!(embeddable("https://daverupert.com/2026/post/").is_none());
    }

    #[test]
    fn notes_about_videos_find_the_video_and_its_picture() {
        assert_eq!(video_thumb("https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=10").as_deref(), Some("https://img.youtube.com/vi/dQw4w9WgXcQ/hqdefault.jpg"));
        assert_eq!(video_thumb("https://youtu.be/dQw4w9WgXcQ?si=x").as_deref(), Some("https://img.youtube.com/vi/dQw4w9WgXcQ/hqdefault.jpg"));
        assert!(video_thumb("https://youtube.com/shorts/abc_-1").is_some());
        assert!(video_thumb("https://vimeo.com/123").is_none());
        assert_eq!(note_video("hi", "https://youtu.be/x1").as_deref(), Some("https://youtu.be/x1"));
        assert_eq!(note_video("Look:\nhttps://www.youtube.com/watch?v=x1\nnice", "https://blog.example/post").as_deref(), Some("https://www.youtube.com/watch?v=x1"));
        assert!(note_video("see https://youtu.be/x1 in a sentence", "").is_none());
    }
}

#[cfg(test)]
mod icon_tests {
    #[test]
    fn picks_the_biggest_site_icon() {
        let base = url::Url::parse("https://ex.blog/").unwrap();
        let html = r#"<head><link rel="icon" href="/fav-32.png" sizes="32x32"><link rel="icon" href="/fav-192.png" sizes="192x192">
            <link rel='apple-touch-icon' href='https://cdn.ex.blog/touch.png'></head>"#;
        assert_eq!(super::site_icon(html, &base), "https://cdn.ex.blog/touch.png");
        assert_eq!(super::site_icon(r#"<link rel="icon" href="/fav-192.png" sizes="192x192">"#, &base), "https://ex.blog/fav-192.png");
        assert_eq!(super::site_icon(r#"<link rel="shortcut icon" href="/favicon.ico">"#, &base), "");
    }
}

#[cfg(test)]
mod likes_tests {
    #[test]
    fn likes_page_entries() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-11-10T12:00:00Z").unwrap().with_timezone(&chrono::Utc);
        let raw = format!("<p>Intro</p>\n<!-- wp:html -->\n{}\n</ul>\n<!-- /wp:html -->", super::LIKES_START);
        let one = super::likes_update(&raw, "https://a.blog/x", "A & B", "Ann", true, now);
        assert!(one.contains(r#"<a class="u-like-of" href="https://a.blog/x">A &amp; B</a> by Ann"#));
        let two = super::likes_update(&one, "https://b.blog/y", "Y", "", true, now);
        assert!(two.find("b.blog/y").unwrap() < two.find("a.blog/x").unwrap());
        let again = super::likes_update(&two, "https://a.blog/x", "A & B", "Ann", true, now);
        assert_eq!(again.matches("a.blog/x").count(), 1);
        let gone = super::likes_update(&again, "https://a.blog/x", "", "", false, now);
        assert!(!gone.contains("a.blog/x") && gone.contains("b.blog/y") && gone.ends_with("</ul>\n<!-- /wp:html -->"));
    }
}

#[cfg(test)]
mod their_likes_tests {
    #[test]
    fn bsky_on_answers() {
        // it must come back (it used to call itself for ever)
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || { let _ = tx.send(super::bsky_on()); });
        assert!(rx.recv_timeout(std::time::Duration::from_secs(10)).is_ok(), "bsky_on() didn't return");
    }

    #[test]
    fn mentions_become_links() {
        let h = super::note_html("Thanks [Jo Hart](https://johart.blog/) and see https://a.b/c too.");
        assert!(h.contains(r#"<a class="u-mention" href="https://johart.blog/">Jo Hart</a>"#), "{h}");
        assert!(h.contains(r#"<a href="https://a.b/c">https://a.b/c</a>"#), "{h}");
        assert!(!h.contains("[Jo"));
    }

    #[test]
    fn finds_a_posts_comments() {
        let base = url::Url::parse("https://b.blog/2026/11/hello/").unwrap();
        let html = r#"<head><link rel="alternate" type="application/rss+xml" title="B &raquo; Feed" href="https://b.blog/feed/">
            <link rel="alternate" type="application/rss+xml" title="B &raquo; Comments Feed" href="https://b.blog/comments/feed/">
            <link rel="alternate" type="application/rss+xml" title="B &raquo; Hello Comments Feed" href="https://b.blog/2026/11/hello/feed/">
            <link rel="alternate" title="JSON" type="application/json" href="https://b.blog/wp-json/wp/v2/posts/412"></head>"#;
        let (api, feed) = super::comment_sources(html, &base);
        assert_eq!(api.as_deref(), Some("https://b.blog/wp-json/wp/v2/posts/412"));
        assert_eq!(feed.as_deref(), Some("https://b.blog/2026/11/hello/feed/"));
    }

    #[test]
    fn mastodon_next_page() {
        let l = r#"<https://m.s/api/v1/accounts/1/following?limit=80&max_id=7731>; rel="next", <https://m.s/api/v1/accounts/1/following?limit=80&since_id=9>; rel="prev""#;
        assert_eq!(super::next_max_id(l).as_deref(), Some("7731"));
        assert_eq!(super::next_max_id(r#"<https://m.s/x?since_id=9>; rel="prev""#), None);
    }

    #[test]
    fn repost_card_is_marked_as_a_repost() {
        let v = super::video_kind_line("https://youtu.be/x1", "A <video>", "Chan", super::CardKind::Repost);
        assert!(v.contains("u-repost-of") && v.contains("↻ Reposted") && v.contains("A &lt;video&gt;") && v.contains(" · Chan"));
        assert!(super::video_kind_line("https://youtu.be/x1", "V", "", super::CardKind::Reply).contains("u-in-reply-to"));
        let c = super::link_card("https://b.blog/p/", "A post", "B", "", super::CardKind::Repost);
        assert!(c.contains("u-repost-of h-cite") && c.contains("Reposted"));
        assert!(super::link_card("https://b.blog/p/", "A post", "B", "", super::CardKind::Bookmark).contains("u-bookmark-of"));
        let r = super::link_card("https://b.blog/p/", "A post", "B", "", super::CardKind::Reply);
        assert!(r.contains("u-in-reply-to h-cite") && !r.contains("u-bookmark-of") && !r.contains("Reposted"));
    }

    #[test]
    fn a_repost_page_says_what_it_reposts() {
        let base = url::Url::parse("https://me.blog/notes/1/").unwrap();
        let html = r#"<a href="https://other.blog/">x</a><p>↻ Reposted <a class="u-repost-of h-cite" href="https://www.youtube.com/watch?v=BOgmqTLPku0&#038;t=5">V</a></p>"#;
        assert_eq!(super::marked_links(html, &base, &["u-repost-of"]), vec!["https://www.youtube.com/watch?v=BOgmqTLPku0&t=5"]);
        assert!(super::liked_links(html, &base).is_empty());
    }

    #[test]
    fn quotes_in_notes() {
        let h = super::note_html("> They said this.\n> And this.\n\nMy answer.");
        assert!(h.starts_with("<!-- wp:quote -->\n<blockquote class=\"wp-block-quote\"><!-- wp:paragraph -->\n<p>They said this.<br>\nAnd this.</p>"));
        assert!(h.contains("<p>My answer.</p>"));
        assert!(!super::note_html("a > b").contains("blockquote"));
    }
    #[test]
    fn markdown_becomes_blocks() {
        // David's weekly notes, pasted (Dec 6): a heading right above its list, bold, links
        let h = super::note_html("## On the App Store\n- **1.4.1 approved** (iPhone 302). It carried\nmost of it.\n- *My Day* at [the site](https://readingroomapp.com/myday/).\n\n# Big\n\n### Smaller\n\n1. one\n2. two\n\n---\n\nA __strong__ word, `code`, ~~gone~~ and snake_case_name.");
        assert!(h.starts_with("<!-- wp:heading -->\n<h2 class=\"wp-block-heading\">On the App Store</h2>"), "{h}");
        assert!(h.contains("<!-- wp:list -->\n<ul class=\"wp-block-list\"><!-- wp:list-item -->\n<li><strong>1.4.1 approved</strong> (iPhone 302). It carried<br>most of it.</li>"), "{h}");
        assert!(h.contains("<li><em>My Day</em> at <a class=\"u-mention\" href=\"https://readingroomapp.com/myday/\">the site</a>.</li>"), "{h}");
        assert!(h.contains("<h2 class=\"wp-block-heading\">Big</h2>"), "{h}");
        assert!(h.contains("<!-- wp:heading {\"level\":3} -->\n<h3 class=\"wp-block-heading\">Smaller</h3>"), "{h}");
        assert!(h.contains("<!-- wp:list {\"ordered\":true} -->\n<ol class=\"wp-block-list\"><!-- wp:list-item -->\n<li>one</li>"), "{h}");
        assert!(h.contains("<!-- wp:separator -->"), "{h}");
        assert!(h.contains("<p>A <strong>strong</strong> word, <code>code</code>, <s>gone</s> and snake_case_name.</p>"), "{h}");
        assert!(!h.contains("**") && !h.contains("## "), "{h}");
        // a * or _ in an address stays in the address
        let l = super::note_html("See https://example.com/a_b_c/*x* and [it](https://example.com/__y__).");
        assert!(l.contains("href=\"https://example.com/a_b_c/*x*\""), "{l}");
        assert!(l.contains("href=\"https://example.com/__y__\""), "{l}");
        // a list with blank lines between its items is still one list
        let loose = super::note_html("- a\n\n- b");
        assert_eq!(loose.matches("<ul").count(), 1, "{loose}");
        // Read more, a Bluesky post and a Flickr photo
        let m = super::note_html("Start.\n\n<!--more-->\n\nhttps://bsky.app/profile/kev.example/post/3abc\n\nhttps://www.flickr.com/photos/dd/12345/\n\nhttps://bsky.app/profile/kev.example");
        assert!(m.contains("<!-- wp:more -->\n<!--more-->\n<!-- /wp:more -->"), "{m}");
        assert!(m.contains("\"providerNameSlug\":\"bluesky\""), "{m}");
        assert!(m.contains("\"providerNameSlug\":\"flickr\""), "{m}");
        assert_eq!(m.matches("wp:embed {").count(), 2, "{m}");
        // and it all comes back as the same Markdown to keep writing
        let back = super::md_marks(&h);
        assert!(back.contains("<p>- **1.4.1 approved** (iPhone 302). It carried most of it.<br>- *My Day* at"), "{back}");
        assert!(back.contains("<p>1. one<br>2. two</p>"), "{back}");
    }
    #[test]
    fn reads_likes_and_bookmarks() {
        let base = url::Url::parse("https://ann.blog/likes/").unwrap();
        let html = r#"<li class="h-entry">Liked <a class="u-like-of" href="https://bob.blog/post">P</a></li>
            <a href="https://ann.blog/x" class="u-like-of">own</a> <a class="p-name u-bookmark-of h-cite" href="https://cat.blog/a?x=1&amp;y=2">B</a>
            <a class="u-url" href="https://dan.blog/">not a like</a> <a class="u-like-of" href="https://bob.blog/post">again</a>"#;
        assert_eq!(super::liked_links(html, &base), vec!["https://bob.blog/post", "https://cat.blog/a?x=1&y=2"]);
    }
}

/// social_conversations, for your Mastodon and (if connected) Gab accounts.
#[tauri::command]
pub async fn social_conversations() -> Conversations {
    merge_conv(social_conversations_one().await, on_gab(social_conversations_one()).await)
}

/// social_shared, for your Mastodon and (if connected) Gab accounts.
#[tauri::command]
pub async fn social_shared() -> Conversations {
    merge_conv(social_shared_one().await, on_gab(social_shared_one()).await)
}

/// social_search, for your Mastodon and (if connected) Gab accounts.
#[tauri::command]
pub async fn social_search(query: String) -> Conversations {
    merge_conv(social_search_one(query.clone()).await, on_gab(social_search_one(query)).await)
}

/// social_profiles, for your Mastodon and (if connected) Gab accounts.
#[tauri::command]
pub async fn social_profiles() -> Vec<Profile> {
    {
    let mut out = social_profiles_one().await;
    if let Some(more) = on_gab(social_profiles_one()).await {
        out.extend(more);
    }
    out
    }
}

/// "What's stuck?": each step of reaching Bluesky and Mastodon on its own, each with its own time limit, so a step
/// that never answers shows up by name (Nov 28: both cards and Following hung on David's Mac with no error).
#[tauri::command]
pub async fn social_diag() -> Vec<String> {
    use std::time::Instant;
    use tokio::time::timeout;
    let mut out = Vec::new();
    let ms = |t: Instant| format!("{:.1} s", t.elapsed().as_secs_f32());
    async fn keychain(key: &'static str) -> Result<bool, &'static str> {
        match timeout(Duration::from_secs(10), tokio::task::spawn_blocking(move || secret_get(key).is_some())).await {
            Ok(Ok(found)) => Ok(found),
            Ok(Err(_)) => Err("crashed"),
            Err(_) => Err("no answer after 10 s"),
        }
    }
    if bsky_on() {
        let t = Instant::now();
        match keychain("bluesky").await {
            Ok(f) => out.push(format!("Bluesky sign-in in the Keychain: {} ({})", if f { "found" } else { "not found" }, ms(t))),
            Err(e) => out.push(format!("Bluesky sign-in in the Keychain: {e}")),
        }
        let t = Instant::now();
        match timeout(Duration::from_secs(5), bsky_slot().lock()).await {
            Ok(g) => { drop(g); out.push(format!("Bluesky lock: free ({})", ms(t))); }
            Err(_) => out.push("Bluesky lock: still held by another request after 5 s".into()),
        }
        let t = Instant::now();
        match timeout(Duration::from_secs(40), bsky_session(false)).await {
            Ok(Ok(s)) => out.push(format!("Bluesky sign-in: ok, server {} ({})", s.pds, ms(t))),
            Ok(Err(e)) => out.push(format!("Bluesky sign-in: {e} ({})", ms(t))),
            Err(_) => out.push("Bluesky sign-in: no answer after 40 s".into()),
        }
        let t = Instant::now();
        match timeout(Duration::from_secs(40), social_profiles_one_bsky()).await {
            Ok(Ok(n)) => out.push(format!("Bluesky profile: {n} followers ({})", ms(t))),
            Ok(Err(e)) => out.push(format!("Bluesky profile: {e} ({})", ms(t))),
            Err(_) => out.push("Bluesky profile: no answer after 40 s".into()),
        }
    } else {
        out.push("Bluesky: not connected on this device".into());
    }
    let t = Instant::now();
    match keychain("mastodon").await {
        Ok(f) => out.push(format!("Mastodon sign-in in the Keychain: {} ({})", if f { "found" } else { "not found" }, ms(t))),
        Err(e) => out.push(format!("Mastodon sign-in in the Keychain: {e}")),
    }
    let t = Instant::now();
    match timeout(Duration::from_secs(40), masto(reqwest::Method::GET, "/api/v1/accounts/verify_credentials", &[], None)).await {
        Ok(Ok(p)) => out.push(format!("Mastodon profile: {} followers ({})", p.get("followers_count").and_then(|x| x.as_i64()).unwrap_or(0), ms(t))),
        Ok(Err(e)) => out.push(format!("Mastodon profile: {e} ({})", ms(t))),
        Err(_) => out.push("Mastodon profile: no answer after 40 s".into()),
    }
    let t = Instant::now();
    match timeout(Duration::from_secs(10), tokio::task::spawn_blocking(|| secret_get("gab").is_some())).await {
        Ok(_) => out.push(format!("Gab check: done ({})", ms(t))),
        Err(_) => out.push("Gab check (Keychain): no answer after 10 s".into()),
    }
    out
}

async fn social_profiles_one_bsky() -> Result<i64, String> {
    let s = bsky_session(false).await?;
    let p = bsky(true, "app.bsky.actor.getProfile", &[("actor", s.did.clone())], None).await?;
    Ok(p.get("followersCount").and_then(|x| x.as_i64()).unwrap_or(0))
}

/// social_followers, for your Mastodon and (if connected) Gab accounts.
#[tauri::command]
pub async fn social_followers() -> Vec<Follower> {
    {
    let mut out = social_followers_one().await;
    if let Some(more) = on_gab(social_followers_one()).await {
        out.extend(more);
    }
    out.sort_by(|a, b| b.followed_at.cmp(&a.followed_at));
    out
    }
}

/// social_lookup, for your Mastodon and (if connected) Gab accounts.
#[tauri::command]
pub async fn social_lookup(urls: Vec<String>) -> Vec<Lookup> {
    {
    let mut out = social_lookup_one(urls.clone()).await;
    if let Some(more) = on_gab(social_lookup_one(urls)).await {
        out.extend(more);
    }
    out
    }
}

/// social_following_blogs, for your Mastodon and (if connected) Gab accounts.
#[tauri::command]
pub async fn social_following_blogs() -> Vec<FollowedBlog> {
    {
    let mut out = social_following_blogs_one().await;
    if let Some(more) = on_gab(social_following_blogs_one()).await {
        out.extend(more);
    }
    out
    }
}

/// social_blog_mentions, for your Mastodon and (if connected) Gab accounts.
#[tauri::command]
pub async fn social_blog_mentions(domain: String) -> Vec<Note> {
    {
    let mut out = social_blog_mentions_one(domain.clone()).await;
    if let Some(more) = on_gab(social_blog_mentions_one(domain)).await {
        out.extend(more);
    }
    out.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    out
    }
}

/// Connect Gab (Gab runs a version of Mastodon): the same steps as Mastodon, on gab.com, kept as its own account.
#[tauri::command]
pub async fn gab_begin() -> Result<String, String> {
    MASTO_KEY.scope("gab", masto_begin("gab.com".into())).await
}
#[tauri::command]
pub async fn gab_finish(code: String) -> Result<Accounts, String> {
    masto_finish(code).await
}

#[cfg(test)]
mod site_comment_tests {
    use super::*;

    #[test]
    fn self_mentions_and_own_comments_are_left_out() {
        let home = "daviddaniels.com";
        let self_mention = json!({ "id": 1, "type": "mention", "author": 0, "meta": { "webmention_source_url": "https://www.daviddaniels.com/2026/12/01/x/" } });
        assert!(own_comment(&self_mention, 7, home).is_none());
        let mine = json!({ "id": 2, "type": "comment", "author": 7 });
        assert!(own_comment(&mine, 7, home).is_none());
        let theirs = json!({ "id": 3, "type": "mention", "author": 0, "status": "approved", "link": "https://daviddaniels.com/p/#comment-3",
            "meta": { "webmention_source_url": "https://other.blog/post/" } });
        let c = own_comment(&theirs, 7, home).unwrap();
        assert_eq!((c.route.as_str(), c.source.as_str(), c.post_link.as_str()), ("webmention", "https://other.blog/post/", "https://daviddaniels.com/p/"));
        let form = json!({ "id": 14976, "post": 36812, "type": "comment", "author": 0, "status": "hold", "author_email": "x@y.z", "author_ip": "1.2.3.4", "meta": {} });
        let c = own_comment(&form, 7, home).unwrap();
        assert_eq!((c.route.as_str(), c.status.as_str(), c.post), ("form", "hold", 36812));
        let fedi = json!({ "id": 5, "type": "comment", "meta": { "protocol": "activitypub" } });
        assert_eq!(own_comment(&fedi, 7, home).unwrap().route, "fediverse");
        // the struct has nowhere to keep an email or IP address
        let out = serde_json::to_string(&own_comment(&form, 7, home).unwrap()).unwrap();
        assert!(!out.contains("x@y.z") && !out.contains("1.2.3.4"));
    }

    #[test]
    fn the_original_gets_a_button_and_the_filler_goes() {
        let home = "daviddaniels.com";
        let get = |v: Value| own_comment(&v, 7, home).unwrap();
        // James's like, Jan 1, 2027, with the link his screenshot couldn't open
        let like = |html: &str| get(json!({ "id": 1, "type": "like", "link": "https://daviddaniels.com/notes/x/#comment-1", "content": { "rendered": html },
            "meta": { "webmention_source_url": "https://brid.gy/like/bluesky/did:plc:me/at%3A%2F%2Fp/did:plc:james" } }));
        let c = like("<p>Bridgy Response</p>\n<p class=\"via\">via Bluesky · <a class='u' href='https://bsky.app/profile/daviddaniels.com/post/3n6?a=1&amp;b=2'>Read it there →</a></p>");
        assert_eq!((c.text.as_str(), c.there.as_str(), c.there_name.as_str()), ("", "https://bsky.app/profile/daviddaniels.com/post/3n6?a=1&b=2", "Bluesky"));
        // no link in the words: Bridgy's page, which sends you on
        let c = like("<p>Bridgy Response</p>");
        assert_eq!((c.text.as_str(), c.there_name.as_str()), ("", "Bluesky"));
        assert!(c.there.starts_with("https://brid.gy/like/bluesky/"));
        // real words stay, and an unknown place keeps the name the line gave it
        let c = like("<p>Great list.</p><p>Read it there is a fine title.</p><p>via Pixelfed &middot; <a href=\"https://pix.example/p/9\">Read it there &rarr;</a></p>");
        assert_eq!((c.text.as_str(), c.there.as_str(), c.there_name.as_str()), ("Great list.\n\nRead it there is a fine title.", "https://pix.example/p/9", "Pixelfed"));
        // only web addresses
        assert!(like("<p>via Bluesky · <a href=\"javascript:alert(1)\">Read it there →</a></p>").there.starts_with("https://brid.gy/"));
        // a Bluesky comment whose own address is the Bluesky post; a plain comment has nowhere else to go
        let c = get(json!({ "id": 2, "type": "comment", "link": "https://bsky.app/profile/daviddaniels.com/post/3n4", "content": { "rendered": "<p>Is it possible?</p>" } }));
        assert_eq!((c.text.as_str(), c.there_name.as_str()), ("Is it possible?", "Bluesky"));
        let c = get(json!({ "id": 3, "type": "comment", "link": "https://daviddaniels.com/p/#comment-3", "content": { "rendered": "<p>Hi</p>" } }));
        assert_eq!((c.there.as_str(), c.there_name.as_str()), ("", ""));
        assert_eq!(network_of("https://mastodon.social/@kev/1139"), Some("Mastodon"));
        assert_eq!(network_of("https://fosstodon.org/users/kev/statuses/1139"), Some("Mastodon"));
        assert_eq!(network_of("https://brid.gy/comment/mastodon/@me@x.social/1/2"), Some("Mastodon"));
        assert_eq!(network_of("https://other.blog/@kev"), None);
    }

    #[test]
    fn the_waiting_number_matches_the_list() {
        assert_eq!(still_waiting(0, Some(1), 1), 0); // one held, but it's your own site mentioning itself
        assert_eq!(still_waiting(2, Some(3), 1), 2);
        assert_eq!(still_waiting(2, None, 1), 2);
        assert_eq!(still_waiting(90, Some(130), 1), 120); // 30 more on the next page
        assert_eq!(still_waiting(0, Some(0), 1), 0);
    }

    #[test]
    fn titles_from_addresses_and_parked_domains() {
        assert_eq!(title_from_address("https://daviddaniels.com/2011/05/29/air-show-photos/"), "Air show photos");
        assert_eq!(title_from_address("https://daviddaniels.com/?p=12"), "");
        assert_eq!(title_from_address("https://daviddaniels.com/2011/05/29/"), "");
        assert!(is_parked("<html><body>This domain may be for sale!</body></html>", "https://techsavvy.example/"));
        assert!(is_parked("<html></html>", "https://www.hugedomains.com/domain_profile.cfm?d=x"));
        assert!(!is_parked("<html><body>My blog about photos</body></html>", "https://techsavvy.example/"));
    }

    #[test]
    fn comment_words_are_plain_text_with_paragraphs() {
        let t = comment_text("<p>Hi <a href=\"https://x.y\">there</a>!<br>Line two</p><p><img src=\"https://evil/x.png\">Second &amp; last</p><script>alert(1)</script>");
        assert_eq!(t, "Hi there!\nLine two\n\nSecond & last");
    }
}
