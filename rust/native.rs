pub use crate::streams::channels;
use crate::{
    http::{list, text},
    settings::{Settings, var},
};
use regex::{Captures, Regex};
use serde_json::{Value, json};
use std::sync::LazyLock;

pub fn constants() -> &'static Value {
    static DATA: LazyLock<Value> =
        LazyLock::new(|| serde_json::from_str(include_str!("assets/constants.json")).unwrap());
    &DATA
}
pub fn language_name(code: &str) -> &'static str {
    list(&constants()["languages"])
        .iter()
        .find(|r| r["code"] == code)
        .map_or("", |r| text(r, "label"))
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
fn credits(cfg: &Settings, terms: bool) -> String {
    list(&cfg.credits())
        .iter()
        .map(|c| {
            let img = if let Some(src) = c["image"].as_str() {
                format!(
                    r#"<img src="{}" alt="{}" height="12" /> "#,
                    escape(src),
                    escape(text(c, "imageAlt"))
                )
            } else {
                String::new()
            };
            let link = format!(
                r#"<a href="{}" target="_blank" rel="noopener">{}{}</a>"#,
                escape(text(c, "href")),
                img,
                escape(text(c, "text"))
            );
            if terms {
                format!("<li>{link}</li>")
            } else {
                link
            }
        })
        .collect::<Vec<_>>()
        .join(if terms { "" } else { "<br />" })
}
// Replace only markers in the original template, never content inserted by a user.
fn fill(page: &str, values: &[(&str, String)]) -> String {
    static MARKER: LazyLock<Regex> = LazyLock::new(|| Regex::new("@([A-Z_]+)@").unwrap());
    MARKER
        .replace_all(page, |m: &Captures<'_>| {
            values
                .iter()
                .find(|(k, _)| *k == &m[1])
                .map_or("", |(_, v)| v.as_str())
        })
        .into_owned()
}
pub fn terms(cfg: &Settings) -> String {
    let contact = var("CONTACT", "https://github.com/nicpaesk/YouStream/issues");
    let link = if contact.starts_with("https://") || contact.starts_with("http://") {
        contact.clone()
    } else {
        format!("mailto:{contact}")
    };
    fill(
        include_str!("assets/terms.html"),
        &[
            ("CONTACT", escape(&contact)),
            ("CONTACT_LINK", escape(&link)),
            ("LIST", credits(cfg, true)),
        ],
    )
}
pub fn configure(cfg: &Settings, p: &Value, existing: &Value) -> String {
    let signed = &p["signedIn"];
    let signin = signed.is_null() && (p["signInId"].is_string() || !cfg.registration);
    let template = if signin {
        include_str!("assets/signin.html")
    } else if signed.is_object() {
        include_str!("assets/profile.html")
    } else {
        include_str!("assets/new.html")
    };
    let url = text(signed, "installUrl");
    let stremio = url
        .split_once("://")
        .map_or(String::new(), |(_, path)| format!("stremio://{path}"));
    let notice = if signin && p["linkWorks"] == false {
        "This link has expired. Sign in to get the current link."
    } else if p["done"] == "created" {
        "Your profile is ready. Save your profile ID and install your link."
    } else if p["done"] == "deleted" {
        "Profile deleted. The install link has been revoked."
    } else if p["source"] == "import" {
        "Settings imported. Review them before saving."
    } else if p["source"] == "link" {
        "These settings came from an install link. Review them before saving."
    } else {
        ""
    };
    let signup = if cfg.registration {
        r#"<p class="hint"><a href="/configure">Start a new setup</a></p>"#
    } else {
        r#"<p class="hint">This private server accepts existing profiles only.</p>"#
    };
    let data = json!({"settings":crate::config::normalize(existing),"imported":p["source"]=="import","editing":existing.is_object(),"serverTmdb":!cfg.tmdb.is_empty(),"hostSettle":cfg.settle});
    fill(
        template,
        &[
            ("BASE", escape(&cfg.base)),
            ("ID", escape(text(signed, "id"))),
            ("SIGNIN", escape(text(p, "signInId"))),
            ("STREMIO", escape(&stremio)),
            ("URL", escape(url)),
            (
                "NOTICE",
                if notice.is_empty() {
                    String::new()
                } else {
                    format!(r#"<div class="banner">{notice}</div>"#)
                },
            ),
            ("SIGNUP", signup.to_string()),
            ("CREDITS", credits(cfg, false)),
            (
                "DATA",
                data.to_string()
                    .replace('<', "\\u003c")
                    .replace('>', "\\u003e")
                    .replace('&', "\\u0026"),
            ),
        ],
    )
}
