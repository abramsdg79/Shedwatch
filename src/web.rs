// Handlers return `Result<_, Response>` so early exits read plainly; the size
// of the error is irrelevant here.
#![allow(clippy::result_large_err)]

use std::convert::Infallible;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::handler::Handler;
use axum::middleware::Next;
use axum::http::{HeaderMap, StatusCode, Uri, header};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use rust_embed::RustEmbed;
use serde::Deserialize;
use serde_json::json;
use tokio::sync::{broadcast, watch};
use tokio_stream::StreamExt;
use tokio_stream::wrappers::BroadcastStream;

use crate::clock::now_ms;
use crate::config::{SystemConfig, Tariff};
use crate::energy::{Analysis, SLOT_S, analyse};
use crate::forecast::{ForecastService, dashboard_json};
use crate::auth::Role;
use crate::poller::{SettingsSnapshot, Tick};
use crate::store::Store;
use crate::device::image::MAX_IMAGE_BYTES;
use crate::meter::PHOTO_MAX_BYTES;
use crate::web_devices as dev;
use crate::web_meter as m;

#[derive(RustEmbed)]
#[folder = "web/dist"]
struct Assets;

/// The config in effect (file + settings saved in the app) and where each
/// editable section came from. Holds the webhook: never serialize it whole.
pub struct ConfigState {
    pub effective: crate::config::Config,
    pub sources: crate::overrides::Sources,
}

#[derive(Clone)]
pub struct AppState {
    pub hub_tx: broadcast::Sender<Tick>,
    pub latest: watch::Receiver<Option<Tick>>,
    pub settings: watch::Receiver<Option<SettingsSnapshot>>,
    pub store: Store,
    pub system: SystemConfig,
    /// Sorted by `from` (config load sorts them).
    pub tariffs: Vec<Tariff>,
    pub config: std::sync::Arc<ConfigState>,
    pub limiter: std::sync::Arc<crate::auth::LoginLimiter>,
    pub setup_code: std::sync::Arc<crate::auth::SetupCode>,
    /// Argon2 uses ~19 MiB per hash: run them one at a time.
    pub hash_permits: std::sync::Arc<tokio::sync::Semaphore>,
    /// Asks the app to restart (to apply saved settings).
    pub restart: tokio::sync::mpsc::UnboundedSender<()>,
    /// Today's weather forecast (refreshed by its own task).
    pub forecast: std::sync::Arc<ForecastService>,
    /// The ESP32 devices and their firmware.
    pub devices: std::sync::Arc<crate::device::manager::DeviceManager>,
    /// The prepaid meter view and checks.
    pub meter: std::sync::Arc<crate::meter::service::MeterService>,
    /// Where meter photos are kept: `<db dir>/meter-photos`.
    pub meter_photos: std::path::PathBuf,
}

/// Every `/api` route is in exactly one group: `read` (behind the viewing
/// lock; its few writes, the meter entries, vouchers and photos, are open to
/// anyone who may view), `admin` (each handler calls `require_admin`) or `public`. The
/// `every_api_route_is_classified` test counts the methods on the `.route`
/// calls here.
pub fn router(state: AppState) -> Router {
    std::sync::LazyLock::force(&STARTED_MS);
    let read = Router::new()
        .route("/api/latest", get(latest))
        .route("/api/forecast", get(forecast))
        .route("/api/live", get(live))
        .route("/api/history", get(history))
        .route("/api/events", get(events))
        .route("/api/energy", get(energy))
        .route("/api/settings", get(settings))
        .route("/api/settings/history", get(settings_history))
        .route("/api/health", get(health))
        .route("/api/info", get(info))
        .route("/api/meter", get(m::meter_view))
        .route("/api/meter/entries", post(m::entry_add))
        .route("/api/meter/vouchers", post(m::voucher_add))
        .route("/api/meter/photos", post(m::photo_add.layer(DefaultBodyLimit::max(PHOTO_MAX_BYTES))))
        .route("/api/meter/photos/{name}", get(m::photo_get))
        .route("/api/{*rest}", get(|| async { api_error(StatusCode::NOT_FOUND, "not found") }))
        .route_layer(axum::middleware::from_fn_with_state(state.clone(), require_viewer));
    // Only the firmware upload (exactly one slot) and the meter photo upload
    // (above) have their own body limits.
    let admin = Router::new()
        .route("/api/config", get(config_get))
        .route("/api/config/discord/test", post(discord_test))
        .route("/api/config/{section}", put(config_put).delete(config_delete))
        .route("/api/auth/user-password", put(user_password_put).delete(user_password_delete))
        .route("/api/auth/user-sessions", delete(user_sessions_delete))
        .route("/api/devices", get(dev::devices_list).post(dev::device_add))
        .route("/api/devices/{id}", put(dev::device_edit).delete(dev::device_remove))
        .route("/api/devices/{id}/update", post(dev::device_update))
        .route("/api/firmware", get(dev::firmware_list).post(dev::firmware_add.layer(DefaultBodyLimit::max(MAX_IMAGE_BYTES))))
        .route("/api/firmware/{build_id}", delete(dev::firmware_remove))
        .route("/api/meter/entries/{id}", put(m::entry_edit).delete(m::entry_remove))
        .route("/api/meter/vouchers/{id}", put(m::voucher_edit).delete(m::voucher_remove))
        .route("/api/meter/settings", put(m::settings_put));
    let public = Router::new()
        .route("/api/ping", get(|| async { Json(json!({ "ok": true })) }))
        .route("/api/auth", get(auth_status))
        .route("/api/auth/setup", post(auth_setup))
        .route("/api/auth/login", post(auth_login))
        .route("/api/auth/logout", post(auth_logout));
    read.merge(admin).merge(public).fallback(static_file).with_state(state)
}

/// When this process started serving; changes on every restart.
static STARTED_MS: std::sync::LazyLock<i64> = std::sync::LazyLock::new(now_ms);

/// The app name, version, start time and the described system (header, System
/// card, and the Settings page waiting for a restart).
async fn info(State(s): State<AppState>) -> Response {
    Json(json!({
        "name": s.system.name,
        "version": env!("CARGO_PKG_VERSION"),
        "started_ms": *STARTED_MS,
        "system": s.system,
    }))
    .into_response()
}

// ---- Settings: admin login and config API ----
//
// Writes must carry `Content-Type: application/json` (a firmware upload:
// `application/octet-stream`) and `X-Shedwatch: 1`: a
// cross-site page can't send either without a CORS preflight, which this
// server never grants, so no CSRF. The session cookie is HttpOnly and
// SameSite=Strict.

/// 403 unless the request is a same-site JSON request from the Settings page.
pub(crate) fn guard_write(h: &HeaderMap) -> Result<(), Response> {
    guard_content(h, "application/json")
}

/// 403 unless the request has this content type and the `X-Shedwatch` mark.
pub(crate) fn guard_content(h: &HeaderMap, content_type: &str) -> Result<(), Response> {
    let typed = h
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with(content_type));
    let marked = h.get("x-shedwatch").is_some_and(|v| v == "1");
    if typed && marked { Ok(()) } else { Err(api_error(StatusCode::FORBIDDEN, "forbidden")) }
}

/// The connecting peer; unspecified when unknown (tests).
fn peer(ext: &axum::http::Extensions) -> std::net::IpAddr {
    ext.get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map_or(std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED), |c| c.0.ip().to_canonical())
}

/// Who is logging in: the connecting peer, or (from a trusted proxy) the
/// client it forwarded.
fn client(s: &AppState, ext: &axum::http::Extensions, h: &HeaderMap) -> crate::auth::ClientKey {
    let peer = peer(ext);
    let xff: Vec<&str> = h.get_all("x-forwarded-for").iter().filter_map(|v| v.to_str().ok()).collect();
    let key = crate::auth::client_key(peer, &xff, &s.config.effective.http.trusted_proxies);
    tracing::debug!(?key, "login client");
    key
}

/// Whether the session cookie should be `Secure`: the request came through a
/// trusted proxy that says the browser used HTTPS. (Plain HTTP on the LAN
/// must keep working, so it is not set otherwise.)
fn secure_cookie(s: &AppState, ext: &axum::http::Extensions, h: &HeaderMap) -> bool {
    let peer = peer(ext);
    s.config.effective.http.trusted_proxies.iter().any(|n| n.contains(&peer))
        && h.get("x-forwarded-proto")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.rsplit(',').next())
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("https"))
}

fn session_token(h: &HeaderMap) -> Option<String> {
    h.get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == crate::auth::COOKIE)
        .map(|(_, v)| v.to_string())
        .filter(|v| !v.is_empty())
}

/// The role of the session the request presents, if it is valid. A store
/// error is the 500 to return.
pub(crate) fn session_role(s: &AppState, h: &HeaderMap) -> Result<Option<Role>, Response> {
    let Some(t) = session_token(h) else { return Ok(None) };
    s.store.session_role(&crate::auth::token_hash(&t), now_ms()).map_err(internal)
}

/// 401 without a session, 403 for a User.
pub(crate) fn require_admin(s: &AppState, h: &HeaderMap) -> Result<(), Response> {
    match session_role(s, h)? {
        Some(Role::Admin) => Ok(()),
        Some(Role::User) => Err(api_error(StatusCode::FORBIDDEN, "admins only")),
        None => Err(api_error(StatusCode::UNAUTHORIZED, "log in first")),
    }
}

/// The viewing lock: once a User password exists, the read routes need a
/// session (either role).
async fn require_viewer(State(s): State<AppState>, req: Request, next: Next) -> Response {
    let locked = match s.store.password_hash(Role::User) {
        Ok(h) => h.is_some(),
        Err(e) => return internal(e),
    };
    if locked {
        match session_role(&s, req.headers()) {
            Ok(Some(_)) => {}
            Ok(None) => return api_error(StatusCode::UNAUTHORIZED, "log in first"),
            Err(r) => return r,
        }
    }
    next.run(req).await
}

/// Starts a session with the role and returns the response that sets its cookie.
fn start_session(s: &AppState, role: Role, secure: bool) -> Response {
    let token = crate::auth::new_token();
    if let Err(e) = s.store.put_session(&crate::auth::token_hash(&token), role, now_ms() + crate::auth::SESSION_MS) {
        return internal(e);
    }
    let cookie = format!(
        "{}={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age={}{}",
        crate::auth::COOKIE,
        crate::auth::SESSION_MS / 1000,
        if secure { "; Secure" } else { "" }
    );
    ([(header::SET_COOKIE, cookie)], Json(json!({ "ok": true }))).into_response()
}

#[derive(Deserialize)]
struct PasswordBody {
    password: String,
    /// The one-time setup code from the monitor's log (setup only).
    #[serde(default)]
    code: Option<String>,
}

pub(crate) fn parse_body<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, Response> {
    serde_json::from_slice(body).map_err(|_| api_error(StatusCode::BAD_REQUEST, "invalid request body"))
}

fn too_many(wait_s: i64) -> Response {
    let msg = if wait_s < 60 {
        format!("too many failed attempts; try again in {wait_s} s")
    } else {
        format!("too many failed attempts; try again in {} min", (wait_s + 59) / 60)
    };
    api_error(StatusCode::TOO_MANY_REQUESTS, &msg)
}

async fn auth_status(State(s): State<AppState>, h: HeaderMap) -> Response {
    let (admin, user) = match (s.store.password_hash(Role::Admin), s.store.password_hash(Role::User)) {
        (Ok(a), Ok(u)) => (a, u),
        (Err(e), _) | (_, Err(e)) => return internal(e),
    };
    if admin.is_none() {
        // Make (and log) the setup code as soon as someone could need it.
        s.setup_code.get_or_create();
    }
    let role = match session_role(&s, &h) {
        Ok(r) => r,
        Err(r) => return r,
    };
    Json(json!({ "setup_needed": admin.is_none(), "locked": user.is_some(), "role": role })).into_response()
}

/// Creates the admin password. Needs the one-time setup code from the log, so
/// a device on the network can't claim an unset password. Cheap checks come
/// first; the (memory-hungry) hash runs last, one at a time.
async fn auth_setup(State(s): State<AppState>, ext: axum::http::Extensions, h: HeaderMap, body: Bytes) -> Response {
    let ip = client(&s, &ext, &h);
    if let Err(r) = guard_write(&h) {
        return r;
    }
    let b: PasswordBody = match parse_body(&body) {
        Ok(b) => b,
        Err(r) => return r,
    };
    match s.store.password_hash(Role::Admin) {
        Ok(None) => {}
        Ok(Some(_)) => return api_error(StatusCode::CONFLICT, "a password is already set; log in instead"),
        Err(e) => return internal(e),
    }
    if let Err(wait) = s.limiter.check(ip, now_ms()) {
        return too_many(wait);
    }
    if !b.code.as_deref().is_some_and(|c| s.setup_code.matches(c)) {
        s.limiter.failed(ip, now_ms());
        tracing::warn!("settings: password setup with a wrong setup code");
        return api_error(
            StatusCode::FORBIDDEN,
            "wrong setup code; find it with: sudo journalctl -u shedwatch | grep 'setup code'",
        );
    }
    if b.password.chars().count() < crate::auth::MIN_PASSWORD {
        return api_error(StatusCode::BAD_REQUEST, "the password must be at least 8 characters");
    }
    let user_hash = match s.store.password_hash(Role::User) {
        Ok(h) => h,
        Err(e) => return internal(e),
    };
    let Ok(_permit) = s.hash_permits.acquire().await else {
        return internal("hash permits closed");
    };
    let res = tokio::task::spawn_blocking(move || {
        if user_hash.is_some_and(|u| crate::auth::verify_password(&b.password, &u)) {
            return Ok(None);
        }
        crate::auth::hash_password(&b.password).map(Some)
    })
    .await;
    let hash = match res {
        Ok(Ok(Some(h))) => h,
        Ok(Ok(None)) => {
            return api_error(StatusCode::BAD_REQUEST, "the admin password must be different from the User password");
        }
        Ok(Err(e)) => return internal(e),
        Err(e) => return internal(e),
    };
    match s.store.set_admin_hash_if_none(&hash) {
        Ok(true) => {
            s.limiter.succeeded(ip);
            // A session this browser still had is replaced, not left behind.
            if let Some(t) = session_token(&h)
                && let Err(e) = s.store.delete_session(&crate::auth::token_hash(&t))
            {
                return internal(e);
            }
            start_session(&s, Role::Admin, secure_cookie(&s, &ext, &h))
        }
        Ok(false) => api_error(StatusCode::CONFLICT, "a password is already set; log in instead"),
        Err(e) => internal(e),
    }
}

async fn auth_login(State(s): State<AppState>, ext: axum::http::Extensions, h: HeaderMap, body: Bytes) -> Response {
    let ip = client(&s, &ext, &h);
    if let Err(r) = guard_write(&h) {
        return r;
    }
    let b: PasswordBody = match parse_body(&body) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let (admin, user) = match (s.store.password_hash(Role::Admin), s.store.password_hash(Role::User)) {
        (Ok(a), Ok(u)) => (a, u),
        (Err(e), _) | (_, Err(e)) => return internal(e),
    };
    if admin.is_none() && user.is_none() {
        return api_error(StatusCode::CONFLICT, "no password is set yet");
    }
    // One attempt at a time: the lockout count is exact and memory bounded.
    let Ok(_permit) = s.hash_permits.acquire().await else {
        return internal("hash permits closed");
    };
    if let Err(wait) = s.limiter.check(ip, now_ms()) {
        return too_many(wait);
    }
    // Admin first, so the Admin password always logs in as Admin.
    let role = tokio::task::spawn_blocking(move || {
        let matches = |hash: &Option<String>| hash.as_deref().is_some_and(|h| crate::auth::verify_password(&b.password, h));
        if matches(&admin) {
            Some(Role::Admin)
        } else if matches(&user) {
            Some(Role::User)
        } else {
            None
        }
    })
    .await
    .unwrap_or(None);
    let Some(role) = role else {
        s.limiter.failed(ip, now_ms());
        tracing::warn!("settings: failed login");
        return api_error(StatusCode::UNAUTHORIZED, "wrong password");
    };
    s.limiter.succeeded(ip);
    // The session this browser had is replaced, not left behind.
    if let Some(t) = session_token(&h)
        && let Err(e) = s.store.delete_session(&crate::auth::token_hash(&t))
    {
        return internal(e);
    }
    start_session(&s, role, secure_cookie(&s, &ext, &h))
}

/// Sets or replaces the shared User (view-only) password; logs every User out.
async fn user_password_put(State(s): State<AppState>, h: HeaderMap, body: Bytes) -> Response {
    if let Err(r) = guard_write(&h).and_then(|()| require_admin(&s, &h)) {
        return r;
    }
    let b: PasswordBody = match parse_body(&body) {
        Ok(b) => b,
        Err(r) => return r,
    };
    if b.password.chars().count() < crate::auth::MIN_PASSWORD {
        return api_error(StatusCode::BAD_REQUEST, "the password must be at least 8 characters");
    }
    let admin = match s.store.password_hash(Role::Admin) {
        Ok(h) => h,
        Err(e) => return internal(e),
    };
    let Ok(_permit) = s.hash_permits.acquire().await else {
        return internal("hash permits closed");
    };
    let res = tokio::task::spawn_blocking(move || {
        if admin.is_some_and(|a| crate::auth::verify_password(&b.password, &a)) {
            return Ok(None);
        }
        crate::auth::hash_password(&b.password).map(Some)
    })
    .await;
    let hash = match res {
        Ok(Ok(Some(h))) => h,
        Ok(Ok(None)) => {
            return api_error(StatusCode::BAD_REQUEST, "the User password must be different from the admin password");
        }
        Ok(Err(e)) => return internal(e),
        Err(e) => return internal(e),
    };
    match s.store.set_user_hash(&hash) {
        Ok(()) => {
            tracing::info!("settings: User password set");
            Json(json!({ "ok": true })).into_response()
        }
        Err(e) => internal(e),
    }
}

/// Removes the User password (viewing opens again) and logs every User out.
async fn user_password_delete(State(s): State<AppState>, h: HeaderMap) -> Response {
    if let Err(r) = guard_write(&h).and_then(|()| require_admin(&s, &h)) {
        return r;
    }
    match s.store.remove_user_hash() {
        Ok(()) => {
            tracing::info!("settings: User password removed");
            Json(json!({ "ok": true })).into_response()
        }
        Err(e) => internal(e),
    }
}

/// Logs every User out; the User password is kept.
async fn user_sessions_delete(State(s): State<AppState>, h: HeaderMap) -> Response {
    if let Err(r) = guard_write(&h).and_then(|()| require_admin(&s, &h)) {
        return r;
    }
    match s.store.delete_sessions(Role::User) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => internal(e),
    }
}

async fn auth_logout(State(s): State<AppState>, ext: axum::http::Extensions, h: HeaderMap) -> Response {
    if let Err(r) = guard_write(&h) {
        return r;
    }
    if let Some(t) = session_token(&h)
        && let Err(e) = s.store.delete_session(&crate::auth::token_hash(&t))
    {
        return internal(e);
    }
    let cookie = format!(
        "{}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0{}",
        crate::auth::COOKIE,
        if secure_cookie(&s, &ext, &h) { "; Secure" } else { "" }
    );
    ([(header::SET_COOKIE, cookie)], Json(json!({ "ok": true }))).into_response()
}

/// The editable settings in effect (never the webhook itself) and the
/// file-only ones, read-only.
async fn config_get(State(s): State<AppState>, h: HeaderMap) -> Response {
    if let Err(r) = require_admin(&s, &h) {
        return r;
    }
    let c = &s.config.effective;
    Json(json!({
        "system": c.system_spec,
        "alerts": c.alerts,
        "tariff": c.tariff,
        "discord": { "configured": c.discord.webhook_url.is_some(), "source": s.config.sources.discord },
        "sources": s.config.sources,
        "file_only": {
            "serial_port": c.serial.port,
            "baud": c.serial.baud,
            "slave_id": c.serial.slave_id,
            "poll_interval_ms": c.poll.interval_ms,
            "store_every_s": c.poll.store_every_s,
            "http_bind": c.http.bind,
            "trusted_proxies": c.http.trusted_proxies.iter().map(|n| n.to_string()).collect::<Vec<_>>(),
            "storage_path": c.storage.path.display().to_string(),
        },
    }))
    .into_response()
}

fn request_restart(s: &AppState) -> Response {
    if s.restart.send(()).is_err() {
        tracing::warn!("settings saved, but the restart request could not be delivered");
    }
    Json(json!({ "restarting": true })).into_response()
}

/// Looks the System section's place name up (before anything is saved) when it
/// changed or has no coordinates yet, and stores the name trimmed. Clearing the
/// name clears the label, and also the coordinates when they are still the
/// looked-up ones; different coordinates are kept as a coordinates-only setup.
/// The name is never logged.
async fn resolve_location(s: &AppState, spec: &mut crate::config::SystemSpec) -> Result<(), Response> {
    let new = spec.location.as_deref().map(str::trim).filter(|l| !l.is_empty()).map(str::to_string);
    spec.location = new.clone();
    let current = &s.config.effective.system_spec;
    let Some(name) = new else {
        let looked_up = current.location_label.is_some()
            && spec.latitude == current.latitude
            && spec.longitude == current.longitude;
        if looked_up {
            spec.latitude = None;
            spec.longitude = None;
        }
        spec.location_label = None;
        return Ok(());
    };
    let unchanged = current.location.as_deref().is_some_and(|c| c.trim().eq_ignore_ascii_case(&name));
    if unchanged && spec.latitude.is_some() && spec.longitude.is_some() {
        if spec.location_label.is_none() {
            spec.location_label = current.location_label.clone();
        }
        return Ok(());
    }
    match s.forecast.client().geocode(&name).await {
        Ok(p) => {
            spec.latitude = Some(p.lat);
            spec.longitude = Some(p.lon);
            spec.location_label = Some(p.label);
            Ok(())
        }
        Err(crate::forecast::LookupError::NotFound) => {
            Err(api_error(StatusCode::BAD_REQUEST, &format!("No place found for \"{name}\"")))
        }
        Err(crate::forecast::LookupError::Unreachable(_)) => Err(api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Couldn't look up the location (no internet?); try again",
        )),
    }
}

async fn config_put(
    State(s): State<AppState>,
    Path(section): Path<String>,
    h: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(r) = guard_write(&h).and_then(|()| require_admin(&s, &h)) {
        return r;
    }
    if section == "discord" && s.config.sources.discord == crate::overrides::Source::Env {
        return api_error(
            StatusCode::CONFLICT,
            "the webhook is set by the SHEDWATCH_DISCORD_WEBHOOK environment variable; change it there",
        );
    }
    let text = String::from_utf8_lossy(&body);
    let mut parsed = match crate::overrides::parse_section(&section, &text) {
        Ok(p) => p,
        Err(e) => return api_error(StatusCode::BAD_REQUEST, &format!("{e:#}").replace("invalid config: ", "")),
    };
    if let crate::overrides::Section::System(spec) = &mut parsed
        && let Err(r) = resolve_location(&s, spec).await
    {
        return r;
    }
    let json = match parsed.to_json() {
        Ok(j) => j,
        Err(e) => return internal(e),
    };
    if let Err(e) = s.store.put_override(&section, &json, now_ms()) {
        return internal(e);
    }
    tracing::info!(section, "settings saved in the app");
    request_restart(&s)
}

async fn config_delete(State(s): State<AppState>, Path(section): Path<String>, h: HeaderMap) -> Response {
    if let Err(r) = guard_write(&h).and_then(|()| require_admin(&s, &h)) {
        return r;
    }
    if !crate::overrides::SECTIONS.contains(&section.as_str()) {
        return api_error(StatusCode::BAD_REQUEST, "unknown settings section");
    }
    match s.store.delete_override(&section) {
        Ok(true) => {
            tracing::info!(section, "settings reset to the config file");
            request_restart(&s)
        }
        Ok(false) => Json(json!({ "restarting": false })).into_response(),
        Err(e) => internal(e),
    }
}

#[derive(Deserialize, Default)]
struct TestBody {
    webhook_url: Option<String>,
}

/// Sends a test message to the given webhook, else the one in effect.
async fn discord_test(State(s): State<AppState>, h: HeaderMap, body: Bytes) -> Response {
    if let Err(r) = guard_write(&h).and_then(|()| require_admin(&s, &h)) {
        return r;
    }
    let b: TestBody = if body.is_empty() { TestBody::default() } else {
        match parse_body(&body) {
            Ok(b) => b,
            Err(r) => return r,
        }
    };
    let Some(url) = b.webhook_url.filter(|u| !u.is_empty()).or_else(|| s.config.effective.discord.webhook_url.clone())
    else {
        return api_error(StatusCode::BAD_REQUEST, "no webhook set; enter one to test");
    };
    let e = crate::event::Event {
        id: None,
        ts_ms: now_ms(),
        kind: crate::event::EventKind::GridRestored,
        message: format!("🔔 Test message from {}", s.system.name),
        data: json!({}),
    };
    match crate::discord::DiscordNotifier::send_test(&url, &e).await {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(why) => api_error(StatusCode::BAD_GATEWAY, &format!("The webhook did not accept the test: {why}. Check the URL.")),
    }
}

pub(crate) fn api_error(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({ "error": msg }))).into_response()
}

pub(crate) fn internal(e: impl std::fmt::Display) -> Response {
    tracing::error!("web: {e}");
    api_error(StatusCode::INTERNAL_SERVER_ERROR, "internal error")
}

/// Today's forecast for the dashboard, or `null` without a location or a
/// forecast for today. Never carries the location.
async fn forecast(State(s): State<AppState>) -> Json<Option<serde_json::Value>> {
    if !s.forecast.configured() {
        return Json(None);
    }
    Json(s.forecast.today(now_ms()).map(|h| dashboard_json(&h, s.system.pv_kwp)))
}

async fn latest(State(s): State<AppState>) -> Json<Option<Tick>> {
    Json(s.latest.borrow().clone())
}

/// The inverter's battery and System Mode settings, as last read (null until then).
async fn settings(State(s): State<AppState>) -> Json<Option<SettingsSnapshot>> {
    Json(s.settings.borrow().clone())
}

/// How often an open live stream re-checks that its session is still valid.
const LIVE_RECHECK: Duration = Duration::from_secs(60);

/// What an open live stream carries: a tick, or the timer to re-check access.
enum LiveMsg {
    Tick(Tick),
    Recheck,
}

/// True when the install is locked and the request has no valid session. A
/// store error counts as revoked (fail closed).
fn live_revoked(s: &AppState, h: &HeaderMap) -> bool {
    match s.store.password_hash(Role::User) {
        Ok(None) => false,
        Ok(Some(_)) => !matches!(session_role(s, h), Ok(Some(_))),
        Err(_) => true,
    }
}

async fn live(
    State(s): State<AppState>,
    h: HeaderMap,
) -> Sse<impl tokio_stream::Stream<Item = Result<SseEvent, Infallible>>> {
    // Subscribe before reading latest so no tick falls between the two.
    let rx = s.hub_tx.subscribe();
    let first = s.latest.borrow().clone();
    let updates = BroadcastStream::new(rx).filter_map(|r| r.ok()); // Lagged: skip
    let ticks = tokio_stream::iter(first).chain(updates).map(LiveMsg::Tick);
    // Deadlines fixed from now, not from the first poll.
    let start = tokio::time::Instant::now();
    let rechecks = tokio_stream::iter(1u32..)
        .then(move |n| tokio::time::sleep_until(start + LIVE_RECHECK * n))
        .map(|()| LiveMsg::Recheck);
    let stream = ticks
        .merge(rechecks)
        .map_while(move |m| match m {
            LiveMsg::Tick(t) => Some(Some(t)),
            LiveMsg::Recheck if live_revoked(&s, &h) => None,
            LiveMsg::Recheck => Some(None),
        })
        .filter_map(|t| t)
        .filter_map(|t| SseEvent::default().event("tick").json_data(&t).ok())
        .map(Ok);
    Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
}

#[derive(Deserialize)]
struct RangeQuery {
    from: Option<i64>,
    to: Option<i64>,
    max_points: Option<usize>,
}

async fn history(State(s): State<AppState>, q: Result<Query<RangeQuery>, axum::extract::rejection::QueryRejection>) -> Response {
    let Ok(Query(q)) = q else {
        return api_error(StatusCode::BAD_REQUEST, "invalid query parameters");
    };
    let now_s = now_ms() / 1000;
    let (from, to) = (q.from.unwrap_or(now_s - 86_400), q.to.unwrap_or(now_s));
    if from >= to {
        return api_error(StatusCode::BAD_REQUEST, "from must be less than to");
    }
    let max_points = q.max_points.unwrap_or(2000).clamp(1, 5000);
    match tokio::task::spawn_blocking(move || s.store.history(from, to, max_points)).await {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => internal(e),
        Err(e) => internal(e),
    }
}

async fn events(State(s): State<AppState>, q: Result<Query<RangeQuery>, axum::extract::rejection::QueryRejection>) -> Response {
    let Ok(Query(q)) = q else {
        return api_error(StatusCode::BAD_REQUEST, "invalid query parameters");
    };
    let now = now_ms();
    let (from, to) = (q.from.unwrap_or(now - 86_400_000), q.to.unwrap_or(now));
    if from >= to {
        return api_error(StatusCode::BAD_REQUEST, "from must be less than to");
    }
    match tokio::task::spawn_blocking(move || s.store.events(from, to)).await {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => internal(e),
        Err(e) => internal(e),
    }
}

#[derive(Deserialize)]
struct MsRange {
    from: i64,
    to: i64,
}

/// Settings rows in `from..=to` (ms), plus the row just before `from` as the
/// baseline, oldest first, decoded. A row that no longer decodes is skipped.
async fn settings_history(State(s): State<AppState>, q: Result<Query<MsRange>, axum::extract::rejection::QueryRejection>) -> Response {
    let Ok(Query(q)) = q else {
        return api_error(StatusCode::BAD_REQUEST, "from and to (ms) are required");
    };
    if q.from >= q.to {
        return api_error(StatusCode::BAD_REQUEST, "from must be less than to");
    }
    let res = tokio::task::spawn_blocking(move || {
        s.store.settings_history(q.from, q.to).map(|rows| {
            rows.into_iter()
                .filter_map(|(ts_ms, raw)| match crate::settings::decode(&raw) {
                    Ok(settings) => Some(SettingsSnapshot { ts_ms, settings, clock: None }),
                    Err(e) => {
                        tracing::warn!("settings_log row {ts_ms}: {e}");
                        None
                    }
                })
                .collect::<Vec<_>>()
        })
    })
    .await;
    match res {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => internal(e),
        Err(e) => internal(e),
    }
}

#[derive(Deserialize)]
struct SecRange {
    from: i64,
    to: i64,
}

/// Min/max per field, grid sags/swells and the fault bits seen over `from..=to` (unix s).
async fn health(State(s): State<AppState>, q: Result<Query<SecRange>, axum::extract::rejection::QueryRejection>) -> Response {
    let Ok(Query(q)) = q else {
        return api_error(StatusCode::BAD_REQUEST, "from and to (unix s) are required");
    };
    if q.from >= q.to {
        return api_error(StatusCode::BAD_REQUEST, "from must be less than to");
    }
    match tokio::task::spawn_blocking(move || s.store.health(q.from, q.to)).await {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => internal(e),
        Err(e) => internal(e),
    }
}

#[derive(Deserialize)]
struct EnergyQuery {
    edges: String,
}

/// Up to 400 days (edges are the day boundaries).
const MAX_EDGES: usize = 401;

/// `edges`: comma-separated ascending unix seconds; day i is `[edges[i], edges[i+1])`.
fn parse_edges(s: &str) -> Result<Vec<i64>, &'static str> {
    let edges: Vec<i64> = s.split(',').map(|x| x.trim().parse::<i64>()).collect::<Result<_, _>>().map_err(|_| "edges must be comma-separated integers")?;
    if edges.len() < 2 || edges.len() > MAX_EDGES {
        return Err("edges must hold 2 to 401 values");
    }
    if edges.windows(2).any(|w| w[1] <= w[0] || w[1] - w[0] > 2 * 86_400) {
        return Err("edges must ascend, at most two days apart");
    }
    Ok(edges)
}

async fn energy(State(s): State<AppState>, q: Result<Query<EnergyQuery>, axum::extract::rejection::QueryRejection>) -> Response {
    let Ok(Query(q)) = q else {
        return api_error(StatusCode::BAD_REQUEST, "invalid query parameters");
    };
    let edges = match parse_edges(&q.edges) {
        Ok(e) => e,
        Err(msg) => return api_error(StatusCode::BAD_REQUEST, msg),
    };
    let (from, to) = (edges[0] - SLOT_S, edges[edges.len() - 1] - 1);
    let res = tokio::task::spawn_blocking(move || {
        s.store.history(from, to, usize::MAX).map(|v| Analysis { tariffs: s.tariffs.clone(), ..analyse(&v, &edges, &s.system) })
    })
    .await;
    match res {
        Ok(Ok(a)) => Json(a).into_response(),
        Ok(Err(e)) => internal(e),
        Err(e) => internal(e),
    }
}

const PLACEHOLDER: &str = "<!doctype html><html><head><meta charset=\"utf-8\"><title>Shedwatch</title></head>\
<body><p>UI not built \u{2014} run <code>make web</code></p></body></html>";

fn asset_response(path: &str) -> Option<Response> {
    let file = Assets::get(path)?;
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    Some(([(header::CONTENT_TYPE, mime.essence_str().to_owned())], file.data.into_owned()).into_response())
}

async fn static_file(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    if !path.is_empty()
        && let Some(r) = asset_response(path)
    {
        return r;
    }
    asset_response("index.html").unwrap_or_else(|| Html(PLACEHOLDER).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aggregate::Sample;
    use crate::forecast::Client;
    use crate::event::{Event, EventKind};
    use crate::poller::{CommsStatus, Hub, HubWriter};
    use crate::source::SimSource;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use http_body_util::BodyExt;
    use serde_json::{Value, json};
    use std::time::Duration;
    use tower::ServiceExt;

    mod devices;
    mod meter;

    struct Fx {
        app: Router,
        state: AppState,
        store: Store,
        writer: HubWriter,
        restart_rx: tokio::sync::mpsc::UnboundedReceiver<()>,
        _dir: tempfile::TempDir,
    }

    fn fx() -> Fx {
        fx_with(crate::config::Config::default(), crate::overrides::Sources::default())
    }

    fn fx_with(effective: crate::config::Config, sources: crate::overrides::Sources) -> Fx {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("t.db")).unwrap();
        let (hub, writer) = Hub::new();
        let (restart_tx, restart_rx) = tokio::sync::mpsc::unbounded_channel();
        let forecast =
            ForecastService::new(Client::new(), effective.system.location.clone(), store.clone(), effective.system.clone());
        let meter = std::sync::Arc::new(crate::meter::service::MeterService::new(
            store.clone(),
            effective.tariff.clone(),
            effective.system.clone(),
        ));
        let state = AppState {
            hub_tx: hub.tx,
            latest: hub.latest,
            settings: hub.settings,
            store: store.clone(),
            system: effective.system.clone(),
            tariffs: effective.tariff.clone(),
            config: std::sync::Arc::new(ConfigState { effective, sources }),
            // Tests make failures in quick succession; the floor has its own tests.
            limiter: std::sync::Arc::new(crate::auth::LoginLimiter::without_global_floor()),
            setup_code: Default::default(),
            hash_permits: std::sync::Arc::new(tokio::sync::Semaphore::new(1)),
            restart: restart_tx,
            forecast,
            devices: crate::device::manager::DeviceManager::new(
                store.clone(),
                crate::device::files::FirmwareFiles::new(dir.path().join("firmware")),
            ),
            meter,
            meter_photos: dir.path().join("meter-photos"),
        };
        let app = router(state.clone());
        Fx { app, state, store, writer, restart_rx, _dir: dir }
    }

    fn tick(ts_ms: i64) -> Tick {
        Tick {
            ts_ms,
            reading: Some(SimSource::reading_at(0.0, ts_ms)),
            comms: CommsStatus { ok: true, last_ok_ms: Some(ts_ms), failing_since_ms: None, last_error: None },
        }
    }

    fn sample(ts: i64) -> Sample {
        Sample {
            ts, n: 6, pv1_w: 1.0, pv2_w: 2.0, pv_w: 3.0, load_w: 4.0, grid_w: 5.0,
            battery_w: 6.0, inverter_w: 7.0, soc: 50, battery_v: 52.0, battery_temp_c: 25.0,
            grid_v: 230.0, grid_hz: 50.0, grid_connected: true, inverter_state: 2,
            dc_temp_c: 30.0, radiator_temp_c: 31.0, fault_bits: 0, day_pv_kwh: 1.0,
            day_load_kwh: 1.0, day_grid_import_kwh: 0.0, day_grid_export_kwh: 0.0,
            day_battery_charge_kwh: 0.0, day_battery_discharge_kwh: 0.0,
            grid_v_min: None, grid_v_max: None, grid_hz_min: None, grid_hz_max: None,
        }
    }

    async fn get(app: Router, uri: &str) -> (StatusCode, String) {
        let res = app.oneshot(Request::get(uri).body(Body::empty()).unwrap()).await.unwrap();
        let status = res.status();
        let body = res.into_body().collect().await.unwrap().to_bytes();
        (status, String::from_utf8(body.to_vec()).unwrap())
    }

    struct Res {
        status: StatusCode,
        body: String,
        cookie: Option<String>,
    }

    /// A request as the Settings page sends it (JSON + X-Shedwatch), optionally with a session cookie.
    async fn send(app: &Router, method: &str, uri: &str, body: Option<Value>, cookie: Option<&str>, guard: bool) -> Res {
        let mut b = Request::builder().method(method).uri(uri);
        if guard {
            b = b.header("content-type", "application/json").header("x-shedwatch", "1");
        }
        if let Some(c) = cookie {
            b = b.header("cookie", format!("other=1; {c}"));
        }
        let req = b.body(body.map_or_else(Body::empty, |v| Body::from(v.to_string()))).unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let cookie = res
            .headers()
            .get("set-cookie")
            .map(|v| v.to_str().unwrap().split(';').next().unwrap().to_string());
        let body = String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
        Res { status, body, cookie }
    }

    async fn setup(f: &Fx) -> String {
        let code = f.state.setup_code.get_or_create();
        let r = send(&f.app, "POST", "/api/auth/setup", Some(json!({"password": "longenough", "code": code})), None, true).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        r.cookie.expect("session cookie")
    }

    #[tokio::test]
    async fn auth_setup_once_then_login() {
        let f = fx();
        let st = send(&f.app, "GET", "/api/auth", None, None, false).await;
        assert_eq!(serde_json::from_str::<Value>(&st.body).unwrap(), json!({"setup_needed": true, "locked": false, "role": null}));
        let code = f.state.setup_code.get_or_create();
        let short = send(&f.app, "POST", "/api/auth/setup", Some(json!({"password": "short", "code": code})), None, true).await;
        assert_eq!(short.status, StatusCode::BAD_REQUEST);
        let unguarded = send(&f.app, "POST", "/api/auth/setup", Some(json!({"password": "longenough", "code": code})), None, false).await;
        assert_eq!(unguarded.status, StatusCode::FORBIDDEN);
        // Without the setup code from the monitor's log, nobody can claim the password.
        let nocode = send(&f.app, "POST", "/api/auth/setup", Some(json!({"password": "longenough"})), None, true).await;
        assert_eq!(nocode.status, StatusCode::FORBIDDEN, "{}", nocode.body);
        let wrong = send(&f.app, "POST", "/api/auth/setup", Some(json!({"password": "longenough", "code": "0000-0000"})), None, true).await;
        assert_eq!(wrong.status, StatusCode::FORBIDDEN);
        let cookie = setup(&f).await;
        assert!(cookie.starts_with("shedwatch_session="), "{cookie}");
        // Refused before any hashing once a password exists, whatever the code.
        let again = send(&f.app, "POST", "/api/auth/setup", Some(json!({"password": "otherpass1", "code": "x"})), None, true).await;
        assert_eq!(again.status, StatusCode::CONFLICT);
        let st = send(&f.app, "GET", "/api/auth", None, Some(&cookie), false).await;
        assert_eq!(serde_json::from_str::<Value>(&st.body).unwrap(), json!({"setup_needed": false, "locked": false, "role": "admin"}));
        let bad = send(&f.app, "POST", "/api/auth/login", Some(json!({"password": "nope"})), None, true).await;
        assert_eq!(bad.status, StatusCode::UNAUTHORIZED);
        let good = send(&f.app, "POST", "/api/auth/login", Some(json!({"password": "longenough"})), None, true).await;
        assert_eq!(good.status, StatusCode::OK);
        let c2 = good.cookie.unwrap();
        let out = send(&f.app, "POST", "/api/auth/logout", None, Some(&c2), true).await;
        assert_eq!(out.status, StatusCode::OK);
        let st = send(&f.app, "GET", "/api/auth", None, Some(&c2), false).await;
        assert!(st.body.contains("\"role\":null"), "{}", st.body);
    }

    #[tokio::test]
    async fn login_locks_after_five_failures() {
        let f = fx();
        setup(&f).await;
        for _ in 0..5 {
            let r = send(&f.app, "POST", "/api/auth/login", Some(json!({"password": "wrongpass"})), None, true).await;
            assert_eq!(r.status, StatusCode::UNAUTHORIZED);
        }
        let r = send(&f.app, "POST", "/api/auth/login", Some(json!({"password": "longenough"})), None, true).await;
        assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn parallel_wrong_logins_still_lock_after_five() {
        let f = fx();
        setup(&f).await;
        let tries = (0..10).map(|_| {
            let app = f.app.clone();
            tokio::spawn(async move {
                send(&app, "POST", "/api/auth/login", Some(json!({"password": "wrongpass"})), None, true).await.status
            })
        });
        let mut statuses = Vec::new();
        for t in tries {
            statuses.push(t.await.unwrap());
        }
        let wrong = statuses.iter().filter(|s| **s == StatusCode::UNAUTHORIZED).count();
        assert_eq!(wrong, 5, "{statuses:?}");
        assert_eq!(statuses.iter().filter(|s| **s == StatusCode::TOO_MANY_REQUESTS).count(), 5);
    }

    #[tokio::test]
    async fn config_needs_a_session_and_never_returns_the_webhook() {
        let mut cfg = crate::config::Config::default();
        cfg.discord.webhook_url = Some("https://secret.invalid/hook/abc".into());
        let f = fx_with(cfg, Default::default());
        assert_eq!(send(&f.app, "GET", "/api/config", None, None, false).await.status, StatusCode::UNAUTHORIZED);
        let cookie = setup(&f).await;
        let r = send(&f.app, "GET", "/api/config", None, Some(&cookie), false).await;
        assert_eq!(r.status, StatusCode::OK);
        assert!(!r.body.contains("secret.invalid"), "{}", r.body);
        let v: Value = serde_json::from_str(&r.body).unwrap();
        assert_eq!(v["discord"], json!({"configured": true, "source": "file"}));
        assert_eq!(v["sources"]["system"], "file");
        assert!(v["system"]["inverter"].is_array());
        assert!(v["alerts"]["soc_thresholds"].is_array());
        assert!(v["tariff"].is_array());
        assert!(v["file_only"]["serial_port"].is_string());
    }

    #[tokio::test]
    async fn put_validates_saves_and_restarts() {
        let mut f = fx();
        let cookie = setup(&f).await;
        let none = send(&f.app, "PUT", "/api/config/system", Some(json!({"name": "Cabin"})), None, true).await;
        assert_eq!(none.status, StatusCode::UNAUTHORIZED);
        let bad = send(&f.app, "PUT", "/api/config/system", Some(json!({"battery": [{"kwh": -1}]})), Some(&cookie), true).await;
        assert_eq!(bad.status, StatusCode::BAD_REQUEST);
        assert!(bad.body.contains("kwh"), "{}", bad.body);
        let unknown = send(&f.app, "PUT", "/api/config/serial", Some(json!({})), Some(&cookie), true).await;
        assert_eq!(unknown.status, StatusCode::BAD_REQUEST);
        assert!(f.restart_rx.try_recv().is_err(), "no restart for rejected saves");
        let ok = send(&f.app, "PUT", "/api/config/system", Some(json!({"name": "Cabin"})), Some(&cookie), true).await;
        assert_eq!(ok.status, StatusCode::OK, "{}", ok.body);
        assert_eq!(f.store.get_overrides().unwrap()[0].0, "system");
        assert!(f.restart_rx.try_recv().is_ok(), "restart requested");
        let reset = send(&f.app, "DELETE", "/api/config/system", None, Some(&cookie), true).await;
        assert_eq!(reset.status, StatusCode::OK);
        assert!(f.store.get_overrides().unwrap().is_empty());
        assert!(f.restart_rx.try_recv().is_ok(), "restart after reset");
    }

    /// A fixture whose forecast client talks to `geo` for lookups.
    fn fx_geo(geo: &str, effective: crate::config::Config) -> Fx {
        let mut f = fx_with(effective, crate::overrides::Sources::default());
        f.state.forecast = ForecastService::new(
            Client::with_bases(geo, geo),
            None,
            f.store.clone(),
            f.state.system.clone(),
        );
        f.app = router(f.state.clone());
        f
    }

    async fn geo_mock(found: bool) -> wiremock::MockServer {
        use wiremock::matchers::path;
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        let body = if found {
            json!({"results": [{"name": "Suburb", "admin1": "Province", "country": "Country", "latitude": -26.5, "longitude": 28.25}]})
        } else {
            json!({})
        };
        Mock::given(path("/v1/search")).respond_with(ResponseTemplate::new(200).set_body_json(body)).mount(&server).await;
        server
    }

    fn system_override(f: &Fx) -> Option<Value> {
        f.store
            .get_overrides()
            .unwrap()
            .into_iter()
            .find(|(k, _)| k == "system")
            .map(|(_, v)| serde_json::from_str(&v).unwrap())
    }

    #[tokio::test]
    async fn system_save_geocodes_new_location() {
        let server = geo_mock(true).await;
        let mut f = fx_geo(&server.uri(), crate::config::Config::default());
        let cookie = setup(&f).await;
        let r = send(&f.app, "PUT", "/api/config/system", Some(json!({"location": " Suburb, City "})), Some(&cookie), true).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        let v = system_override(&f).expect("saved");
        assert_eq!(v["latitude"], -26.5);
        assert_eq!(v["longitude"], 28.25);
        assert_eq!(v["location_label"], "Suburb, Province, Country");
        assert_eq!(v["location"], "Suburb, City");
        assert!(f.restart_rx.try_recv().is_ok());
    }

    fn looked_up() -> crate::config::Config {
        let mut cfg = crate::config::Config::default();
        cfg.system_spec.location = Some("Suburb, Province".into());
        cfg.system_spec.latitude = Some(-26.5);
        cfg.system_spec.longitude = Some(28.25);
        cfg.system_spec.location_label = Some("Suburb, Province, Country".into());
        cfg
    }

    fn absent(v: &Value, k: &str) -> bool {
        v.get(k).is_none_or(Value::is_null)
    }

    #[tokio::test]
    async fn system_save_cleared_location_drops_looked_up_coords() {
        let mut f = fx_geo("http://127.0.0.1:9", looked_up());
        let cookie = setup(&f).await;
        let body = json!({"location": "  ", "latitude": -26.5, "longitude": 28.25});
        let r = send(&f.app, "PUT", "/api/config/system", Some(body), Some(&cookie), true).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        let v = system_override(&f).expect("saved");
        for k in ["location", "latitude", "longitude", "location_label"] {
            assert!(absent(&v, k), "{k} kept: {v}");
        }
        assert!(f.restart_rx.try_recv().is_ok());
    }

    #[tokio::test]
    async fn system_save_cleared_location_keeps_new_coords() {
        let f = fx_geo("http://127.0.0.1:9", looked_up());
        let cookie = setup(&f).await;
        let body = json!({"location": "", "latitude": -30.0, "longitude": 25.5});
        let r = send(&f.app, "PUT", "/api/config/system", Some(body), Some(&cookie), true).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        let v = system_override(&f).expect("saved");
        assert_eq!(v["latitude"], -30.0);
        assert_eq!(v["longitude"], 25.5);
        assert!(absent(&v, "location") && absent(&v, "location_label"), "{v}");
    }

    #[tokio::test]
    async fn system_save_unknown_place_is_400_and_not_saved() {
        let server = geo_mock(false).await;
        let mut f = fx_geo(&server.uri(), crate::config::Config::default());
        let cookie = setup(&f).await;
        let r = send(&f.app, "PUT", "/api/config/system", Some(json!({"location": "Suburb, City"})), Some(&cookie), true).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
        let msg = serde_json::from_str::<Value>(&r.body).unwrap()["error"].as_str().unwrap().to_string();
        assert_eq!(msg, "No place found for \"Suburb, City\"");
        assert!(system_override(&f).is_none());
        assert!(f.restart_rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn system_save_unreachable_is_503_and_not_saved() {
        let mut f = fx_geo("http://127.0.0.1:9", crate::config::Config::default());
        let cookie = setup(&f).await;
        let r = send(&f.app, "PUT", "/api/config/system", Some(json!({"location": "Suburb, City"})), Some(&cookie), true).await;
        assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE, "{}", r.body);
        assert!(r.body.contains("Couldn't look up the location (no internet?); try again"), "{}", r.body);
        assert!(system_override(&f).is_none());
        assert!(f.restart_rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn system_save_unchanged_location_needs_no_lookup() {
        let mut cfg = crate::config::Config::default();
        cfg.system_spec.location = Some("Suburb, City".into());
        cfg.system_spec.latitude = Some(-26.5);
        cfg.system_spec.longitude = Some(28.25);
        cfg.system_spec.location_label = Some("Suburb, Province, Country".into());
        let mut f = fx_geo("http://127.0.0.1:9", cfg);
        let cookie = setup(&f).await;
        let body = json!({"name": "Cabin", "location": "suburb, city", "latitude": -26.5, "longitude": 28.25});
        let r = send(&f.app, "PUT", "/api/config/system", Some(body), Some(&cookie), true).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        let v = system_override(&f).expect("saved");
        assert_eq!(v["latitude"], -26.5);
        assert_eq!(v["longitude"], 28.25);
        assert_eq!(v["location_label"], "Suburb, Province, Country");
        assert!(f.restart_rx.try_recv().is_ok());
    }

    #[tokio::test]
    async fn webhook_set_by_env_cannot_be_changed_here() {
        let sources = crate::overrides::Sources { discord: crate::overrides::Source::Env, ..Default::default() };
        let f = fx_with(crate::config::Config::default(), sources);
        let cookie = setup(&f).await;
        let r = send(&f.app, "PUT", "/api/config/discord", Some(json!({"webhook_url": "https://x.invalid/y"})), Some(&cookie), true).await;
        assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    }

    #[tokio::test]
    async fn discord_test_sends_to_the_given_url() {
        use wiremock::matchers::method;
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(204)).expect(1).mount(&server).await;
        let f = fx();
        let cookie = setup(&f).await;
        let none = send(&f.app, "POST", "/api/config/discord/test", Some(json!({})), Some(&cookie), true).await;
        assert_eq!(none.status, StatusCode::BAD_REQUEST, "no webhook configured or given");
        let url = format!("{}/hook", server.uri());
        let r = send(&f.app, "POST", "/api/config/discord/test", Some(json!({"webhook_url": url})), Some(&cookie), true).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }

    #[tokio::test]
    async fn discord_test_does_not_echo_the_reply() {
        use wiremock::matchers::method;
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(401).set_body_string("SECRET-INTERNAL-PAGE"))
            .mount(&server)
            .await;
        let f = fx();
        let cookie = setup(&f).await;
        let url = format!("{}/hook", server.uri());
        let r = send(&f.app, "POST", "/api/config/discord/test", Some(json!({"webhook_url": url})), Some(&cookie), true).await;
        assert_eq!(r.status, StatusCode::BAD_GATEWAY);
        assert!(!r.body.contains("SECRET-INTERNAL-PAGE"), "{}", r.body);
        assert!(r.body.contains("401"), "the status is still useful: {}", r.body);
    }

    #[tokio::test]
    async fn info_returns_name_and_system() {
        let f = fx();
        let (s, b) = get(f.app, "/api/info").await;
        assert_eq!(s, StatusCode::OK);
        let v: Value = serde_json::from_str(&b).unwrap();
        assert_eq!(v["name"], "Shedwatch");
        assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(v["system"]["inverter_w"], 5000.0);
        assert!(v["system"]["battery"].is_array());
        assert!(v["started_ms"].as_i64().unwrap() > 0, "lets the Settings page see a restart");
    }

    #[tokio::test]
    async fn info_hides_location() {
        let mut cfg = crate::config::Config::default();
        cfg.system_spec.location = Some("Suburb, City".into());
        cfg.system_spec.latitude = Some(-26.1);
        cfg.system_spec.longitude = Some(28.0);
        cfg.system = cfg.system_spec.resolve().unwrap();
        assert!(cfg.system.location.is_some());
        let f = fx_with(cfg, crate::overrides::Sources::default());
        let (s, b) = get(f.app, "/api/info").await;
        assert_eq!(s, StatusCode::OK);
        for k in ["location", "latitude", "longitude", "Suburb"] {
            assert!(!b.contains(k), "{k} leaked: {b}");
        }
    }

    /// The fixture with a configured forecast service (placeholder coordinates).
    fn fx_forecast() -> Fx {
        let mut f = fx();
        let loc = crate::config::Location { name: Some("Suburb Name".into()), coords: Some((-26.5, 28.25)) };
        f.state.forecast = ForecastService::new(Client::new(), Some(loc), f.store.clone(), f.state.system.clone());
        f.app = router(f.state.clone());
        f
    }

    fn held(date: chrono::NaiveDate) -> crate::forecast::Held {
        let start = crate::reports::local_midnights(date, 1)[0];
        crate::forecast::Held {
            raw: crate::forecast::RawForecast {
                fetched_ms: now_ms(),
                today: crate::outlook::TodayWeather { date, code: 61, temp_min: 14.0, temp_max: 24.0, rain_pct: Some(70) },
                radiation: vec![(start + 3600 * 12, 400.0)],
            },
            calibration: crate::outlook::Calibration { factor: Some(0.02), hours: 30, days: 5 },
        }
    }

    fn local_today() -> chrono::NaiveDate {
        chrono::Local::now().date_naive()
    }

    #[tokio::test]
    async fn forecast_endpoint_null_when_unconfigured() {
        let f = fx();
        // Even a held forecast is not shown without a location.
        f.state.forecast.set_held_for_test(held(local_today()));
        let (s, b) = get(f.app, "/api/forecast").await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(b, "null");
    }

    #[tokio::test]
    async fn forecast_today_ignores_yesterdays_forecast() {
        let f = fx_forecast();
        f.state.forecast.set_held_for_test(held(local_today().pred_opt().unwrap()));
        let (s, b) = get(f.app, "/api/forecast").await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(b, "null");
    }

    #[tokio::test]
    async fn forecast_endpoint_has_weather_no_location() {
        let f = fx_forecast();
        f.state.forecast.set_held_for_test(held(local_today()));
        let (s, b) = get(f.app, "/api/forecast").await;
        assert_eq!(s, StatusCode::OK);
        let v: Value = serde_json::from_str(&b).unwrap();
        assert_eq!(v["condition"], "Rain");
        assert_eq!(v["solar_kwh"], 8.0);
        assert_eq!(v["calibrated"], true);
        for k in ["location", "latitude", "longitude", "label", "Suburb", "-26.5", "28.25"] {
            assert!(!b.contains(k), "{k} leaked: {b}");
        }
    }

    #[tokio::test]
    async fn latest_null_before_first_tick() {
        let f = fx();
        let (s, b) = get(f.app, "/api/latest").await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(b, "null");
    }

    #[tokio::test]
    async fn latest_returns_tick() {
        let f = fx();
        f.writer.latest.send(Some(tick(1234))).unwrap();
        let (s, b) = get(f.app, "/api/latest").await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(serde_json::from_str::<Value>(&b).unwrap()["ts_ms"], 1234);
    }

    #[tokio::test]
    async fn settings_null_then_last_read() {
        let f = fx();
        let (s, b) = get(f.app.clone(), "/api/settings").await;
        assert_eq!((s, b.as_str()), (StatusCode::OK, "null"));
        f.writer.settings.send_replace(Some(SettingsSnapshot { ts_ms: 5, settings: crate::settings::simulated(), clock: Some("2026-11-17T14:42:05".into()) }));
        let (_, b) = get(f.app, "/api/settings").await;
        let v: Value = serde_json::from_str(&b).unwrap();
        assert_eq!(v["ts_ms"], 5);
        assert_eq!(v["clock"], "2026-11-17T14:42:05");
        assert_eq!(v["settings"]["slots"].as_array().unwrap().len(), 6);
    }

    #[tokio::test]
    async fn energy_rejects_bad_edges() {
        let f = fx();
        for q in ["", "?edges=", "?edges=100", "?edges=200,100", "?edges=1,x", "?edges=0,500000"] {
            let (s, _) = get(f.app.clone(), &format!("/api/energy{q}")).await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "{q}");
        }
    }

    #[tokio::test]
    async fn energy_returns_days_and_system() {
        let f = fx();
        f.store.insert_sample(&sample(30)).unwrap();
        f.store.insert_sample(&sample(60)).unwrap();
        let (s, b) = get(f.app, "/api/energy?edges=0,86400").await;
        assert_eq!(s, StatusCode::OK, "{b}");
        let v: Value = serde_json::from_str(&b).unwrap();
        assert_eq!(v["days"].as_array().unwrap().len(), 1);
        assert_eq!(v["days"][0]["start"], 0);
        assert_eq!(v["system"]["inverter_w"], 5000.0);
        assert!(v["nights"].as_array().unwrap().is_empty());
        assert_eq!(v["tariffs"], json!([]));
    }

    #[tokio::test]
    async fn energy_includes_tariffs() {
        let mut f = fx();
        let t = crate::config::Tariff {
            from: chrono::NaiveDate::from_ymd_opt(2026, 7, 1).unwrap(),
            vat: 0.15,
            fixed_monthly: 210.0,
            fixed_daily: 0.0,
            blocks: vec![(350.0, 2.9046), (0.0, 3.7964)],
        };
        f.app = router(AppState { tariffs: vec![t], ..f.state.clone() });
        let (s, b) = get(f.app, "/api/energy?edges=0,86400").await;
        assert_eq!(s, StatusCode::OK, "{b}");
        let v: Value = serde_json::from_str(&b).unwrap();
        assert_eq!(v["tariffs"][0]["from"], "2026-07-01");
        assert_eq!(v["tariffs"][0]["blocks"], json!([[350.0, 2.9046], [0.0, 3.7964]]));
    }

    #[tokio::test]
    async fn history_rejects_inverted_range() {
        let f = fx();
        let (s, _) = get(f.app.clone(), "/api/history?from=100&to=50").await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let (s, _) = get(f.app, "/api/history?from=abc").await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn history_returns_samples() {
        let f = fx();
        for ts in [30, 60, 90] {
            f.store.insert_sample(&sample(ts)).unwrap();
        }
        let (s, b) = get(f.app, "/api/history?from=0&to=100").await;
        assert_eq!(s, StatusCode::OK);
        let v: Value = serde_json::from_str(&b).unwrap();
        assert_eq!(v.as_array().unwrap().len(), 3);
        assert_eq!(v[0]["ts"], 30);
    }

    #[tokio::test]
    async fn events_returns_inserted_event() {
        let f = fx();
        let e = Event { id: None, ts_ms: 5000, kind: EventKind::GridLost, message: "out".into(), data: json!({}) };
        f.store.insert_event(&e).unwrap();
        let (s, b) = get(f.app.clone(), "/api/events?from=0&to=10000").await;
        assert_eq!(s, StatusCode::OK);
        let v: Value = serde_json::from_str(&b).unwrap();
        assert_eq!(v[0]["message"], "out");
        let (s, _) = get(f.app, "/api/events?from=10&to=10").await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn settings_history_empty_then_decoded_with_baseline() {
        let f = fx();
        let (s, b) = get(f.app.clone(), "/api/settings/history?from=0&to=10000").await;
        assert_eq!((s, b.as_str()), (StatusCode::OK, "[]"));
        let raw = crate::settings::simulated().raw;
        f.store.insert_settings_raw(1000, &raw).unwrap();
        f.store.insert_settings_raw(5000, &raw).unwrap();
        let (s, b) = get(f.app, "/api/settings/history?from=2000&to=10000").await;
        assert_eq!(s, StatusCode::OK, "{b}");
        let v: Value = serde_json::from_str(&b).unwrap();
        assert_eq!(v.as_array().unwrap().len(), 2);
        assert_eq!(v[0]["ts_ms"], 1000);
        assert_eq!(v[1]["settings"]["slots"].as_array().unwrap().len(), 6);
    }

    #[tokio::test]
    async fn settings_history_rejects_bad_range() {
        let f = fx();
        for q in ["?from=100&to=50", "?from=10&to=10", "?from=abc&to=5", ""] {
            let (s, _) = get(f.app.clone(), &format!("/api/settings/history{q}")).await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "{q}");
        }
    }

    #[tokio::test]
    async fn health_rejects_bad_range() {
        let f = fx();
        for q in ["?from=100&to=50", "?from=10&to=10", "?from=abc&to=5", ""] {
            let (s, _) = get(f.app.clone(), &format!("/api/health{q}")).await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "{q}");
        }
    }

    #[tokio::test]
    async fn health_returns_extremes_and_sags() {
        let f = fx();
        f.store.insert_sample(&Sample { grid_v_min: Some(200.0), grid_v_max: Some(240.0), fault_bits: 3, ..sample(30) }).unwrap();
        f.store.insert_sample(&sample(60)).unwrap();
        let (s, b) = get(f.app, "/api/health?from=0&to=100").await;
        assert_eq!(s, StatusCode::OK, "{b}");
        let v: Value = serde_json::from_str(&b).unwrap();
        assert_eq!(v["grid_v"], json!({ "min": 200.0, "max": 240.0 }));
        assert_eq!(v["sags"], json!([[30, 200.0]]));
        assert_eq!(v["swells"], json!([]));
        assert_eq!(v["fault_bits"], 3);
        assert_eq!(v["battery_temp_c"], json!({ "min": 25.0, "max": 25.0 }));
        assert_eq!((v["extremes_samples"].clone(), v["connected_samples"].clone(), v["extremes_since"].clone()), (json!(1), json!(2), json!(30)));
    }

    #[tokio::test]
    async fn live_streams_tick() {
        let f = fx();
        let res = f.app.oneshot(Request::get("/api/live").body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let mut body = res.into_body();
        f.writer.tx.send(tick(42)).unwrap();
        let found = tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(frame) = body.frame().await {
                if let Some(data) = frame.unwrap().data_ref() {
                    let text = String::from_utf8_lossy(data);
                    if text.contains("event: tick") {
                        return text.into_owned();
                    }
                }
            }
            String::new()
        })
        .await
        .expect("timed out");
        assert!(found.contains("event: tick"), "{found}");
        assert!(found.contains("\"ts_ms\":42"), "{found}");
    }

    /// Reads frames until one contains `needle`; `None` if the body ends first.
    async fn read_until(body: &mut Body, needle: &str) -> Option<String> {
        while let Some(frame) = body.frame().await {
            if let Some(data) = frame.unwrap().data_ref() {
                let text = String::from_utf8_lossy(data);
                if text.contains(needle) {
                    return Some(text.into_owned());
                }
            }
        }
        None
    }

    #[tokio::test(start_paused = true)]
    async fn live_stream_ends_after_users_logged_out() {
        let f = fx();
        let (_admin, user) = locked(&f).await;
        let req = Request::get("/api/live").header("cookie", &user).body(Body::empty()).unwrap();
        let res = f.app.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let mut body = res.into_body();
        f.writer.tx.send(tick(7)).unwrap();
        let got = read_until(&mut body, "event: tick").await.expect("tick");
        assert!(got.contains("\"ts_ms\":7"), "{got}");
        f.store.delete_sessions(Role::User).unwrap();
        tokio::time::advance(LIVE_RECHECK + Duration::from_secs(1)).await;
        let ended = tokio::time::timeout(Duration::from_secs(1), read_until(&mut body, "event: tick")).await;
        assert_eq!(ended.expect("stream should have ended"), None);
    }

    #[tokio::test(start_paused = true)]
    async fn live_stream_stays_open_when_unlocked() {
        let f = fx();
        let res = f.app.clone().oneshot(Request::get("/api/live").body(Body::empty()).unwrap()).await.unwrap();
        let mut body = res.into_body();
        tokio::time::advance(LIVE_RECHECK * 3).await;
        f.writer.tx.send(tick(9)).unwrap();
        let got = tokio::time::timeout(Duration::from_secs(1), read_until(&mut body, "event: tick")).await;
        assert!(got.expect("timed out").expect("stream ended").contains("\"ts_ms\":9"));
    }

    #[tokio::test]
    async fn unknown_api_is_404() {
        let f = fx();
        let (s, _) = get(f.app, "/api/nope").await;
        assert_eq!(s, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn unknown_path_serves_index_placeholder() {
        let f = fx();
        let (s, b) = get(f.app, "/some/page").await;
        assert_eq!(s, StatusCode::OK);
        assert!(b.contains("html"));
    }

    // ---- Roles and the viewing lock ----

    const READ_PATHS: &[&str] = &[
        "/api/latest",
        "/api/forecast",
        "/api/live",
        "/api/history",
        "/api/events?from=0&to=1",
        "/api/energy?edges=0,86400",
        "/api/settings",
        "/api/settings/history?from=0&to=1",
        "/api/health?from=0&to=1",
        "/api/info",
        "/api/meter",
        "/api/meter/photos/x",
        "/api/nope",
    ];
    /// (method, path) of the writes behind the viewing lock (anyone who may view).
    const READ_WRITE_PATHS: &[(&str, &str)] = &[
        ("POST", "/api/meter/entries"),
        ("POST", "/api/meter/vouchers"),
        ("POST", "/api/meter/photos"),
    ];
    /// (method, path) of every Admin-only route.
    const ADMIN_PATHS: &[(&str, &str)] = &[
        ("GET", "/api/config"),
        ("PUT", "/api/config/system"),
        ("DELETE", "/api/config/system"),
        ("POST", "/api/config/discord/test"),
        ("PUT", "/api/auth/user-password"),
        ("DELETE", "/api/auth/user-password"),
        ("DELETE", "/api/auth/user-sessions"),
        ("GET", "/api/devices"),
        ("POST", "/api/devices"),
        ("PUT", "/api/devices/1"),
        ("DELETE", "/api/devices/1"),
        ("POST", "/api/devices/1/update"),
        ("GET", "/api/firmware"),
        ("POST", "/api/firmware"),
        ("DELETE", "/api/firmware/1"),
        ("PUT", "/api/meter/entries/1"),
        ("DELETE", "/api/meter/entries/1"),
        ("PUT", "/api/meter/vouchers/1"),
        ("DELETE", "/api/meter/vouchers/1"),
        ("PUT", "/api/meter/settings"),
    ];
    /// (method, path) of the routes anyone may reach.
    const PUBLIC_PATHS: &[(&str, &str)] = &[
        ("GET", "/api/auth"),
        ("GET", "/api/ping"),
        ("POST", "/api/auth/login"),
        ("POST", "/api/auth/setup"),
        ("POST", "/api/auth/logout"),
    ];

    async fn set_user(f: &Fx, admin_cookie: &str, pw: &str) -> Res {
        send(&f.app, "PUT", "/api/auth/user-password", Some(json!({"password": pw})), Some(admin_cookie), true).await
    }

    async fn login(f: &Fx, pw: &str, cookie: Option<&str>) -> String {
        let r = send(&f.app, "POST", "/api/auth/login", Some(json!({"password": pw})), cookie, true).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        r.cookie.expect("session cookie")
    }

    /// Admin password "longenough", User password "viewerpass"; returns (admin, user) cookies.
    async fn locked(f: &Fx) -> (String, String) {
        let admin = setup(f).await;
        let r = set_user(f, &admin, "viewerpass").await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        let user = login(f, "viewerpass", None).await;
        (admin, user)
    }

    /// The status only (the live stream never ends).
    async fn status(f: &Fx, method: &str, uri: &str, cookie: Option<&str>, body: Option<Value>) -> StatusCode {
        let mut b = Request::builder().method(method).uri(uri);
        if body.is_some() {
            b = b.header("content-type", "application/json").header("x-shedwatch", "1");
        }
        if let Some(c) = cookie {
            b = b.header("cookie", c);
        }
        let req = b.body(body.map_or_else(Body::empty, |v| Body::from(v.to_string()))).unwrap();
        f.app.clone().oneshot(req).await.unwrap().status()
    }

    async fn auth_json(f: &Fx, cookie: Option<&str>) -> Value {
        serde_json::from_str(&send(&f.app, "GET", "/api/auth", None, cookie, false).await.body).unwrap()
    }

    fn error_of(r: &Res) -> String {
        serde_json::from_str::<Value>(&r.body).unwrap()["error"].as_str().unwrap_or_default().to_string()
    }

    #[tokio::test]
    async fn viewing_open_until_user_password_set() {
        let f = fx();
        assert_eq!(status(&f, "GET", "/api/latest", None, None).await, StatusCode::OK);
        let v = auth_json(&f, None).await;
        assert_eq!((v["locked"].clone(), v["role"].clone()), (json!(false), Value::Null), "{v}");
        // An Admin password alone does not lock viewing.
        setup(&f).await;
        assert_eq!(status(&f, "GET", "/api/latest", None, None).await, StatusCode::OK);
    }

    #[tokio::test]
    async fn locked_routes_need_a_session() {
        let f = fx();
        let (admin, user) = locked(&f).await;
        for p in READ_PATHS {
            assert_eq!(status(&f, "GET", p, None, None).await, StatusCode::UNAUTHORIZED, "{p} without a session");
            assert_ne!(status(&f, "GET", p, Some(&user), None).await, StatusCode::UNAUTHORIZED, "{p} as User");
            assert_ne!(status(&f, "GET", p, Some(&admin), None).await, StatusCode::UNAUTHORIZED, "{p} as Admin");
        }
        for (m, p) in READ_WRITE_PATHS {
            let body = || Some(json!({}));
            assert_eq!(status(&f, m, p, None, body()).await, StatusCode::UNAUTHORIZED, "{m} {p} without a session");
            assert_ne!(status(&f, m, p, Some(&user), body()).await, StatusCode::UNAUTHORIZED, "{m} {p} as User");
            assert_ne!(status(&f, m, p, Some(&admin), body()).await, StatusCode::UNAUTHORIZED, "{m} {p} as Admin");
        }
        let r = send(&f.app, "GET", "/api/latest", None, None, false).await;
        assert_eq!(error_of(&r), "log in first");
    }

    /// The source of `router` (up to its closing brace), without this test module.
    fn router_source() -> &'static str {
        let src = include_str!("web.rs");
        let start = src.find("pub fn router(").unwrap();
        let len = src[start..].find("\n}").unwrap();
        &src[start..start + len]
    }

    #[tokio::test]
    async fn every_api_route_is_classified() {
        let f = fx();
        locked(&f).await;
        for p in READ_PATHS {
            assert_eq!(status(&f, "GET", p, None, None).await, StatusCode::UNAUTHORIZED, "read {p}");
        }
        for (m, p) in READ_WRITE_PATHS {
            assert_eq!(status(&f, m, p, None, Some(json!({}))).await, StatusCode::UNAUTHORIZED, "read-write {m} {p}");
        }
        for (m, p) in ADMIN_PATHS {
            assert_eq!(status(&f, m, p, None, Some(json!({}))).await, StatusCode::UNAUTHORIZED, "admin {m} {p}");
        }
        for (m, p) in PUBLIC_PATHS {
            let body = (*m != "GET").then(|| json!({}));
            assert_ne!(status(&f, m, p, None, body).await, StatusCode::UNAUTHORIZED, "public {m} {p}");
        }
        assert_eq!(status(&f, "GET", "/api/ping", None, None).await, StatusCode::OK);
        // Each listed (method, path) (query dropped) stands for one method on
        // one `.route` call: a new `/api` route, or a new method on an existing
        // one, that is in none of the lists fails here.
        let mut pairs: Vec<(&str, &str)> = READ_PATHS
            .iter()
            .map(|p| ("GET", *p))
            .chain(READ_WRITE_PATHS.iter().copied())
            .chain(ADMIN_PATHS.iter().copied())
            .chain(PUBLIC_PATHS.iter().copied())
            .map(|(m, p)| (m, p.split('?').next().unwrap()))
            .collect();
        pairs.sort_unstable();
        pairs.dedup();
        assert_eq!(routed_methods(router_source()), pairs.len(), "{pairs:?}");
    }

    /// How many (method, path) pairs the `/api` routes in `src` serve: each
    /// `get(`/`post(`/`put(`/`delete(` (not part of a longer name) on a
    /// `.route("/api` line.
    fn routed_methods(src: &str) -> usize {
        let ident = |c: char| c.is_ascii_alphanumeric() || c == '_';
        src.lines()
            .filter(|l| l.trim_start().starts_with(".route(\"/api"))
            .map(|l| {
                ["get(", "post(", "put(", "delete(", "patch("]
                    .iter()
                    .map(|m| l.match_indices(m).filter(|(i, _)| !l[..*i].ends_with(ident)).count())
                    .sum::<usize>()
            })
            .sum()
    }

    #[test]
    fn routed_methods_counts_each_method() {
        assert_eq!(routed_methods(".route(\"/api/x\", get(config_get))"), 1);
        assert_eq!(routed_methods(".route(\"/api/x\", put(config_put).delete(config_delete))"), 2);
        assert_eq!(routed_methods(".route(\"/api/x\", get(a).post(b))"), 2);
        assert_eq!(routed_methods(".route(\"/api/x\", get(|| async { forget(x) }))"), 1);
        assert_eq!(routed_methods(".route(\"/other\", get(a))"), 0);
    }

    #[tokio::test]
    async fn pwa_files_public_when_locked() {
        let f = fx();
        locked(&f).await;
        for p in ["/", "/manifest.webmanifest", "/sw.js", "/icons/icon-192.png"] {
            assert_ne!(status(&f, "GET", p, None, None).await, StatusCode::UNAUTHORIZED, "{p}");
        }
    }

    #[tokio::test]
    async fn user_cannot_change_settings() {
        let f = fx();
        let (_, user) = locked(&f).await;
        let r = send(&f.app, "GET", "/api/config", None, Some(&user), false).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN);
        assert_eq!(error_of(&r), "admins only");
        let r = set_user(&f, &user, "anotherpass").await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
        for (m, p) in ADMIN_PATHS {
            assert_eq!(status(&f, m, p, Some(&user), Some(json!({}))).await, StatusCode::FORBIDDEN, "{m} {p}");
        }
    }

    #[tokio::test]
    async fn login_picks_role_and_replaces_old_session() {
        let f = fx();
        let (_, user) = locked(&f).await;
        assert_eq!(auth_json(&f, Some(&user)).await["role"], "user");
        let admin = login(&f, "longenough", Some(&user)).await;
        assert_eq!(auth_json(&f, Some(&admin)).await["role"], "admin");
        assert_eq!(status(&f, "GET", "/api/latest", Some(&user), None).await, StatusCode::UNAUTHORIZED);
        assert_eq!(status(&f, "GET", "/api/latest", Some(&admin), None).await, StatusCode::OK);
    }

    #[tokio::test]
    async fn login_without_any_password_is_409() {
        let f = fx();
        let r = send(&f.app, "POST", "/api/auth/login", Some(json!({"password": "whatever1"})), None, true).await;
        assert_eq!(r.status, StatusCode::CONFLICT);
        assert_eq!(error_of(&r), "no password is set yet");
    }

    #[tokio::test]
    async fn user_password_rules() {
        let f = fx();
        let admin = setup(&f).await;
        let r = set_user(&f, &admin, "seven77").await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST);
        assert_eq!(error_of(&r), "the password must be at least 8 characters");
        let r = set_user(&f, &admin, "longenough").await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST);
        assert_eq!(error_of(&r), "the User password must be different from the admin password");
        let unguarded = send(&f.app, "PUT", "/api/auth/user-password", Some(json!({"password": "viewerpass"})), Some(&admin), false).await;
        assert_eq!(unguarded.status, StatusCode::FORBIDDEN);
        let r = set_user(&f, &admin, "viewerpass").await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        assert_eq!(serde_json::from_str::<Value>(&r.body).unwrap(), json!({"ok": true}));
        assert_eq!(auth_json(&f, None).await["locked"], true);
    }

    #[tokio::test]
    async fn changing_user_password_logs_users_out() {
        let f = fx();
        let (admin, user) = locked(&f).await;
        assert_eq!(status(&f, "GET", "/api/latest", Some(&user), None).await, StatusCode::OK);
        assert_eq!(set_user(&f, &admin, "newviewer1").await.status, StatusCode::OK);
        assert_eq!(status(&f, "GET", "/api/latest", Some(&user), None).await, StatusCode::UNAUTHORIZED);
        assert_eq!(status(&f, "GET", "/api/latest", Some(&admin), None).await, StatusCode::OK);
        login(&f, "newviewer1", None).await;
    }

    #[tokio::test]
    async fn log_out_all_users_and_remove() {
        let f = fx();
        let (admin, user) = locked(&f).await;
        let r = send(&f.app, "DELETE", "/api/auth/user-sessions", None, Some(&admin), true).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        assert_eq!(status(&f, "GET", "/api/latest", Some(&user), None).await, StatusCode::UNAUTHORIZED);
        assert_eq!(status(&f, "GET", "/api/latest", Some(&admin), None).await, StatusCode::OK);
        let r = send(&f.app, "DELETE", "/api/auth/user-password", None, Some(&admin), true).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        assert_eq!(status(&f, "GET", "/api/latest", None, None).await, StatusCode::OK);
        assert_eq!(auth_json(&f, None).await["locked"], false);
    }

    #[tokio::test]
    async fn admin_setup_refuses_user_password() {
        let f = fx();
        f.store.set_user_hash(&crate::auth::hash_password("sharedpass1").unwrap()).unwrap();
        f.store.reset_admin().unwrap();
        let code = f.state.setup_code.get_or_create();
        let r = send(&f.app, "POST", "/api/auth/setup", Some(json!({"password": "sharedpass1", "code": code})), None, true).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
        assert_eq!(error_of(&r), "the admin password must be different from the User password");
        assert_eq!(f.store.password_hash(crate::auth::Role::Admin).unwrap(), None);
    }

    #[tokio::test]
    async fn ping_is_public() {
        let f = fx();
        locked(&f).await;
        let r = send(&f.app, "GET", "/api/ping", None, None, false).await;
        assert_eq!(r.status, StatusCode::OK);
        assert_eq!(serde_json::from_str::<Value>(&r.body).unwrap(), json!({"ok": true}));
    }

    /// The full Set-Cookie of a request sent from `peer` with extra headers.
    async fn set_cookie_from(f: &Fx, uri: &str, body: Option<Value>, cookie: Option<&str>, peer: &str, headers: &[(&str, &str)]) -> (StatusCode, String) {
        let mut b = Request::builder()
            .method("POST")
            .uri(uri)
            .header("content-type", "application/json")
            .header("x-shedwatch", "1")
            .extension(axum::extract::ConnectInfo(peer.parse::<std::net::SocketAddr>().unwrap()));
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        if let Some(c) = cookie {
            b = b.header("cookie", c);
        }
        let req = b.body(body.map_or_else(Body::empty, |v| Body::from(v.to_string()))).unwrap();
        let res = f.app.clone().oneshot(req).await.unwrap();
        let sc = res.headers().get("set-cookie").map(|v| v.to_str().unwrap().to_string()).unwrap_or_default();
        (res.status(), sc)
    }

    fn behind_proxy() -> Fx {
        let mut cfg = crate::config::Config::default();
        cfg.http.trusted_proxies = vec!["192.0.2.10/32".parse().unwrap()];
        fx_with(cfg, Default::default())
    }

    #[tokio::test]
    async fn cookie_is_secure_only_via_trusted_https_proxy() {
        let f = behind_proxy();
        setup(&f).await;
        let pw = Some(json!({"password": "longenough"}));
        let https = [("x-forwarded-proto", "https"), ("x-forwarded-for", "198.51.100.7")];
        let (st, c) = set_cookie_from(&f, "/api/auth/login", pw.clone(), None, "192.0.2.10:4000", &https).await;
        assert_eq!(st, StatusCode::OK);
        assert!(c.ends_with("; Secure"), "{c}");
        let token = c.split(';').next().unwrap().to_string();
        let (_, out) = set_cookie_from(&f, "/api/auth/logout", None, Some(&token), "192.0.2.10:4000", &https).await;
        assert!(out.contains("Max-Age=0") && out.ends_with("; Secure"), "{out}");
        // Plain HTTP through the proxy, or the header from an untrusted peer: no Secure.
        let http = [("x-forwarded-proto", "http"), ("x-forwarded-for", "198.51.100.7")];
        for (peer, h) in [("192.0.2.10:4000", &http[..]), ("198.51.100.8:4000", &https[..]), ("198.51.100.9:4000", &[][..])] {
            let (st, c) = set_cookie_from(&f, "/api/auth/login", pw.clone(), None, peer, h).await;
            assert_eq!(st, StatusCode::OK, "{peer}");
            assert!(!c.contains("Secure"), "{peer}: {c}");
            let token = c.split(';').next().unwrap().to_string();
            let (_, out) = set_cookie_from(&f, "/api/auth/logout", None, Some(&token), peer, h).await;
            assert!(out.contains("Max-Age=0") && !out.contains("Secure"), "{peer}: {out}");
        }
    }

    #[tokio::test]
    async fn setup_replaces_the_presented_session() {
        let f = fx();
        // A session left from before (e.g. a User's, kept across a password reset by hand).
        let old = "a".repeat(64);
        f.store.put_session(&crate::auth::token_hash(&old), Role::User, now_ms() + 60_000).unwrap();
        let code = f.state.setup_code.get_or_create();
        let cookie = format!("{}={old}", crate::auth::COOKIE);
        let r = send(&f.app, "POST", "/api/auth/setup", Some(json!({"password": "longenough", "code": code})), Some(&cookie), true).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        assert_eq!(f.store.session_role(&crate::auth::token_hash(&old), now_ms()).unwrap(), None, "old session deleted");
        assert_eq!(auth_json(&f, Some(&r.cookie.unwrap())).await["role"], "admin");
    }

    #[tokio::test]
    async fn global_floor_slows_other_clients_over_http() {
        let mut f = behind_proxy();
        f.state.limiter = std::sync::Arc::new(crate::auth::LoginLimiter::default());
        f.app = router(f.state.clone());
        setup(&f).await;
        // Failures from many other addresses...
        for i in 0..5u8 {
            let c = crate::auth::ClientKey::Known(std::net::IpAddr::V4(std::net::Ipv4Addr::new(198, 51, 100, 100 + i)));
            f.state.limiter.failed(c, now_ms());
        }
        // ...slow a fresh client for a few seconds, never longer.
        let xff = [("x-forwarded-for", "198.51.100.7")];
        let r = set_cookie_from(&f, "/api/auth/login", Some(json!({"password": "longenough"})), None, "192.0.2.10:4000", &xff).await;
        assert_eq!(r.0, StatusCode::TOO_MANY_REQUESTS);
        let res = send(&f.app, "POST", "/api/auth/login", Some(json!({"password": "longenough"})), None, true).await;
        assert_eq!(res.status, StatusCode::TOO_MANY_REQUESTS);
        let msg = error_of(&res);
        assert!(msg.ends_with(" s") && !msg.contains("min"), "{msg}");
    }
}
