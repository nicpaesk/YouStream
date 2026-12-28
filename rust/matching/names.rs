//! Title boundaries, credits, audio language and exclusions.
use super::{Value, list, text, words};
use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

/// Remove Latin accents, retaining combining marks in Indic and other scripts.
pub fn fold(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut space = false;
    let mut emit = |c: char| {
        if c == '&' {
            if !out.is_empty() {
                out.push(' ')
            }
            out.push_str("and");
            space = true;
        } else if c.is_alphanumeric() || is_combining_mark(c) {
            if space && !out.is_empty() {
                out.push(' ')
            }
            out.push(c);
            space = false;
        } else {
            space = true
        }
    };
    if value.is_ascii() {
        for c in value.bytes() {
            if !matches!(c, b'\'' | b'`') {
                emit(c.to_ascii_lowercase() as char)
            }
        }
    } else {
        let text = value
            .replace(['\'', '’', '‘', '´', '`'], "")
            .replace('×', " x ");
        let letters = text
            .nfkd()
            .filter(|c| !matches!(c, '\u{300}'..='\u{36f}'))
            .collect::<String>()
            .to_lowercase();
        letters.chars().for_each(emit);
    }
    out
}
pub fn has_phrase(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let mut s = haystack;
    while let Some(i) = s.find(needle) {
        if (i == 0 || s.as_bytes()[i - 1] == b' ')
            && s.as_bytes()
                .get(i + needle.len())
                .is_none_or(|c| *c == b' ')
        {
            return true;
        }
        let Some((_, tail)) = s[i..].split_once(' ') else {
            break;
        };
        s = tail;
    }
    false
}

pub(super) fn audio_languages<'a>(v: &'a Value, folded: &str) -> Vec<&'a str> {
    let mut found = vec![];
    let mut words = folded.split_ascii_whitespace().peekable();
    let mut prev = "";
    while let Some(word) = words.next() {
        if let Some(code) = words::language(word)
            && (prev == "in"
                || matches!(
                    words.peek().copied(),
                    Some("dub" | "dubbed" | "dubbing" | "audio" | "version")
                ))
            && !found.contains(&code)
        {
            found.push(code);
        }
        prev = word;
    }
    let lang = text(v, "language");
    if found.is_empty() && !matches!(lang, "" | "zxx") {
        found.push(lang)
    }
    found
}

pub(super) fn number(word: &str) -> Option<u64> {
    if word.len() <= 4 && word.as_bytes().iter().all(u8::is_ascii_digit) {
        word.parse().ok()
    } else {
        None
    }
}
fn year(word: &str) -> Option<i64> {
    if word.len() == 4 && (word.starts_with("19") || word.starts_with("20")) {
        word.parse().ok()
    } else {
        None
    }
}
/// The JavaScript rules count UTF-16 code units for spelling distance.
pub(super) fn nearly_equal(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    // A description can contain hundreds of words. Compare the suffixes
    // directly without allocating two vectors for every possible spelling.
    let len = |word: &str| {
        if word.is_ascii() {
            word.len()
        } else {
            word.encode_utf16().count()
        }
    };
    let (a_len, b_len) = (len(a), len(b));
    if a_len.abs_diff(b_len) > 1 {
        return false;
    }
    let common = a
        .encode_utf16()
        .zip(b.encode_utf16())
        .take_while(|(c, d)| c == d)
        .count();
    a.encode_utf16()
        .skip(common + usize::from(a_len >= b_len))
        .eq(b.encode_utf16().skip(common + usize::from(b_len >= a_len)))
}
struct Token {
    word: String,
    segment: usize,
    colon: bool,
    possessive: bool,
}
fn title_words(s: &str) -> Vec<Token> {
    static SEPARATOR: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"[|‖•·:;/\\()\[\]{}"“”„«»!?#,*~=+<>【】「」『』–—_.-]+"#).unwrap()
    });
    static BAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+I\s+").unwrap());
    let normalized = if s.is_ascii() {
        std::borrow::Cow::Borrowed(s)
    } else {
        std::borrow::Cow::Owned(s.nfkc().collect::<String>())
    };
    let raw = BAR.replace_all(&normalized, " | ");
    let mut tokens = vec![];
    let mut colon = false;
    let mut start = 0;
    for (segment, separator) in SEPARATOR
        .find_iter(&raw)
        .map(Some)
        .chain([None])
        .enumerate()
    {
        let end = separator.map_or(raw.len(), |m| m.start());
        for word in raw[start..end].split_whitespace() {
            let f = fold(word);
            let mut pieces = f.split_ascii_whitespace().peekable();
            while let Some(t) = pieces.next() {
                let possessive = pieces.peek().is_none()
                    && ["'s", "'S", "’s", "’S", "s'", "S'", "s’", "S’"]
                        .iter()
                        .any(|suffix| word.ends_with(suffix));
                tokens.push(Token {
                    word: t.into(),
                    segment,
                    colon,
                    possessive,
                });
            }
        }
        if let Some(m) = separator {
            start = m.end();
            colon = m.as_str().contains(':');
        }
    }
    tokens
}

type Exclusions<'a> = Vec<(&'a str, String, String)>;
fn exclusions<'a>(terms: &'a Value, names: &[String], episode: &str) -> Exclusions<'a> {
    list(terms)
        .iter()
        .filter_map(Value::as_str)
        .filter_map(|word| {
            let w = fold(word);
            let plural = format!("{w}s");
            let matches = |n: &str| has_phrase(n, &w) || has_phrase(n, &plural);
            if w.is_empty() || matches(episode) || names.iter().any(|n| matches(n)) {
                return None;
            }
            Some((word, format!(" {w} "), format!(" {plural} ")))
        })
        .collect()
}
pub(super) fn excluded<'a>(terms: &Exclusions<'a>, folded: &str) -> Option<&'a str> {
    if terms.is_empty() || folded.is_empty() {
        return None;
    }
    let padded = format!(" {folded} ");
    terms
        .iter()
        .find(|(_, s, p)| padded.contains(s) || padded.contains(p))
        .map(|t| t.0)
}

pub(super) struct Names<'a> {
    pub titles: Vec<String>,
    pub episode: String,
    pub exclude: Exclusions<'a>,
    pub exclude_description: Exclusions<'a>,
    parts: HashSet<String>,
    people: Vec<String>,
    credits: HashSet<String>,
}
impl<'a> Names<'a> {
    pub fn new(title: &Value, s: &'a Value) -> Self {
        let titles = std::iter::once(&title["title"])
            .chain(list(&title["aliases"]))
            .filter_map(Value::as_str)
            .map(fold)
            .filter(|n| !n.is_empty())
            .collect::<Vec<_>>();
        let people = list(&title["people"])
            .iter()
            .filter_map(Value::as_str)
            .map(fold)
            .collect::<Vec<_>>();
        let parts = titles
            .iter()
            .flat_map(|s| s.split_ascii_whitespace().map(str::to_owned))
            .collect();
        let credits = people
            .iter()
            .flat_map(|s| s.split_ascii_whitespace().map(str::to_owned))
            .collect();
        let episode = fold(text(title, "episodeTitle"));
        let exclude = exclusions(&s["exclude"], &titles, &episode);
        let exclude_description = exclusions(&s["excludeDescription"], &titles, &episode);
        Self {
            titles,
            parts,
            people,
            credits,
            episode,
            exclude,
            exclude_description,
        }
    }
    fn allowed(&self, word: &str) -> bool {
        static MARKER: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"^(?:s[0-9]{1,2}|ep?[0-9]{1,4}|s[0-9]{1,2}ep?[0-9]{1,4}|[0-9]{1,2}x[0-9]{1,4}|season[0-9]{1,2}|episode[0-9]{1,4})$").unwrap()
        });
        words::generic(word)
            || words::language(word).is_some()
            || year(word).is_some()
            || self.credits.contains(word)
            || MARKER.is_match(word)
    }
    /// Credit text and punctuation can frame a title, but never accept a
    /// short title in the middle of a longer, different name.
    pub fn anchored(&self, raw: &str) -> bool {
        let tokens = title_words(raw);
        for n in &self.titles {
            let parts = n.split_ascii_whitespace().collect::<Vec<_>>();
            for (i, candidate) in tokens.windows(parts.len()).enumerate() {
                if !candidate
                    .iter()
                    .map(|t| t.word.as_str())
                    .eq(parts.iter().copied())
                {
                    continue;
                }
                let mut left = tokens[..i]
                    .iter()
                    .rev()
                    .take_while(|t| t.segment == tokens[i].segment && !t.possessive);
                let end = i + parts.len();
                let last = tokens[end - 1].segment;
                let mut right = tokens[end..]
                    .iter()
                    .take(2)
                    .take_while(|t| t.segment == last || (t.segment == last + 1 && t.colon));
                if left.all(|t| self.allowed(&t.word))
                    && right.all(|t| self.allowed(&t.word) || number(&t.word).is_some())
                {
                    return true;
                }
            }
        }
        false
    }
    pub fn credited(&self, body: &str) -> bool {
        self.people.iter().any(|person| {
            let mut name = person.as_str();
            while let Some((base, "jr" | "sr" | "ii" | "iii" | "iv")) = name.rsplit_once(' ') {
                name = base;
            }
            if has_phrase(body, name) {
                return true;
            }
            name.rsplit_once(' ').is_some_and(|(_, last)| {
                last.encode_utf16().count() >= 5 && !words::common(last) && has_phrase(body, last)
            })
        })
    }
    fn names_most_of(&self, folded: &str) -> bool {
        let present: Vec<_> = folded.split_ascii_whitespace().collect();
        self.titles.iter().any(|n| {
            let words = n.split_ascii_whitespace().filter(|w| {
                !words::stopword(w)
                    && !words::generic(w)
                    && !self.credits.contains(*w)
                    && !(w.encode_utf16().count() >= 5
                        && self.credits.iter().any(|c| nearly_equal(c, w)))
            });
            let (mut count, mut hits, mut start) = (0, 0, 0);
            for w in words {
                count += 1;
                if let Some(i) = present[start..].iter().position(|&x| x == w) {
                    hits += 1;
                    start += i + 1;
                }
            }
            count >= 2 && hits * 3 >= count * 2
        })
    }
    pub fn own_channel(&self, v: &Value, folded: &str) -> bool {
        if v["licensed"] != true || self.titles.iter().any(|name| has_phrase(folded, name)) {
            return false;
        }
        let channel = fold(text(v, "channelTitle"))
            .split_ascii_whitespace()
            .filter(|&w| w != "official")
            .collect::<Vec<_>>()
            .join(" ");
        !channel.is_empty()
            && (self.titles.contains(&channel)
                || (self.people.contains(&channel) && self.names_most_of(folded)))
    }
    pub fn after_name(&self, folded: &str) -> Option<u64> {
        let tokens = folded.split_ascii_whitespace().collect::<Vec<_>>();
        for n in &self.titles {
            let parts = n.split_ascii_whitespace().collect::<Vec<_>>();
            for segment in tokens.windows(parts.len() + 1) {
                let next = segment[parts.len()];
                if self.parts.contains(next) || !segment.starts_with(&parts) {
                    continue;
                }
                if let Some(i) = match next {
                    "ii" => Some(2),
                    "iii" => Some(3),
                    "iv" => Some(4),
                    _ => number(next),
                } {
                    return Some(i);
                }
            }
        }
        None
    }
    pub fn check_year(
        &self,
        folded: &str,
        release: Option<i64>,
        upload: Option<i64>,
    ) -> Result<bool, String> {
        let Some(release) = release else {
            return Ok(false);
        };
        let mut conflict = false;
        for y in folded
            .split_ascii_whitespace()
            .filter(|w| !self.parts.contains(*w))
            .filter_map(year)
        {
            if y.abs_diff(release) <= 1 {
                return Ok(true);
            }
            if upload.is_none_or(|n| n.abs_diff(y) > 1) {
                conflict = true
            }
        }
        if conflict {
            Err("names another year".into())
        } else {
            Ok(false)
        }
    }
}
