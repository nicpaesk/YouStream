//! Recognize multilingual episode markers, including ranges and absolute
//! numbering. A bare episode number can be ambiguous across seasons.
use super::{
    Value, has_phrase,
    names::{Names, nearly_equal, number},
    text, words,
};
use regex::Regex;
use std::sync::LazyLock;

pub(super) fn usable(title: &str) -> bool {
    title
        .split_ascii_whitespace()
        .any(|w| number(w).is_none() && !matches!(w, "episode" | "chapter" | "part" | "ep"))
        && title.encode_utf16().filter(|n| *n != 32).take(3).count() == 3
}
pub(super) fn names_episode(body: &str, title: &str) -> bool {
    if !usable(title) {
        return false;
    }
    if has_phrase(body, title) {
        return true;
    }
    let mut keys: Vec<_> = title
        .split_ascii_whitespace()
        .filter(|w| !words::stopword(w))
        .collect();
    while keys.len() > 1 {
        let last = keys[keys.len() - 1];
        if number(last).is_none() && !matches!(last, "i" | "ii" | "iii" | "iv" | "v") {
            break;
        }
        keys.pop();
    }
    !keys.is_empty()
        && keys.iter().all(|&key| {
            let fuzzy = key.encode_utf16().count() >= 5;
            body.split_ascii_whitespace()
                .any(|word| key == word || (fuzzy && nearly_equal(word, key)))
        })
}

fn is_range(raw: &str) -> bool {
    // The second number excludes four-digit years ("Episode 5 - 2024").
    static SPAN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)(?:^|[^\p{L}])(?:episodes?|eps?|e)\s*\.?\s*#?\s*([0-9]{1,4})\s*(?:-|–|—|to|&|and|\+)\s*(?:episodes?|eps?|e)?\s*\.?\s*#?\s*([0-9]{1,3})(?:[^0-9]|$)").unwrap()
    });
    SPAN.captures(raw).is_some_and(|c| {
        let a = number(&c[1]).unwrap_or_default();
        let b = number(&c[2]).unwrap_or_default();
        b > a && b - a <= 200
    })
}
fn marker_words(folded: &str) -> Vec<&str> {
    let mut words = vec![];
    for token in folded.split_ascii_whitespace() {
        if let Some((a, b)) = token.split_once('x')
            && a.len() <= 2
            && number(a).is_some()
            && number(b).is_some()
        {
            words.extend(["season", a, "episode", b]);
            continue;
        }
        let mut start = 0;
        let mut prev = ' ';
        for (i, c) in token.char_indices() {
            if (prev.is_alphabetic() && c.is_ascii_digit())
                || (prev.is_ascii_digit() && c.is_alphabetic())
            {
                words.push(&token[start..i]);
                start = i;
            }
            prev = c;
        }
        words.push(&token[start..]);
    }
    words
}
fn markers(folded: &str) -> (Vec<u64>, Vec<u64>) {
    let words = marker_words(folded);
    let mut seasons = vec![];
    let mut episodes = vec![];
    for (i, &w) in words.iter().enumerate() {
        let target = match w {
            "series" | "s" | "season" | "seasons" | "temporada" | "saison" | "staffel"
            | "stagione" | "seizoen" | "sezon" | "सीजन" | "सीज़न" => &mut seasons,
            "episode" | "episodes" | "episodio" | "episodios" | "epizod" | "folge" | "capitulo"
            | "capitulos" | "cap" | "ep" | "eps" | "epi" | "e" | "एपिसोड" => {
                &mut episodes
            }
            _ => continue,
        };
        let n = words[i + 1..]
            .iter()
            .find(|&&x| !matches!(x, "no" | "nr" | "number" | "num"))
            .and_then(|x| number(x));
        if let Some(n) = n
            && !(w == "series" && n > 99)
            && !target.contains(&n)
        {
            target.push(n)
        }
    }
    (seasons, episodes)
}
fn joined(nums: &[u64]) -> String {
    nums.iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join("/")
}
pub(super) fn verdict(
    video: &Value,
    title: &Value,
    folded: &str,
    names: &Names<'_>,
) -> Result<(&'static str, bool), String> {
    if is_range(text(video, "title")) {
        return Err("covers several episodes".into());
    }
    let (mut seasons, mut episodes) = markers(folded);
    if let Some(n) = names.after_name(folded).filter(|&n| n <= 999) {
        if episodes.is_empty() {
            episodes.push(n)
        } else if seasons.is_empty() && n <= 99 {
            seasons.push(n)
        }
    }
    let named = usable(&names.episode) && has_phrase(folded, &names.episode);
    let season = title["season"].as_u64().unwrap_or_default();
    if !seasons.is_empty() && !seasons.contains(&season) {
        return Err(format!("season {}", joined(&seasons)));
    }
    if !episodes.is_empty() {
        let absolute = title["absoluteEpisode"]
            .as_u64()
            .is_some_and(|n| n > 0 && episodes.contains(&n));
        if title["episode"]
            .as_u64()
            .is_some_and(|n| episodes.contains(&n))
        {
            if !seasons.is_empty() {
                return Ok(("season and episode", named));
            }
            if season <= 1 || named || title["seasonCount"].as_u64().unwrap_or_default() <= 1 {
                return Ok(("episode", named));
            }
            if !absolute {
                return Err("episode number without a season".into());
            }
        }
        if seasons.is_empty() && absolute {
            return Ok(("absolute episode", named));
        }
        return Err(format!("episode {}", joined(&episodes)));
    }
    if named {
        Ok(("episode title", true))
    } else {
        Err("names no episode".into())
    }
}
