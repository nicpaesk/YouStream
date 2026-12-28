use crate::{ApiError, ApiResult, App, addon, cache::NAMES, db::digest, profiles, settings::var};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, OriginalUri, Request, State},
    http::{HeaderMap, Method, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{any, delete, get, post},
};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc};
use subtle::ConstantTimeEq;

const CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; worker-src 'self'; manifest-src 'self'; object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'";
const NO: ApiError = ApiError(404, "Not found");

async fn private(req: Request, next: Next) -> Response {
    let mut res = next.run(req).await;
    let h = res.headers_mut();
    h.insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    h.insert(header::X_FRAME_OPTIONS, "DENY".parse().unwrap());
    h.insert(header::REFERRER_POLICY, "no-referrer".parse().unwrap());
    h.insert(header::X_CONTENT_TYPE_OPTIONS, "nosniff".parse().unwrap());
    h.insert(header::CONTENT_SECURITY_POLICY, CSP.parse().unwrap());
    res
}
async fn cors(req: Request, next: Next) -> Response {
    let mut res = if req.method() == Method::OPTIONS {
        StatusCode::NO_CONTENT.into_response()
    } else {
        next.run(req).await
    };
    let h = res.headers_mut();
    h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*".parse().unwrap());
    h.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        "GET, HEAD, OPTIONS".parse().unwrap(),
    );
    h.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, "*".parse().unwrap());
    h.insert(header::ACCESS_CONTROL_MAX_AGE, "86400".parse().unwrap());
    res
}
async fn configure(
    State(app): State<Arc<App>>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Response> {
    let session = app.session(&headers).await?;
    let segment = uri
        .path()
        .strip_suffix("/configure")
        .unwrap_or("")
        .trim_start_matches('/');
    let link = profiles::parse_link(segment);
    let mut profile = json!({"enabled":true,"registrationClosed":!app.cfg.registration});
    let mut existing = Value::Null;
    let info = session.as_ref().map(|s| &s.info);
    if let Some((id, tok)) = link {
        profile["linkWorks"] = json!(app.resolve_link(id, tok).await?.is_some());
        if !info.is_some_and(|s| s["id"] == id) {
            profile["signInId"] = json!(id);
            if let Some(s) = info {
                profile["otherProfile"] = s["id"].clone()
            }
        }
    }
    if let Some(s) = info
        && profile["signInId"].is_null()
    {
        profile["signedIn"] =
            json!({"id":s["id"],"remembered":s["remembered"],"installUrl":s["installUrl"]});
        existing = s["config"].clone();
    }
    if !segment.is_empty() && link.is_none() {
        existing = app.config(segment).await?["compact"].clone();
        profile["source"] = json!("link");
    }
    if !body.is_empty() {
        let form: HashMap<_, _> = url::form_urlencoded::parse(&body).collect();
        let Some(value) = form
            .get("config")
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            .filter(Value::is_object)
        else {
            return Ok(Redirect::to("/configure").into_response());
        };
        existing = value;
        profile["source"] = json!("import");
        profile["fileName"] = json!(
            form.get("file")
                .map(|v| v.chars().take(120).collect::<String>())
                .unwrap_or_default()
        );
    }
    if let Some(done) = uri
        .query()
        .and_then(|q| q.strip_prefix("done="))
        .filter(|v| matches!(*v, "created" | "deleted"))
    {
        profile["done"] = json!(done);
    }
    let html = app
        .rules
        .run(
            "configure",
            json!({"baseUrl":app.cfg.base,"existing":existing,"profile":profile,
        "credits":app.cfg.credits(),"serverTmdb":!app.cfg.tmdb.is_empty()}),
        )
        .await?;
    let mut res = Html(html.as_str().unwrap_or_default().to_owned()).into_response();
    if let Some(cookie) = session.and_then(|s| s.cookie) {
        res.headers_mut()
            .insert(header::SET_COOKIE, cookie.parse().unwrap());
    }
    Ok(res)
}
async fn terms(State(app): State<Arc<App>>) -> ApiResult<Html<String>> {
    let html=app.rules.run("terms",json!({"contact":var("CONTACT","https://github.com/nicpaesk/YouStream/issues"),
        "credits":app.cfg.credits(),"privateCache":true,"profiles":{"enabled":true,"pruneAfterDays":0,"sessionDays":{"remembered":30,"max":90}}})).await?;
    Ok(Html(html.as_str().unwrap_or_default().to_owned()))
}
async fn admin(
    State(app): State<Arc<App>>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    if app.cfg.admin.is_empty() {
        return Err(NO);
    }
    let supplied = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or_default();
    if !bool::from(
        digest(supplied)
            .as_bytes()
            .ct_eq(digest(&app.cfg.admin).as_bytes()),
    ) {
        return Err(ApiError(401, "Unauthorized"));
    }
    if let Some(ns) = uri.path().strip_prefix("/admin/cache/") {
        if ns != "all" && !NAMES.contains(&ns) {
            return Err(ApiError(400, "Unknown cache namespace."));
        }
        let removed = app.store.clear(ns.into()).await?;
        app.invalidate();
        return Ok(Json(json!({"removed":removed})));
    }
    Ok(Json(app.store.stats().await?))
}
async fn health(State(app): State<Arc<App>>) -> Json<Value> {
    Json(
        json!({"ok":true,"cache":"sqlite","profiles":"ready","version":env!("CARGO_PKG_VERSION"),
        "imdb":app.datasets.status(true,app.cfg.films),"anime":app.datasets.status(false,app.cfg.anime)}),
    )
}
async fn manifest(State(app): State<Arc<App>>) -> ApiResult<Json<Value>> {
    Ok(Json(app.normalize(Value::Null).await?["manifest"].clone()))
}
async fn keys(State(app): State<Arc<App>>, Json(data): Json<Value>) -> Json<Value> {
    Json(app.check_keys(&data).await)
}
async fn source(State(app): State<Arc<App>>, Json(data): Json<Value>) -> ApiResult<Json<Value>> {
    Ok(Json(app.source(&data).await?))
}
fn assets() -> Router<Arc<App>> {
    let mut routes = Router::new();
    macro_rules! asset {
        ($path:literal,$mime:literal,$body:expr,$cache:literal) => {
            routes = routes.route(
                $path,
                get(|| async {
                    (
                        [
                            (header::CONTENT_TYPE, $mime),
                            (header::CACHE_CONTROL, $cache),
                        ],
                        $body.as_slice(),
                    )
                }),
            );
        };
    }
    macro_rules! image {
        ($name:literal,$mime:literal) => {
            routes = routes.route(
                concat!("/", $name),
                get(|| async {
                    (
                        [
                            (header::CONTENT_TYPE, $mime),
                            (header::CACHE_CONTROL, "public, max-age=86400"),
                        ],
                        include_bytes!(concat!("../public/", $name)).as_slice(),
                    )
                }),
            );
        };
    }
    image!("logo.png", "image/png");
    image!("background.png", "image/png");
    image!("apple-touch-icon.png", "image/png");
    image!("icon-192.png", "image/png");
    image!("icon-512.png", "image/png");
    image!("icon-maskable-192.png", "image/png");
    image!("icon-maskable-512.png", "image/png");
    image!("tmdb.svg", "image/svg+xml");
    image!("logo.svg", "image/svg+xml");
    image!("background.svg", "image/svg+xml");
    asset!(
        "/configure.js",
        "text/javascript; charset=utf-8",
        include_bytes!(concat!(env!("OUT_DIR"), "/configure.js")),
        "no-cache"
    );
    asset!(
        "/sw.js",
        "text/javascript; charset=utf-8",
        include_bytes!(concat!(env!("OUT_DIR"), "/sw.js")),
        "no-cache"
    );
    asset!(
        "/app.webmanifest",
        "application/manifest+json",
        include_bytes!(concat!(env!("OUT_DIR"), "/app.webmanifest")),
        "public, max-age=3600"
    );
    routes
}

pub fn router(app: Arc<App>) -> Router {
    let api = Router::new()
        .route("/api/profile", any(profiles::api))
        .route("/api/profile/{action}", any(profiles::api))
        .layer(DefaultBodyLimit::max(64 << 10));
    let checks = Router::new()
        .route("/api/check-keys", post(keys))
        .route("/api/youtube-source", post(source))
        .layer(DefaultBodyLimit::max(4096));
    let pages = Router::new()
        .route("/", get(|| async { Redirect::temporary("/configure") }))
        .route("/health", get(health))
        .route("/terms", get(terms))
        .route("/configure", get(configure).post(configure))
        .route("/{config}/configure", get(configure))
        .route("/admin/cache", get(admin))
        .route("/admin/cache/{ns}", delete(admin))
        .layer(DefaultBodyLimit::max(128 << 10))
        .merge(api)
        .merge(checks)
        .layer(middleware::from_fn(private));
    let mut resources = Router::new()
        .route("/manifest.json", get(manifest))
        .route("/{config}/manifest.json", get(addon::handle));
    for kind in ["catalog", "stream", "meta", "explain"] {
        resources = resources.route(&format!("/{{config}}/{kind}/{{*rest}}"), get(addon::handle));
    }
    pages
        .merge(assets())
        .merge(resources.layer(middleware::from_fn(cors)))
        .with_state(app)
}
