//! Polls the ESP32 devices and drives their firmware updates.
//!
//! One task per device, so a slow one delays nobody. [`DeviceManager::run`]
//! supervises them: it starts, restarts and stops tasks as rows change, and
//! restarts one that panics. A device's task does everything that device is
//! sent (status, dry run, upload), one at a time. A per-board lock extends that
//! to `test()` and to a second row for the same board.
//!
//! How an update settles: see [`decide`]. The upload's own outcome never
//! settles it; a later status from the pinned device does. The device's update
//! record is persistent, so while the upload's fate is unknown a record that
//! was already there before it ([`Track::baseline`]) proves nothing. A confirmed
//! update can still be undone later, by the device's crash fallback: see
//! [`after_confirmed`].
//!
//! Time limits use tokio's monotonic clock, so a clock jump can't end an update
//! early. After a restart of Shedwatch they count again from zero: the saved
//! wall-clock start can't be trusted (a Raspberry Pi has no clock of its own),
//! and a limit that runs late is harmless. One limit does use the saved start:
//! giving up on a device that can't be reached, as that would otherwise never
//! end if Shedwatch restarts often. It also takes 15 minutes without an answer
//! seen by this process, and its result doesn't say that the update failed.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use anyhow::Context;
use serde::Serialize;
use tokio::sync::{Notify, OwnedMutexGuard, mpsc, oneshot, watch};
use tokio::task::{AbortHandle, JoinSet};
use tokio::time::Instant;
use tracing::Instrument;

use super::client::{DeviceClient, DeviceError};
use super::files::{FirmwareFile, FirmwareFiles};
use super::image::{Chip, inspect};
use super::proto::{DeviceStatus, FwState, Token, UpdateInfo, UpdateResult, is_hex64};
use crate::store::{DeviceRow, Store};

#[cfg(test)]
mod tests;

const NO_RESULT: &str = "no result from device";
/// Says nothing of the update itself. The web page knows its beginning.
const GAVE_UP: &str = "gave up waiting: the device could not be reached, so the result is unknown";
const CONFIRMED: &str = "update confirmed";
const ROLLED_BACK: &str = "the device went back to its previous firmware";
/// The web page knows this text.
const WENT_BACK_LATER: &str = "the update was confirmed, but the device later went back to its previous firmware";
const NOT_INSTALLED: &str = "the device could not install the update";
const INTERRUPTED: &str = "the upload was interrupted";
const EDITED: &str = "the device was edited while the update was starting";
const DIFFERENT_DEVICE: &str = "a different device answers at this address";

/// Every interval and limit. Tests inject short ones.
#[derive(Debug, Clone, Copy)]
struct Timing {
    poll: Duration,
    /// Poll interval while an update is unsettled.
    poll_unsettled: Duration,
    /// Least time between the starts of two dry runs.
    dry_run_every: Duration,
    /// After an upload with an unknown outcome, how long a device that still
    /// runs its old build is given. It answers no status while it receives,
    /// verifies (a few seconds) or waits 500 ms to restart, and is off the
    /// network while it boots, so an answer this much later is conclusive.
    grace: Duration,
    /// Unsettled this long after the start, and reachable: failed.
    no_result: Duration,
    /// A trial first seen late gets this long: the device's own 600 s limit
    /// plus a minute.
    trial: Duration,
    /// Unsettled this long by the wall clock, and not reached for `watch`: given
    /// up on, so that the device can be edited or removed.
    give_up: Duration,
    /// How long this process itself must have found it unreachable for that.
    watch: Duration,
    /// How long `start_update` and `test` wait for other traffic to the board.
    gate: Duration,
    /// The longest `start_update` waits for the device's task.
    start: Duration,
    /// Wait before a device task that panicked is started again, and before
    /// the store is read again after an error.
    retry: Duration,
}

impl Timing {
    const PRODUCTION: Timing = Timing {
        poll: Duration::from_secs(30),
        poll_unsettled: Duration::from_secs(5),
        dry_run_every: Duration::from_secs(30),
        grace: Duration::from_secs(30),
        no_result: Duration::from_secs(15 * 60),
        trial: Duration::from_secs(11 * 60),
        give_up: Duration::from_secs(24 * 3600),
        watch: Duration::from_secs(15 * 60),
        gate: Duration::from_secs(6),
        start: Duration::from_secs(20),
        retry: Duration::from_secs(30),
    };
}

type Fut<'a, T> = Pin<Box<dyn Future<Output = Result<T, DeviceError>> + Send + 'a>>;

/// What the manager needs of a device; tests put a fake behind it.
trait DeviceApi: Send + Sync {
    fn status(&self) -> Fut<'_, DeviceStatus>;
    fn upload(&self, image: Vec<u8>) -> Fut<'_, String>;
    fn dry_run(&self) -> Fut<'_, ()>;
}

impl DeviceApi for DeviceClient {
    fn status(&self) -> Fut<'_, DeviceStatus> {
        Box::pin(DeviceClient::status(self))
    }
    fn upload(&self, image: Vec<u8>) -> Fut<'_, String> {
        Box::pin(DeviceClient::upload(self, image))
    }
    fn dry_run(&self) -> Fut<'_, ()> {
        Box::pin(DeviceClient::dry_run(self))
    }
}

/// Makes a client from an address and a token.
type Connect = dyn Fn(&str, &str) -> Result<Arc<dyn DeviceApi>, DeviceError> + Send + Sync;

fn connect_http(address: &str, token: &str) -> Result<Arc<dyn DeviceApi>, DeviceError> {
    let token = Token::parse(token).ok_or(DeviceError::Unauthorized)?;
    Ok(Arc::new(DeviceClient::new(address, token)?))
}

/// A device as shown to an admin. Never carries the token.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DeviceView {
    pub id: i64,
    pub name: String,
    pub address: String,
    pub device_id: Option<String>,
    pub online: bool,
    /// In memory only: `None` until the device answers after a restart.
    pub last_seen_ms: Option<i64>,
    pub error: Option<String>,
    /// The last status seen, kept while the device is offline.
    pub status: Option<DeviceStatus>,
    pub update_state: String,
    pub pending_build: Option<String>,
    pub last_result: Option<String>,
}

/// Why an update didn't start. Nothing was sent to be installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum StartError {
    #[error("no such device")]
    NotFound,
    #[error("no such firmware")]
    NoFirmware,
    /// An update, trial or dry run is in progress on this device, or an update
    /// on another entry for the same board.
    #[error("the device is busy")]
    Busy,
    #[error("the device did not answer")]
    Offline,
    #[error("a different device answers at this address")]
    WrongDevice,
    #[error("this firmware is for a different chip")]
    WrongChip,
    #[error("the device's chip isn't known yet")]
    UnknownChip,
    #[error("the device already runs this build")]
    AlreadyRunning,
    /// The database or the firmware folder failed; the details are logged.
    #[error("internal error")]
    Internal,
}

/// Firmware goes only to a device known to have its chip.
fn check_chip(image: Chip, device: Option<Chip>) -> Result<(), StartError> {
    match device {
        Some(c) if c == image => Ok(()),
        Some(_) => Err(StartError::WrongChip),
        None => Err(StartError::UnknownChip),
    }
}

/// What deleting a firmware file did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirmwareDelete {
    Deleted,
    NotFound,
    /// Refused: an update to this build is unsettled.
    InUse,
}

#[derive(Default)]
struct Live {
    online: bool,
    last_seen_ms: Option<i64>,
    error: Option<String>,
    status: Option<DeviceStatus>,
}

/// What this process knows about an unsettled update, beyond the saved row.
struct Track {
    build: String,
    started_ms: i64,
    /// Start of the update, or of this process's part in it.
    since: Instant,
    /// The device's record just before the upload; `None` when taken over after
    /// a restart.
    baseline: Option<UpdateInfo>,
    /// The device answered 200, so its record is this attempt's.
    accepted: bool,
    /// When the upload ended. No status is asked for before it has.
    ended: Instant,
    error: Option<DeviceError>,
    /// When the build was first seen on trial.
    trial_since: Option<Instant>,
    /// The first of the polls in a row, up to now, that this row's device didn't
    /// answer.
    unreachable_since: Option<Instant>,
}

impl Track {
    /// The row's update as seen after a restart: the upload is long over.
    fn taken_over(build: &str, started_ms: i64, now: Instant) -> Track {
        Track {
            build: build.to_string(),
            started_ms,
            since: now,
            baseline: None,
            accepted: false,
            ended: now,
            error: None,
            trial_since: None,
            unreachable_since: None,
        }
    }
}

/// What a caller of `start_update` and the step that begins the update tell each
/// other. The firmware lock orders them: once the caller has set `given_up` and
/// then held the lock, `began` says for good whether the update begins.
#[derive(Default)]
struct Attempt {
    given_up: AtomicBool,
    began: AtomicBool,
}

struct StartCmd {
    build: String,
    attempt: Arc<Attempt>,
    reply: oneshot::Sender<Result<(), StartError>>,
}

/// One device's shared state. Outlives a panicked task, and is replaced when
/// the address or token changes.
struct Slot {
    address: String,
    token: String,
    /// Set while the device's task runs.
    commands: Mutex<Option<mpsc::Sender<StartCmd>>>,
    live: Mutex<Live>,
    /// An upload or dry run is running.
    busy: AtomicBool,
    track: Mutex<Option<Track>>,
}

impl Slot {
    fn new(row: &DeviceRow) -> Arc<Slot> {
        Arc::new(Slot {
            address: row.address.clone(),
            token: row.token.clone(),
            commands: Default::default(),
            live: Default::default(),
            busy: AtomicBool::new(false),
            track: Default::default(),
        })
    }

    fn is_for(&self, row: &DeviceRow) -> bool {
        self.address == row.address && self.token == row.token
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Sets a flag for as long as it lives (also through a panic or cancellation).
struct Flag<'a>(&'a AtomicBool);

impl<'a> Flag<'a> {
    fn set(f: &'a AtomicBool) -> Self {
        f.store(true, Ordering::SeqCst);
        Flag(f)
    }
}

impl Drop for Flag<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// Held while talking to a board. Nothing else is sent to it meanwhile.
struct Gate {
    _address: OwnedMutexGuard<()>,
    _device: Option<OwnedMutexGuard<()>>,
}

pub struct DeviceManager {
    store: Store,
    files: FirmwareFiles,
    /// Serialises firmware saves and deletes with the start of an update.
    files_lock: Arc<tokio::sync::Mutex<()>>,
    connect: Box<Connect>,
    timing: Timing,
    now_ms: Box<dyn Fn() -> i64 + Send + Sync>,
    changed: Notify,
    slots: Mutex<HashMap<i64, Arc<Slot>>>,
    /// Locks per address and per device ID.
    gates: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

/// What a status means for an update in `state`, given that the device's record
/// is known to be about this attempt: the new state and its result text, or
/// `None` for no change.
pub fn next_state(state: &str, pending: &str, s: &DeviceStatus) -> Option<(&'static str, &'static str)> {
    if s.build_id == pending {
        return match s.state {
            FwState::Confirmed if s.update.result != UpdateResult::Unknown => Some(("confirmed", CONFIRMED)),
            FwState::Trial if state != "trial" => Some(("trial", "")),
            _ => None,
        };
    }
    if s.update.build_id != pending {
        return None;
    }
    match s.update.result {
        UpdateResult::RolledBack => Some(("rolled_back", ROLLED_BACK)),
        UpdateResult::Failed => Some(("failed", NOT_INSTALLED)),
        // Installed, about to restart.
        UpdateResult::Pending if state == "uploading" => Some(("restarting", "")),
        _ => None,
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Decision {
    Wait,
    State(&'static str),
    Finish(&'static str, &'static str),
}

/// Judges a status (asked for at `asked`) against an unsettled update.
///
/// The build running is always conclusive: it wasn't running at the start. The
/// record counts only if it is this attempt's: after a 200 (the device saved
/// `pending` before sending it), or once it differs from what it was before the
/// upload. After a restart of Shedwatch the earlier record is unknown, so only
/// `pending` is believed at once and the rest waits for the grace period.
fn decide(state: &str, t: &Track, s: &DeviceStatus, asked: Instant, now_ms: i64, tm: &Timing) -> Decision {
    let running = s.build_id == t.build;
    let recorded = s.update.build_id == t.build;
    let ours = state != "uploading"
        || match &t.baseline {
            Some(b) => s.update != *b,
            None => s.update.result == UpdateResult::Pending,
        };
    if running || (recorded && ours) {
        match next_state(state, &t.build, s) {
            Some(("failed", text)) => return Decision::Finish("failed", t.error.as_ref().map_or(text, upload_error_text)),
            Some((new @ ("trial" | "restarting"), _)) => return Decision::State(new),
            Some((new, text)) => return Decision::Finish(new, text),
            None => {}
        }
    } else if state == "uploading" {
        // Only a signed refusal is certain at once; a 401 could be forged.
        if let Some(e @ DeviceError::Device(_)) = &t.error {
            return Decision::Finish("failed", upload_error_text(e));
        }
        if asked.saturating_duration_since(t.ended) >= tm.grace {
            // A rollback needs a restart since the start. This only picks the
            // label, so the wall clock will do; 2 s covers rounding.
            let up_ms = i64::try_from(s.uptime_s).unwrap_or(i64::MAX).saturating_mul(1000).saturating_add(2000);
            let rebooted = up_ms < now_ms.saturating_sub(t.started_ms);
            if recorded && s.update.result == UpdateResult::RolledBack && rebooted {
                return Decision::Finish("rolled_back", ROLLED_BACK);
            }
            return Decision::Finish("failed", t.error.as_ref().map_or(INTERRUPTED, upload_error_text));
        }
    }
    let on_trial = running && s.state == FwState::Trial;
    let late_trial = on_trial && t.trial_since.is_some_and(|x| asked.saturating_duration_since(x) < tm.trial);
    if asked.saturating_duration_since(t.since) >= tm.no_result && !late_trial {
        return Decision::Finish("failed", NO_RESULT);
    }
    Decision::Wait
}

#[derive(Debug, PartialEq, Eq)]
enum Later {
    Nothing,
    WentBack,
    /// The device has moved on from that update, or its record is an old one, so
    /// a later record about this build would not be about that update.
    Forget,
}

/// Whether the device's record says that its update to `build` was confirmed.
/// It may run a build confirmed with the record still pending, if it couldn't be
/// saved. A USB reflash then turns the record into rolled_back, so until it was
/// seen as confirmed, rolled_back doesn't mean that the update was undone.
fn recorded_confirmed(build: &str, s: &DeviceStatus) -> bool {
    s.update.build_id == build && s.update.result == UpdateResult::Confirmed
}

/// What a status means for a settled, confirmed update to `build`. The device
/// keeps the record when it crash-loops and goes back to its other slot, but
/// with the result rolled_back. A USB flash leaves the record as it was.
fn after_confirmed(build: &str, s: &DeviceStatus) -> Later {
    use UpdateResult as U;
    let recorded = s.update.build_id == build;
    if s.build_id == build {
        // On trial: installed again, by someone else. Rolled back: it went back
        // unseen and was flashed again.
        let anew = s.state == FwState::Trial || (recorded && s.update.result == U::RolledBack);
        return if anew { Later::Forget } else { Later::Nothing };
    }
    match s.update.result {
        U::RolledBack if recorded && s.state == FwState::Confirmed => Later::WentBack,
        U::Failed if recorded => Later::Forget,
        _ if !recorded && !s.update.build_id.is_empty() => Later::Forget,
        _ => Later::Nothing,
    }
}

/// Fixed text only: nothing a device sends is stored.
fn upload_error_text(e: &DeviceError) -> &'static str {
    match e {
        DeviceError::Device(code) => match code.as_str() {
            "on_trial" => "refused: the device is still trying out its last update",
            "busy" => "refused: the device is busy",
            "too_large" => "refused: the image is too large",
            "bad_hash" => "refused: the image was damaged on the way",
            "bad_signature" => "refused: not signed with the key this device was flashed with",
            "bad_image" => "refused: not a valid image for this device",
            "bad_request" => "refused: the device could not read the upload",
            "busy_nonces" => "refused: the device has too many requests",
            "internal" => "refused: the device had an internal error",
            _ => "refused by the device",
        },
        DeviceError::Unauthorized => "the device did not accept the token",
        DeviceError::NotGenuine => "the reply to the upload was not signed by the device",
        DeviceError::BadResponse => "the device sent an unusable reply to the upload",
        DeviceError::Unreachable => "the connection was lost during the upload",
        DeviceError::Address => "not a valid device address",
        DeviceError::Busy => "the device is busy",
    }
}

/// The device's MAC as the firmware prints it: 12 lowercase hex digits.
pub(crate) fn device_id_ok(id: &str) -> bool {
    id.len() == 12 && id.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

/// One spelling per address, so that `Shed.local` and `shed.local:80` share a lock.
fn address_key(address: &str) -> String {
    let a = address.to_ascii_lowercase();
    format!("address {}", a.strip_suffix(":80").unwrap_or(&a))
}

/// The builds whose files an unsettled update is using.
fn pending_builds(store: &Store) -> anyhow::Result<Vec<String>> {
    Ok(store.devices()?.into_iter().filter_map(|d| d.pending_build).collect())
}

fn internal(e: impl Into<anyhow::Error>) -> StartError {
    tracing::error!("update not started: {:#}", e.into());
    StartError::Internal
}

impl DeviceManager {
    pub fn new(store: Store, files: FirmwareFiles) -> Arc<Self> {
        Self::with(store, files, Box::new(connect_http), Timing::PRODUCTION, Box::new(crate::clock::now_ms))
    }

    fn with(
        store: Store,
        files: FirmwareFiles,
        connect: Box<Connect>,
        timing: Timing,
        now_ms: Box<dyn Fn() -> i64 + Send + Sync>,
    ) -> Arc<Self> {
        Arc::new(DeviceManager {
            store,
            files,
            files_lock: Default::default(),
            connect,
            timing,
            now_ms,
            changed: Notify::new(),
            slots: Default::default(),
            gates: Default::default(),
        })
    }

    /// The firmware folder. Save and delete through the manager's own methods,
    /// which know what an update is using.
    pub fn files(&self) -> &FirmwareFiles {
        &self.files
    }

    /// Tells the manager that a device was added, edited or removed. Cheap;
    /// a call made while an earlier one is being handled is not lost.
    pub fn changed(&self) {
        self.changed.notify_one();
    }

    /// Whether `changed` was called since the last time this was asked (or
    /// since the manager last heard of it).
    #[cfg(test)]
    pub(crate) async fn take_changed(&self) -> bool {
        tokio::time::timeout(Duration::ZERO, self.changed.notified()).await.is_ok()
    }

    /// Runs a store call off the async threads.
    async fn db<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Store) -> anyhow::Result<T> + Send + 'static,
    ) -> anyhow::Result<T> {
        let store = self.store.clone();
        tokio::task::spawn_blocking(move || f(&store)).await.context("store task failed")?
    }

    pub async fn list(&self) -> anyhow::Result<Vec<DeviceView>> {
        let rows = self.db(|s| s.devices()).await?;
        let slots = lock(&self.slots);
        Ok(rows
            .into_iter()
            .map(|r| {
                // What was seen with an older address or token isn't this row's.
                let slot = slots.get(&r.id).filter(|s| s.is_for(&r));
                let live = slot.map(|s| lock(&s.live));
                let live = live.as_deref();
                DeviceView {
                    id: r.id,
                    online: live.is_some_and(|l| l.online),
                    last_seen_ms: live.and_then(|l| l.last_seen_ms),
                    error: live.and_then(|l| l.error.clone()),
                    status: live.and_then(|l| l.status.clone()),
                    name: r.name,
                    address: r.address,
                    device_id: r.device_id,
                    update_state: r.update_state,
                    pending_build: r.pending_build,
                    last_result: r.last_result,
                }
            })
            .collect())
    }

    /// Asks the device at `address` for its status, unless something is being
    /// sent to that address (`Busy`). Pins and stores nothing.
    pub async fn test(&self, address: &str, token: &str) -> Result<DeviceStatus, DeviceError> {
        let api = (self.connect)(address, token)?;
        let _gate = tokio::time::timeout(self.timing.gate, self.gate(address, None))
            .await
            .map_err(|_| DeviceError::Busy)?;
        api.status().await
    }

    /// Stored firmware, newest first.
    pub async fn list_firmware(&self) -> anyhow::Result<Vec<FirmwareFile>> {
        let files = self.files.clone();
        tokio::task::spawn_blocking(move || files.list()).await.context("firmware task failed")?
    }

    /// Checks and stores an image, never disturbing a file an update is using.
    pub async fn save_firmware(&self, bytes: Vec<u8>) -> anyhow::Result<FirmwareFile> {
        let (files, store, now) = (self.files.clone(), self.store.clone(), (self.now_ms)());
        self.with_files(move || files.save(&bytes, now, &pending_builds(&store)?)).await
    }

    pub async fn delete_firmware(&self, build_id: &str) -> anyhow::Result<FirmwareDelete> {
        let (files, store, build) = (self.files.clone(), self.store.clone(), build_id.to_string());
        self.with_files(move || {
            if pending_builds(&store)?.contains(&build) {
                return Ok(FirmwareDelete::InUse);
            }
            Ok(if files.delete(&build)? { FirmwareDelete::Deleted } else { FirmwareDelete::NotFound })
        })
        .await
    }

    /// Runs `f` off the async threads with the firmware lock held. The lock goes
    /// with `f`, so a caller that goes away doesn't release it early.
    async fn with_files<T: Send + 'static>(
        &self,
        f: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
    ) -> anyhow::Result<T> {
        let guard = self.files_lock.clone().lock_owned().await;
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            f()
        })
        .await
        .context("firmware task failed")?
    }

    /// Starts an update; the device's task does the rest. Returns once the
    /// update is saved and the upload is about to begin.
    pub async fn start_update(self: &Arc<Self>, id: i64, build_id: &str) -> Result<(), StartError> {
        if !is_hex64(build_id) {
            return Err(StartError::NoFirmware);
        }
        let row = self.db(move |s| s.device(id)).await.map_err(internal)?.ok_or(StartError::NotFound)?;
        if row.pending_build.is_some() {
            return Err(StartError::Busy);
        }
        // Checked before the device is bothered; read again when the update begins.
        let (files, build) = (self.files.clone(), build_id.to_string());
        let found = tokio::task::spawn_blocking(move || anyhow::Ok(inspect(&files.read(&build)?)?.chip)).await;
        let chip = match found.map_err(internal)? {
            Ok(chip) => chip,
            Err(e) => {
                tracing::info!(device = id, "update not started: {e:#}");
                return Err(StartError::NoFirmware);
            }
        };
        let (slot, commands) = self.commands(&row).await?;
        let seen = lock(&slot.live).status.as_ref().and_then(DeviceStatus::chip);
        check_chip(chip, seen)?;
        let (reply, mut answer) = oneshot::channel();
        let attempt = Arc::new(Attempt::default());
        commands
            .try_send(StartCmd { build: build_id.to_string(), attempt: attempt.clone(), reply }).map_err(|_| StartError::Busy)?;
        match tokio::time::timeout(self.timing.start, &mut answer).await {
            Ok(Ok(r)) => r,
            // Its task is occupied or has ended. Either the update has begun by
            // now, or it doesn't begin at all.
            Ok(Err(_)) | Err(_) => {
                attempt.given_up.store(true, Ordering::SeqCst);
                let began = self.with_files(move || Ok(attempt.began.load(Ordering::SeqCst))).await;
                if began.map_err(internal)? { Ok(()) } else { answer.try_recv().unwrap_or(Err(StartError::Busy)) }
            }
        }
    }

    /// The device's slot and its task's command channel. A device added or edited a moment ago
    /// may not have its task yet, so wait up to 2 s.
    async fn commands(&self, row: &DeviceRow) -> Result<(Arc<Slot>, mpsc::Sender<StartCmd>), StartError> {
        for _ in 0..40 {
            let slot = lock(&self.slots).get(&row.id).filter(|s| s.is_for(row)).cloned();
            if let Some(slot) = slot {
                if slot.busy.load(Ordering::SeqCst) {
                    return Err(StartError::Busy);
                }
                let tx = lock(&slot.commands).clone();
                if let Some(tx) = tx {
                    return Ok((slot, tx));
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Err(StartError::Offline)
    }

    fn gate_lock(&self, key: String) -> Arc<tokio::sync::Mutex<()>> {
        let mut gates = lock(&self.gates);
        // Those not held or waited for aren't needed.
        gates.retain(|_, g| Arc::strong_count(g) > 1);
        gates.entry(key).or_default().clone()
    }

    /// Waits for anything else being sent to this board. Always the address
    /// before the device, so two waiters can't block each other.
    async fn gate(&self, address: &str, device_id: Option<&str>) -> Gate {
        let address = self.gate_lock(address_key(address)).lock_owned().await;
        let device = match device_id {
            Some(d) => Some(self.gate_lock(format!("device {d}")).lock_owned().await),
            None => None,
        };
        Gate { _address: address, _device: device }
    }

    /// Runs until `stop` is set, then cancels everything in flight. An
    /// unsettled update stays in its row and resumes at the next start.
    pub async fn run(self: Arc<Self>, mut stop: watch::Receiver<bool>) {
        let mut sup =
            Supervisor { manager: self.clone(), tasks: JoinSet::new(), running: HashMap::new(), held: HashMap::new() };
        loop {
            let reconciled = tokio::select! {
                biased;
                _ = stop.wait_for(|s| *s) => break,
                r = sup.reconcile() => r,
            };
            if let Err(e) = &reconciled {
                tracing::error!("devices: could not read them: {e:#}");
            }
            let retry = reconciled.is_err().then(|| Instant::now() + self.timing.retry);
            let due = sup.held.values().copied().chain(retry).min();
            tokio::select! {
                _ = stop.wait_for(|s| *s) => break,
                _ = self.changed.notified() => {}
                Some(r) = sup.tasks.join_next_with_id(), if !sup.tasks.is_empty() => sup.ended(r),
                _ = tokio::time::sleep_until(due.unwrap_or_else(Instant::now)), if due.is_some() => {}
            }
        }
        sup.tasks.shutdown().await;
        lock(&self.slots).clear();
    }
}

struct Running {
    abort: AbortHandle,
    slot: Arc<Slot>,
}

struct Supervisor {
    manager: Arc<DeviceManager>,
    tasks: JoinSet<()>,
    running: HashMap<i64, Running>,
    /// Devices whose task ended by itself, and when to start it again.
    held: HashMap<i64, Instant>,
}

impl Supervisor {
    /// Starts and stops tasks to match the rows. A replaced task's successor
    /// starts only once the old one has ended.
    async fn reconcile(&mut self) -> anyhow::Result<()> {
        // A hold that is over ends whether or not the store can be read, or the
        // caller would come straight back here.
        let now = Instant::now();
        self.held.retain(|_, due| *due > now);
        let rows = self.manager.db(|s| s.devices()).await?;
        let ids: HashSet<i64> = rows.iter().map(|r| r.id).collect();
        self.held.retain(|id, _| ids.contains(id));
        for (id, r) in &self.running {
            if !rows.iter().any(|w| w.id == *id && r.slot.is_for(w)) {
                r.abort.abort();
            }
        }
        let mut slots = lock(&self.manager.slots);
        slots.retain(|id, _| ids.contains(id));
        for row in rows {
            let slot = match slots.get(&row.id).filter(|s| s.is_for(&row)) {
                Some(s) => s.clone(),
                None => {
                    self.held.remove(&row.id); // a new address needn't wait
                    let s = Slot::new(&row);
                    slots.insert(row.id, s.clone());
                    s
                }
            };
            if self.running.contains_key(&row.id) || self.held.contains_key(&row.id) {
                continue;
            }
            let (tx, rx) = mpsc::channel(1);
            *lock(&slot.commands) = Some(tx);
            let task = DeviceTask {
                manager: self.manager.clone(),
                id: row.id,
                slot: slot.clone(),
                api: (self.manager.connect)(&row.address, &row.token),
                last_dry_run: None,
                wait: self.manager.timing.poll,
            };
            // Names the device in what the client logs. At the error level, so that
            // no log level hides it. Not the name: it can be edited meanwhile.
            let span = tracing::error_span!("device", id = row.id);
            let abort = self.tasks.spawn(task.run(rx).instrument(span));
            self.running.insert(row.id, Running { abort, slot });
        }
        Ok(())
    }

    fn ended(&mut self, r: Result<(tokio::task::Id, ()), tokio::task::JoinError>) {
        let (task, error) = match r {
            Ok((task, ())) => (task, None),
            Err(e) => (e.id(), Some(e)),
        };
        let Some(id) = self.running.iter().find(|(_, r)| r.abort.id() == task).map(|(id, _)| *id) else { return };
        if let Some(r) = self.running.remove(&id) {
            *lock(&r.slot.commands) = None;
        }
        match error {
            Some(e) if e.is_cancelled() => return, // edited or removed
            Some(e) => tracing::error!(device = id, "device task failed, restarting it later: {e}"),
            None => {} // its row is gone
        }
        self.held.insert(id, Instant::now() + self.manager.timing.retry);
    }
}

/// A device's task. Cancelled by aborting it, at any await.
struct DeviceTask {
    manager: Arc<DeviceManager>,
    id: i64,
    slot: Arc<Slot>,
    api: Result<Arc<dyn DeviceApi>, DeviceError>,
    last_dry_run: Option<Instant>,
    /// The wait before the next poll; kept through a store error.
    wait: Duration,
}

impl DeviceTask {
    async fn run(mut self, mut commands: mpsc::Receiver<StartCmd>) {
        let mut next = Instant::now();
        loop {
            tokio::select! {
                cmd = commands.recv() => match cmd {
                    Some(cmd) => next = self.start(cmd).await.unwrap_or(next),
                    None => return,
                },
                _ = tokio::time::sleep_until(next) => {
                    match self.poll().await {
                        Ok(true) => {}
                        Ok(false) => return, // the row is gone
                        Err(e) => tracing::error!(device = self.id, "device poll: {e:#}"),
                    }
                    next = Instant::now() + self.wait;
                }
            }
        }
    }

    fn seen(&self, s: &DeviceStatus) {
        *lock(&self.slot.live) =
            Live { online: true, last_seen_ms: Some((self.manager.now_ms)()), error: None, status: Some(s.clone()) };
    }

    fn not_seen(&self, error: String) {
        let mut live = lock(&self.slot.live);
        live.online = false;
        live.error = Some(error);
    }

    /// A status from this row's device: pins it the first time, and refuses any
    /// other. The view shows what went wrong.
    async fn status(&self, row: &DeviceRow) -> anyhow::Result<Result<DeviceStatus, StartError>> {
        let got = match &self.api {
            Ok(api) => api.status().await,
            Err(e) => Err(e.clone()),
        };
        let got = got.and_then(|s| if device_id_ok(&s.device_id) { Ok(s) } else { Err(DeviceError::BadResponse) });
        let s = match got {
            Ok(s) => s,
            Err(e) => {
                self.not_seen(e.to_string());
                return Ok(Err(StartError::Offline));
            }
        };
        let mine = match &row.device_id {
            Some(id) => *id == s.device_id,
            None => {
                let (id, device_id) = (self.id, s.device_id.clone());
                let slot = self.slot.clone();
                let pin = move |st: &Store| {
                    Ok((st.pin_device_id(id, &device_id, &slot.address, &slot.token)?, st.device(id)?))
                };
                match self.manager.db(pin).await? {
                    (true, _) => true,
                    (false, None) => return Ok(Err(StartError::NotFound)),
                    // The answer is from an address or token the row no longer has.
                    (false, Some(r)) if !self.slot.is_for(&r) => return Ok(Err(StartError::Busy)),
                    (false, Some(_)) => false,
                }
            }
        };
        if !mine {
            self.not_seen(DIFFERENT_DEVICE.to_string());
            return Ok(Err(StartError::WrongDevice));
        }
        self.seen(&s);
        Ok(Ok(s))
    }

    /// One poll, and a dry run if the device is on trial and wants one. False
    /// when the device has been removed.
    async fn poll(&mut self) -> anyhow::Result<bool> {
        let m = self.manager.clone();
        let id = self.id;
        let Some(row) = m.db(move |s| s.device(id)).await? else { return Ok(false) };
        self.take_over(&row);
        let pending = row.pending_build.is_some();
        self.wait = if pending { m.timing.poll_unsettled } else { m.timing.poll };
        let _gate = m.gate(&self.slot.address, row.device_id.as_deref()).await;
        let asked = Instant::now();
        let status = self.status(&row).await?.ok();
        if pending {
            match self.settle(&row, status.as_ref(), asked).await {
                Ok(true) => self.wait = m.timing.poll,
                Ok(false) => {}
                // Tried again at the next poll. A trial needs its dry run all the same.
                Err(e) => tracing::error!(device = id, "device update: {e:#}"),
            }
        } else if let Some(s) = &status
            && let Err(e) = self.check_confirmed(&row, s).await
        {
            tracing::error!(device = id, "device update: {e:#}");
        }
        if let Some(s) = status
            && s.state == FwState::Trial
            && !s.dry_run_ok
            && self.last_dry_run.is_none_or(|t| t.elapsed() >= m.timing.dry_run_every)
            && let Ok(api) = &self.api
        {
            self.last_dry_run = Some(Instant::now());
            let _busy = Flag::set(&self.slot.busy);
            if let Err(e) = api.dry_run().await {
                tracing::warn!(device = id, "dry run failed: {e}");
            }
        }
        Ok(true)
    }

    /// Matches what is tracked to the row's update, if any.
    fn take_over(&self, row: &DeviceRow) {
        let mut track = lock(&self.slot.track);
        let Some(build) = &row.pending_build else {
            *track = None;
            return;
        };
        let started_ms = row.update_started_ms.unwrap_or(0);
        if !track.as_ref().is_some_and(|t| t.build == *build && t.started_ms == started_ms) {
            *track = Some(Track::taken_over(build, started_ms, Instant::now()));
        }
    }

    /// Applies what is known to the unsettled update; whether it is now settled.
    async fn settle(&self, row: &DeviceRow, status: Option<&DeviceStatus>, asked: Instant) -> anyhow::Result<bool> {
        let m = &self.manager;
        let mut save = None;
        let decision = {
            let mut track = lock(&self.slot.track);
            let Some(t) = track.as_mut() else { return Ok(false) };
            let mut state = row.update_state.as_str();
            if t.accepted && state == "uploading" {
                state = "restarting"; // saving it failed earlier
                save = Some(state);
            }
            let mut decision = Decision::Wait;
            if status.is_none() {
                t.unreachable_since.get_or_insert(asked);
            } else {
                t.unreachable_since = None;
            }
            if let Some(s) = status {
                if s.build_id == t.build && s.state == FwState::Trial {
                    t.trial_since.get_or_insert(asked);
                }
                decision = decide(state, t, s, asked, (m.now_ms)(), &m.timing);
            }
            // With the clock behind the start this is negative: not yet.
            let age_ms = (m.now_ms)().saturating_sub(t.started_ms);
            let old = age_ms >= i64::try_from(m.timing.give_up.as_millis()).unwrap_or(i64::MAX);
            let gone = t.unreachable_since.is_some_and(|x| asked.saturating_duration_since(x) >= m.timing.watch);
            if old && gone { Decision::Finish("failed", GAVE_UP) } else { decision }
        };
        let id = self.id;
        match decision {
            Decision::Wait => {}
            Decision::State(s) => save = Some(s),
            Decision::Finish(state, result) => {
                let build = row.pending_build.clone().filter(|b| status.is_some_and(|s| recorded_confirmed(b, s)));
                m.db(move |s| {
                    s.finish_update(id, state, result)?;
                    // After a failure here the next poll does it.
                    build.map_or(Ok(false), |b| s.record_confirmed(id, &b))
                })
                .await?;
                tracing::info!(device = id, "update {state}: {result}");
                *lock(&self.slot.track) = None;
                return Ok(true);
            }
        }
        if let Some(state) = save {
            let state = state.to_string();
            m.db(move |s| s.set_update_state(id, &state)).await?;
        }
        Ok(false)
    }

    /// Notices that a confirmed update was undone later. Writes only when that,
    /// that it can no longer be told, or the confirmed record is seen for the
    /// first time.
    async fn check_confirmed(&self, row: &DeviceRow, s: &DeviceStatus) -> anyhow::Result<()> {
        let recorded = row.confirmed_build.is_some();
        let Some(build) = row.confirmed_build.clone().or(row.unrecorded_build.clone()) else { return Ok(()) };
        let id = self.id;
        match after_confirmed(&build, s) {
            Later::Nothing if !recorded && recorded_confirmed(&build, s) => {
                self.manager.db(move |st| st.record_confirmed(id, &build)).await?;
            }
            Later::Nothing => {}
            Later::WentBack if recorded => {
                if self.manager.db(move |st| st.undo_confirmed(id, &build, WENT_BACK_LATER)).await? {
                    tracing::warn!(device = id, "update rolled_back: {WENT_BACK_LATER}");
                }
            }
            Later::WentBack | Later::Forget => {
                self.manager.db(move |st| st.forget_confirmed(id, &build)).await?;
            }
        }
        Ok(())
    }

    /// Answers a start request and, if it is good, uploads. Returns when to
    /// poll next, or `None` to leave that as it was.
    async fn start(&mut self, cmd: StartCmd) -> Option<Instant> {
        let StartCmd { build, attempt, reply } = cmd;
        match self.prepare(&build, &attempt, &reply).await {
            Ok((image, gate)) => {
                let _ = reply.send(Ok(()));
                Some(self.upload(&build, image, gate).await)
            }
            Err(e) => {
                let _ = reply.send(Err(e));
                None
            }
        }
    }

    /// Checks everything and saves the update as begun. Returns with the gate
    /// held, so that nothing comes between the status and the upload.
    async fn prepare(
        &mut self,
        build: &str,
        attempt: &Arc<Attempt>,
        reply: &oneshot::Sender<Result<(), StartError>>,
    ) -> Result<(Vec<u8>, Gate), StartError> {
        let m = self.manager.clone();
        let id = self.id;
        if reply.is_closed() {
            return Err(StartError::Busy); // the caller gave up
        }
        let row = m.db(move |s| s.device(id)).await.map_err(internal)?.ok_or(StartError::NotFound)?;
        if row.pending_build.is_some() {
            return Err(StartError::Busy);
        }
        let gate = tokio::time::timeout(m.timing.gate, m.gate(&self.slot.address, row.device_id.as_deref()))
            .await
            .map_err(|_| StartError::Busy)?;
        let status = self.status(&row).await.map_err(internal)??;
        if status.build_id == build {
            return Err(StartError::AlreadyRunning);
        }
        if status.state == FwState::Trial || reply.is_closed() {
            return Err(StartError::Busy);
        }
        let now_ms = (m.now_ms)();
        let begun = {
            let (files, store, slot) = (m.files.clone(), m.store.clone(), self.slot.clone());
            let (build, attempt) = (build.to_string(), attempt.clone());
            let (device_id, chip) = (status.device_id.clone(), status.chip());
            m.with_files(move || begin(&store, &files, &slot, id, &build, &device_id, chip, now_ms, &attempt)).await
        };
        match begun.map_err(internal)? {
            Begin::Started(image) => {
                let t = Track::taken_over(build, now_ms, Instant::now());
                *lock(&self.slot.track) = Some(Track { baseline: Some(status.update), ..t });
                self.wait = m.timing.poll_unsettled;
                Ok((image, gate))
            }
            Begin::Refused(e) => Err(e),
            Begin::Edited => {
                m.changed();
                Err(StartError::Busy)
            }
        }
    }

    /// Sends the image. Whatever comes of it, the next statuses settle it.
    async fn upload(&self, build: &str, image: Vec<u8>, gate: Gate) -> Instant {
        let id = self.id;
        let m = &self.manager;
        let result = {
            let _busy = Flag::set(&self.slot.busy);
            match &self.api {
                Ok(api) => api.upload(image).await,
                Err(e) => Err(e.clone()),
            }
        };
        drop(gate);
        // Another build than was sent: nothing is known.
        let result = result.and_then(|b| if b == build { Ok(()) } else { Err(DeviceError::BadResponse) });
        let now = Instant::now();
        if let Some(t) = lock(&self.slot.track).as_mut() {
            t.ended = now;
            t.accepted = result.is_ok();
            t.error = result.as_ref().err().cloned();
        }
        match result {
            Ok(()) => {
                if let Err(e) = m.db(move |s| s.set_update_state(id, "restarting")).await {
                    tracing::error!(device = id, "device update: {e:#}"); // the next poll saves it
                }
                now + m.timing.poll_unsettled
            }
            Err(e) => {
                tracing::warn!(device = id, "firmware upload: {e}");
                if matches!(e, DeviceError::Device(_)) { now } else { now + m.timing.poll_unsettled }
            }
        }
    }
}

enum Begin {
    Started(Vec<u8>),
    Refused(StartError),
    /// Started, but the row no longer had the address or token just checked, so
    /// ended again.
    Edited,
}

/// Starts the update in the store if nothing changed since the status was
/// checked. Runs with the firmware lock held, which also makes the check for
/// another entry for the same board safe, and means that the image checked
/// against the device's chip is the one sent.
#[allow(clippy::too_many_arguments)]
fn begin(
    store: &Store,
    files: &FirmwareFiles,
    slot: &Slot,
    id: i64,
    build: &str,
    device_id: &str,
    chip: Option<Chip>,
    now_ms: i64,
    attempt: &Attempt,
) -> anyhow::Result<Begin> {
    if attempt.given_up.load(Ordering::SeqCst) {
        return Ok(Begin::Refused(StartError::Busy));
    }
    let Ok(image) = files.read(build) else { return Ok(Begin::Refused(StartError::NoFirmware)) };
    let Ok(info) = inspect(&image) else { return Ok(Begin::Refused(StartError::NoFirmware)) };
    if let Err(e) = check_chip(info.chip, chip) {
        return Ok(Begin::Refused(e));
    }
    let taken = |r: &DeviceRow| r.id != id && r.device_id.as_deref() == Some(device_id) && r.pending_build.is_some();
    if store.devices()?.iter().any(taken) {
        return Ok(Begin::Refused(StartError::Busy));
    }
    if !store.begin_update(id, build, now_ms)? {
        let gone = store.device(id)?.is_none();
        return Ok(Begin::Refused(if gone { StartError::NotFound } else { StartError::Busy }));
    }
    // From here edits are refused, so this can't change any more.
    if store.device(id)?.is_some_and(|r| slot.is_for(&r)) {
        attempt.began.store(true, Ordering::SeqCst);
        return Ok(Begin::Started(image));
    }
    // Here, as the device's task may be aborted for the edit. If this fails the
    // next task settles it.
    if let Err(e) = store.finish_update(id, "failed", EDITED) {
        tracing::error!(device = id, "device update: {e:#}");
    }
    Ok(Begin::Edited)
}
