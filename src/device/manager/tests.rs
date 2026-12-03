use super::*;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicI64, AtomicUsize};

const TOKEN: &str = "sw1_030a11181f262d343b424950575e656c737a81888f969da4abb2b9c0c7ced5dc";
const ID_A: &str = "02005e10a1c4";
const ID_B: &str = "02005e10a1c5";
const ADDR: &str = "10.0.0.5";
const BASE_MS: i64 = 1_800_000_000_000;

fn s(n: u64) -> Duration {
    Duration::from_secs(n)
}

/// A valid image whose build ID is set by `seed`.
fn image(seed: u8) -> Vec<u8> {
    let mut b = vec![0u8; 300];
    b[0] = 0xE9;
    b[32..36].copy_from_slice(&0xABCD_5432u32.to_le_bytes());
    b[48..53].copy_from_slice(b"0.1.0");
    b[80..95].copy_from_slice(b"shedwatch-esp32");
    b[176..208].fill(seed);
    b
}

fn build(seed: u8) -> String {
    format!("{seed:02x}").repeat(32)
}

/// A confirmed device on build `running`, its record about `rec`.
fn st(running: u8, rec: u8, result: UpdateResult) -> DeviceStatus {
    DeviceStatus {
        device_id: ID_A.into(),
        version: "0.1.0".into(),
        build_id: build(running),
        git: "abc1234".into(),
        slot: "ota_0".into(),
        state: FwState::Confirmed,
        trial_remaining_s: 0,
        dry_run_ok: true,
        update: UpdateInfo { build_id: if rec == 0 { String::new() } else { build(rec) }, result },
        uptime_s: 1_000_000,
        reset_reason: "poweron".into(),
        rssi: -61,
        heap_free: 100_000,
        chip: None,
        flash_bytes: None,
        log_bytes: None,
    }
}

fn idle(running: u8) -> DeviceStatus {
    st(running, 0, UpdateResult::None)
}

fn trial(running: u8) -> DeviceStatus {
    DeviceStatus { state: FwState::Trial, trial_remaining_s: 500, ..st(running, running, UpdateResult::Pending) }
}

type R<T> = Result<T, DeviceError>;

struct Board {
    status: R<DeviceStatus>,
    /// Taken before `status`, one per call.
    script: VecDeque<R<DeviceStatus>>,
    delay: Duration,
    upload: R<String>,
    upload_delay: Duration,
    /// The status once an upload ends.
    after_upload: Option<R<DeviceStatus>>,
    dry: R<()>,
    dry_delay: Duration,
    dry_ok_after: bool,
    panic_on_status: bool,
    calls: Vec<(Instant, &'static str)>,
    uploads: Vec<Vec<u8>>,
}

struct Fake {
    b: Mutex<Board>,
    now: AtomicUsize,
    most: AtomicUsize,
}

struct InFlight<'a>(&'a Fake);

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.0.now.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Fake {
    fn new(status: DeviceStatus) -> Arc<Fake> {
        Arc::new(Fake {
            b: Mutex::new(Board {
                status: Ok(status),
                script: VecDeque::new(),
                delay: Duration::ZERO,
                upload: Ok(build(2)),
                upload_delay: s(2),
                after_upload: None,
                dry: Ok(()),
                dry_delay: Duration::ZERO,
                dry_ok_after: false,
                panic_on_status: false,
                calls: Vec::new(),
                uploads: Vec::new(),
            }),
            now: AtomicUsize::new(0),
            most: AtomicUsize::new(0),
        })
    }

    fn set<T>(&self, f: impl FnOnce(&mut Board) -> T) -> T {
        f(&mut lock(&self.b))
    }

    fn status_is(&self, v: DeviceStatus) {
        self.set(|b| b.status = Ok(v));
    }

    fn times(&self, what: &str) -> Vec<Instant> {
        self.set(|b| b.calls.iter().filter(|c| c.1 == what).map(|c| c.0).collect())
    }

    fn count(&self, what: &str) -> usize {
        self.times(what).len()
    }

    fn enter(&self, what: &'static str) -> InFlight<'_> {
        self.set(|b| b.calls.push((Instant::now(), what)));
        let n = self.now.fetch_add(1, Ordering::SeqCst) + 1;
        self.most.fetch_max(n, Ordering::SeqCst);
        InFlight(self)
    }
}

impl DeviceApi for Fake {
    fn status(&self) -> Fut<'_, DeviceStatus> {
        Box::pin(async {
            let _f = self.enter("status");
            let delay = self.set(|b| b.delay);
            tokio::time::sleep(delay).await;
            let (r, panics) = self.set(|b| (b.script.pop_front().unwrap_or(b.status.clone()), b.panic_on_status));
            assert!(!panics, "test panic");
            r
        })
    }

    fn upload(&self, image: Vec<u8>) -> Fut<'_, String> {
        Box::pin(async move {
            let _f = self.enter("upload");
            let delay = self.set(|b| {
                b.uploads.push(image);
                b.upload_delay
            });
            tokio::time::sleep(delay).await;
            self.set(|b| {
                if let Some(v) = b.after_upload.take() {
                    b.status = v;
                }
                b.upload.clone()
            })
        })
    }

    fn dry_run(&self) -> Fut<'_, ()> {
        Box::pin(async {
            let _f = self.enter("dry");
            let delay = self.set(|b| b.dry_delay);
            tokio::time::sleep(delay).await;
            self.set(|b| {
                if b.dry_ok_after
                    && let Ok(v) = &mut b.status
                {
                    v.dry_run_ok = true;
                }
                b.dry.clone()
            })
        })
    }
}

struct H {
    store: Store,
    mgr: Arc<DeviceManager>,
    fakes: Arc<Mutex<HashMap<String, Arc<Fake>>>>,
    clock: Arc<AtomicI64>,
    stop: watch::Sender<bool>,
    task: Option<tokio::task::JoinHandle<()>>,
    _dir: tempfile::TempDir,
}

/// A store with firmware builds 2 and 3, and no manager running yet.
fn harness() -> H {
    harness_with(Timing::PRODUCTION)
}

fn harness_with(timing: Timing) -> H {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("t.db")).unwrap();
    let files = FirmwareFiles::new(dir.path().join("firmware"));
    files.save(&image(2), 1000, &[]).unwrap();
    files.save(&image(3), 2000, &[]).unwrap();
    let fakes: Arc<Mutex<HashMap<String, Arc<Fake>>>> = Default::default();
    let clock = Arc::new(AtomicI64::new(0));
    let t0 = Instant::now();
    let (f, c) = (fakes.clone(), clock.clone());
    let mgr = DeviceManager::with(
        store.clone(),
        files,
        Box::new(move |address, token| {
            Token::parse(token).ok_or(DeviceError::Unauthorized)?;
            let fake = lock(&f).get(address).cloned().ok_or(DeviceError::Address)?;
            Ok(fake as Arc<dyn DeviceApi>)
        }),
        timing,
        Box::new(move || BASE_MS + t0.elapsed().as_millis() as i64 + c.load(Ordering::SeqCst)),
    );
    let (stop, _) = watch::channel(false);
    H { store, mgr, fakes, clock, stop, task: None, _dir: dir }
}

impl H {
    fn add(&self, address: &str, pinned: Option<&str>, status: DeviceStatus) -> (i64, Arc<Fake>) {
        let fake = Fake::new(status);
        lock(&self.fakes).insert(address.into(), fake.clone());
        (self.store.add_device("Shed", address, TOKEN, pinned, 1).unwrap(), fake)
    }

    fn run(&mut self) {
        self.task = Some(tokio::spawn(self.mgr.clone().run(self.stop.subscribe())));
    }

    async fn stop(&mut self) {
        self.stop.send_replace(true);
        self.task.take().unwrap().await.unwrap();
        self.stop.send_replace(false);
    }

    fn row(&self, id: i64) -> DeviceRow {
        self.store.device(id).unwrap().unwrap()
    }

    fn state(&self, id: i64) -> (String, Option<String>) {
        let r = self.row(id);
        (r.update_state, r.last_result)
    }

    async fn view(&self, id: i64) -> DeviceView {
        self.mgr.list().await.unwrap().into_iter().find(|v| v.id == id).unwrap()
    }
}

/// A row with one online device on build 1 and the manager running.
async fn one() -> (H, i64, Arc<Fake>) {
    let mut h = harness();
    let (id, fake) = h.add(ADDR, None, idle(1));
    h.run();
    tokio::time::sleep(s(1)).await;
    (h, id, fake)
}

fn failed(text: &str) -> (String, Option<String>) {
    ("failed".into(), Some(text.into()))
}

// ---- next_state ----

#[test]
fn next_state_table() {
    use UpdateResult as U;
    let p = build(2);
    let with = |state, v: DeviceStatus| DeviceStatus { state, ..v };
    for state in ["uploading", "restarting", "trial"] {
        // The pending build running.
        let t = next_state(state, &p, &trial(2));
        assert_eq!(t, if state == "trial" { None } else { Some(("trial", "")) }, "{state}");
        for rec in [U::None, U::Pending, U::Confirmed] {
            assert_eq!(next_state(state, &p, &st(2, 2, rec)), Some(("confirmed", CONFIRMED)), "{state} {rec:?}");
        }
        // Values this build doesn't know are never a success.
        assert_eq!(next_state(state, &p, &st(2, 2, U::Unknown)), None);
        assert_eq!(next_state(state, &p, &with(FwState::Unknown, st(2, 2, U::Confirmed))), None);
        // Another build running, and the record about the pending one.
        assert_eq!(next_state(state, &p, &st(1, 2, U::RolledBack)), Some(("rolled_back", ROLLED_BACK)));
        assert_eq!(next_state(state, &p, &st(1, 2, U::Failed)), Some(("failed", NOT_INSTALLED)));
        let r = next_state(state, &p, &st(1, 2, U::Pending));
        assert_eq!(r, if state == "uploading" { Some(("restarting", "")) } else { None }, "{state}");
        for rec in [U::None, U::Confirmed, U::Unknown] {
            assert_eq!(next_state(state, &p, &st(1, 2, rec)), None, "{state} {rec:?}");
        }
        // Another build running, and the record about another build.
        for rec in [U::None, U::Pending, U::Confirmed, U::RolledBack, U::Failed, U::Unknown] {
            assert_eq!(next_state(state, &p, &st(1, 3, rec)), None);
            assert_eq!(next_state(state, &p, &st(1, 1, rec)), None);
        }
        // Another build on trial says nothing about this one.
        assert_eq!(next_state(state, &p, &trial(3)), None);
    }
}

// ---- decide: records and the uploading state ----

fn track(baseline: Option<UpdateInfo>, error: Option<DeviceError>) -> Track {
    Track { baseline, error, ..Track::taken_over(&build(2), BASE_MS, Instant::now()) }
}

fn upd(rec: u8, result: UpdateResult) -> UpdateInfo {
    st(1, rec, result).update
}

/// `decide` in the uploading state, `after` the upload ended.
fn judge(t: &Track, v: &DeviceStatus, after: u64) -> Decision {
    decide("uploading", t, v, t.ended + s(after), BASE_MS + after as i64 * 1000, &Timing::PRODUCTION)
}

const LOST: DeviceError = DeviceError::Unreachable;

#[tokio::test(start_paused = true)]
async fn a_record_that_was_there_before_the_upload_does_not_settle_it() {
    use UpdateResult as U;
    for old in [U::RolledBack, U::Failed, U::Pending, U::Confirmed] {
        let t = track(Some(upd(2, old)), Some(LOST));
        assert_eq!(judge(&t, &st(1, 2, old), 29), Decision::Wait, "{old:?}");
        // Not processed at all by the end of the grace period.
        assert_eq!(judge(&t, &st(1, 2, old), 30), Decision::Finish("failed", upload_error_text(&LOST)), "{old:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_record_that_changed_is_this_attempts() {
    use UpdateResult as U;
    for base in [upd(0, U::None), upd(3, U::Confirmed), upd(2, U::RolledBack)] {
        let t = track(Some(base.clone()), Some(LOST));
        assert_eq!(judge(&t, &st(1, 2, U::Failed), 0), Decision::Finish("failed", upload_error_text(&LOST)));
        assert_eq!(judge(&t, &st(1, 2, U::Pending), 0), Decision::State("restarting"));
        if base.result != U::RolledBack {
            assert_eq!(judge(&t, &st(1, 2, U::RolledBack), 0), Decision::Finish("rolled_back", ROLLED_BACK));
        }
    }
}

#[tokio::test(start_paused = true)]
async fn after_a_200_the_record_is_always_this_attempts() {
    use UpdateResult as U;
    // The same record as before the upload, but the device accepted it since.
    let t = track(Some(upd(2, U::RolledBack)), None);
    let d = decide("restarting", &t, &st(1, 2, U::RolledBack), t.ended, BASE_MS, &Timing::PRODUCTION);
    assert_eq!(d, Decision::Finish("rolled_back", ROLLED_BACK));
    // Still shutting down: the old build runs and the record is pending.
    let d = decide("restarting", &t, &st(1, 2, U::Pending), t.ended + s(60), BASE_MS, &Timing::PRODUCTION);
    assert_eq!(d, Decision::Wait);
}

#[tokio::test(start_paused = true)]
async fn lost_outcome_with_another_build_running_waits_for_the_grace_period() {
    let t = track(Some(upd(0, UpdateResult::None)), Some(LOST));
    assert_eq!(judge(&t, &idle(1), 0), Decision::Wait);
    assert_eq!(judge(&t, &idle(1), 29), Decision::Wait);
    assert_eq!(judge(&t, &idle(1), 30), Decision::Finish("failed", "the connection was lost during the upload"));
    // The build runs after all.
    assert_eq!(judge(&t, &trial(2), 30), Decision::State("trial"));
}

#[tokio::test(start_paused = true)]
async fn a_changed_record_about_another_build_does_not_hide_a_lost_upload() {
    // A power cut while the device saved its record can leave this.
    let t = track(Some(upd(3, UpdateResult::Confirmed)), Some(LOST));
    assert_eq!(judge(&t, &st(1, 3, UpdateResult::Failed), 29), Decision::Wait);
    assert_eq!(judge(&t, &st(1, 3, UpdateResult::Failed), 30), Decision::Finish("failed", upload_error_text(&LOST)));
}

#[tokio::test(start_paused = true)]
async fn only_a_signed_refusal_fails_at_once() {
    use UpdateResult as U;
    let refused = || Some(DeviceError::Device("bad_signature".into()));
    let text = "refused: not signed with the key this device was flashed with";
    let t = track(Some(upd(0, U::None)), refused());
    assert_eq!(judge(&t, &idle(1), 0), Decision::Finish("failed", text));
    assert_eq!(judge(&t, &st(1, 2, U::Failed), 0), Decision::Finish("failed", text));
    assert_eq!(judge(&t, &st(1, 2, U::Pending), 0), Decision::State("restarting"), "its record says otherwise");
    let t = track(Some(upd(2, U::RolledBack)), refused());
    assert_eq!(judge(&t, &st(1, 2, U::RolledBack), 0), Decision::Finish("failed", text), "an old rollback");
    for e in [DeviceError::Unauthorized, DeviceError::NotGenuine, DeviceError::BadResponse, LOST] {
        let t = track(Some(upd(0, U::None)), Some(e.clone()));
        assert_eq!(judge(&t, &idle(1), 0), Decision::Wait, "{e}");
        assert_eq!(judge(&t, &idle(1), 30), Decision::Finish("failed", upload_error_text(&e)));
    }
}

#[tokio::test(start_paused = true)]
async fn taken_over_after_a_restart_only_pending_is_believed_at_once() {
    use UpdateResult as U;
    let t = track(None, None);
    assert_eq!(judge(&t, &st(1, 2, U::Pending), 0), Decision::State("restarting"));
    for rec in [U::RolledBack, U::Failed, U::Confirmed, U::None] {
        assert_eq!(judge(&t, &st(1, 2, rec), 29), Decision::Wait, "{rec:?}");
        // No restart of the device since the start, so not a rollback of this attempt.
        assert_eq!(judge(&t, &st(1, 2, rec), 30), Decision::Finish("failed", INTERRUPTED), "{rec:?}");
    }
    let rebooted = DeviceStatus { uptime_s: 10, ..st(1, 2, U::RolledBack) };
    assert_eq!(judge(&t, &rebooted, 29), Decision::Wait);
    assert_eq!(judge(&t, &rebooted, 30), Decision::Finish("rolled_back", ROLLED_BACK));
    let rebooted = DeviceStatus { uptime_s: 10, ..st(1, 3, U::RolledBack) };
    assert_eq!(judge(&t, &rebooted, 30), Decision::Finish("failed", INTERRUPTED), "another build's rollback");
}

#[tokio::test(start_paused = true)]
async fn no_result_after_fifteen_minutes_unless_a_late_trial_is_running() {
    let tm = Timing::PRODUCTION;
    let mut t = track(None, None);
    let at = |t: &Track, state, v: &DeviceStatus, m| decide(state, t, v, t.since + s(m), BASE_MS, &tm);
    assert_eq!(at(&t, "restarting", &idle(1), 899), Decision::Wait);
    assert_eq!(at(&t, "restarting", &idle(1), 900), Decision::Finish("failed", NO_RESULT));
    // Seen on trial early: the same limit.
    t.trial_since = Some(t.since + s(20));
    assert_eq!(at(&t, "trial", &trial(2), 899), Decision::Wait);
    assert_eq!(at(&t, "trial", &trial(2), 900), Decision::Finish("failed", NO_RESULT));
    // First seen on trial late (the device was away): its own time limit counts.
    t.trial_since = Some(t.since + s(1200));
    assert_eq!(at(&t, "trial", &trial(2), 1200), Decision::Wait);
    assert_eq!(at(&t, "trial", &trial(2), 1859), Decision::Wait);
    assert_eq!(at(&t, "trial", &trial(2), 1860), Decision::Finish("failed", NO_RESULT));
    assert_eq!(at(&t, "trial", &idle(1), 1201), Decision::Finish("failed", NO_RESULT), "no longer on trial");
    // An unknown state is not a result.
    let odd = DeviceStatus { state: FwState::Unknown, ..st(2, 2, UpdateResult::Confirmed) };
    assert_eq!(at(&t, "trial", &odd, 1201), Decision::Finish("failed", NO_RESULT));
}

#[test]
fn every_device_error_has_fixed_text_and_the_code_is_never_echoed() {
    for code in [
        "on_trial", "busy", "too_large", "bad_hash", "bad_signature", "bad_image", "bad_request", "busy_nonces", "internal",
    ] {
        let t = upload_error_text(&DeviceError::Device(code.into()));
        assert_ne!(t, "refused by the device", "{code}");
        assert!(t.starts_with("refused: ") && !t.contains('_'), "{t}");
    }
    assert_eq!(upload_error_text(&DeviceError::Device("evil\u{1b}[2J".into())), "refused by the device");
}

// ---- polling ----

#[tokio::test(start_paused = true)]
async fn polls_every_30s_and_pins_the_device() {
    let (h, id, fake) = one().await;
    tokio::time::sleep(s(95)).await;
    let t = fake.times("status");
    assert_eq!(t.len(), 4, "{t:?}");
    for w in t.windows(2) {
        assert!(w[1] - w[0] >= s(30) && w[1] - w[0] < s(31));
    }
    assert_eq!(h.row(id).device_id.as_deref(), Some(ID_A));
    let v = h.view(id).await;
    assert!(v.online && v.error.is_none() && v.status.is_some());
    assert!(v.last_seen_ms.unwrap() >= BASE_MS + 90_000);
}

#[tokio::test(start_paused = true)]
async fn offline_device_keeps_its_last_seen_time() {
    let (h, id, fake) = one().await;
    let seen = h.view(id).await.last_seen_ms;
    assert!(seen.is_some());
    fake.set(|b| b.status = Err(DeviceError::Unreachable));
    tokio::time::sleep(s(40)).await;
    let v = h.view(id).await;
    assert!(!v.online);
    assert_eq!(v.last_seen_ms, seen);
    assert_eq!(v.error.as_deref(), Some("the device could not be reached"));
    fake.status_is(idle(1));
    tokio::time::sleep(s(40)).await;
    let v = h.view(id).await;
    assert!(v.online && v.error.is_none());
}

#[tokio::test(start_paused = true)]
async fn slow_device_does_not_delay_others() {
    let mut h = harness();
    let (_, slow) = h.add(ADDR, None, idle(1));
    let (_, quick) = h.add("10.0.0.6", None, DeviceStatus { device_id: ID_B.into(), ..idle(1) });
    slow.set(|b| b.delay = s(600));
    h.run();
    tokio::time::sleep(s(100)).await;
    assert_eq!(slow.count("status"), 1);
    assert_eq!(quick.count("status"), 4);
}

#[tokio::test(start_paused = true)]
async fn different_device_id_is_error_and_never_uploaded_to() {
    let mut h = harness();
    let other = DeviceStatus { device_id: ID_B.into(), ..trial(1) };
    let (id, fake) = h.add(ADDR, Some(ID_A), other.clone());
    h.run();
    tokio::time::sleep(s(1)).await;
    let v = h.view(id).await;
    assert!(!v.online && v.status.is_none() && v.last_seen_ms.is_none());
    assert_eq!(v.error.as_deref(), Some(DIFFERENT_DEVICE));
    assert_eq!(h.mgr.start_update(id, &build(2)).await, Err(StartError::UnknownChip), "its own device was never seen");
    fake.status_is(idle(1));
    tokio::time::sleep(s(30)).await;
    fake.status_is(other);
    assert_eq!(h.mgr.start_update(id, &build(2)).await, Err(StartError::WrongDevice));
    assert_eq!(h.row(id).pending_build, None);
    assert_eq!(h.row(id).device_id.as_deref(), Some(ID_A));
    tokio::time::sleep(s(100)).await;
    assert_eq!(fake.count("upload") + fake.count("dry"), 0);
}

#[tokio::test(start_paused = true)]
async fn a_malformed_device_id_is_never_pinned() {
    let mut h = harness();
    let (id, _) = h.add(ADDR, None, DeviceStatus { device_id: "x\u{1b}".into(), ..idle(1) });
    h.run();
    tokio::time::sleep(s(1)).await;
    assert_eq!(h.row(id).device_id, None);
    assert!(!h.view(id).await.online);
}

#[tokio::test(start_paused = true)]
async fn a_different_device_does_not_settle_an_update() {
    let mut h = harness();
    let (id, fake) = h.add(ADDR, Some(ID_A), DeviceStatus { device_id: ID_B.into(), ..st(2, 2, UpdateResult::Confirmed) });
    h.store.begin_update(id, &build(2), BASE_MS).unwrap();
    h.run();
    tokio::time::sleep(s(3600)).await;
    assert_eq!(h.state(id), ("uploading".into(), None));
    fake.status_is(st(2, 2, UpdateResult::Confirmed));
    tokio::time::sleep(s(6)).await;
    assert_eq!(h.state(id).0, "confirmed");
}

#[tokio::test(start_paused = true)]
async fn removed_device_stops_polling() {
    let (h, id, fake) = one().await;
    assert!(h.store.delete_device(id).unwrap());
    h.mgr.changed();
    tokio::time::sleep(s(1)).await;
    let n = fake.count("status");
    tokio::time::sleep(s(120)).await;
    assert_eq!(fake.count("status"), n);
    assert!(h.mgr.list().await.unwrap().is_empty());
    assert!(lock(&h.mgr.slots).is_empty());
    assert_eq!(h.mgr.start_update(id, &build(2)).await, Err(StartError::NotFound));
}

#[tokio::test(start_paused = true)]
async fn removed_device_stops_even_mid_request_and_without_changed() {
    let (h, id, fake) = one().await;
    fake.set(|b| b.delay = s(1000));
    tokio::time::sleep(s(35)).await;
    assert_eq!(fake.now.load(Ordering::SeqCst), 1);
    h.store.delete_device(id).unwrap();
    h.mgr.changed();
    tokio::time::sleep(s(1)).await;
    assert_eq!(fake.now.load(Ordering::SeqCst), 0, "the request in flight is cancelled");
    // And a task notices by itself.
    let (id, fake) = h.add("10.0.0.9", None, idle(1));
    h.mgr.changed();
    tokio::time::sleep(s(1)).await;
    h.store.delete_device(id).unwrap();
    tokio::time::sleep(s(200)).await;
    assert_eq!(fake.count("status"), 1);
}

#[tokio::test(start_paused = true)]
async fn added_and_edited_devices_take_effect_without_a_restart() {
    let mut h = harness();
    h.run();
    tokio::time::sleep(s(1)).await;
    let (id, old) = h.add(ADDR, None, idle(1));
    h.mgr.changed();
    tokio::time::sleep(s(1)).await;
    assert_eq!(old.count("status"), 1);
    let new = Fake::new(idle(1));
    lock(&h.fakes).insert("10.0.0.7".into(), new.clone());
    assert!(h.store.edit_device(id, "Shed", "10.0.0.7", None).unwrap());
    assert!(!h.view(id).await.online, "what was seen at the old address is not shown");
    h.mgr.changed();
    h.mgr.changed();
    tokio::time::sleep(s(1)).await;
    assert_eq!((old.count("status"), new.count("status")), (1, 1));
    // A new name alone leaves the task running.
    assert!(h.store.edit_device(id, "Garage", "10.0.0.7", None).unwrap());
    h.mgr.changed();
    tokio::time::sleep(s(1)).await;
    assert_eq!(new.count("status"), 1);
    let v = h.view(id).await;
    assert!(v.online && v.name == "Garage");
    // A new token restarts it.
    let token = TOKEN.replace("sw1_0", "sw1_1");
    assert!(h.store.edit_device(id, "Garage", "10.0.0.7", Some(&token)).unwrap());
    h.mgr.changed();
    tokio::time::sleep(s(1)).await;
    assert_eq!(new.count("status"), 2);
    assert_eq!(old.count("status"), 1);
}

#[tokio::test(start_paused = true)]
async fn changed_is_not_lost_before_run_starts() {
    let mut h = harness();
    let (_, fake) = h.add(ADDR, None, idle(1));
    h.mgr.changed();
    h.run();
    tokio::time::sleep(s(1)).await;
    assert_eq!(fake.count("status"), 1);
}

#[tokio::test(start_paused = true)]
async fn changed_is_kept_while_the_manager_is_busy() {
    let h = harness();
    h.mgr.changed(); // nobody is waiting for it right now
    tokio::time::timeout(s(1), h.mgr.changed.notified()).await.expect("not lost");
}

#[tokio::test(start_paused = true)]
async fn a_device_pinned_meanwhile_to_another_id_is_a_different_device() {
    let mut h = harness();
    let (id, fake) = h.add(ADDR, None, idle(1));
    fake.set(|b| b.delay = s(3));
    h.run();
    tokio::time::sleep(s(1)).await;
    assert!(h.store.pin_device_id(id, ID_B, ADDR, TOKEN).unwrap());
    tokio::time::sleep(s(4)).await;
    let v = h.view(id).await;
    assert!(!v.online);
    assert_eq!(v.error.as_deref(), Some(DIFFERENT_DEVICE));
    assert_eq!(h.row(id).device_id.as_deref(), Some(ID_B));
}

#[tokio::test(start_paused = true)]
async fn a_late_answer_from_an_old_address_or_token_is_not_pinned() {
    let token = TOKEN.replace("sw1_0", "sw1_1");
    for (address, new_token) in [("10.0.0.7", None), (ADDR, Some(token.as_str()))] {
        let mut h = harness();
        let (id, old) = h.add(ADDR, None, idle(1));
        old.set(|b| b.delay = s(3));
        lock(&h.fakes).insert("10.0.0.7".into(), Fake::new(DeviceStatus { device_id: ID_B.into(), ..idle(1) }));
        h.run();
        tokio::time::sleep(s(1)).await;
        assert!(h.store.edit_device(id, "Shed", address, new_token).unwrap());
        tokio::time::sleep(s(4)).await; // no changed() yet
        assert_eq!(h.row(id).device_id, None, "{address}");
        h.mgr.changed();
        tokio::time::sleep(s(4)).await;
        let want = if new_token.is_some() { ID_A } else { ID_B };
        assert_eq!(h.row(id).device_id.as_deref(), Some(want));
        assert!(h.view(id).await.online);
    }
}

#[tokio::test(start_paused = true)]
async fn an_unpinned_device_edited_during_the_check_is_busy_not_another_device() {
    let mut h = harness();
    let (id, fake) = h.add(ADDR, None, idle(1));
    fake.set(|b| b.status = Err(LOST));
    h.run();
    tokio::time::sleep(s(1)).await;
    // Seen, as far as its chip goes, though not pinned.
    lock(&lock(&h.mgr.slots)[&id].live).status = Some(idle(1));
    fake.status_is(idle(1));
    fake.set(|b| b.delay = s(3));
    lock(&h.fakes).insert("10.0.0.7".into(), Fake::new(idle(1)));
    let m = h.mgr.clone();
    let call = tokio::spawn(async move { m.start_update(id, &build(2)).await });
    tokio::time::sleep(s(1)).await;
    assert!(h.store.edit_device(id, "Shed", "10.0.0.7", None).unwrap());
    assert_eq!(call.await.unwrap(), Err(StartError::Busy));
    assert_eq!(h.row(id).device_id, None);
    assert_eq!(fake.count("upload"), 0);
}

#[tokio::test(start_paused = true)]
async fn a_panic_is_contained_and_the_task_starts_again_later() {
    let (h, id, fake) = one().await;
    let (_, other) = h.add("10.0.0.6", None, DeviceStatus { device_id: ID_B.into(), ..idle(1) });
    h.mgr.changed();
    tokio::time::sleep(s(1)).await;
    fake.set(|b| b.panic_on_status = true);
    tokio::time::sleep(s(31)).await;
    assert_eq!(fake.count("status"), 2);
    fake.set(|b| b.panic_on_status = false);
    // Another change meanwhile doesn't cut the delay short.
    h.mgr.changed();
    tokio::time::sleep(s(20)).await;
    assert_eq!(fake.count("status"), 2);
    tokio::time::sleep(s(20)).await;
    assert_eq!(fake.count("status"), 3);
    assert!(h.view(id).await.online);
    assert_eq!(other.count("status"), 3);
}

#[tokio::test(start_paused = true)]
async fn stop_cancels_everything_and_leaks_nothing() {
    let (mut h, _, fake) = one().await;
    fake.set(|b| b.delay = s(100_000));
    tokio::time::sleep(s(35)).await;
    assert_eq!(fake.now.load(Ordering::SeqCst), 1);
    let t = Instant::now();
    h.stop().await;
    assert!(t.elapsed() < s(1));
    assert_eq!(fake.now.load(Ordering::SeqCst), 0);
    let n = fake.count("status");
    tokio::time::sleep(s(100)).await;
    assert_eq!(fake.count("status"), n);
    assert_eq!(Arc::strong_count(&h.mgr), 1, "no task holds the manager");
}

#[tokio::test(start_paused = true)]
async fn run_stops_at_once_if_stop_is_already_set() {
    let mut h = harness();
    let (_, fake) = h.add(ADDR, None, idle(1));
    h.stop.send_replace(true);
    h.run();
    h.task.take().unwrap().await.unwrap();
    assert_eq!(fake.count("status"), 0);
}

#[tokio::test(start_paused = true)]
async fn a_broken_store_is_retried_without_spinning() {
    let mut h = harness();
    let (_, fake) = h.add(ADDR, None, idle(1));
    h.run();
    tokio::time::sleep(s(1)).await;
    let db = rusqlite::Connection::open(h._dir.path().join("t.db")).unwrap();
    db.execute_batch("ALTER TABLE devices RENAME TO gone").unwrap();
    h.mgr.changed();
    tokio::time::sleep(s(100)).await;
    assert_eq!(fake.count("status"), 1, "no row, no poll");
    assert!(h.mgr.list().await.is_err());
    db.execute_batch("ALTER TABLE gone RENAME TO devices").unwrap();
    tokio::time::sleep(s(31)).await;
    assert_eq!(fake.count("status"), 2);
}

#[tokio::test(start_paused = true)]
async fn a_bad_token_or_address_in_a_row_is_shown_not_fatal() {
    let mut h = harness();
    let (_, fake) = h.add(ADDR, None, idle(1));
    let bad = h.store.add_device("Bad", "10.0.0.8", "sw1_secretsecret", None, 1).unwrap();
    h.run();
    tokio::time::sleep(s(100)).await;
    assert_eq!(fake.count("status"), 4);
    let v = h.view(bad).await;
    assert_eq!(v.error.as_deref(), Some("the device did not accept the token"));
    assert_eq!(h.mgr.start_update(bad, &build(2)).await, Err(StartError::UnknownChip));
}

#[tokio::test(start_paused = true)]
async fn views_never_carry_the_token() {
    let (h, id, _) = one().await;
    let v = h.view(id).await;
    let hex = &TOKEN[4..];
    assert!(!serde_json::to_string(&v).unwrap().contains(hex));
    assert!(!format!("{v:?}").contains(hex));
}

// ---- updates ----

#[tokio::test(start_paused = true)]
async fn polls_5s_until_settled_then_30s() {
    let (h, id, fake) = one().await;
    fake.set(|b| b.after_upload = Some(Ok(trial(2))));
    h.mgr.start_update(id, &build(2)).await.unwrap();
    assert_eq!(h.state(id), ("uploading".into(), None));
    tokio::time::sleep(s(3)).await;
    assert_eq!(fake.set(|b| b.uploads.clone()), vec![image(2)]);
    assert_eq!(h.state(id).0, "restarting");
    let n = fake.count("status");
    tokio::time::sleep(s(5)).await;
    assert_eq!(h.state(id).0, "trial");
    tokio::time::sleep(s(20)).await;
    let t = fake.times("status").split_off(n);
    assert_eq!(t.len(), 5, "{t:?}");
    for w in t.windows(2) {
        assert!(w[1] - w[0] >= s(5) && w[1] - w[0] < s(6));
    }
    fake.status_is(st(2, 2, UpdateResult::Confirmed));
    tokio::time::sleep(s(6)).await;
    assert_eq!(h.state(id), ("confirmed".into(), Some(CONFIRMED.into())));
    assert_eq!(h.row(id).pending_build, None);
    let n = fake.count("status");
    tokio::time::sleep(s(91)).await;
    let t = fake.times("status").split_off(n - 1);
    assert_eq!(t.len(), 4, "back to 30 s");
    assert!(t.windows(2).all(|w| w[1] - w[0] >= s(30)), "at once: {t:?}");
}

#[tokio::test(start_paused = true)]
async fn a_rollback_is_reported() {
    let (h, id, fake) = one().await;
    fake.set(|b| b.after_upload = Some(Ok(trial(2))));
    h.mgr.start_update(id, &build(2)).await.unwrap();
    tokio::time::sleep(s(30)).await;
    assert_eq!(h.state(id).0, "trial");
    fake.status_is(st(1, 2, UpdateResult::RolledBack));
    tokio::time::sleep(s(6)).await;
    assert_eq!(h.state(id), ("rolled_back".into(), Some(ROLLED_BACK.into())));
    // And the same build can be tried again: the old record settles nothing.
    fake.set(|b| {
        b.upload = Err(LOST);
        b.after_upload = Some(Ok(trial(2)));
        b.script = VecDeque::from([Ok(st(1, 2, UpdateResult::RolledBack)), Ok(st(1, 2, UpdateResult::RolledBack))]);
    });
    h.mgr.start_update(id, &build(2)).await.unwrap();
    tokio::time::sleep(s(9)).await;
    assert_eq!(h.state(id).0, "uploading", "one scripted old status seen, not settled");
    tokio::time::sleep(s(6)).await;
    assert_eq!(h.state(id).0, "trial");
}

#[tokio::test(start_paused = true)]
async fn second_start_update_is_busy() {
    let (h, id, fake) = one().await;
    fake.set(|b| b.upload_delay = s(60));
    h.mgr.start_update(id, &build(2)).await.unwrap();
    assert_eq!(h.mgr.start_update(id, &build(3)).await, Err(StartError::Busy));
    tokio::time::sleep(s(70)).await; // restarting
    assert_eq!(h.mgr.start_update(id, &build(3)).await, Err(StartError::Busy));
    assert_eq!(fake.set(|b| b.uploads.clone()), vec![image(2)]);
}

#[tokio::test(start_paused = true)]
async fn two_start_updates_at_once_start_one() {
    let (h, id, fake) = one().await;
    fake.set(|b| b.delay = s(1));
    let (two, three) = (build(2), build(3));
    let (a, b) = tokio::join!(h.mgr.start_update(id, &two), h.mgr.start_update(id, &three));
    assert_eq!([a, b].iter().filter(|r| r.is_ok()).count(), 1);
    assert_eq!([a, b].iter().filter(|r| **r == Err(StartError::Busy)).count(), 1);
    tokio::time::sleep(s(5)).await;
    assert_eq!(fake.count("upload"), 1);
}

#[tokio::test(start_paused = true)]
async fn another_row_for_the_same_board_is_busy() {
    let mut h = harness();
    let (a, _) = h.add(ADDR, Some(ID_A), idle(1));
    let (b, fake) = h.add("shed.local", None, idle(1)); // pinned only when it answers
    h.store.begin_update(a, &build(2), BASE_MS).unwrap();
    lock(&h.fakes).get(ADDR).unwrap().set(|b| b.status = Err(LOST));
    h.run();
    tokio::time::sleep(s(1)).await; // seen
    assert_eq!(h.mgr.start_update(b, &build(3)).await, Err(StartError::Busy));
    assert_eq!(h.row(b).pending_build, None);
    h.store.finish_update(a, "failed", "x").unwrap();
    assert_eq!(h.mgr.start_update(b, &build(3)).await, Ok(()));
    tokio::time::sleep(s(5)).await;
    assert_eq!(fake.count("upload"), 1);
}

#[tokio::test(start_paused = true)]
async fn same_build_is_already_running() {
    let (h, id, fake) = one().await;
    fake.status_is(idle(2));
    assert_eq!(h.mgr.start_update(id, &build(2)).await, Err(StartError::AlreadyRunning));
    assert_eq!(h.row(id).pending_build, None);
    assert_eq!(fake.count("upload"), 0);
}

#[tokio::test(start_paused = true)]
async fn start_update_refusals() {
    let (h, id, fake) = one().await;
    let start = |id, b: String| {
        let m = h.mgr.clone();
        async move { m.start_update(id, &b).await }
    };
    assert_eq!(start(999, build(2)).await, Err(StartError::NotFound));
    let n = fake.count("status");
    assert_eq!(start(id, build(9)).await, Err(StartError::NoFirmware));
    assert_eq!(start(id, "../x".into()).await, Err(StartError::NoFirmware));
    assert_eq!(fake.count("status"), n, "the device isn't bothered");
    fake.status_is(trial(1));
    assert_eq!(start(id, build(2)).await, Err(StartError::Busy));
    fake.set(|b| b.status = Err(LOST));
    assert_eq!(start(id, build(2)).await, Err(StartError::Offline));
    assert_eq!(h.row(id).pending_build, None);
    assert_eq!(h.row(id).update_state, "idle");
    assert_eq!(fake.count("upload"), 0);
    fake.status_is(idle(1));
    assert_eq!(start(id, build(2)).await, Ok(()), "after fresh status");
}

fn s3_image(seed: u8) -> Vec<u8> {
    let mut b = image(seed);
    b[12] = 9;
    b
}

fn on_chip(chip: &str, v: DeviceStatus) -> DeviceStatus {
    DeviceStatus { chip: Some(chip.into()), ..v }
}

/// The device's status and firmware builds 2 (ESP32) and 4 (ESP32-S3).
async fn one_with(status: DeviceStatus) -> (H, i64, Arc<Fake>) {
    let mut h = harness();
    h.mgr.files().save(&s3_image(4), 3000, &[]).unwrap();
    let (id, fake) = h.add(ADDR, None, status);
    h.run();
    tokio::time::sleep(s(1)).await;
    (h, id, fake)
}

#[tokio::test(start_paused = true)]
async fn firmware_for_another_chip_is_refused_without_a_request() {
    use StartError::{UnknownChip, WrongChip};
    for (status, wrong, right) in [(idle(1), 4, 2), (on_chip("esp32", idle(1)), 4, 2), (on_chip("esp32s3", idle(1)), 2, 4)] {
        let (h, id, fake) = one_with(status).await;
        assert_eq!(h.mgr.start_update(id, &build(wrong)).await, Err(WrongChip));
        assert_eq!(fake.count("status"), 1, "only the poll");
        assert_eq!(h.state(id), ("idle".into(), None));
        assert_eq!(h.row(id).pending_build, None);
        assert_eq!(h.mgr.start_update(id, &build(right)).await, Ok(()));
        tokio::time::sleep(s(1)).await;
        let sent = if right == 4 { s3_image(4) } else { image(2) };
        assert_eq!(fake.set(|b| b.uploads.clone()), vec![sent]);
    }
    for chip in ["esp32c3", ""] {
        let (h, id, fake) = one_with(on_chip(chip, idle(1))).await;
        for b in [2, 4] {
            assert_eq!(h.mgr.start_update(id, &build(b)).await, Err(UnknownChip));
        }
        assert_eq!(fake.count("status"), 1);
        assert_eq!(h.row(id).pending_build, None);
    }
}

#[tokio::test(start_paused = true)]
async fn a_device_not_seen_yet_is_refused() {
    let mut h = harness();
    let (id, fake) = h.add(ADDR, Some(ID_A), idle(1));
    fake.set(|b| b.status = Err(LOST));
    h.run();
    tokio::time::sleep(s(1)).await;
    assert_eq!(h.mgr.start_update(id, &build(2)).await, Err(StartError::UnknownChip));
    assert_eq!(fake.count("status"), 1);
    // What is known from before a restart of Shedwatch doesn't count.
    fake.status_is(idle(1));
    tokio::time::sleep(s(30)).await;
    h.stop().await;
    fake.set(|b| b.status = Err(LOST));
    h.run();
    tokio::time::sleep(s(1)).await;
    assert_eq!(h.mgr.start_update(id, &build(2)).await, Err(StartError::UnknownChip));
}

/// The address answers as another chip by the time of the status that comes
/// right before the upload.
#[tokio::test(start_paused = true)]
async fn a_chip_that_changes_before_the_upload_stops_it() {
    use StartError::{UnknownChip, WrongChip};
    for (before, after, b, want) in [
        (idle(1), "esp32s3", 2, WrongChip),
        (on_chip("esp32s3", idle(1)), "esp32", 4, WrongChip),
        (idle(1), "esp32c3", 2, UnknownChip),
        (idle(1), "", 2, UnknownChip),
    ] {
        let (h, id, fake) = one_with(before).await;
        fake.status_is(on_chip(after, idle(1)));
        assert_eq!(h.mgr.start_update(id, &build(b)).await, Err(want));
        assert_eq!(fake.count("status"), 2, "the poll and the fresh status");
        assert_eq!(h.state(id), ("idle".into(), None));
        assert_eq!(h.row(id).pending_build, None);
        tokio::time::sleep(s(60)).await;
        assert_eq!(fake.count("upload"), 0);
        assert_eq!(h.row(id).pending_build, None);
    }
}

/// A build ID can be replaced by a file for another chip until the update
/// begins. What counts is the file that would be sent.
#[tokio::test(start_paused = true)]
async fn a_file_replaced_by_one_for_another_chip_is_not_sent() {
    let (h, id, fake) = one().await;
    fake.set(|b| b.delay = s(3));
    let m = h.mgr.clone();
    let call = tokio::spawn(async move { m.start_update(id, &build(2)).await });
    tokio::time::sleep(s(1)).await;
    h.mgr.save_firmware(s3_image(2)).await.unwrap();
    assert_eq!(call.await.unwrap(), Err(StartError::WrongChip));
    assert_eq!(h.row(id).pending_build, None);
    assert_eq!(fake.count("upload"), 0);
}

/// A resumed update only watches: nothing is sent to a board of another chip.
#[tokio::test(start_paused = true)]
async fn an_update_resumed_on_another_chip_sends_nothing() {
    let mut h = harness();
    let (id, fake) = h.add(ADDR, Some(ID_A), on_chip("esp32s3", idle(1)));
    h.store.begin_update(id, &build(2), BASE_MS).unwrap();
    h.run();
    tokio::time::sleep(s(40)).await;
    assert_eq!(h.state(id), failed(INTERRUPTED));
    assert_eq!(h.row(id).pending_build, None);
    assert_eq!(fake.count("upload"), 0);
}

#[tokio::test(start_paused = true)]
async fn refused_starts_do_not_put_off_polling() {
    let (h, id, fake) = one().await;
    fake.status_is(trial(1));
    for _ in 0..10 {
        tokio::time::sleep(s(10)).await;
        assert_eq!(h.mgr.start_update(id, &build(2)).await, Err(StartError::Busy));
    }
    assert_eq!(fake.count("status"), 4 + 10, "each start asks once, and polls go on");
}

#[tokio::test(start_paused = true)]
async fn start_update_without_a_running_manager_is_offline() {
    let h = harness();
    let (id, fake) = h.add(ADDR, None, idle(1));
    assert_eq!(h.mgr.start_update(id, &build(2)).await, Err(StartError::Offline));
    assert_eq!(h.row(id).pending_build, None);
    assert!(fake.set(|b| b.calls.is_empty()));
}

#[tokio::test(start_paused = true)]
async fn an_abandoned_start_does_not_start_later() {
    let (h, id, fake) = one().await;
    fake.set(|b| b.delay = s(3));
    let m = h.mgr.clone();
    let call = tokio::spawn(async move { m.start_update(id, &build(2)).await });
    tokio::time::sleep(s(1)).await;
    call.abort(); // the browser went away during the status check
    tokio::time::sleep(s(20)).await;
    assert_eq!(h.row(id).pending_build, None);
    assert_eq!(fake.count("upload"), 0);
}

#[tokio::test(start_paused = true)]
async fn a_device_edited_during_the_check_is_not_uploaded_to() {
    let (h, id, fake) = one().await;
    fake.set(|b| b.delay = s(3));
    lock(&h.fakes).insert("10.0.0.7".into(), Fake::new(idle(1)));
    let m = h.mgr.clone();
    let call = tokio::spawn(async move { m.start_update(id, &build(2)).await });
    tokio::time::sleep(s(1)).await;
    // No changed() yet: the task still runs with the old address.
    assert!(h.store.edit_device(id, "Shed", "10.0.0.7", None).unwrap());
    assert_eq!(call.await.unwrap(), Err(StartError::Busy));
    assert_eq!(h.state(id), failed(EDITED));
    assert_eq!(fake.count("upload"), 0);
}

/// The end of an update whose row was edited is saved by the step that started
/// it, which runs to its end even if the device's task is aborted.
#[test]
fn an_update_begun_on_an_edited_row_is_ended_in_the_same_step() {
    let h = harness();
    let (id, _) = h.add(ADDR, Some(ID_A), idle(1));
    let slot = Slot::new(&h.row(id));
    assert!(h.store.edit_device(id, "Shed", "10.0.0.7", None).unwrap());
    let begun = begin(&h.store, h.mgr.files(), &slot, id, &build(2), ID_A, Some(Chip::Esp32), BASE_MS, &Attempt::default()).unwrap();
    assert!(matches!(begun, Begin::Edited));
    assert_eq!(h.state(id), failed(EDITED));
    assert_eq!(h.row(id).pending_build, None);
}

#[tokio::test(start_paused = true)]
async fn an_update_reported_as_busy_does_not_begin_later() {
    let (h, id, fake) = one().await;
    // A long firmware save holds up the start, past the caller's time limit.
    let held = h.mgr.files_lock.clone().lock_owned().await;
    let m = h.mgr.clone();
    let call = tokio::spawn(async move { m.start_update(id, &build(2)).await });
    tokio::time::sleep(s(30)).await;
    drop(held);
    assert_eq!(call.await.unwrap(), Err(StartError::Busy));
    tokio::time::sleep(s(10)).await;
    assert_eq!(h.state(id), ("idle".into(), None));
    assert_eq!(fake.count("upload"), 0);
}

#[tokio::test(start_paused = true)]
async fn an_update_that_begins_at_the_time_limit_is_not_reported_as_busy() {
    let (h, id, fake) = one().await;
    fake.set(|b| b.upload_delay = s(60));
    // The save that begins the update waits for another writer.
    let db = rusqlite::Connection::open(h._dir.path().join("t.db")).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    let m = h.mgr.clone();
    let call = tokio::spawn(async move { m.start_update(id, &build(2)).await });
    while h.mgr.files_lock.try_lock().is_ok() {
        tokio::task::yield_now().await;
        std::thread::sleep(Duration::from_millis(1));
    }
    std::thread::sleep(Duration::from_millis(500)); // it is in the store by now
    tokio::time::advance(s(21)).await;
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    db.execute_batch("ROLLBACK").unwrap();
    let r = call.await.unwrap();
    assert_eq!(r, Ok(()), "{:?}", h.state(id));
    assert_eq!(h.row(id).pending_build, Some(build(2)));
    tokio::time::sleep(s(1)).await;
    assert_eq!(fake.count("upload"), 1);
}

#[tokio::test(start_paused = true)]
async fn an_update_begun_by_a_task_that_then_ends_is_not_reported_as_busy() {
    let (h, id, _) = one().await;
    let db = rusqlite::Connection::open(h._dir.path().join("t.db")).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    let m = h.mgr.clone();
    let call = tokio::spawn(async move { m.start_update(id, &build(2)).await });
    while h.mgr.files_lock.try_lock().is_ok() {
        tokio::task::yield_now().await;
        std::thread::sleep(Duration::from_millis(1));
    }
    std::thread::sleep(Duration::from_millis(500));
    h.stop.send_replace(true); // ends the task, not what it left running
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    db.execute_batch("ROLLBACK").unwrap();
    assert_eq!(call.await.unwrap(), Ok(()), "{:?}", h.state(id));
    assert_eq!(h.row(id).pending_build, Some(build(2)));
}

#[tokio::test(start_paused = true)]
async fn not_polled_during_its_upload_and_the_status_comes_right_before() {
    let (h, id, fake) = one().await;
    fake.set(|b| b.upload_delay = s(120));
    let started = Instant::now();
    h.mgr.start_update(id, &build(2)).await.unwrap();
    tokio::time::sleep(s(100)).await;
    let calls = fake.set(|b| b.calls.clone());
    assert_eq!(calls.last().unwrap().1, "upload");
    let before = calls[calls.len() - 2];
    assert!(before.1 == "status" && before.0 >= started);
    tokio::time::sleep(s(60)).await;
    assert_eq!(fake.most.load(Ordering::SeqCst), 1, "never two requests at once");
}

#[tokio::test(start_paused = true)]
async fn nothing_else_is_sent_to_a_board_during_an_upload() {
    let mut h = harness();
    let (id, fake) = h.add(ADDR, Some(ID_A), idle(1));
    // The same board in another row, by another name.
    lock(&h.fakes).insert("shed.local".into(), fake.clone());
    h.store.add_device("Again", "shed.local", TOKEN, Some(ID_A), 1).unwrap();
    lock(&h.fakes).insert(format!("{ADDR}:80"), fake.clone());
    h.run();
    tokio::time::sleep(s(1)).await;
    fake.set(|b| b.upload_delay = s(60));
    h.mgr.start_update(id, &build(2)).await.unwrap();
    tokio::time::sleep(s(1)).await;
    let n = fake.count("status");
    assert_eq!(h.mgr.test(ADDR, TOKEN).await, Err(DeviceError::Busy));
    assert_eq!(h.mgr.test(&format!("{ADDR}:80"), TOKEN).await, Err(DeviceError::Busy));
    tokio::time::sleep(s(40)).await;
    assert_eq!(fake.count("status"), n);
    tokio::time::sleep(s(20)).await;
    assert!(fake.count("status") > n);
    assert_eq!(h.mgr.test(ADDR, TOKEN).await.unwrap().device_id, ID_A);
    assert_eq!(fake.most.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn lost_upload_reply_still_confirms() {
    let (h, id, fake) = one().await;
    fake.set(|b| {
        b.upload = Err(LOST);
        // Off the network while it boots, far past the grace period.
        b.after_upload = Some(Err(LOST));
    });
    h.mgr.start_update(id, &build(2)).await.unwrap();
    tokio::time::sleep(s(60)).await;
    assert_eq!(h.state(id).0, "uploading");
    fake.status_is(trial(2));
    tokio::time::sleep(s(6)).await;
    assert_eq!(h.state(id).0, "trial");
    fake.status_is(st(2, 2, UpdateResult::Confirmed));
    tokio::time::sleep(s(6)).await;
    assert_eq!(h.state(id).0, "confirmed");
}

#[tokio::test(start_paused = true)]
async fn lost_upload_that_never_arrived_fails_after_the_grace_period() {
    let (h, id, fake) = one().await;
    fake.set(|b| b.upload = Err(LOST));
    h.mgr.start_update(id, &build(2)).await.unwrap();
    tokio::time::sleep(s(2 + 28)).await;
    assert_eq!(h.state(id).0, "uploading");
    tokio::time::sleep(s(8)).await;
    assert_eq!(h.state(id), failed("the connection was lost during the upload"));
}

#[tokio::test(start_paused = true)]
async fn the_grace_period_starts_when_the_upload_ends() {
    let (h, id, fake) = one().await;
    fake.set(|b| {
        b.upload = Err(LOST);
        b.upload_delay = s(100);
    });
    h.mgr.start_update(id, &build(2)).await.unwrap();
    tokio::time::sleep(s(100 + 28)).await;
    assert_eq!(h.state(id).0, "uploading");
    tokio::time::sleep(s(8)).await;
    assert_eq!(h.state(id).0, "failed");
}

#[tokio::test(start_paused = true)]
async fn lost_upload_the_device_recorded_as_failed_fails_at_the_next_status() {
    let (h, id, fake) = one().await;
    fake.set(|b| {
        b.upload = Err(LOST);
        b.after_upload = Some(Ok(st(1, 2, UpdateResult::Failed)));
    });
    h.mgr.start_update(id, &build(2)).await.unwrap();
    tokio::time::sleep(s(9)).await;
    assert_eq!(h.state(id), failed("the connection was lost during the upload"));
}

#[tokio::test(start_paused = true)]
async fn a_200_is_remembered_though_saving_it_fails() {
    let (h, id, fake) = one().await;
    let db = rusqlite::Connection::open(h._dir.path().join("t.db")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER no BEFORE UPDATE ON devices WHEN NEW.update_state = 'restarting'          BEGIN SELECT RAISE(ABORT, 'disk full'); END",
    )
    .unwrap();
    fake.set(|b| b.after_upload = Some(Ok(idle(1))));
    h.mgr.start_update(id, &build(2)).await.unwrap();
    tokio::time::sleep(s(60)).await;
    assert_eq!(h.state(id), ("uploading".into(), None), "no grace period after a 200");
    db.execute_batch("DROP TRIGGER no").unwrap();
    tokio::time::sleep(s(6)).await;
    assert_eq!(h.state(id).0, "restarting");
}

#[tokio::test(start_paused = true)]
async fn start_update_waits_its_turn_and_gives_up_as_busy() {
    let (h, id, fake) = one().await;
    let held = h.mgr.gate(ADDR, None).await;
    let n = fake.count("status");
    assert_eq!(h.mgr.start_update(id, &build(2)).await, Err(StartError::Busy));
    assert_eq!(fake.count("status"), n, "nothing was sent meanwhile");
    drop(held);
    assert_eq!(h.mgr.start_update(id, &build(2)).await, Ok(()));
}

#[tokio::test(start_paused = true)]
async fn a_signed_refusal_fails_at_the_next_status() {
    let (h, id, fake) = one().await;
    fake.set(|b| b.upload = Err(DeviceError::Device("bad_signature".into())));
    h.mgr.start_update(id, &build(2)).await.unwrap();
    tokio::time::sleep(s(3)).await;
    assert_eq!(h.state(id), failed("refused: not signed with the key this device was flashed with"));
}

#[tokio::test(start_paused = true)]
async fn a_refusal_alone_never_settles_an_update() {
    let (h, id, fake) = one().await;
    fake.set(|b| {
        b.upload = Err(DeviceError::Device("internal".into()));
        b.after_upload = Some(Err(LOST));
    });
    h.mgr.start_update(id, &build(2)).await.unwrap();
    tokio::time::sleep(s(600)).await;
    assert_eq!(h.state(id).0, "uploading");
    fake.status_is(st(2, 2, UpdateResult::Confirmed));
    tokio::time::sleep(s(6)).await;
    assert_eq!(h.state(id).0, "confirmed");
}

#[tokio::test(start_paused = true)]
async fn a_reply_naming_another_build_is_an_unknown_outcome() {
    let (h, id, fake) = one().await;
    fake.set(|b| b.upload = Ok(build(7)));
    h.mgr.start_update(id, &build(2)).await.unwrap();
    tokio::time::sleep(s(10)).await;
    assert_eq!(h.state(id).0, "uploading");
    tokio::time::sleep(s(40)).await;
    assert_eq!(h.state(id), failed("the device sent an unusable reply to the upload"));
}

#[tokio::test(start_paused = true)]
async fn a_crash_fallback_after_an_unseen_confirmation_is_a_rollback() {
    let (h, id, fake) = one().await;
    fake.set(|b| b.after_upload = Some(Err(LOST)));
    h.mgr.start_update(id, &build(2)).await.unwrap();
    tokio::time::sleep(s(1200)).await; // confirmed, crashed and gone back meanwhile
    assert_eq!(h.state(id).0, "restarting");
    fake.status_is(st(1, 2, UpdateResult::RolledBack));
    tokio::time::sleep(s(6)).await;
    assert_eq!(h.state(id).0, "rolled_back");
}

// ---- after a confirmed update ----

const LATER: &str = "the update was confirmed, but the device later went back to its previous firmware";

/// Build 2 running and confirmed, as Shedwatch saw it.
async fn confirmed() -> (H, i64, Arc<Fake>) {
    let (h, id, fake) = one().await;
    fake.set(|b| b.after_upload = Some(Ok(st(2, 2, UpdateResult::Confirmed))));
    h.mgr.start_update(id, &build(2)).await.unwrap();
    tokio::time::sleep(s(10)).await;
    assert_eq!(h.state(id), settled("confirmed", CONFIRMED));
    (h, id, fake)
}

fn settled(state: &str, text: &str) -> (String, Option<String>) {
    (state.into(), Some(text.into()))
}

impl H {
    /// Shows `v` for a few polls.
    async fn shows(&self, fake: &Fake, v: DeviceStatus) {
        fake.status_is(v);
        tokio::time::sleep(s(100)).await;
    }

    /// Changes whenever this store writes to the database.
    fn writes(&self) -> impl Fn() -> i64 + use<> {
        let db = rusqlite::Connection::open(self._dir.path().join("t.db")).unwrap();
        move || db.pragma_query_value(None, "data_version", |r| r.get(0)).unwrap()
    }
}

#[tokio::test(start_paused = true)]
async fn a_confirmed_update_that_later_goes_back_is_rolled_back() {
    let (h, id, fake) = confirmed().await;
    // Crashing: offline now and then.
    fake.set(|b| b.status = Err(LOST));
    tokio::time::sleep(s(100)).await;
    assert_eq!(h.state(id), settled("confirmed", CONFIRMED));
    h.shows(&fake, st(1, 2, UpdateResult::RolledBack)).await;
    assert_eq!(h.state(id), settled("rolled_back", LATER));
    assert_eq!(h.view(id).await.last_result.as_deref(), Some(LATER));
    assert_eq!(h.row(id).pending_build, None);
}

#[tokio::test(start_paused = true)]
async fn going_back_later_is_kept_and_noticed_over_a_restart() {
    for before in [false, true] {
        let (mut h, id, fake) = confirmed().await;
        if before {
            h.shows(&fake, st(1, 2, UpdateResult::RolledBack)).await;
        }
        h.stop().await;
        fake.status_is(st(1, 2, UpdateResult::RolledBack)); // or while Shedwatch was down
        h.run();
        tokio::time::sleep(s(40)).await;
        assert_eq!(h.state(id), settled("rolled_back", LATER));
        let path = h._dir.path().join("t.db");
        let reopened = Store::open(&path).unwrap().device(id).unwrap().unwrap();
        assert_eq!((reopened.update_state, reopened.last_result), settled("rolled_back", LATER));
    }
}

#[tokio::test(start_paused = true)]
async fn a_later_update_works_after_going_back() {
    for again in [2, 3] {
        let (h, id, fake) = confirmed().await;
        h.shows(&fake, st(1, 2, UpdateResult::RolledBack)).await;
        fake.set(|b| {
            b.upload = Ok(build(again));
            b.after_upload = Some(Ok(trial(again)));
        });
        h.mgr.start_update(id, &build(again)).await.unwrap();
        tokio::time::sleep(s(10)).await;
        assert_eq!(h.state(id), ("trial".into(), None));
        h.shows(&fake, st(again, again, UpdateResult::Confirmed)).await;
        assert_eq!(h.state(id), settled("confirmed", CONFIRMED));
        // And that one can go back too.
        h.shows(&fake, st(1, again, UpdateResult::RolledBack)).await;
        assert_eq!(h.state(id), settled("rolled_back", LATER));
    }
}

#[tokio::test(start_paused = true)]
async fn a_deliberate_later_update_is_not_going_back() {
    use UpdateResult as U;
    // A downgrade with Shedwatch, whose trial then fails: build 2 comes back.
    let (h, id, fake) = confirmed().await;
    fake.set(|b| {
        b.upload = Ok(build(3));
        b.after_upload = Some(Ok(trial(3)));
    });
    h.mgr.start_update(id, &build(3)).await.unwrap();
    tokio::time::sleep(s(10)).await;
    h.shows(&fake, st(3, 3, U::Confirmed)).await;
    assert_eq!(h.state(id), settled("confirmed", CONFIRMED));
    // A record about the earlier update means nothing now.
    h.shows(&fake, st(1, 2, U::RolledBack)).await;
    assert_eq!(h.state(id), settled("confirmed", CONFIRMED));

    // Without this Shedwatch: to build 3, then build 2 again, which is undone.
    for seen in [st(3, 3, U::Confirmed), trial(2), st(3, 2, U::Failed)] {
        let (mut h, id, fake) = confirmed().await;
        h.shows(&fake, seen.clone()).await;
        assert_eq!(h.state(id), settled("confirmed", CONFIRMED), "{seen:?}");
        h.stop().await;
        h.run();
        h.shows(&fake, st(3, 2, U::RolledBack)).await;
        assert_eq!(h.state(id), settled("confirmed", CONFIRMED), "{seen:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_usb_reflash_is_not_going_back() {
    use UpdateResult as U;
    // The record isn't touched by a reflash.
    let (h, id, fake) = confirmed().await;
    h.shows(&fake, st(3, 2, U::Confirmed)).await;
    assert_eq!(h.state(id), settled("confirmed", CONFIRMED));
    // It went back while nobody looked, and was reflashed with the same build:
    // from then on that record is an old one.
    let (h, id, fake) = confirmed().await;
    h.shows(&fake, st(2, 2, U::RolledBack)).await;
    assert_eq!(h.state(id), settled("confirmed", CONFIRMED));
    h.shows(&fake, st(3, 2, U::RolledBack)).await;
    assert_eq!(h.state(id), settled("confirmed", CONFIRMED));
}

/// Build 2 running and confirmed, but its record still `rec`: not saved yet.
async fn unsaved(rec: DeviceStatus) -> (H, i64, Arc<Fake>) {
    let (h, id, fake) = one().await;
    fake.set(|b| b.after_upload = Some(Ok(rec)));
    h.mgr.start_update(id, &build(2)).await.unwrap();
    tokio::time::sleep(s(10)).await;
    assert_eq!(h.state(id), settled("confirmed", CONFIRMED));
    (h, id, fake)
}

#[tokio::test(start_paused = true)]
async fn a_reflash_before_the_confirmation_was_saved_is_not_going_back() {
    use UpdateResult as U;
    for rec in [st(2, 2, U::Pending), st(2, 2, U::None), st(2, 3, U::Confirmed), idle(2)] {
        for restart in [false, true] {
            let (mut h, id, fake) = unsaved(rec.clone()).await;
            h.shows(&fake, rec.clone()).await;
            if restart {
                h.stop().await;
                h.run();
            }
            // Started with another build, the device takes the pending record for
            // one that was rolled back.
            h.shows(&fake, st(3, 2, U::RolledBack)).await;
            assert_eq!(h.state(id), settled("confirmed", CONFIRMED), "{rec:?} {restart}");
            // Nor is a later confirmation of that build this update's.
            h.shows(&fake, st(2, 2, U::Confirmed)).await;
            h.shows(&fake, st(3, 2, U::RolledBack)).await;
            assert_eq!(h.state(id), settled("confirmed", CONFIRMED), "{rec:?} {restart}");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_confirmation_saved_after_the_update_settled_counts() {
    use UpdateResult as U;
    for restart in [false, true] {
        let (mut h, id, fake) = unsaved(st(2, 2, U::Pending)).await;
        let writes = h.writes();
        let n = writes();
        tokio::time::sleep(s(600)).await;
        assert_eq!(writes(), n);
        if restart {
            h.stop().await;
            h.run();
        }
        h.shows(&fake, st(2, 2, U::Confirmed)).await;
        let once = writes();
        assert_ne!(once, n);
        tokio::time::sleep(s(600)).await;
        assert_eq!(writes(), once);
        if restart {
            h.stop().await;
            h.run();
        }
        h.shows(&fake, st(1, 2, U::RolledBack)).await;
        assert_eq!(h.state(id), settled("rolled_back", LATER));
    }
}

#[tokio::test(start_paused = true)]
async fn a_fallback_before_the_next_poll_after_the_settling_one_is_noticed() {
    let (h, id, fake) = one().await;
    fake.set(|b| b.after_upload = Some(Ok(trial(2))));
    h.mgr.start_update(id, &build(2)).await.unwrap();
    tokio::time::sleep(s(10)).await;
    // The confirmed record is seen exactly once.
    fake.set(|b| {
        b.script = VecDeque::from([Ok(st(2, 2, UpdateResult::Confirmed))]);
        b.status = Ok(st(1, 2, UpdateResult::RolledBack));
    });
    tokio::time::sleep(s(60)).await;
    assert_eq!(h.state(id), settled("rolled_back", LATER));
}

#[tokio::test(start_paused = true)]
async fn other_records_after_a_confirmed_update_change_nothing() {
    use UpdateResult as U;
    for v in [
        st(1, 3, U::RolledBack),
        st(1, 1, U::RolledBack),
        st(1, 0, U::RolledBack),
        st(1, 2, U::Confirmed),
        st(1, 2, U::Failed),
        st(1, 2, U::Pending),
        st(1, 2, U::Unknown),
        st(2, 2, U::RolledBack),
        st(2, 3, U::RolledBack),
        idle(1),
        DeviceStatus { state: FwState::Trial, ..st(1, 2, U::RolledBack) },
        DeviceStatus { state: FwState::Unknown, ..st(1, 2, U::RolledBack) },
        DeviceStatus { device_id: ID_B.into(), ..st(1, 2, U::RolledBack) },
    ] {
        let (h, id, fake) = confirmed().await;
        h.shows(&fake, v.clone()).await;
        assert_eq!(h.state(id), settled("confirmed", CONFIRMED), "{v:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_status_that_says_nothing_yet_does_not_hide_a_later_going_back() {
    use UpdateResult as U;
    for v in [
        st(2, 2, U::Pending), // a confirmation not saved yet
        st(2, 3, U::Confirmed),
        st(1, 2, U::Confirmed), // the fallback's record not saved yet
        idle(1),
        DeviceStatus { state: FwState::Trial, ..st(1, 2, U::RolledBack) },
        DeviceStatus { device_id: ID_B.into(), ..st(3, 3, U::Confirmed) },
    ] {
        let (h, id, fake) = confirmed().await;
        h.shows(&fake, v.clone()).await;
        h.shows(&fake, st(1, 2, U::RolledBack)).await;
        assert_eq!(h.state(id), settled("rolled_back", LATER), "{v:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn other_results_are_not_changed_by_a_going_back() {
    for state in ["failed", "rolled_back"] {
        let mut h = harness();
        let (id, fake) = h.add(ADDR, Some(ID_A), st(1, 2, UpdateResult::RolledBack));
        h.store.begin_update(id, &build(2), 1000).unwrap();
        h.store.finish_update(id, state, "r").unwrap();
        h.run();
        h.shows(&fake, st(1, 2, UpdateResult::RolledBack)).await;
        assert_eq!(h.state(id), settled(state, "r"));
    }
}

#[tokio::test(start_paused = true)]
async fn polls_after_a_settled_update_do_not_write() {
    use UpdateResult as U;
    for (first, v) in [
        (None, st(2, 2, U::Confirmed)),
        (None, st(1, 2, U::Confirmed)),
        (Some("rolled_back"), st(1, 2, U::RolledBack)),
        (Some("confirmed"), st(3, 3, U::Confirmed)), // forgotten
        (Some("confirmed"), st(2, 2, U::RolledBack)),
    ] {
        let (h, id, fake) = confirmed().await;
        let writes = h.writes();
        let n = writes();
        h.shows(&fake, v.clone()).await;
        let once = writes();
        // Nothing at all, or just the one that noted it.
        assert_eq!(once != n, first.is_some(), "{v:?}");
        let polls = fake.count("status");
        tokio::time::sleep(s(600)).await;
        assert!(fake.count("status") >= polls + 15);
        assert_eq!(writes(), once, "{v:?}");
        assert_eq!(h.state(id).0, first.unwrap_or("confirmed"));
    }
}

#[tokio::test(start_paused = true)]
async fn downgrade_to_the_build_in_the_other_slot() {
    let mut h = harness();
    // Build 2 was confirmed here once; build 3 runs now.
    let (id, fake) = h.add(ADDR, Some(ID_A), st(3, 2, UpdateResult::Confirmed));
    fake.set(|b| b.after_upload = Some(Ok(st(3, 2, UpdateResult::Pending))));
    h.run();
    tokio::time::sleep(s(1)).await;
    h.mgr.start_update(id, &build(2)).await.unwrap();
    tokio::time::sleep(s(20)).await;
    assert_eq!(h.state(id).0, "restarting");
    fake.status_is(trial(2));
    tokio::time::sleep(s(6)).await;
    assert_eq!(h.state(id).0, "trial");
}

#[tokio::test(start_paused = true)]
async fn offline_stays_pending() {
    let (h, id, fake) = one().await;
    fake.set(|b| b.after_upload = Some(Err(LOST)));
    h.mgr.start_update(id, &build(2)).await.unwrap();
    tokio::time::sleep(s(23 * 3600)).await;
    assert_eq!(h.state(id).0, "restarting");
    let n = fake.count("status");
    tokio::time::sleep(s(60)).await;
    assert!(fake.count("status") - n >= 11, "polling continues every 5 s");
    tokio::time::sleep(s(3600)).await;
    assert_eq!(h.state(id), failed(GAVE_UP));
    assert!(h.store.delete_device(id).unwrap());
}

#[tokio::test(start_paused = true)]
async fn reachable_without_a_result_fails_after_15_minutes() {
    let (h, id, fake) = one().await;
    fake.set(|b| b.after_upload = Some(Ok(idle(1))));
    h.mgr.start_update(id, &build(2)).await.unwrap();
    tokio::time::sleep(s(890)).await;
    assert_eq!(h.state(id).0, "restarting");
    tokio::time::sleep(s(16)).await;
    assert_eq!(h.state(id), failed(NO_RESULT));
}

#[tokio::test(start_paused = true)]
async fn back_on_trial_after_a_long_absence_can_still_confirm() {
    let (h, id, fake) = one().await;
    fake.set(|b| b.after_upload = Some(Err(LOST)));
    h.mgr.start_update(id, &build(2)).await.unwrap();
    tokio::time::sleep(s(3600)).await;
    fake.status_is(trial(2));
    tokio::time::sleep(s(300)).await;
    assert_eq!(h.state(id).0, "trial");
    fake.status_is(st(2, 2, UpdateResult::Confirmed));
    tokio::time::sleep(s(6)).await;
    assert_eq!(h.state(id).0, "confirmed");
}

#[tokio::test(start_paused = true)]
async fn a_clock_jump_ends_nothing() {
    let (h, id, fake) = one().await;
    fake.set(|b| b.after_upload = Some(Ok(trial(2))));
    h.mgr.start_update(id, &build(2)).await.unwrap();
    for jump in [400 * 86_400_000, -400 * 86_400_000] {
        h.clock.store(jump, Ordering::SeqCst);
        tokio::time::sleep(s(60)).await;
        assert_eq!(h.state(id).0, "trial");
    }
    fake.set(|b| b.status = Err(LOST));
    h.clock.store(400 * 86_400_000, Ordering::SeqCst);
    tokio::time::sleep(s(60)).await;
    assert_eq!(h.state(id).0, "trial");
}

const DAY_MS: i64 = 24 * 3600 * 1000;

/// A device that can't be reached and an update that began `ago_ms` ago, with
/// the manager running.
fn unreachable_since(ago_ms: i64) -> (H, i64) {
    let mut h = harness();
    let (id, fake) = h.add(ADDR, Some(ID_A), idle(1));
    fake.set(|b| b.status = Err(LOST));
    h.store.begin_update(id, &build(2), BASE_MS - ago_ms).unwrap();
    h.run();
    (h, id)
}

#[test]
fn giving_up_does_not_claim_that_the_update_failed() {
    assert!(GAVE_UP.starts_with("gave up waiting: "));
    assert!(!GAVE_UP.contains("fail"));
    // Nor how long it was unreachable: 15 minutes, seen by this process, are enough.
    assert!(!GAVE_UP.contains(|c: char| c.is_ascii_digit()) && !GAVE_UP.contains("hour"));
}

/// The value of `const NAME = '...'` in the web page's copies of the texts here.
fn web_copy(name: &str) -> &'static str {
    let start = format!("const {name} = '");
    let mut found = include_str!("../../../web/src/lib/devices.ts").lines().filter_map(|l| l.strip_prefix(start.as_str()));
    let value = found.next().and_then(|v| v.strip_suffix("'")).unwrap_or_else(|| panic!("{name} is not in devices.ts"));
    assert_eq!(found.next(), None);
    value
}

#[test]
fn the_web_page_knows_the_texts_it_recognises() {
    // It knows the beginning of this one, up to the colon.
    assert_eq!(Some(web_copy("GAVE_UP")), GAVE_UP.split_inclusive(": ").next());
    assert_eq!(web_copy("WENT_BACK_LATER"), WENT_BACK_LATER);
    assert_eq!(web_copy("WRONG_DEVICE"), DIFFERENT_DEVICE);
}

#[tokio::test(start_paused = true)]
async fn the_24_hours_go_on_through_restarts() {
    let (mut h, id) = unreachable_since(0);
    for hour in 1..24 {
        tokio::time::sleep(s(3600)).await;
        assert_eq!(h.state(id), ("uploading".into(), None), "{hour}");
        h.stop().await;
        h.run();
    }
    tokio::time::sleep(s(3590)).await;
    assert_eq!(h.state(id).0, "uploading");
    tokio::time::sleep(s(20)).await;
    assert_eq!(h.state(id), failed(GAVE_UP));
    assert!(h.store.delete_device(id).unwrap());
}

#[tokio::test(start_paused = true)]
async fn after_a_restart_it_is_watched_for_15_minutes_before_giving_up() {
    for days in [1, 2, 400] {
        let (mut h, id) = unreachable_since(days * DAY_MS);
        tokio::time::sleep(s(890)).await;
        assert_eq!(h.state(id), ("uploading".into(), None));
        // Another restart: this process has to see it for itself.
        h.stop().await;
        h.run();
        tokio::time::sleep(s(890)).await;
        assert_eq!(h.state(id), ("uploading".into(), None));
        tokio::time::sleep(s(20)).await;
        assert_eq!(h.state(id), failed(GAVE_UP));
    }
}

#[tokio::test(start_paused = true)]
async fn a_sign_of_life_starts_the_15_minutes_again() {
    let mut h = harness();
    let (id, fake) = h.add(ADDR, Some(ID_A), idle(1));
    fake.set(|b| b.status = Err(LOST));
    h.store.begin_update(id, &build(2), BASE_MS - 2 * DAY_MS).unwrap();
    h.store.set_update_state(id, "restarting").unwrap();
    h.run();
    tokio::time::sleep(s(600)).await;
    fake.set(|b| b.script = VecDeque::from([Ok(idle(1))]));
    tokio::time::sleep(s(890)).await;
    assert_eq!(h.state(id), ("restarting".into(), None));
    tokio::time::sleep(s(20)).await;
    assert_eq!(h.state(id), failed(GAVE_UP));
}

#[tokio::test(start_paused = true)]
async fn a_clock_behind_the_start_does_not_give_up_early() {
    let (h, id) = unreachable_since(0);
    h.clock.store(-400 * DAY_MS, Ordering::SeqCst);
    tokio::time::sleep(s(26 * 3600)).await;
    assert_eq!(h.state(id), ("uploading".into(), None));
    // Set right: more than 24 hours, and seen unreachable for long enough.
    h.clock.store(0, Ordering::SeqCst);
    tokio::time::sleep(s(6)).await;
    assert_eq!(h.state(id), failed(GAVE_UP));
}

#[tokio::test(start_paused = true)]
async fn a_clock_that_jumps_forward_still_leaves_15_minutes() {
    let (h, id) = unreachable_since(0);
    h.clock.store(400 * DAY_MS, Ordering::SeqCst);
    tokio::time::sleep(s(890)).await;
    assert_eq!(h.state(id), ("uploading".into(), None));
    tokio::time::sleep(s(20)).await;
    assert_eq!(h.state(id), failed(GAVE_UP));
}

#[tokio::test(start_paused = true)]
async fn a_start_time_at_the_end_of_the_range_is_not_early_either() {
    let (h, id) = unreachable_since(BASE_MS - i64::MAX);
    tokio::time::sleep(s(3600)).await;
    assert_eq!(h.state(id), ("uploading".into(), None));
}

#[tokio::test(start_paused = true)]
async fn a_late_trial_is_not_given_up_on_though_24_hours_have_passed() {
    let mut h = harness();
    let (id, fake) = h.add(ADDR, Some(ID_A), idle(1));
    fake.set(|b| b.status = Err(LOST));
    h.store.begin_update(id, &build(2), BASE_MS - 2 * DAY_MS).unwrap();
    h.run();
    tokio::time::sleep(s(890)).await;
    fake.status_is(trial(2));
    tokio::time::sleep(s(650)).await;
    assert_eq!(h.state(id), ("trial".into(), None));
    fake.status_is(st(2, 2, UpdateResult::Confirmed));
    tokio::time::sleep(s(6)).await;
    assert_eq!(h.state(id).0, "confirmed");
}

#[tokio::test(start_paused = true)]
async fn a_failed_save_of_the_state_does_not_stop_the_dry_run() {
    for (state, finish) in [("trial", false), ("confirmed", true)] {
        let mut h = harness();
        let (id, fake) = h.add(ADDR, Some(ID_A), DeviceStatus { dry_run_ok: false, ..trial(2) });
        h.store.begin_update(id, &build(2), BASE_MS).unwrap();
        if finish {
            // Another build on trial, and nothing more to learn: saving the end fails.
            fake.status_is(DeviceStatus { dry_run_ok: false, ..trial(3) });
        }
        let db = rusqlite::Connection::open(h._dir.path().join("t.db")).unwrap();
        db.execute_batch("CREATE TRIGGER no BEFORE UPDATE ON devices BEGIN SELECT RAISE(ABORT, 'disk full'); END").unwrap();
        h.run();
        tokio::time::sleep(s(100)).await;
        assert_eq!(h.state(id), ("uploading".into(), None), "{state}");
        assert_eq!(fake.count("dry"), 4, "{state}");
        assert!(fake.count("status") >= 20, "still every 5 s");
        db.execute_batch("DROP TRIGGER no").unwrap();
        tokio::time::sleep(s(6)).await;
        assert_eq!(h.state(id).0, if finish { "failed" } else { "trial" });
    }
}

#[tokio::test(start_paused = true)]
async fn trial_triggers_one_dry_run() {
    let mut h = harness();
    let wants = DeviceStatus { dry_run_ok: false, ..trial(2) };
    let (id, fake) = h.add(ADDR, Some(ID_A), wants);
    fake.set(|b| b.dry_ok_after = true);
    h.store.begin_update(id, &build(2), BASE_MS).unwrap();
    h.run();
    tokio::time::sleep(s(120)).await;
    assert_eq!(fake.count("dry"), 1);
    assert_eq!(h.state(id).0, "trial");
    assert!(fake.count("status") >= 20, "polling goes on every 5 s");
}

#[tokio::test(start_paused = true)]
async fn a_failing_dry_run_is_repeated_every_30s_at_most_and_is_not_fatal() {
    let mut h = harness();
    let (id, fake) = h.add(ADDR, Some(ID_A), DeviceStatus { dry_run_ok: false, ..trial(2) });
    fake.set(|b| b.dry = Err(LOST));
    h.store.begin_update(id, &build(2), BASE_MS).unwrap();
    h.run();
    tokio::time::sleep(s(100)).await;
    let t = fake.times("dry");
    assert_eq!(t.len(), 4, "{t:?}");
    assert!(t.windows(2).all(|w| w[1] - w[0] >= s(30)));
    assert_eq!(h.state(id).0, "trial");
    assert!(h.view(id).await.online);
}

#[tokio::test(start_paused = true)]
async fn no_dry_run_unless_on_trial() {
    let mut h = harness();
    let no_dry = |v| DeviceStatus { dry_run_ok: false, ..v };
    let (_, a) = h.add(ADDR, None, no_dry(idle(1)));
    let (_, b) = h.add("10.0.0.6", None, DeviceStatus {
        device_id: ID_B.into(),
        state: FwState::Unknown,
        ..no_dry(idle(1))
    });
    h.run();
    tokio::time::sleep(s(100)).await;
    assert_eq!(a.count("dry") + b.count("dry"), 0);
}

#[tokio::test(start_paused = true)]
async fn a_dry_run_blocks_only_its_own_device_and_start_update_is_busy() {
    let mut h = harness();
    let (id, fake) = h.add(ADDR, None, DeviceStatus { dry_run_ok: false, ..trial(1) });
    let (_, other) = h.add("10.0.0.6", None, DeviceStatus { device_id: ID_B.into(), ..idle(1) });
    fake.set(|b| b.dry_delay = s(120));
    h.run();
    tokio::time::sleep(s(1)).await;
    let t = Instant::now();
    assert_eq!(h.mgr.start_update(id, &build(2)).await, Err(StartError::Busy));
    assert!(t.elapsed() < s(1), "refused at once");
    assert_eq!(h.mgr.test(ADDR, TOKEN).await, Err(DeviceError::Busy));
    tokio::time::sleep(s(100)).await;
    assert_eq!((fake.count("status"), fake.count("dry")), (1, 1));
    assert!(other.count("status") >= 3);
    assert_eq!(fake.most.load(Ordering::SeqCst), 1);
}

// ---- restarts ----

#[tokio::test(start_paused = true)]
async fn restart_resumes_pending_update() {
    let (mut h, id, fake) = one().await;
    fake.set(|b| b.after_upload = Some(Ok(trial(2))));
    h.mgr.start_update(id, &build(2)).await.unwrap();
    tokio::time::sleep(s(10)).await;
    assert_eq!(h.state(id).0, "trial");
    h.stop().await;
    assert_eq!(h.state(id).0, "trial");
    fake.status_is(st(2, 2, UpdateResult::Confirmed));
    h.run();
    tokio::time::sleep(s(1)).await;
    assert_eq!(h.state(id).0, "confirmed");
}

#[tokio::test(start_paused = true)]
async fn an_upload_cut_off_by_shutdown_is_settled_after_the_restart() {
    for (after, want) in [(trial(2), "trial"), (idle(1), "failed"), (st(1, 2, UpdateResult::Pending), "restarting")] {
        let (mut h, id, fake) = one().await;
        fake.set(|b| b.upload_delay = s(100));
        h.mgr.start_update(id, &build(2)).await.unwrap();
        tokio::time::sleep(s(10)).await;
        let t = Instant::now();
        h.stop().await;
        assert!(t.elapsed() < s(1));
        assert_eq!(fake.now.load(Ordering::SeqCst), 0, "the upload is cancelled");
        assert_eq!(h.state(id).0, "uploading");
        assert_eq!(h.row(id).pending_build, Some(build(2)));
        // The file is only needed for the upload itself.
        h.mgr.files().delete(&build(2)).unwrap();
        fake.status_is(after);
        h.run();
        tokio::time::sleep(s(40)).await;
        assert_eq!(h.state(id).0, want);
        assert_eq!(fake.count("upload"), 1, "never sent again by itself");
    }
}

#[tokio::test(start_paused = true)]
async fn a_restart_gives_the_full_limits_again() {
    let mut h = harness();
    let (id, _) = h.add(ADDR, Some(ID_A), idle(1));
    h.store.begin_update(id, &build(2), 1000).unwrap(); // long ago by the wall clock
    h.store.set_update_state(id, "restarting").unwrap();
    h.run();
    tokio::time::sleep(s(890)).await;
    assert_eq!(h.state(id).0, "restarting");
    tokio::time::sleep(s(16)).await;
    assert_eq!(h.state(id), failed(NO_RESULT));
}

#[tokio::test(start_paused = true)]
async fn a_panicked_task_keeps_what_it_knew_about_the_update() {
    let (h, id, fake) = one().await;
    fake.status_is(st(1, 2, UpdateResult::RolledBack));
    fake.set(|b| b.after_upload = Some(Ok(st(1, 2, UpdateResult::Pending))));
    h.mgr.start_update(id, &build(2)).await.unwrap();
    fake.set(|b| b.panic_on_status = true);
    tokio::time::sleep(s(10)).await;
    fake.set(|b| b.panic_on_status = false);
    fake.status_is(st(1, 2, UpdateResult::RolledBack));
    tokio::time::sleep(s(35)).await;
    assert_eq!(h.state(id).0, "rolled_back");
}

// ---- firmware files ----

#[tokio::test(start_paused = true)]
async fn firmware_in_use_is_kept_and_not_replaced() {
    let mut h = harness();
    let (id, fake) = h.add(ADDR, None, idle(1));
    fake.set(|b| b.after_upload = Some(Err(LOST)));
    h.run();
    tokio::time::sleep(s(1)).await;
    h.mgr.start_update(id, &build(2)).await.unwrap();
    assert_eq!(h.mgr.delete_firmware(&build(2)).await.unwrap(), FirmwareDelete::InUse);
    for seed in 10..=16u8 {
        h.mgr.save_firmware(image(seed)).await.unwrap();
    }
    let ids: Vec<String> = h.mgr.list_firmware().await.unwrap().into_iter().map(|f| f.build_id).collect();
    assert!(ids.contains(&build(2)) && !ids.contains(&build(3)), "{ids:?}");
    let mut other = image(2);
    other.push(1);
    assert!(h.mgr.save_firmware(other.clone()).await.is_err());
    h.store.finish_update(id, "failed", "x").unwrap();
    assert!(h.mgr.save_firmware(other).await.is_ok());
    assert_eq!(h.mgr.delete_firmware(&build(2)).await.unwrap(), FirmwareDelete::Deleted);
    assert_eq!(h.mgr.delete_firmware(&build(2)).await.unwrap(), FirmwareDelete::NotFound);
    assert!(h.mgr.delete_firmware("../x").await.is_err());
}

#[tokio::test(start_paused = true)]
async fn starting_an_update_waits_for_a_firmware_change_in_progress() {
    let (h, id, fake) = one().await;
    let held = h.mgr.files_lock.clone().lock_owned().await;
    let m = h.mgr.clone();
    let call = tokio::spawn(async move { m.start_update(id, &build(2)).await });
    tokio::time::sleep(s(2)).await;
    assert_eq!(h.row(id).pending_build, None);
    // Deleted by whoever holds the lock: found gone inside it.
    h.mgr.files().delete(&build(2)).unwrap();
    drop(held);
    assert_eq!(call.await.unwrap(), Err(StartError::NoFirmware));
    assert_eq!(h.row(id).pending_build, None);
    assert_eq!(fake.count("upload"), 0);
}

#[tokio::test(start_paused = true)]
async fn the_firmware_lock_outlives_a_caller_that_goes_away() {
    let h = harness();
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let (started, is_started) = oneshot::channel();
    let m = h.mgr.clone();
    let call = tokio::spawn(async move {
        m.with_files(move || {
            let _ = started.send(());
            let _ = wait.recv();
            Ok(())
        })
        .await
    });
    is_started.await.unwrap();
    call.abort();
    assert!(call.await.unwrap_err().is_cancelled());
    assert!(h.mgr.files_lock.try_lock().is_err());
    go.send(()).unwrap();
    drop(h.mgr.files_lock.lock().await);
}

#[tokio::test(start_paused = true)]
async fn save_and_delete_take_the_lock() {
    let h = harness();
    let held = h.mgr.files_lock.clone().lock_owned().await;
    for delete in [false, true] {
        let m = h.mgr.clone();
        let call = tokio::spawn(async move {
            if delete { m.delete_firmware(&build(2)).await.map(|_| ()) } else { m.save_firmware(image(9)).await.map(|_| ()) }
        });
        tokio::time::sleep(s(1)).await;
        assert!(!call.is_finished());
        call.abort();
    }
    drop(held);
    assert_eq!(h.mgr.list_firmware().await.unwrap().len(), 2);
}

// ---- over HTTP, in real time ----

mod http {
    use super::*;
    use crate::device::proto::{request_mac, response_mac, sha256_hex};
    use wiremock::matchers::any;
    use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

    const FAST: Timing = Timing {
        poll: Duration::from_millis(50),
        poll_unsettled: Duration::from_millis(50),
        ..Timing::PRODUCTION
    };

    /// A device that speaks the real protocol and follows a successful update
    /// through trial to confirmation.
    struct Device {
        status: Arc<Mutex<DeviceStatus>>,
        uploads: Arc<AtomicUsize>,
        upload_delay: Duration,
        nonces: AtomicUsize,
    }

    impl Respond for Device {
        fn respond(&self, req: &Request) -> ResponseTemplate {
            if req.url.path() == "/api/v1/nonce" {
                let n = self.nonces.fetch_add(1, Ordering::SeqCst);
                return ResponseTemplate::new(200).set_body_string(format!(r#"{{"nonce":"{n:064x}"}}"#));
            }
            let h = |n: &str| req.headers.get(n).map(|v| v.to_str().unwrap().to_string()).unwrap_or_default();
            let t = Token::parse(TOKEN).unwrap();
            let path = match req.url.query() {
                Some(q) => format!("{}?{q}", req.url.path()),
                None => req.url.path().to_string(),
            };
            let (nonce, cnonce, auth, sha) = (h("x-sw-nonce"), h("x-sw-cnonce"), h("x-sw-auth"), sha256_hex(&req.body));
            if request_mac(&t, req.method.as_str(), &path, &nonce, &cnonce, req.body.len(), &sha) != auth {
                return ResponseTemplate::new(401);
            }
            let mut st = lock(&self.status);
            let (body, delay) = match path.as_str() {
                "/api/v1/firmware" => {
                    self.uploads.fetch_add(1, Ordering::SeqCst);
                    *st = DeviceStatus { dry_run_ok: false, ..trial(2) };
                    (format!(r#"{{"build_id":"{}"}}"#, build(2)), self.upload_delay)
                }
                "/api/v1/firmware?dry_run=1" => {
                    *st = super::st(2, 2, UpdateResult::Confirmed);
                    (r#"{"dry_run":true}"#.to_string(), Duration::ZERO)
                }
                _ => (serde_json::to_string(&*st).unwrap(), Duration::ZERO),
            };
            let mac = response_mac(&t, &nonce, &auth, 200, body.as_bytes());
            ResponseTemplate::new(200).set_body_string(body).insert_header("X-SW-Auth", mac.as_str()).set_delay(delay)
        }
    }

    struct Net {
        h: H,
        id: i64,
        uploads: Arc<AtomicUsize>,
        _server: MockServer,
    }

    async fn net(token: &str, upload_delay: Duration) -> Net {
        let server = MockServer::start().await;
        let uploads = Arc::new(AtomicUsize::new(0));
        let device = Device {
            status: Arc::new(Mutex::new(idle(1))),
            uploads: uploads.clone(),
            upload_delay,
            nonces: AtomicUsize::new(1),
        };
        Mock::given(any()).respond_with(device).mount(&server).await;
        let mut h = harness_with(FAST);
        // The real client instead of the fakes.
        h.mgr = DeviceManager::with(
            h.store.clone(),
            h.mgr.files().clone(),
            Box::new(connect_http),
            FAST,
            Box::new(crate::clock::now_ms),
        );
        let id = h.store.add_device("Shed", &server.address().to_string(), token, None, 1).unwrap();
        h.run();
        Net { h, id, uploads, _server: server }
    }

    async fn until(what: &str, mut f: impl AsyncFnMut() -> bool) {
        for _ in 0..600 {
            if f().await {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("timed out: {what}");
    }

    #[tokio::test]
    async fn an_update_goes_through_to_confirmed() {
        let n = net(TOKEN, Duration::ZERO).await;
        until("online", async || n.h.view(n.id).await.online).await;
        n.h.mgr.start_update(n.id, &build(2)).await.unwrap();
        until("confirmed", async || n.h.state(n.id).0 == "confirmed").await;
        assert_eq!(n.uploads.load(Ordering::SeqCst), 1);
        assert_eq!(n.h.row(n.id).device_id.as_deref(), Some(ID_A));
    }

    #[derive(Clone, Default)]
    struct LogBuf(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for LogBuf {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            lock(&self.0).extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn a_401_is_logged_with_the_device_and_no_token() {
        let log = LogBuf::default();
        let writer = log.clone();
        // At the level of a quiet installation.
        let sub = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_max_level(tracing::Level::WARN)
            .with_writer(move || writer.clone())
            .finish();
        // A second one, so that another test's thread can't switch the event off.
        let _second = tracing::Dispatch::new(tracing_subscriber::fmt().with_writer(std::io::sink).finish());
        let _g = tracing::subscriber::set_default(sub);
        let other = format!("sw1_{}", "ab".repeat(32));
        let n = net(&other, Duration::ZERO).await;
        until("a poll", async || n.h.view(n.id).await.error.is_some()).await;
        let direct = n.h.mgr.test(&n.h.row(n.id).address, &other).await;
        assert_eq!(direct, Err(DeviceError::Unauthorized));
        let text = String::from_utf8_lossy(&lock(&log.0)).into_owned();
        let lines: Vec<&str> = text.lines().filter(|l| l.contains("401")).collect();
        let (polled, tested): (Vec<&str>, Vec<&str>) = lines.iter().partition(|l| l.contains(&format!("device{{id={}}}", n.id)));
        assert!(!polled.is_empty(), "{text}");
        // Not a row's own poll: the address is all there is.
        assert_eq!(tested.len(), 1, "{text}");
        for l in &lines {
            assert!(l.contains("/api/v1/status") && l.contains(&n.h.row(n.id).address), "{l}");
        }
        assert!(!text.contains(&other[4..]), "a token was logged");
    }

    #[tokio::test]
    async fn a_wrong_token_is_an_error_that_does_not_show_it() {
        let wrong = TOKEN.replace("sw1_0", "sw1_1");
        let n = net(&wrong, Duration::ZERO).await;
        until("an error", async || n.h.view(n.id).await.error.is_some()).await;
        let v = n.h.view(n.id).await;
        assert_eq!(v.error.as_deref(), Some("the device did not accept the token"));
        assert!(!serde_json::to_string(&v).unwrap().contains(&wrong[4..]));
        assert_eq!(n.h.row(n.id).device_id, None, "nothing unauthenticated is pinned");
        let address = n.h.row(n.id).address;
        assert_eq!(n.h.mgr.test(&address, &wrong).await, Err(DeviceError::Unauthorized));
        assert_eq!(n.h.mgr.test(&address, "junk").await, Err(DeviceError::Unauthorized));
        assert_eq!(n.h.mgr.test(&address, TOKEN).await.unwrap().device_id, ID_A);
    }

    #[tokio::test]
    async fn stop_cancels_an_upload_in_flight() {
        let mut n = net(TOKEN, Duration::from_secs(90)).await;
        until("online", async || n.h.view(n.id).await.online).await;
        n.h.mgr.start_update(n.id, &build(2)).await.unwrap();
        until("the upload", async || n.uploads.load(Ordering::SeqCst) == 1).await;
        tokio::time::timeout(Duration::from_secs(30), n.h.stop()).await.expect("stops without waiting for the upload");
        assert_eq!(n.h.state(n.id).0, "uploading");
    }
}
