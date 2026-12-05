//! The prepaid meter API (see `web::router`).
//!
//! Anyone who may view may add an entry or a voucher and upload a photo; the
//! row records who did (`admin`, `user`, or `open` when no User password is
//! set). Editing, deleting and the settings are Admin only. Voucher tokens are
//! masked for everyone but an Admin.
//!
//! Photo names from requests are only used after `photos::valid_name`, so none
//! can reach outside the photo folder.

// As in `web`: early exits are `Result<_, Response>`.
#![allow(clippy::result_large_err)]

use std::path::Path as FsPath;
use std::time::SystemTime;

use axum::Json;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::json;

use crate::auth::Role;
use crate::clock::now_ms;
use crate::meter::photos::{self, PhotoRefused};
use crate::meter::{Entry, EntryKind, Label, MeterSettings, NewEntry, NewVoucher, Voucher};
use crate::store::Store;
use crate::web::{AppState, api_error, guard_content, guard_write, internal, parse_body, require_admin, session_role};
use crate::web_devices::{db, json_body, read_body};

/// How far ahead of the server's clock an entry's time may be (ms).
const FUTURE_MS: i64 = 10 * 60_000;
/// How far back an entry's or a voucher's time may be (ms).
const PAST_MS: i64 = 365 * 86_400_000;
/// The longest note or vendor (characters).
const TEXT_MAX: usize = 500;

const TOO_LARGE: &str = "the request is too large";
const BAD_ID: &str = "invalid id";
const NO_ENTRY: &str = "no such entry";
const NO_VOUCHER: &str = "no such voucher";
const NO_PHOTO: &str = "no such photo";
const NO_BALANCE: &str = "a reading needs balance_kwh";
const NO_LOADED: &str = "a top-up needs loaded_kwh";
const NEGATIVE: &str = "kWh and amounts can't be negative";
const FUTURE: &str = "the time is more than 10 minutes in the future";
const PAST: &str = "the time is more than a year ago";
const TOO_LONG: &str = "note and vendor must be at most 500 characters";
const READING_VOUCHER: &str = "only a top-up can load a voucher";
const ALREADY_LOADED: &str = "this voucher has already been loaded";
const VOUCHER_LOADED: &str = "this voucher was loaded; delete the top-up first";
const BAD_TOKEN: &str = "token must be 20 digits";
const BAD_DAYS: &str = "remind_days must be above 0 and below warn_days, and warn_days at most 30";
const TOO_MANY_PHOTOS: &str = "too many photos waiting to be attached; save or discard them first";
const READING_LOADED: &str = "a reading can't have loaded_kwh";
const BAD_FLOOR: &str = "floor_kwh must be from 0 to 2000";
const TOO_MANY_KWH: &str = "That's more than 5000 kWh — check the number.";
const BAD_LABEL: &str = "label must be discrepancy, unrecorded_topup or null";
/// The most a balance or a top-up may be (kWh): more is surely a typo.
const ENTRY_KWH_MAX: f64 = 5000.0;

type Reply = Result<Response, Response>;
/// A store step's answer: done, or refused with this response.
type Checked<T> = anyhow::Result<Result<T, Response>>;

#[derive(Deserialize)]
pub(crate) struct AddEntryBody {
    #[serde(flatten)]
    entry: NewEntry,
    /// Only work out the check; store nothing.
    #[serde(default)]
    preview: bool,
}

#[derive(Deserialize)]
pub(crate) struct EditEntryBody {
    #[serde(flatten)]
    entry: NewEntry,
    #[serde(default)]
    label: Option<Label>,
}

fn ok() -> Response {
    Json(json!({ "ok": true })).into_response()
}

fn created(v: serde_json::Value) -> Response {
    (StatusCode::CREATED, Json(v)).into_response()
}

fn bad_request(msg: &str) -> Response {
    api_error(StatusCode::BAD_REQUEST, msg)
}

fn not_found(msg: &str) -> Response {
    api_error(StatusCode::NOT_FOUND, msg)
}

fn parse_id(id: &str) -> Result<i64, Response> {
    id.parse().map_err(|_| bad_request(BAD_ID))
}

/// The role a new row records: the session's, or `open` when viewing is not
/// locked. (The viewing lock has already turned away anyone else.)
fn writer_role(s: &AppState, h: &HeaderMap) -> Result<&'static str, Response> {
    match session_role(s, h)? {
        Some(Role::Admin) => Ok("admin"),
        Some(Role::User) => Ok("user"),
        None => match s.store.password_hash(Role::User) {
            Ok(None) => Ok("open"),
            Ok(Some(_)) => Err(api_error(StatusCode::UNAUTHORIZED, "log in first")),
            Err(e) => Err(internal(e)),
        },
    }
}

/// The checks that need nothing stored.
fn check_entry(e: &NewEntry, now_ms: i64) -> Result<(), Response> {
    match e.kind {
        EntryKind::Reading if e.balance_kwh.is_none() => return Err(bad_request(NO_BALANCE)),
        EntryKind::Reading if e.voucher_id.is_some() => return Err(bad_request(READING_VOUCHER)),
        EntryKind::Reading if e.loaded_kwh.is_some() => return Err(bad_request(READING_LOADED)),
        EntryKind::Topup if e.loaded_kwh.is_none() => return Err(bad_request(NO_LOADED)),
        _ => {}
    }
    if [e.balance_kwh, e.loaded_kwh, e.amount_rand].into_iter().flatten().any(|x| x < 0.0) {
        return Err(bad_request(NEGATIVE));
    }
    if [e.balance_kwh, e.loaded_kwh].into_iter().flatten().any(|x| x > ENTRY_KWH_MAX) {
        return Err(bad_request(TOO_MANY_KWH));
    }
    if e.ts_ms > now_ms + FUTURE_MS {
        return Err(bad_request(FUTURE));
    }
    check_time(e.ts_ms, now_ms)?;
    check_text(&[&e.note])
}

fn check_time(ts_ms: i64, now_ms: i64) -> Result<(), Response> {
    if ts_ms < now_ms - PAST_MS { Err(bad_request(PAST)) } else { Ok(()) }
}

fn check_text(texts: &[&Option<String>]) -> Result<(), Response> {
    if texts.iter().any(|t| t.as_ref().is_some_and(|t| t.chars().count() > TEXT_MAX)) {
        Err(bad_request(TOO_LONG))
    } else {
        Ok(())
    }
}

/// Stores the token as its 20 digits.
fn check_voucher(v: &mut NewVoucher, now_ms: i64) -> Result<(), Response> {
    check_time(v.purchased_ms, now_ms)?;
    check_text(&[&v.note, &v.vendor])?;
    if [v.amount_rand, v.kwh, v.service_rand, v.other_rand].into_iter().flatten().any(|x| x < 0.0) {
        return Err(bad_request(NEGATIVE));
    }
    if let Some(t) = &v.token {
        let digits: String = t.chars().filter(|c| !matches!(c, ' ' | '-')).collect();
        if digits.len() != 20 || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return Err(bad_request(BAD_TOKEN));
        }
        v.token = Some(digits);
    }
    Ok(())
}

/// A photo, if named, must be one that was uploaded.
fn check_photo(dir: &FsPath, photo: Option<&str>) -> Checked<()> {
    match photo {
        Some(p) if !photos::exists(dir, p)? => Ok(Err(bad_request(NO_PHOTO))),
        _ => Ok(Ok(())),
    }
}

/// The photo and voucher an entry refers to. `editing`: the entry being
/// edited, which may keep the voucher it loaded.
fn check_refs(st: &Store, dir: &FsPath, e: &NewEntry, editing: Option<i64>) -> Checked<()> {
    if let Err(r) = check_photo(dir, e.photo.as_deref())? {
        return Ok(Err(r));
    }
    if let Some(v) = e.voucher_id {
        if !st.meter_vouchers()?.iter().any(|x| x.id == v) {
            return Ok(Err(bad_request(NO_VOUCHER)));
        }
        if st.meter_entries()?.iter().any(|x| x.voucher_id == Some(v) && Some(x.id) != editing) {
            return Ok(Err(bad_request(ALREADY_LOADED)));
        }
    }
    Ok(Ok(()))
}

/// Removes the photo unless a row still refers to it.
fn drop_photo(st: &Store, dir: &FsPath, photo: Option<&str>) -> anyhow::Result<()> {
    if let Some(p) = photo
        && !st.meter_photo_referenced(p)?
    {
        photos::remove(dir, p);
    }
    Ok(())
}

fn mask(token: &str) -> String {
    let n = token.chars().count();
    let last: String = token.chars().skip(n.saturating_sub(4)).collect();
    format!("•••• {last}")
}

/// The `MeterView`, its voucher tokens masked unless the session is Admin.
pub(crate) async fn meter_view(State(s): State<AppState>, h: HeaderMap) -> Reply {
    let admin = session_role(&s, &h)? == Some(Role::Admin);
    let meter = s.meter.clone();
    let mut view = db(&s, move |_| meter.view(now_ms())).await?;
    if !admin {
        for v in &mut view.vouchers {
            v.voucher.token = v.voucher.token.as_deref().map(mask);
        }
    }
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(view)).into_response())
}

/// 201 `{"id"}`; with `"preview": true`, 200 `{"check"}` and nothing stored.
pub(crate) async fn entry_add(State(s): State<AppState>, req: Request) -> Reply {
    guard_write(req.headers())?;
    let role = writer_role(&s, req.headers())?;
    let b: AddEntryBody = parse_body(&read_body(req, TOO_LARGE).await?)?;
    let now = now_ms();
    check_entry(&b.entry, now)?;
    let (dir, meter) = (s.meter_photos.clone(), s.meter.clone());
    let e = b.entry;
    if b.preview {
        let check = db(&s, move |st| {
            Ok(match check_refs(st, &dir, &e, None)? {
                Ok(()) => Ok(meter.preview(&e, now)?),
                Err(r) => Err(r),
            })
        })
        .await??;
        return Ok(Json(json!({ "check": check })).into_response());
    }
    let added = db(&s, move |st| {
        // checked first: a repeat of a top-up would otherwise fail as its voucher is loaded
        if let Some(d) = st.meter_entries()?.into_iter().find(|x| same_entry(x, &e)) {
            return Ok(Ok(Added::Repeat(d.id)));
        }
        Ok(match check_refs(st, &dir, &e, None)? {
            Ok(()) => Ok(Added::New(st.add_meter_entry(&e, role, now)?)),
            Err(r) => Err(r),
        })
    })
    .await??;
    Ok(added.reply("entry", role))
}

/// What an add did: stored a new row, or found the same one already stored.
enum Added {
    New(i64),
    Repeat(i64),
}

impl Added {
    /// A new row is 201 with its id; a repeat (a save sent again after the network held it up)
    /// is 200 with the stored row's id and `"duplicate": true`.
    fn reply(self, what: &'static str, role: &str) -> Response {
        match self {
            Added::New(id) => {
                tracing::info!(id, role, "meter {what} added");
                created(json!({ "id": id }))
            }
            Added::Repeat(id) => {
                tracing::info!(id, role, "meter {what} sent again: kept the stored one");
                Json(json!({ "id": id, "duplicate": true })).into_response()
            }
        }
    }
}

/// The same entry: kind, time and every number match (note and photo may differ).
fn same_entry(x: &Entry, e: &NewEntry) -> bool {
    x.kind == e.kind
        && x.ts_ms == e.ts_ms
        && x.balance_kwh == e.balance_kwh
        && x.loaded_kwh == e.loaded_kwh
        && x.amount_rand == e.amount_rand
        && x.voucher_id == e.voucher_id
}

/// The same voucher: purchase time, amounts, kWh and token match.
fn same_voucher(x: &Voucher, v: &NewVoucher) -> bool {
    x.purchased_ms == v.purchased_ms
        && x.amount_rand == v.amount_rand
        && x.kwh == v.kwh
        && x.service_rand == v.service_rand
        && x.other_rand == v.other_rand
        && x.token == v.token
}

/// A photo it no longer refers to is removed unless another row does.
pub(crate) async fn entry_edit(State(s): State<AppState>, Path(id): Path<String>, req: Request) -> Reply {
    let b: EditEntryBody = json_body(&s, req).await?;
    let id = parse_id(&id)?;
    check_entry(&b.entry, now_ms())?;
    // A match is the absence of a label: only the two overrides are stored.
    if b.label == Some(Label::Match) {
        return Err(bad_request(BAD_LABEL));
    }
    let dir = s.meter_photos.clone();
    let edited = db(&s, move |st| {
        if let Err(r) = check_refs(st, &dir, &b.entry, Some(id))? {
            return Ok(Err(r));
        }
        let old = st.meter_entries()?.into_iter().find(|e| e.id == id).and_then(|e| e.photo);
        let edited = st.edit_meter_entry(id, &b.entry, b.label)?;
        if edited && old != b.entry.photo {
            drop_photo(st, &dir, old.as_deref())?;
        }
        Ok(Ok(edited))
    })
    .await??;
    if !edited {
        return Err(not_found(NO_ENTRY));
    }
    tracing::info!(entry = id, "meter entry edited");
    Ok(ok())
}

/// Also removes the entry's photo unless another row refers to it.
pub(crate) async fn entry_remove(State(s): State<AppState>, Path(id): Path<String>, h: HeaderMap) -> Reply {
    guard_write(&h)?;
    require_admin(&s, &h)?;
    let id = parse_id(&id)?;
    let dir = s.meter_photos.clone();
    let found = db(&s, move |st| {
        let old = st.delete_meter_entry(id)?;
        if let Some(e) = &old {
            drop_photo(st, &dir, e.photo.as_deref())?;
        }
        Ok(old.is_some())
    })
    .await?;
    if !found {
        return Err(not_found(NO_ENTRY));
    }
    tracing::info!(entry = id, "meter entry removed");
    Ok(ok())
}

/// 201 `{"id"}`.
pub(crate) async fn voucher_add(State(s): State<AppState>, req: Request) -> Reply {
    guard_write(req.headers())?;
    let role = writer_role(&s, req.headers())?;
    let mut v: NewVoucher = parse_body(&read_body(req, TOO_LARGE).await?)?;
    check_voucher(&mut v, now_ms())?;
    let dir = s.meter_photos.clone();
    let added = db(&s, move |st| {
        if let Some(d) = st.meter_vouchers()?.into_iter().find(|x| same_voucher(x, &v)) {
            return Ok(Ok(Added::Repeat(d.id)));
        }
        Ok(match check_photo(&dir, v.photo.as_deref())? {
            Ok(()) => Ok(Added::New(st.add_meter_voucher(&v, role, now_ms())?)),
            Err(r) => Err(r),
        })
    })
    .await??;
    Ok(added.reply("voucher", role))
}

/// A photo it no longer refers to is removed unless another row does.
pub(crate) async fn voucher_edit(State(s): State<AppState>, Path(id): Path<String>, req: Request) -> Reply {
    let mut v: NewVoucher = json_body(&s, req).await?;
    let id = parse_id(&id)?;
    check_voucher(&mut v, now_ms())?;
    let dir = s.meter_photos.clone();
    let edited = db(&s, move |st| {
        if let Err(r) = check_photo(&dir, v.photo.as_deref())? {
            return Ok(Err(r));
        }
        let old = st.meter_vouchers()?.into_iter().find(|x| x.id == id).and_then(|x| x.photo);
        let edited = st.edit_meter_voucher(id, &v)?;
        if edited && old != v.photo {
            drop_photo(st, &dir, old.as_deref())?;
        }
        Ok(Ok(edited))
    })
    .await??;
    if !edited {
        return Err(not_found(NO_VOUCHER));
    }
    tracing::info!(voucher = id, "meter voucher edited");
    Ok(ok())
}

/// 409 while a top-up refers to it. Also removes its photo unless another row
/// refers to it.
pub(crate) async fn voucher_remove(State(s): State<AppState>, Path(id): Path<String>, h: HeaderMap) -> Reply {
    guard_write(&h)?;
    require_admin(&s, &h)?;
    let id = parse_id(&id)?;
    let dir = s.meter_photos.clone();
    db(&s, move |st| {
        if st.meter_entries()?.iter().any(|e| e.voucher_id == Some(id)) {
            return Ok(Err(api_error(StatusCode::CONFLICT, VOUCHER_LOADED)));
        }
        let Some(old) = st.delete_meter_voucher(id)? else { return Ok(Err(not_found(NO_VOUCHER))) };
        drop_photo(st, &dir, old.photo.as_deref())?;
        Ok(Ok(()))
    })
    .await??;
    tracing::info!(voucher = id, "meter voucher removed");
    Ok(ok())
}

/// A JPEG as `image/jpeg`. 201 `{"name"}`. Unattached photos over a day old
/// are removed first; 429 while `UNATTACHED_MAX` unattached ones are waiting.
pub(crate) async fn photo_add(State(s): State<AppState>, req: Request) -> Reply {
    guard_content(req.headers(), "image/jpeg")?;
    let body = read_body(req, &PhotoRefused::TooLarge.to_string()).await?;
    let dir = s.meter_photos.clone();
    let name = db(&s, move |st| {
        let waiting =
            photos::sweep(&dir, photos::UNATTACHED_MAX_AGE, SystemTime::now(), |n| st.meter_photo_referenced(n))?;
        if waiting >= photos::UNATTACHED_MAX {
            return Ok(Err(api_error(StatusCode::TOO_MANY_REQUESTS, TOO_MANY_PHOTOS)));
        }
        Ok(match photos::save(&dir, &body) {
            Ok(name) => Ok(name),
            Err(e) => match e.downcast_ref::<PhotoRefused>() {
                Some(r @ PhotoRefused::NotJpeg) => Err(bad_request(&r.to_string())),
                Some(r @ PhotoRefused::TooLarge) => Err(api_error(StatusCode::PAYLOAD_TOO_LARGE, &r.to_string())),
                None => return Err(e),
            },
        })
    })
    .await??;
    Ok(created(json!({ "name": name })))
}

/// The photo, cached for good by the browser (a name is never reused).
pub(crate) async fn photo_get(State(s): State<AppState>, Path(name): Path<String>) -> Reply {
    if !photos::valid_name(&name) {
        return Err(not_found(NO_PHOTO));
    }
    let dir = s.meter_photos.clone();
    let bytes = db(&s, move |_| photos::read(&dir, &name)).await?.ok_or_else(|| not_found(NO_PHOTO))?;
    Ok((
        [
            (header::CONTENT_TYPE, "image/jpeg"),
            (header::CACHE_CONTROL, "private, max-age=31536000, immutable"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        bytes,
    )
        .into_response())
}

pub(crate) async fn settings_put(State(s): State<AppState>, req: Request) -> Reply {
    let m: MeterSettings = json_body(&s, req).await?;
    if !(m.remind_days > 0.0 && m.remind_days < m.warn_days && m.warn_days <= 30.0) {
        return Err(bad_request(BAD_DAYS));
    }
    if m.floor_kwh.is_some_and(|f| !(0.0..=2000.0).contains(&f)) {
        return Err(bad_request(BAD_FLOOR));
    }
    db(&s, move |st| st.put_meter_settings(&m)).await?;
    tracing::info!("meter settings saved");
    Ok(ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mask_keeps_the_last_four() {
        assert_eq!(mask("00001111222233336789"), "•••• 6789");
        assert_eq!(mask("12"), "•••• 12");
    }
}
