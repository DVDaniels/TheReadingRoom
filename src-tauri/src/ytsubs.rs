//! "Add my YouTube subscriptions": reads the subscriptions file Google gives you (Google Takeout), either the CSV
//! itself or the zip it comes in. Each row is a channel's id, its address and its name. The names of the file, of its
//! folder and of the columns follow your Google language, so it's found by what's in it, not by what it's called.

use serde::Serialize;
use std::io::{Cursor, Read};

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Channel {
    pub id: String,
    pub title: String,
}

/// More than this is not a list of subscriptions (5,000 channels come to about half a megabyte)
const MAX_CSV: u64 = 10 * 1024 * 1024;

pub fn is_channel_id(id: &str) -> bool {
    id.len() == 24 && id.starts_with("UC") && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub fn feed_url(id: &str) -> String {
    format!("https://www.youtube.com/feeds/videos.xml?channel_id={id}")
}

/// The channels in a CSV or a zip, in the file's own order.
pub fn read(bytes: &[u8]) -> Result<Vec<Channel>, String> {
    let found = if bytes.starts_with(b"PK") { from_zip(bytes)? } else { from_csv(&String::from_utf8_lossy(bytes)) };
    if found.is_empty() {
        return Err("There’s no list of subscriptions in that file. On Google’s page, tick “subscriptions”, then bring the new download here.".into());
    }
    Ok(found)
}

fn from_zip(bytes: &[u8]) -> Result<Vec<Channel>, String> {
    let bad = |_| "That zip couldn’t be opened. Try downloading it from Google again.".to_string();
    let mut z = zip::ZipArchive::new(Cursor::new(bytes)).map_err(bad)?;
    let mut best = Vec::new();
    for i in 0..z.len() {
        let Ok(f) = z.by_index(i) else { continue };
        if !f.name().to_lowercase().ends_with(".csv") || f.size() > MAX_CSV {
            continue;
        }
        let mut v = Vec::new();
        if f.take(MAX_CSV).read_to_end(&mut v).is_err() {
            continue;
        }
        let l = from_csv(&String::from_utf8_lossy(&v));
        if l.len() > best.len() {
            best = l;
        }
    }
    Ok(best)
}

/// Rows of id, address, name. The address has to be that channel's, so Google's other lists (your own channel,
/// comments, playlists) aren't taken for it.
fn from_csv(text: &str) -> Vec<Channel> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for row in rows(text.trim_start_matches('\u{feff}')) {
        let [id, address, rest @ ..] = row.as_slice() else { continue };
        let id = id.trim();
        if !is_channel_id(id) || !address.contains("youtube.com/channel/") || !address.contains(id) || !seen.insert(id.to_string()) {
            continue;
        }
        let title: String = rest.first().map(|t| t.trim()).unwrap_or_default().chars().take(200).collect();
        out.push(Channel { id: id.to_string(), title: if title.is_empty() { "YouTube channel".into() } else { title } });
    }
    out
}

/// A CSV's rows: commas, "quoted, fields" and "" for a quote inside one.
fn rows(text: &str) -> Vec<Vec<String>> {
    let (mut out, mut row, mut cell, mut quoted) = (Vec::new(), Vec::new(), String::new(), false);
    let mut it = text.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '"' if quoted && it.peek() == Some(&'"') => {
                it.next();
                cell.push('"');
            }
            '"' if quoted => quoted = false,
            '"' if cell.is_empty() => quoted = true,
            ',' if !quoted => row.push(std::mem::take(&mut cell)),
            '\n' if !quoted => {
                row.push(std::mem::take(&mut cell));
                out.push(std::mem::take(&mut row));
            }
            '\r' if !quoted => {}
            c => cell.push(c),
        }
    }
    if !cell.is_empty() || !row.is_empty() {
        row.push(cell);
        out.push(row);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const A: &str = "UCkRfArvrzheW2E7b6SVT7vQ";
    const B: &str = "UCaaaaaaaaaaaaaaaaaaaa_-";
    fn line(id: &str, name: &str) -> String {
        format!("{id},http://www.youtube.com/channel/{id},{name}\n")
    }
    fn zipped(files: &[(&str, &str)]) -> Vec<u8> {
        let mut buf = Cursor::new(Vec::new());
        {
            let mut w = zip::ZipWriter::new(&mut buf);
            for (n, t) in files {
                w.start_file(*n, zip::write::SimpleFileOptions::default()).unwrap();
                w.write_all(t.as_bytes()).unwrap();
            }
            w.finish().unwrap();
        }
        buf.into_inner()
    }

    #[test]
    fn reads_the_file_in_any_language() {
        let en = format!("Channel Id,Channel Url,Channel Title\n{}{}{}\n", line(A, "YouTube Creators"), line(B, "\"Salt, Fat \"\"&\"\" Heat\""), line(A, "again"));
        let l = read(en.as_bytes()).unwrap();
        assert_eq!(l, vec![Channel { id: A.into(), title: "YouTube Creators".into() }, Channel { id: B.into(), title: "Salt, Fat \"&\" Heat".into() }]);
        let de = format!("\u{feff}Kanal-ID,Kanal-URL,Kanaltitel\r\n{}", line(A, "Zoë – Küche").replace('\n', "\r\n"));
        assert_eq!(read(de.as_bytes()).unwrap()[0].title, "Zoë – Küche");
    }

    #[test]
    fn finds_it_in_the_zip() {
        // your own channel's file and your comments also hold channel ids
        let own = format!("Channel ID,Channel Country,Channel Title (Original)\n{B},US,Me\n");
        let comments = format!("Comment ID,Channel ID,Text\nUgx,{B},\"hello\nthere\"\n");
        let subs = format!("a,b,c\n{}", line(A, "YouTube Creators"));
        let z = zipped(&[("Takeout/YouTube/channels/channel.csv", &own), ("Takeout/YouTube/comments/comments.csv", &comments), ("Takeout/YouTube/abos/Abos.CSV", &subs), ("Takeout/archive_browser.html", "<html>")]);
        assert_eq!(read(&z).unwrap(), vec![Channel { id: A.into(), title: "YouTube Creators".into() }]);
        assert!(read(&zipped(&[("channel.csv", &own)])).unwrap_err().contains("no list of subscriptions"));
    }

    #[test]
    fn other_files_are_turned_away() {
        assert!(read(b"").is_err());
        assert!(read(b"<opml></opml>").is_err());
        assert!(read(b"PK\x03\x04 broken").unwrap_err().contains("couldn’t be opened"));
        assert!(!is_channel_id("UC../../../../etc/passwd"));
    }
}
