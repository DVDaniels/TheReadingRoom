//! Fellow readers: a blogroll of people who read with The Reading Room and keep a blog (David, Dec 18, 2026:
//! "a reading room app blogroll that someone could sign up for… find others who use the reading room").
//!
//! - The list people see is a plain file on readingroomapp.com (lists/readers.json, with readers.opml beside it to
//!   follow everyone). A GitHub Action copies it there every hour from a small plugin on David's blog.
//! - Joining, changing your line and leaving go to that plugin. The app keeps the entry's id and a secret key
//!   in the Keychain (synced like the other sign-ins), so only you can change or remove your entry.
//! - Each sign-up waits until the blog's owner approves it. The owner sees them in Discover: the plugin answers
//!   /readers/waiting only to its own administrator, signed in with the site connected for Writing.
use crate::social::{call, client, explain, secret_delete, secret_get, secret_set, st, with_json, wp};
use serde_json::{json, Value};

const API: &str = "https://daviddaniels.com/wp-json/reading-room/v1/readers";
const LIST: &str = "https://readingroomapp.com/lists/readers.json";
const KEY: &str = "readers";

/// Everyone on the list, newest first. An empty list while the page isn't there yet.
#[tauri::command]
pub async fn readers_list() -> Result<Value, String> {
    match call(client().get(LIST)).await {
        Ok(v) => Ok(v.get("readers").cloned().filter(Value::is_array).unwrap_or(json!([]))),
        Err(e) if e.0 == 404 => Ok(json!([])),
        Err(e) => Err(explain(e)),
    }
}

fn mine() -> Option<(i64, String)> {
    let s = secret_get(KEY)?;
    let id = s["id"].as_i64()?;
    let key = st(&s, "key");
    (!key.is_empty()).then_some((id, key))
}

/// Your own entry, with status "waiting" or "listed"; null if you haven't joined (or your entry was removed).
#[tauri::command]
pub async fn readers_me() -> Result<Value, String> {
    let Some((id, key)) = mine() else { return Ok(Value::Null) };
    let req = client().get(format!("{API}/{id}")).query(&[("key", key.as_str())]);
    match call(req).await {
        Ok(v) => Ok(v),
        Err(e) if e.0 == 404 => {
            secret_delete(KEY); // turned down, or removed from the list
            Ok(Value::Null)
        }
        Err(e) => Err(explain(e)),
    }
}

#[tauri::command]
pub async fn readers_join(site: String, feed: String, name: String, line: String, topics: Vec<String>) -> Result<Value, String> {
    if site.trim().is_empty() {
        return Err("Add your blog’s address.".into());
    }
    if name.trim().is_empty() {
        return Err("Add your name.".into());
    }
    let body = json!({ "site": site.trim(), "feed": feed.trim(), "name": name.trim(), "line": line.trim(), "topics": topics });
    let v = call(with_json(client().post(format!("{API}/join")), &body)).await.map_err(explain)?;
    let id = v["id"].as_i64().ok_or("The list didn’t answer as expected. Try again later.")?;
    secret_set(KEY, &json!({ "id": id, "key": st(&v, "key") }))?;
    Ok(json!({ "id": id, "status": "waiting", "name": name.trim(), "site": site.trim(), "feed": st(&v, "feed"), "line": line.trim(), "topics": topics }))
}

#[tauri::command]
pub async fn readers_edit(name: String, line: String, topics: Vec<String>) -> Result<Value, String> {
    let (id, key) = mine().ok_or("You’re not on the list.")?;
    let body = json!({ "key": key, "name": name.trim(), "line": line.trim(), "topics": topics });
    call(with_json(client().post(format!("{API}/{id}/edit")), &body)).await.map_err(explain)
}

/// Take your blog off the list. The plugin deletes the entry for good.
#[tauri::command]
pub async fn readers_leave() -> Result<(), String> {
    let Some((id, key)) = mine() else { return Ok(()) };
    match call(with_json(client().post(format!("{API}/{id}/leave")), &json!({ "key": key }))).await {
        Ok(_) => {}
        Err(e) if e.0 == 404 => {}
        Err(e) => return Err(explain(e)),
    }
    secret_delete(KEY);
    Ok(())
}

/// Sign-ups waiting for approval, only for the person who runs the list (their connected site has the plugin and
/// they're its administrator). Everyone else gets null, so nothing shows.
#[tauri::command]
pub async fn readers_waiting() -> Result<Value, String> {
    Ok(wp(reqwest::Method::GET, "/reading-room/v1/readers/waiting", None).await.ok().filter(Value::is_array).unwrap_or(Value::Null))
}

#[tauri::command]
pub async fn readers_decide(id: i64, approve: bool) -> Result<Value, String> {
    let what = if approve { "approve" } else { "remove" };
    wp(reqwest::Method::POST, &format!("/reading-room/v1/readers/{id}/{what}"), Some(json!({}))).await
}
