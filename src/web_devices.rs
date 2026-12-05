//! The Admin API for ESP32 devices and their firmware (see `web::router`).
//!
//! Every handler checks the headers (Admin, and for writes the marker and
//! content type) before it reads any of the body.
//!
//! A device's token comes in and never goes out: it is in no response, log or
//! error, and the types that hold it have no `Debug` and no `Serialize`. Error
//! texts are fixed; nothing a device sent is shown in one.

// As in `web`: early exits are `Result<_, Response>`.
#![allow(clippy::result_large_err)]

use axum::Json;
use axum::body::Bytes;
use axum::extract::{FromRequest, Path, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::clock::now_ms;
use crate::device::client::{DeviceError, parse_address};
use crate::device::files::SaveRefused;
use crate::device::image::ImageError;
use crate::device::manager::{FirmwareDelete, StartError, device_id_ok};
use crate::device::proto::{Token, is_hex64};
use crate::store::{DeviceChange, Store};
use crate::web::{AppState, api_error, guard_content, guard_write, internal, parse_body, require_admin};

const BAD_NAME: &str = "name must be 1 to 40 characters, without control characters";
const BAD_ADDRESS: &str = "address must be a host name or IP address, with an optional port (no http:// or path)";
const BAD_TOKEN: &str = "token must be sw1_ followed by 64 lowercase hex digits";
const BAD_ID: &str = "invalid device id";
const BAD_BUILD: &str = "build_id must be 64 lowercase hex digits";
const NO_DEVICE: &str = "no such device";
const NO_FIRMWARE: &str = "no such firmware";
const PENDING: &str = "an update is in progress on this device; try again when it has finished";
const BUSY: &str = "the device is busy; try again shortly";
const UNREACHABLE: &str = "the device could not be reached";
const DIFFERENT: &str =
    "a different device answers at this address; to replace a board, remove this device and add the new one";
const CHANGED: &str = "this device was changed meanwhile; reload and try again";
const DUPLICATE: &str = "this device has already been added";

type Reply = Result<Response, Response>;

// No `Debug`: it holds the token.
#[derive(Deserialize)]
pub(crate) struct AddBody {
    name: String,
    address: String,
    token: String,
    #[serde(default)]
    save_offline: bool,
}

// No `Debug`: it holds the token.
#[derive(Deserialize)]
pub(crate) struct EditBody {
    name: String,
    address: String,
    /// Absent or null keeps the stored one.
    #[serde(default)]
    token: Option<String>,
    #[serde(default)]
    save_offline: bool,
}

#[derive(Deserialize)]
pub(crate) struct UpdateBody {
    build_id: String,
}

fn ok() -> Response {
    Json(json!({ "ok": true })).into_response()
}

fn conflict(msg: &str) -> Response {
    api_error(StatusCode::CONFLICT, msg)
}

fn bad_request(msg: &str) -> Response {
    api_error(StatusCode::BAD_REQUEST, msg)
}

fn not_found(msg: &str) -> Response {
    api_error(StatusCode::NOT_FOUND, msg)
}

fn failed(e: anyhow::Error) -> Response {
    internal(format!("{e:#}"))
}

fn not_cached(v: Value) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], Json(v)).into_response()
}

/// Runs a store call off the async threads. It finishes even if the client
/// goes away meanwhile.
pub(crate) async fn db<T: Send + 'static>(
    s: &AppState,
    f: impl FnOnce(&Store) -> anyhow::Result<T> + Send + 'static,
) -> Result<T, Response> {
    let store = s.store.clone();
    match tokio::task::spawn_blocking(move || f(&store)).await {
        Ok(r) => r.map_err(failed),
        Err(e) => Err(internal(e)),
    }
}

/// The body, up to the route's limit. Call only after the header checks.
pub(crate) async fn read_body(req: Request, too_large: &str) -> Result<Bytes, Response> {
    Bytes::from_request(req, &()).await.map_err(|e| match e.status() {
        StatusCode::PAYLOAD_TOO_LARGE => api_error(StatusCode::PAYLOAD_TOO_LARGE, too_large),
        _ => bad_request("the request body could not be read"),
    })
}

/// A JSON write's header checks, then its body.
pub(crate) async fn json_body<T: DeserializeOwned>(s: &AppState, req: Request) -> Result<T, Response> {
    guard_write(req.headers())?;
    require_admin(s, req.headers())?;
    parse_body(&read_body(req, "the request is too large").await?)
}

fn parse_id(id: &str) -> Result<i64, Response> {
    id.parse().map_err(|_| bad_request(BAD_ID))
}

fn check_name(name: &str) -> Result<String, Response> {
    let name = name.trim();
    if (1..=40).contains(&name.chars().count()) && !name.chars().any(char::is_control) {
        Ok(name.to_string())
    } else {
        Err(bad_request(BAD_NAME))
    }
}

fn check_address(address: &str) -> Result<String, Response> {
    parse_address(address).ok_or_else(|| bad_request(BAD_ADDRESS))
}

fn check_token(token: &str) -> Result<(), Response> {
    Token::parse(token).map(drop).ok_or_else(|| bad_request(BAD_TOKEN))
}

fn check_build(build_id: &str) -> Result<(), Response> {
    if is_hex64(build_id) { Ok(()) } else { Err(bad_request(BAD_BUILD)) }
}

/// Why a device's test failed. Only an unreachable device may be saved anyway,
/// and only that reply says so.
fn test_failed(e: &DeviceError) -> Response {
    let (status, msg) = match e {
        DeviceError::Address => (StatusCode::BAD_REQUEST, BAD_ADDRESS),
        DeviceError::Busy => (StatusCode::CONFLICT, BUSY),
        DeviceError::Unreachable => (StatusCode::BAD_GATEWAY, UNREACHABLE),
        DeviceError::Unauthorized => (StatusCode::BAD_GATEWAY, "the device did not accept the token"),
        DeviceError::NotGenuine => (StatusCode::BAD_GATEWAY, "the reply was not signed by the device"),
        DeviceError::Device(_) => (StatusCode::BAD_GATEWAY, "the device refused the request"),
        DeviceError::BadResponse => (StatusCode::BAD_GATEWAY, "the device sent an unusable reply"),
    };
    if *e == DeviceError::Unreachable {
        return (status, Json(json!({ "error": msg, "can_save_offline": true }))).into_response();
    }
    api_error(status, msg)
}

fn start_failed(e: StartError) -> Response {
    let (status, msg) = match e {
        StartError::NotFound => (StatusCode::NOT_FOUND, NO_DEVICE),
        StartError::NoFirmware => (StatusCode::NOT_FOUND, NO_FIRMWARE),
        StartError::Busy => (StatusCode::CONFLICT, BUSY),
        StartError::AlreadyRunning => (StatusCode::CONFLICT, "the device already runs this build"),
        StartError::WrongChip => (StatusCode::CONFLICT, "this firmware is for a different chip"),
        StartError::UnknownChip => (StatusCode::CONFLICT, "the device's chip isn't known yet"),
        StartError::Offline => (StatusCode::BAD_GATEWAY, UNREACHABLE),
        StartError::WrongDevice => (StatusCode::BAD_GATEWAY, "a different device answers at this address"),
        // Already logged by the manager.
        StartError::Internal => (StatusCode::INTERNAL_SERVER_ERROR, "internal error"),
    };
    api_error(status, msg)
}

/// What an edit or a removal did, as a response.
fn change_reply(c: DeviceChange) -> Response {
    match c {
        DeviceChange::Done => ok(),
        DeviceChange::NotFound => not_found(NO_DEVICE),
        DeviceChange::UpdatePending => conflict(PENDING),
        DeviceChange::Outdated => conflict(CHANGED),
        DeviceChange::OtherDevice => conflict(DIFFERENT),
        DeviceChange::Duplicate => conflict(DUPLICATE),
    }
}

/// Asks the device who it is. `None`: it could not be reached and may be saved
/// anyway. Any other failure means something answered, and is always refused.
async fn test(s: &AppState, address: &str, token: &str, save_offline: bool) -> Result<Option<String>, Response> {
    match s.devices.test(address, token).await {
        Ok(st) if device_id_ok(&st.device_id) => Ok(Some(st.device_id)),
        Ok(_) => Err(test_failed(&DeviceError::BadResponse)),
        Err(DeviceError::Unreachable) if save_offline => Ok(None),
        Err(e) => Err(test_failed(&e)),
    }
}

/// `{"devices": [DeviceView]}`.
pub(crate) async fn devices_list(State(s): State<AppState>, h: HeaderMap) -> Reply {
    require_admin(&s, &h)?;
    let devices = s.devices.list().await.map_err(failed)?;
    Ok(not_cached(json!({ "devices": devices })))
}

/// Tests the device, then saves it with its ID pinned. 201 `{"id"}`.
pub(crate) async fn device_add(State(s): State<AppState>, req: Request) -> Reply {
    let b: AddBody = json_body(&s, req).await?;
    let name = check_name(&b.name)?;
    let address = check_address(&b.address)?;
    check_token(&b.token)?;
    let device_id = test(&s, &address, &b.token, b.save_offline).await?;
    let devices = s.devices.clone();
    // The manager is told in the same task as the write, so that a client that
    // goes away can't come between them.
    let id = db(&s, move |st| {
        let id = match &device_id {
            Some(d) => st.add_tested_device(&name, &address, &b.token, d, now_ms())?,
            None => Some(st.add_device(&name, &address, &b.token, None, now_ms())?),
        };
        if id.is_some() {
            devices.changed();
        }
        Ok(id)
    })
    .await?;
    let id = id.ok_or_else(|| conflict(DUPLICATE))?;
    tracing::info!(device = id, "device added");
    Ok((StatusCode::CREATED, Json(json!({ "id": id }))).into_response())
}

/// Saves the name, address and (if given) token. A new address or token is
/// tested first, with the stored token if none was given: requests are signed
/// with the token and never carry it, so no address can collect it.
pub(crate) async fn device_edit(State(s): State<AppState>, Path(id): Path<String>, req: Request) -> Reply {
    let b: EditBody = json_body(&s, req).await?;
    let id = parse_id(&id)?;
    let name = check_name(&b.name)?;
    let address = check_address(&b.address)?;
    if let Some(t) = &b.token {
        check_token(t)?;
    }
    let row = db(&s, move |st| st.device(id)).await?.ok_or_else(|| not_found(NO_DEVICE))?;
    if row.pending_build.is_some() {
        return Err(conflict(PENDING));
    }
    let token = b.token.as_ref().unwrap_or(&row.token);
    let device_id = if address != row.address || *token != row.token {
        test(&s, &address, token, b.save_offline).await?
    } else {
        None
    };
    let devices = s.devices.clone();
    let change = db(&s, move |st| {
        // Refused if the address or token tested (or left alone) is no longer
        // the row's.
        let change = st.try_edit_read_device(&row, &name, &address, b.token.as_deref(), device_id.as_deref())?;
        if change == DeviceChange::Done {
            devices.changed();
        }
        Ok(change)
    })
    .await?;
    if change == DeviceChange::Done {
        tracing::info!(device = id, "device edited");
    }
    Ok(change_reply(change))
}

pub(crate) async fn device_remove(State(s): State<AppState>, Path(id): Path<String>, h: HeaderMap) -> Reply {
    guard_write(&h)?;
    require_admin(&s, &h)?;
    let id = parse_id(&id)?;
    let devices = s.devices.clone();
    let change = db(&s, move |st| {
        let change = st.try_delete_device(id)?;
        if change == DeviceChange::Done {
            devices.changed();
        }
        Ok(change)
    })
    .await?;
    if change == DeviceChange::Done {
        tracing::info!(device = id, "device removed");
    }
    Ok(change_reply(change))
}

/// 202 once the update is saved and the upload is about to begin.
pub(crate) async fn device_update(State(s): State<AppState>, Path(id): Path<String>, req: Request) -> Reply {
    let b: UpdateBody = json_body(&s, req).await?;
    let id = parse_id(&id)?;
    check_build(&b.build_id)?;
    s.devices.start_update(id, &b.build_id).await.map_err(start_failed)?;
    tracing::info!(device = id, build = b.build_id, "update started");
    Ok((StatusCode::ACCEPTED, ok()).into_response())
}

/// `{"firmware": [FirmwareFile]}`, newest first.
pub(crate) async fn firmware_list(State(s): State<AppState>, h: HeaderMap) -> Reply {
    require_admin(&s, &h)?;
    let firmware = s.devices.list_firmware().await.map_err(failed)?;
    Ok(not_cached(json!({ "firmware": firmware })))
}

/// A firmware image as `application/octet-stream`. 201 FirmwareFile.
pub(crate) async fn firmware_add(State(s): State<AppState>, req: Request) -> Reply {
    require_admin(&s, req.headers())?;
    guard_content(req.headers(), "application/octet-stream")?;
    let body = read_body(req, &ImageError::TooLarge.to_string()).await?;
    match s.devices.save_firmware(body.into()).await {
        Ok(f) => {
            tracing::info!(build = f.build_id, "firmware stored");
            Ok((StatusCode::CREATED, Json(f)).into_response())
        }
        Err(e) => Err(match e.downcast_ref::<SaveRefused>() {
            Some(SaveRefused::Invalid(why)) => api_error(StatusCode::UNPROCESSABLE_ENTITY, &why.to_string()),
            Some(SaveRefused::InUse(_)) => {
                conflict("this build is being installed on a device and can't be replaced by a different file")
            }
            None => failed(e),
        }),
    }
}

pub(crate) async fn firmware_remove(State(s): State<AppState>, Path(build_id): Path<String>, h: HeaderMap) -> Reply {
    guard_write(&h)?;
    require_admin(&s, &h)?;
    check_build(&build_id)?;
    match s.devices.delete_firmware(&build_id).await.map_err(failed)? {
        FirmwareDelete::Deleted => {
            tracing::info!(build = build_id, "firmware removed");
            Ok(ok())
        }
        FirmwareDelete::NotFound => Err(not_found(NO_FIRMWARE)),
        FirmwareDelete::InUse => Err(conflict("this firmware is being installed on a device")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::BodyExt;

    async fn parts(r: Response) -> (u16, String) {
        let status = r.status().as_u16();
        let body = r.into_body().collect().await.unwrap().to_bytes();
        let v: Value = serde_json::from_slice(&body).unwrap();
        (status, v["error"].as_str().unwrap().to_string())
    }

    #[tokio::test]
    async fn every_test_error_has_its_status_and_fixed_text() {
        let raw = DeviceError::Device("raw_text".into());
        for (e, status, text) in [
            (DeviceError::Address, 400, BAD_ADDRESS),
            (DeviceError::Busy, 409, "the device is busy; try again shortly"),
            (DeviceError::Unreachable, 502, "the device could not be reached"),
            (DeviceError::Unauthorized, 502, "the device did not accept the token"),
            (DeviceError::NotGenuine, 502, "the reply was not signed by the device"),
            (DeviceError::BadResponse, 502, "the device sent an unusable reply"),
            (raw, 502, "the device refused the request"),
        ] {
            let body = test_failed(&e).into_body().collect().await.unwrap().to_bytes();
            let offered = serde_json::from_slice::<Value>(&body).unwrap().get("can_save_offline").cloned();
            assert_eq!(offered, (e == DeviceError::Unreachable).then_some(json!(true)), "{e:?}");
            assert_eq!(parts(test_failed(&e)).await, (status, text.to_string()));
        }
    }

    #[tokio::test]
    async fn every_start_error_has_its_status() {
        for (e, status, text) in [
            (StartError::NotFound, 404, "no such device"),
            (StartError::NoFirmware, 404, "no such firmware"),
            (StartError::Busy, 409, "the device is busy; try again shortly"),
            (StartError::AlreadyRunning, 409, "the device already runs this build"),
            (StartError::WrongChip, 409, "this firmware is for a different chip"),
            (StartError::UnknownChip, 409, "the device's chip isn't known yet"),
            (StartError::Offline, 502, "the device could not be reached"),
            (StartError::WrongDevice, 502, "a different device answers at this address"),
            (StartError::Internal, 500, "internal error"),
        ] {
            assert_eq!(parts(start_failed(e)).await, (status, text.to_string()));
        }
    }
}
