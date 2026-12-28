//! Parse a YouTube reference into provider parameters. User-provided URLs
//! are never contacted, even when a handle or ID has to be resolved.
use percent_encoding::percent_decode_str;
use regex::Regex;
use serde_json::{Value, json};
use std::sync::LazyLock;
use url::Url;

fn allowed_id(s: &str) -> bool {
    s.bytes()
        .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
}
pub(super) fn channel_id(s: &str) -> bool {
    s.len() == 24 && s.starts_with("UC") && allowed_id(s)
}
pub(super) fn playlist_id(s: &str) -> bool {
    (10..=64).contains(&s.len()) && allowed_id(s)
}

enum Reference {
    Channel(Value),
    Playlist(String),
    Problem(&'static str),
}
fn read(s: &str) -> Option<Reference> {
    static PLAYLIST: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(PL[A-Za-z0-9_-]{16}([A-Za-z0-9_-]{16})?|(OLAK5uy_|RDCLAK5uy_)[A-Za-z0-9_-]{33}|(UU|PU)[A-Z]{0,2}[A-Za-z0-9_-]{22})$").unwrap()
    });
    static VIDEO: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^/(watch|shorts|live|embed)(?:[^a-zA-Z0-9_]|$)").unwrap());
    if s.is_empty() || s.contains(char::is_whitespace) {
        return None;
    }
    if let Some(name) = s.strip_prefix('@')
        && !name.contains(['/', '?', '#', '@'])
        && (3..=100).contains(&name.encode_utf16().count())
    {
        return Some(Reference::Channel(json!({"handle":s})));
    }
    if channel_id(s) {
        return Some(Reference::Channel(json!({"id":s})));
    }
    if PLAYLIST.is_match(s) {
        return Some(Reference::Playlist(s.to_owned()));
    }
    let has_scheme = s.split_once("://").is_some_and(|(scheme, _)| {
        scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http")
    });
    let url = if has_scheme {
        Url::parse(s)
    } else {
        Url::parse(&format!("https://{s}"))
    }
    .ok()?;
    let host = url.host_str()?;
    if host != "youtu.be" && host != "youtube.com" && !host.ends_with(".youtube.com") {
        return None;
    }
    if let Some((_, id)) = url.query_pairs().find(|(k, _)| k == "list") {
        if (id.starts_with("RD") && !id.starts_with("RDCLAK"))
            || ["LL", "WL", "LM"]
                .iter()
                .any(|prefix| id.starts_with(prefix))
        {
            return Some(Reference::Problem("personal"));
        }
        if playlist_id(&id) {
            return Some(Reference::Playlist(id.into_owned()));
        }
    }
    let decoded = percent_decode_str(url.path()).decode_utf8().ok();
    let path = decoded.as_deref().unwrap_or(url.path());
    let mut parts = path.split('/').skip(1);
    let first = parts.next()?;
    let second = parts.next().unwrap_or_default();
    if first == "channel" && channel_id(second) {
        return Some(Reference::Channel(json!({"id":second})));
    }
    if first.starts_with('@') && (4..=101).contains(&first.encode_utf16().count()) {
        return Some(Reference::Channel(json!({"handle":first})));
    }
    if first == "user" && !second.is_empty() {
        return Some(Reference::Channel(json!({"username":second})));
    }
    if path.starts_with("/c/") {
        return Some(Reference::Problem("custom"));
    }
    if host == "youtu.be" || VIDEO.is_match(path) {
        return Some(Reference::Problem("video"));
    }
    Some(Reference::Problem("other"))
}

pub(super) fn parse(raw: &str, kind: &str) -> Value {
    static HANDLE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[\p{L}\p{M}\p{N}._-]+$").unwrap());
    let text = raw.trim();
    let message = match (kind, read(text)) {
        (_, Some(Reference::Problem("personal"))) => {
            "That is one of YouTube's own lists made for you, which it shares with nobody. Save the videos to a public playlist and add that."
        }
        (_, Some(Reference::Problem("custom"))) => {
            "YouTube cannot look up an old /c/ link. Paste the channel's @handle, or its link from the channel's About page."
        }
        ("playlist", Some(Reference::Problem("video"))) => {
            "That is a link to one video, not a playlist. Open the playlist on YouTube and copy its link."
        }
        ("playlist", Some(Reference::Problem(_))) => "That YouTube link is not a playlist.",
        ("playlist", Some(Reference::Channel(_))) => {
            "That is a channel, not a playlist. Choose YouTube channel to add it."
        }
        ("playlist", Some(Reference::Playlist(id))) => return json!({"playlistId":id}),
        ("playlist", None) => {
            "Paste a playlist's link, or its ID: the part after list= in the link."
        }
        (_, Some(Reference::Problem("video"))) => {
            "That is a link to one video, not a channel. Paste the channel's link or its @handle."
        }
        (_, Some(Reference::Problem(_))) => "That YouTube link is not a channel.",
        (_, Some(Reference::Playlist(_))) => {
            "That is a playlist, not a channel. Choose YouTube playlist to add it."
        }
        (_, Some(Reference::Channel(v))) => return v,
        (_, None) if (3..=100).contains(&text.chars().count()) && HANDLE.is_match(text) => {
            return json!({"handle":format!("@{text}")});
        }
        (_, None) => "Paste a channel's link or its @handle.",
    };
    json!({"error":message})
}
