//! The devices and firmware API. Every response these tests get is checked for
//! the tokens in use (see `checked`).

use super::*;
use crate::device::proto::{Token, request_mac, response_mac, sha256_hex};
use std::sync::{Arc, Mutex};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Respond, ResponseTemplate};

const TOKEN: &str = "sw1_030a11181f262d343b424950575e656c737a81888f969da4abb2b9c0c7ced5dc";
const OTHER: &str = "sw1_fffefdfcfbfaf9f8f7f6f5f4f3f2f1f0efeeedecebeae9e8e7e6e5e4e3e2e1e0";
const NONCE: &str = "0000000000001f40a1b2c3d4e5f6071800112233445566778899aabbccddeeff";
const ID_A: &str = "02005e10a1c4";
const ID_B: &str = "02005e10a1c5";
const LIMIT: usize = 1_572_864;

type Hook = Box<dyn Fn() + Send>;

struct Cfg {
    device_id: String,
    build_id: String,
    /// Added to the status, if not null.
    chip: Value,
    token: &'static str,
    /// Signs the reply with this; `None` leaves it unsigned.
    sign: Option<&'static str>,
    /// Instead of 200 and the status.
    reply: Option<(u16, String)>,
    /// Runs while a status request is being answered.
    hook: Option<Hook>,
}

#[derive(Clone)]
struct Wire(Arc<Mutex<Cfg>>);

impl Respond for Wire {
    fn respond(&self, req: &wiremock::Request) -> ResponseTemplate {
        let c = self.0.lock().unwrap();
        let h = |n: &str| req.headers.get(n).map(|v| v.to_str().unwrap().to_string()).unwrap_or_default();
        let (nonce, cnonce, auth) = (h("x-sw-nonce"), h("x-sw-cnonce"), h("x-sw-auth"));
        let sha = sha256_hex(&req.body);
        let t = Token::parse(c.token).unwrap();
        let want = request_mac(&t, req.method.as_str(), req.url.path(), &nonce, &cnonce, req.body.len(), &sha);
        if want != auth {
            return ResponseTemplate::new(401).set_body_string(r#"{"error":"unauthorized"}"#);
        }
        let mut ok = if req.method.as_str() == "POST" {
            json!({"build_id": "02".repeat(32)})
        } else {
            if let Some(f) = &c.hook {
                f();
            }
            json!({"device_id": c.device_id, "version": "0.1.0", "build_id": c.build_id, "git": "abc1234", "slot": "ota_0",
                "state": "confirmed", "trial_remaining_s": 0, "dry_run_ok": true, "update": {"build_id": "", "result": "none"},
                "uptime_s": 1, "reset_reason": "poweron", "rssi": -61, "heap_free": 100000})
        };
        if !c.chip.is_null() && req.method.as_str() == "GET" {
            ok["chip"] = c.chip.clone();
        }
        let (code, body) = c.reply.clone().unwrap_or((200, ok.to_string()));
        let r = ResponseTemplate::new(code).set_body_string(body.clone());
        match c.sign {
            Some(t) => r.insert_header("X-SW-Auth", response_mac(&Token::parse(t).unwrap(), &nonce, &auth, code, body.as_bytes()).as_str()),
            None => r,
        }
    }
}

/// A device with TOKEN.
struct Dev {
    server: MockServer,
    cfg: Wire,
}

impl Dev {
    async fn new(device_id: &str) -> Dev {
        let cfg = Wire(Arc::new(Mutex::new(Cfg {
            device_id: device_id.into(),
            build_id: "01".repeat(32),
            chip: Value::Null,
            token: TOKEN,
            sign: Some(TOKEN),
            reply: None,
            hook: None,
        })));
        let server = MockServer::start().await;
        let nonce = ResponseTemplate::new(200).set_body_string(format!(r#"{{"nonce":"{NONCE}"}}"#));
        Mock::given(method("GET")).and(path("/api/v1/nonce")).respond_with(nonce).mount(&server).await;
        Mock::given(method("GET")).and(path("/api/v1/status")).respond_with(cfg.clone()).mount(&server).await;
        Mock::given(method("POST")).and(path("/api/v1/firmware")).respond_with(cfg.clone()).mount(&server).await;
        Dev { server, cfg }
    }

    fn addr(&self) -> String {
        self.server.address().to_string()
    }

    fn set(&self, f: impl FnOnce(&mut Cfg)) {
        f(&mut self.cfg.0.lock().unwrap());
    }

    async fn contacts(&self) -> usize {
        self.server.received_requests().await.unwrap().len()
    }
}

/// An address where every connection is closed at once.
async fn offline() -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        loop {
            drop(l.accept().await);
        }
    });
    addr
}

fn checked(r: Res) -> Res {
    for t in [TOKEN, OTHER] {
        assert!(!r.body.contains(&t[4..]), "a token is in the response: {}", r.body);
    }
    r
}

/// Pins as the poller does, for the address and token the row has.
fn pin(s: &Store, id: i64, device_id: &str) {
    let r = s.device(id).unwrap().unwrap();
    s.pin_device_id(id, device_id, &r.address, &r.token).unwrap();
}

struct D {
    f: Fx,
    admin: String,
}

impl D {
    async fn new() -> D {
        let f = fx();
        let admin = setup(&f).await;
        D { f, admin }
    }

    async fn call(&self, method: &str, uri: &str, body: Value) -> Res {
        checked(send(&self.f.app, method, uri, Some(body), Some(&self.admin), true).await)
    }

    async fn read(&self, uri: &str) -> Value {
        let r = checked(send(&self.f.app, "GET", uri, None, Some(&self.admin), false).await);
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        serde_json::from_str(&r.body).unwrap()
    }

    async fn add(&self, address: &str) -> Res {
        self.call("POST", "/api/devices", json!({"name": "Shed", "address": address, "token": TOKEN})).await
    }

    /// A row put straight into the store.
    fn row(&self, address: &str, device_id: Option<&str>) -> i64 {
        self.f.store.add_device("Shed", address, TOKEN, device_id, 1).unwrap()
    }

    fn pinned(&self, id: i64) -> Option<String> {
        self.f.store.device(id).unwrap().unwrap().device_id
    }

    fn rows(&self) -> usize {
        self.f.store.devices().unwrap().len()
    }

    /// Everything stored about a device.
    fn saved(&self, id: i64) -> String {
        let r = self.f.store.device(id).unwrap().unwrap();
        format!("{r:?} {}", r.token)
    }

    async fn changed(&self) -> bool {
        self.f.state.devices.take_changed().await
    }

    async fn upload(&self, bytes: Vec<u8>) -> Res {
        upload(&self.f, Some(&self.admin), Some("application/octet-stream"), Some("1"), Body::from(bytes)).await
    }

    /// Waits until the running manager has seen the device.
    async fn seen(&self, id: i64) {
        for _ in 0..100 {
            let v = self.read("/api/devices").await;
            if v["devices"].as_array().unwrap().iter().any(|x| x["id"] == id && x["online"] == true) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("never seen");
    }

    fn run_manager(&self) -> watch::Sender<bool> {
        let (tx, rx) = watch::channel(false);
        tokio::spawn(self.f.state.devices.clone().run(rx));
        tx
    }
}

async fn upload(f: &Fx, cookie: Option<&str>, ctype: Option<&str>, mark: Option<&str>, body: Body) -> Res {
    raw(f, "POST", "/api/firmware", cookie, ctype, mark, body).await
}

async fn raw(f: &Fx, method: &str, uri: &str, cookie: Option<&str>, ctype: Option<&str>, mark: Option<&str>, body: Body) -> Res {
    let mut b = Request::builder().method(method).uri(uri);
    for (k, v) in [("cookie", cookie), ("content-type", ctype), ("x-shedwatch", mark)] {
        if let Some(v) = v {
            b = b.header(k, v);
        }
    }
    let res = f.app.clone().oneshot(b.body(body).unwrap()).await.unwrap();
    let status = res.status();
    let body = String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    checked(Res { status, body, cookie: None })
}

fn image_of(seed: u8, len: usize) -> Vec<u8> {
    let mut b = vec![0u8; len];
    b[0] = 0xE9;
    b[32..36].copy_from_slice(&0xABCD_5432u32.to_le_bytes());
    b[48..53].copy_from_slice(b"0.1.0");
    b[80..95].copy_from_slice(b"shedwatch-esp32");
    b[176..208].fill(seed);
    b
}

fn image(seed: u8) -> Vec<u8> {
    image_of(seed, 300)
}

fn build(seed: u8) -> String {
    format!("{seed:02x}").repeat(32)
}

fn is(r: &Res, status: u16, error: &str) {
    assert_eq!((r.status.as_u16(), error_of(r).as_str()), (status, error), "{}", r.body);
}

const UNREACHABLE: &str = "the device could not be reached";
const PENDING: &str = "an update is in progress on this device; try again when it has finished";
const DIFFERENT: &str = "a different device answers at this address; to replace a board, remove this device and add the new one";
const DUPLICATE: &str = "this device has already been added";

// ---- Adding ----

#[tokio::test]
async fn add_tests_pins_and_lists() {
    let (d, dev) = (D::new().await, Dev::new(ID_A).await);
    let r = d.call("POST", "/api/devices", json!({"name": "  Shed ", "address": dev.addr(), "token": TOKEN})).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let id = d.f.store.devices().unwrap()[0].id;
    assert_eq!(serde_json::from_str::<Value>(&r.body).unwrap(), json!({"id": id}));
    let row = d.f.store.device(id).unwrap().unwrap();
    assert_eq!((row.name.as_str(), row.token.as_str()), ("Shed", TOKEN));
    assert_eq!(row.device_id.as_deref(), Some(ID_A));
    assert!(row.created_ms > 1_000_000_000_000);
    assert!(d.changed().await);
    assert_eq!(
        d.read("/api/devices").await,
        json!({"devices": [{"id": id, "name": "Shed", "address": dev.addr(), "device_id": ID_A, "online": false,
            "last_seen_ms": null, "error": null, "status": null, "update_state": "idle", "pending_build": null, "last_result": null}]})
    );
}

type Break = fn(&mut Cfg);

/// What a device can do wrong, and the fixed text for each.
fn faults() -> Vec<(Break, &'static str)> {
    vec![
        (|c| c.token = OTHER, "the device did not accept the token"),
        (|c| c.sign = Some(OTHER), "the reply was not signed by the device"),
        (|c| c.sign = None, "the reply was not signed by the device"),
        (|c| c.reply = Some((200, "{}".into())), "the device sent an unusable reply"),
        (|c| c.reply = Some((500, r#"{"error":"raw_text"}"#.into())), "the device refused the request"),
        (|c| c.device_id = "02005E10A1C4".into(), "the device sent an unusable reply"),
        (|c| c.device_id = "<b>raw</b>".into(), "the device sent an unusable reply"),
    ]
}

#[tokio::test]
async fn add_refuses_every_fault_even_with_save_offline() {
    let d = D::new().await;
    for (break_it, text) in faults() {
        let dev = Dev::new(ID_A).await;
        dev.set(break_it);
        for offline in [false, true] {
            let body = json!({"name": "Shed", "address": dev.addr(), "token": TOKEN, "save_offline": offline});
            is(&d.call("POST", "/api/devices", body).await, 502, text);
        }
    }
    assert_eq!(d.rows(), 0);
    assert!(!d.changed().await);
}

#[tokio::test]
async fn add_offline_only_when_asked() {
    let d = D::new().await;
    let addr = offline().await;
    let body = |v: Value| json!({"name": "Shed", "address": addr, "token": TOKEN, "save_offline": v});
    is(&d.add(&addr).await, 502, UNREACHABLE);
    is(&d.call("POST", "/api/devices", body(json!(false))).await, 502, UNREACHABLE);
    assert_eq!(d.rows(), 0);
    assert!(!d.changed().await);
    let r = d.call("POST", "/api/devices", body(json!(true))).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    assert_eq!(d.pinned(d.f.store.devices().unwrap()[0].id), None);
    assert!(d.changed().await);
}

#[tokio::test]
async fn add_refuses_a_board_already_pinned() {
    let (d, dev) = (D::new().await, Dev::new(ID_A).await);
    d.row("10.0.0.5", Some(ID_A));
    is(&d.add(&dev.addr()).await, 409, DUPLICATE);
    let body = json!({"name": "Shed", "address": dev.addr(), "token": TOKEN, "save_offline": true});
    is(&d.call("POST", "/api/devices", body).await, 409, DUPLICATE);
    assert_eq!(d.rows(), 1);
    assert!(!d.changed().await);
}

/// The check and the insert are one step.
#[tokio::test]
async fn add_sees_a_pin_made_during_the_test() {
    let (d, dev) = (D::new().await, Dev::new(ID_A).await);
    let store = d.f.store.clone();
    dev.set(|c| c.hook = Some(Box::new(move || drop(store.add_device("X", "x", OTHER, Some(ID_A), 1)))));
    is(&d.add(&dev.addr()).await, 409, DUPLICATE);
    assert_eq!(d.rows(), 1);
}

#[tokio::test]
async fn fields_are_validated_on_add_and_edit() {
    let (d, dev) = (D::new().await, Dev::new(ID_A).await);
    let id = d.row(&dev.addr(), Some(ID_A));
    let before = d.saved(id);
    let name = "name must be 1 to 40 characters, without control characters";
    let address = "address must be a host name or IP address, with an optional port (no http:// or path)";
    let token = "token must be sw1_ followed by 64 lowercase hex digits";
    let long = "a".repeat(41);
    let wide = "é".repeat(41);
    let upper = TOKEN.to_uppercase();
    let padded = format!(" {TOKEN}");
    let cases: Vec<(&str, &str, &str, &str)> = vec![
        ("", "10.0.0.5", TOKEN, name),
        ("   ", "10.0.0.5", TOKEN, name),
        (&long, "10.0.0.5", TOKEN, name),
        (&wide, "10.0.0.5", TOKEN, name),
        ("a\nb", "10.0.0.5", TOKEN, name),
        ("a\u{0}b", "10.0.0.5", TOKEN, name),
        ("a\u{85}b", "10.0.0.5", TOKEN, name),
        ("Shed", "", TOKEN, address),
        ("Shed", "http://10.0.0.5", TOKEN, address),
        ("Shed", "10.0.0.5/x", TOKEN, address),
        ("Shed", "u:p@10.0.0.5", TOKEN, address),
        ("Shed", TOKEN, TOKEN, address),
        ("Shed", "10.0.0.5", "", token),
        ("Shed", "10.0.0.5", "sw1_00", token),
        ("Shed", "10.0.0.5", &upper, token),
        ("Shed", "10.0.0.5", &padded, token),
    ];
    for (n, a, t, want) in cases {
        for (m, uri) in [("POST", "/api/devices".to_string()), ("PUT", format!("/api/devices/{id}"))] {
            let r = d.call(m, &uri, json!({"name": n, "address": a, "token": t, "save_offline": true})).await;
            is(&r, 400, want);
        }
    }
    assert_eq!((d.rows(), d.saved(id)), (1, before));
    // 40 characters (80 bytes) after trimming are fine.
    let wide = format!("  {}\t", "é".repeat(40));
    let r = d.call("PUT", &format!("/api/devices/{id}"), json!({"name": wide, "address": dev.addr()})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(d.f.store.device(id).unwrap().unwrap().name, "é".repeat(40));
}

#[tokio::test]
async fn bad_json_is_400_and_never_echoed() {
    let d = D::new().await;
    let id = d.row("10.0.0.5", None);
    let bodies = [
        json!({"name": "Shed", "address": "10.0.0.5", "token": [TOKEN]}),
        json!({"name": "Shed", "address": "10.0.0.5", "token": {TOKEN: 1}}),
        json!({"name": "Shed", "address": "10.0.0.5", "token": TOKEN, "save_offline": TOKEN}),
        json!({"name": {TOKEN: 1}, "address": "10.0.0.5"}),
        json!([TOKEN]),
        json!(TOKEN),
        json!({"token": TOKEN}),
    ];
    for b in bodies {
        is(&d.call("POST", "/api/devices", b.clone()).await, 400, "invalid request body");
        is(&d.call("PUT", &format!("/api/devices/{id}"), b.clone()).await, 400, "invalid request body");
        let r = d.call("POST", &format!("/api/devices/{id}/update"), b).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    }
    for text in [format!("{{\"token\":\"{TOKEN}\""), TOKEN.to_string(), String::new()] {
        let r = raw(&d.f, "POST", "/api/devices", Some(&d.admin), Some("application/json"), Some("1"), Body::from(text)).await;
        is(&r, 400, "invalid request body");
    }
}

// ---- Editing ----

#[tokio::test]
async fn a_name_only_edit_contacts_nobody() {
    let (d, dev) = (D::new().await, Dev::new(ID_B).await);
    let id = d.row(&dev.addr(), Some(ID_A));
    let uri = format!("/api/devices/{id}");
    for body in [
        json!({"name": "One", "address": dev.addr()}),
        json!({"name": "Two", "address": dev.addr(), "token": null}),
        json!({"name": "Three", "address": dev.addr(), "token": TOKEN}), // the stored one
    ] {
        let r = d.call("PUT", &uri, body.clone()).await;
        assert_eq!((r.status, r.body.as_str()), (StatusCode::OK, r#"{"ok":true}"#));
        let row = d.f.store.device(id).unwrap().unwrap();
        assert_eq!((row.name.as_str(), row.token.as_str()), (body["name"].as_str().unwrap(), TOKEN));
        assert!(d.changed().await);
    }
    assert_eq!(dev.contacts().await, 0);
    assert_eq!(d.pinned(id).as_deref(), Some(ID_A));
}

#[tokio::test]
async fn a_new_address_is_tested_with_the_stored_token_and_pinned() {
    let (d, dev) = (D::new().await, Dev::new(ID_A).await);
    let id = d.row("10.0.0.5", None);
    let r = d.call("PUT", &format!("/api/devices/{id}"), json!({"name": "Shed", "address": dev.addr()})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(dev.contacts().await > 0);
    let row = d.f.store.device(id).unwrap().unwrap();
    assert_eq!((row.address, row.token.as_str()), (dev.addr(), TOKEN));
    assert_eq!(row.device_id.as_deref(), Some(ID_A));
    assert!(d.changed().await);
}

#[tokio::test]
async fn a_new_token_is_tested_and_saved() {
    let (d, dev) = (D::new().await, Dev::new(ID_A).await);
    let id = d.row(&dev.addr(), Some(ID_A));
    let body = json!({"name": "Shed", "address": dev.addr(), "token": OTHER});
    let before = d.saved(id);
    let uri = format!("/api/devices/{id}");
    is(&d.call("PUT", &uri, body.clone()).await, 502, "the device did not accept the token");
    assert_eq!(d.saved(id), before);
    dev.set(|c| (c.token, c.sign) = (OTHER, Some(OTHER)));
    let r = d.call("PUT", &uri, body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(d.f.store.device(id).unwrap().unwrap().token, OTHER);
    assert_eq!(d.pinned(id).as_deref(), Some(ID_A));
}

#[tokio::test]
async fn edit_refuses_every_fault_even_with_save_offline() {
    let d = D::new().await;
    let id = d.row("10.0.0.5", None);
    let before = d.saved(id);
    for (break_it, text) in faults() {
        let dev = Dev::new(ID_A).await;
        dev.set(break_it);
        for offline in [false, true] {
            let body = json!({"name": "New", "address": dev.addr(), "save_offline": offline});
            is(&d.call("PUT", &format!("/api/devices/{id}"), body).await, 502, text);
        }
    }
    assert_eq!(d.saved(id), before);
    assert!(!d.changed().await);
}

#[tokio::test]
async fn edit_offline_only_when_asked_and_keeps_the_pin() {
    let d = D::new().await;
    let id = d.row("10.0.0.5", Some(ID_A));
    let (addr, uri) = (offline().await, format!("/api/devices/{id}"));
    let before = d.saved(id);
    is(&d.call("PUT", &uri, json!({"name": "New", "address": addr})).await, 502, UNREACHABLE);
    assert_eq!(d.saved(id), before);
    let r = d.call("PUT", &uri, json!({"name": "New", "address": addr, "token": OTHER, "save_offline": true})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let row = d.f.store.device(id).unwrap().unwrap();
    assert_eq!((row.address, row.token.as_str(), row.device_id.as_deref()), (addr, OTHER, Some(ID_A)));
    assert!(d.changed().await);
}

#[tokio::test]
async fn edit_never_moves_a_pin() {
    let (d, dev) = (D::new().await, Dev::new(ID_B).await);
    let id = d.row("10.0.0.5", Some(ID_A));
    let before = d.saved(id);
    let body = json!({"name": "New", "address": dev.addr(), "save_offline": true});
    is(&d.call("PUT", &format!("/api/devices/{id}"), body).await, 409, DIFFERENT);
    assert_eq!(d.saved(id), before);
    assert!(!d.changed().await);
}

#[tokio::test]
async fn edit_refuses_a_board_pinned_to_another_row() {
    let (d, dev) = (D::new().await, Dev::new(ID_B).await);
    d.row("10.0.0.9", Some(ID_B));
    let id = d.row("10.0.0.5", None);
    let before = d.saved(id);
    let body = json!({"name": "New", "address": dev.addr(), "save_offline": true});
    is(&d.call("PUT", &format!("/api/devices/{id}"), body).await, 409, DUPLICATE);
    assert_eq!(d.saved(id), before);
    assert!(!d.changed().await);
}

/// What changes while the device is being tested is noticed by the write.
#[tokio::test]
async fn edit_sees_what_changed_during_the_test() {
    type Change = fn(&Store, i64);
    let cases: [(Change, u16, &str); 4] = [
        (|s, id| pin(s, id, ID_B), 409, DIFFERENT),
        (|s, _| drop(s.add_device("X", "x", OTHER, Some(ID_A), 1)), 409, DUPLICATE),
        (|s, id| drop(s.begin_update(id, &build(2), 1)), 409, PENDING),
        (|s, id| drop(s.delete_device(id)), 404, "no such device"),
    ];
    for (change, status, text) in cases {
        let (d, dev) = (D::new().await, Dev::new(ID_A).await);
        let id = d.row("10.0.0.5", None);
        let store = d.f.store.clone();
        dev.set(|c| c.hook = Some(Box::new(move || change(&store, id))));
        let r = d.call("PUT", &format!("/api/devices/{id}"), json!({"name": "New", "address": dev.addr()})).await;
        is(&r, status, text);
        if let Some(row) = d.f.store.device(id).unwrap() {
            assert_eq!((row.name.as_str(), row.address.as_str()), ("Shed", "10.0.0.5"));
        }
        assert!(!d.changed().await);
    }
}

#[tokio::test]
async fn edit_and_remove_are_409_during_an_update() {
    let (d, dev) = (D::new().await, Dev::new(ID_A).await);
    let id = d.row("10.0.0.5", Some(ID_A));
    assert!(d.f.store.begin_update(id, &build(2), 1).unwrap());
    let (before, uri) = (d.saved(id), format!("/api/devices/{id}"));
    is(&d.call("PUT", &uri, json!({"name": "New", "address": "10.0.0.5"})).await, 409, PENDING);
    is(&d.call("PUT", &uri, json!({"name": "New", "address": dev.addr(), "save_offline": true})).await, 409, PENDING);
    is(&d.call("DELETE", &uri, json!({})).await, 409, PENDING);
    assert_eq!(dev.contacts().await, 0, "not even tested");
    assert_eq!(d.saved(id), before);
    assert!(!d.changed().await);
}

#[tokio::test]
async fn remove_and_unknown_devices() {
    let d = D::new().await;
    let id = d.row("10.0.0.5", None);
    let uri = format!("/api/devices/{id}");
    let r = d.call("DELETE", &uri, json!({})).await;
    assert_eq!((r.status, r.body.as_str()), (StatusCode::OK, r#"{"ok":true}"#));
    assert_eq!(d.rows(), 0);
    assert!(d.changed().await);
    is(&d.call("DELETE", &uri, json!({})).await, 404, "no such device");
    is(&d.call("PUT", &uri, json!({"name": "N", "address": "10.0.0.5"})).await, 404, "no such device");
    is(&d.call("POST", &format!("{uri}/update"), json!({"build_id": build(2)})).await, 404, "no such device");
    assert!(!d.changed().await);
    for bad in ["abc", "1x", "99999999999999999999", "1.5"] {
        let uri = format!("/api/devices/{bad}");
        is(&d.call("DELETE", &uri, json!({})).await, 400, "invalid device id");
        is(&d.call("PUT", &uri, json!({"name": "N", "address": "10.0.0.5"})).await, 400, "invalid device id");
        is(&d.call("POST", &format!("{uri}/update"), json!({"build_id": build(2)})).await, 400, "invalid device id");
    }
}

/// A running manager picks an added device up without a restart.
#[tokio::test]
async fn the_manager_hears_of_an_added_device() {
    let (d, dev) = (D::new().await, Dev::new(ID_A).await);
    let _stop = d.run_manager();
    assert_eq!(d.add(&dev.addr()).await.status, StatusCode::CREATED);
    let mut v = json!(null);
    for _ in 0..100 {
        v = d.read("/api/devices").await["devices"][0].clone();
        if v["online"] == true {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(v["status"]["rssi"], -61, "{v}");
    assert_eq!(v["status"]["state"], "confirmed");
}

// ---- Updates ----

#[tokio::test]
async fn update_is_accepted_and_uploads() {
    let (d, dev) = (D::new().await, Dev::new(ID_A).await);
    let _stop = d.run_manager();
    assert_eq!(d.upload(image(2)).await.status, StatusCode::CREATED);
    assert_eq!(d.upload(image(1)).await.status, StatusCode::CREATED);
    assert_eq!(d.add(&dev.addr()).await.status, StatusCode::CREATED);
    let id = d.f.store.devices().unwrap()[0].id;
    let uri = format!("/api/devices/{id}/update");
    d.seen(id).await;
    is(&d.call("POST", &uri, json!({"build_id": build(1)})).await, 409, "the device already runs this build");
    let r = d.call("POST", &uri, json!({"build_id": build(2)})).await;
    assert_eq!((r.status, r.body.as_str()), (StatusCode::ACCEPTED, r#"{"ok":true}"#));
    let pending = d.f.store.device(id).unwrap().unwrap().pending_build;
    assert_eq!(pending, Some(build(2)));
    is(&d.call("POST", &uri, json!({"build_id": build(2)})).await, 409, "the device is busy; try again shortly");
    is(&d.call("DELETE", &format!("/api/firmware/{}", build(2)), json!({})).await, 409, "this firmware is being installed on a device");
}

#[tokio::test]
async fn update_refusals() {
    let (d, dev) = (D::new().await, Dev::new(ID_A).await);
    let id = d.row(&dev.addr(), Some(ID_A));
    let uri = format!("/api/devices/{id}/update");
    for bad in ["", "02", &"0G".repeat(32), &"AB".repeat(32), &"0".repeat(65)] {
        is(&d.call("POST", &uri, json!({"build_id": bad})).await, 400, "build_id must be 64 lowercase hex digits");
    }
    is(&d.call("POST", &uri, json!({"build_id": build(2)})).await, 404, "no such firmware");
    d.upload(image(2)).await;
    // No task runs for it yet.
    is(&d.call("POST", &uri, json!({"build_id": build(2)})).await, 502, UNREACHABLE);
    let _stop = d.run_manager();
    d.seen(id).await;
    dev.set(|c| c.device_id = ID_B.into());
    is(&d.call("POST", &uri, json!({"build_id": build(2)})).await, 502, "a different device answers at this address");
    assert_eq!(d.f.store.device(id).unwrap().unwrap().pending_build, None);
}

#[tokio::test]
async fn firmware_for_another_chip_is_refused_and_both_lists_show_the_chip() {
    let (d, dev) = (D::new().await, Dev::new(ID_A).await);
    dev.set(|c| c.chip = "esp32s3".into());
    let mut s3 = image(3);
    s3[12] = 9;
    d.upload(image(2)).await;
    d.upload(s3).await;
    let id = d.row(&dev.addr(), Some(ID_A));
    let _stop = d.run_manager();
    d.seen(id).await;
    assert_eq!(d.read("/api/devices").await["devices"][0]["status"]["chip"], "esp32s3");
    let listed = d.read("/api/firmware").await;
    let mut chips: Vec<_> = listed["firmware"].as_array().unwrap().iter().map(|f| (&f["build_id"], &f["chip"])).collect();
    chips.sort_by_key(|c| c.0.as_str());
    assert_eq!(chips, [(&json!(build(2)), &json!("esp32")), (&json!(build(3)), &json!("esp32s3"))]);
    let n = dev.contacts().await;
    let uri = format!("/api/devices/{id}/update");
    is(&d.call("POST", &uri, json!({"build_id": build(2)})).await, 409, "this firmware is for a different chip");
    assert_eq!(dev.contacts().await, n);
    assert_eq!(d.f.store.device(id).unwrap().unwrap().pending_build, None);

    let (d, dev) = (D::new().await, Dev::new(ID_A).await);
    dev.set(|c| c.chip = "<b>raw</b>".into());
    d.upload(image(2)).await;
    let id = d.row(&dev.addr(), Some(ID_A));
    let _stop = d.run_manager();
    d.seen(id).await;
    assert_eq!(d.read("/api/devices").await["devices"][0]["status"]["chip"], "", "not echoed");
    let uri = format!("/api/devices/{id}/update");
    is(&d.call("POST", &uri, json!({"build_id": build(2)})).await, 409, "the device's chip isn't known yet");
}

// ---- Firmware ----

#[tokio::test]
async fn firmware_upload_list_and_delete() {
    let d = D::new().await;
    assert_eq!(d.read("/api/firmware").await, json!({"firmware": []}));
    let r = d.upload(image(2)).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let v: Value = serde_json::from_str(&r.body).unwrap();
    let at = v["uploaded_ms"].as_i64().unwrap();
    assert!(at > 1_000_000_000_000);
    assert_eq!(v, json!({"build_id": build(2), "version": "0.1.0", "chip": "esp32", "size": 300, "uploaded_ms": at}));
    let listed = d.read("/api/firmware").await;
    assert_eq!(listed["firmware"][0]["build_id"], build(2));
    assert_eq!(listed["firmware"][0].as_object().unwrap().len(), 5);
    let uri = format!("/api/firmware/{}", build(2));
    let id = d.row("10.0.0.5", None);
    d.f.store.begin_update(id, &build(2), 1).unwrap();
    is(&d.call("DELETE", &uri, json!({})).await, 409, "this firmware is being installed on a device");
    d.f.store.finish_update(id, "failed", "x").unwrap();
    let r = d.call("DELETE", &uri, json!({})).await;
    assert_eq!((r.status, r.body.as_str()), (StatusCode::OK, r#"{"ok":true}"#));
    is(&d.call("DELETE", &uri, json!({})).await, 404, "no such firmware");
    for bad in ["x".to_string(), build(0xab).to_uppercase(), "0".repeat(63), format!("..%2F{}", build(2))] {
        is(&d.call("DELETE", &format!("/api/firmware/{bad}"), json!({})).await, 400, "build_id must be 64 lowercase hex digits");
    }
}

#[tokio::test]
async fn firmware_size_limit_is_exact() {
    let d = D::new().await;
    let r = d.upload(image_of(2, LIMIT)).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    is(&d.upload(image_of(3, LIMIT + 1)).await, 413, "the file is larger than one firmware slot");
    let chunks = vec![Ok::<_, Infallible>(Bytes::from(image_of(3, LIMIT))), Ok(Bytes::from_static(b"x"))];
    let body = Body::from_stream(tokio_stream::iter(chunks));
    let r = upload(&d.f, Some(&d.admin), Some("application/octet-stream"), Some("1"), body).await;
    is(&r, 413, "the file is larger than one firmware slot");
    assert_eq!(d.read("/api/firmware").await["firmware"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn a_broken_upload_is_400_and_stores_nothing() {
    let d = D::new().await;
    let chunks = vec![Ok(Bytes::from(image(2))), Err(std::io::Error::other("gone"))];
    let body = Body::from_stream(tokio_stream::iter(chunks));
    let r = upload(&d.f, Some(&d.admin), Some("application/octet-stream"), Some("1"), body).await;
    is(&r, 400, "the request body could not be read");
    assert_eq!(d.read("/api/firmware").await, json!({"firmware": []}));
}

#[tokio::test]
async fn json_routes_keep_the_default_limit() {
    let d = D::new().await;
    let id = d.row("10.0.0.5", None);
    for (m, uri, small) in [
        ("POST", "/api/devices".to_string(), 400),
        ("PUT", format!("/api/devices/{id}"), 400),
        ("POST", format!("/api/devices/{id}/update"), 400),
    ] {
        for (len, want) in [(2 * 1024 * 1024, small), (2 * 1024 * 1024 + 1, 413)] {
            let mut b = vec![b' '; len];
            b[0] = b'{';
            let r = raw(&d.f, m, &uri, Some(&d.admin), Some("application/json"), Some("1"), Body::from(b)).await;
            assert_eq!(r.status.as_u16(), want, "{m} {uri} {len}");
            let text = if want == 413 { "the request is too large" } else { "invalid request body" };
            assert_eq!(error_of(&r), text);
        }
    }
}

/// (method, path, content type) of each write that reads a body.
const BODIES: [(&str, &str, &str); 4] = [
    ("POST", "/api/devices", "application/json"),
    ("PUT", "/api/devices/1", "application/json"),
    ("POST", "/api/devices/1/update", "application/json"),
    ("POST", "/api/firmware", "application/octet-stream"),
];

#[tokio::test]
async fn refusals_come_before_the_body() {
    let f = fx();
    let (admin, user) = locked(&f).await;
    let cases: [(Option<&str>, bool, Option<&str>, u16); 5] = [
        (Some(&user), true, Some("1"), 403),
        (None, true, Some("1"), 401),
        (Some(&admin), false, Some("1"), 403),
        (Some(&admin), true, None, 403),
        (Some(&admin), true, Some("0"), 403),
    ];
    for (m, uri, ctype) in BODIES {
        for (cookie, typed, mark, want) in cases {
            let ctype = typed.then_some(ctype);
            let endless = Body::from_stream(tokio_stream::pending::<Result<Bytes, Infallible>>());
            let r = tokio::time::timeout(Duration::from_secs(5), raw(&f, m, uri, cookie, ctype, mark, endless)).await;
            assert_eq!(r.expect("waited for the body").status.as_u16(), want, "{m} {uri}");
            let big = Body::from(vec![0u8; 3 * 1024 * 1024]);
            assert_eq!(raw(&f, m, uri, cookie, ctype, mark, big).await.status.as_u16(), want, "{m} {uri} oversize");
        }
    }
}

#[tokio::test]
async fn every_write_needs_both_guards() {
    let d = D::new().await;
    let id = d.row("10.0.0.5", None);
    d.upload(image(2)).await;
    let before = d.saved(id);
    let json = "application/json";
    let octet = "application/octet-stream";
    let writes = [
        ("POST", "/api/devices".to_string(), json, octet),
        ("PUT", format!("/api/devices/{id}"), json, octet),
        ("DELETE", format!("/api/devices/{id}"), json, octet),
        ("POST", format!("/api/devices/{id}/update"), json, octet),
        ("POST", "/api/firmware".to_string(), octet, json),
        ("DELETE", format!("/api/firmware/{}", build(2)), json, octet),
    ];
    for (m, uri, right, wrong) in writes {
        for (ctype, mark) in [(Some(right), None), (Some(right), Some("0")), (None, Some("1")), (Some(wrong), Some("1")), (Some("text/plain"), Some("1"))] {
            let r = raw(&d.f, m, &uri, Some(&d.admin), ctype, mark, Body::from(image(3))).await;
            assert_eq!((r.status.as_u16(), error_of(&r).as_str()), (403, "forbidden"), "{m} {uri} {ctype:?} {mark:?}");
        }
    }
    assert_eq!(d.saved(id), before);
    assert_eq!(d.read("/api/firmware").await["firmware"].as_array().unwrap().len(), 1);
}

/// Parameters are allowed and case matters, as for JSON.
#[tokio::test]
async fn upload_content_type_matches_as_json_does() {
    let d = D::new().await;
    for (ctype, want) in [("application/octet-stream; x=y", 201), ("Application/Octet-Stream", 403)] {
        let r = upload(&d.f, Some(&d.admin), Some(ctype), Some("1"), Body::from(image(2))).await;
        assert_eq!(r.status.as_u16(), want, "{ctype}");
    }
}

#[tokio::test]
async fn invalid_images_are_422_with_the_reason() {
    let d = D::new().await;
    let mut c3 = image(2);
    c3[12] = 5;
    let mut other = image(2);
    other[80] = b'x';
    for (bytes, text) in [
        (Vec::new(), "the file is not an ESP32 firmware image"),
        (b"hello".to_vec(), "the file is not an ESP32 firmware image"),
        (c3, "the image is not for an ESP32 or ESP32-S3"),
        (other, "the image is not Shedwatch ESP32 firmware"),
    ] {
        is(&d.upload(bytes).await, 422, text);
    }
    assert_eq!(d.read("/api/firmware").await, json!({"firmware": []}));
}

#[tokio::test]
async fn a_build_being_installed_is_not_replaced() {
    let d = D::new().await;
    d.upload(image(2)).await;
    let id = d.row("10.0.0.5", None);
    d.f.store.begin_update(id, &build(2), 1).unwrap();
    let mut variant = image(2);
    variant[250] = 1;
    let r = d.upload(variant).await;
    is(&r, 409, "this build is being installed on a device and can't be replaced by a different file");
    assert_eq!(d.upload(image(2)).await.status, StatusCode::CREATED, "identical bytes are fine");
}

#[tokio::test]
async fn firmware_folder_failures_are_500_without_details() {
    let d = D::new().await;
    std::fs::write(d.f._dir.path().join("firmware"), b"in the way").unwrap();
    is(&d.upload(image(2)).await, 500, "internal error");
    is(&d.call("DELETE", &format!("/api/firmware/{}", build(2)), json!({})).await, 500, "internal error");
    let r = send(&d.f.app, "GET", "/api/firmware", None, Some(&d.admin), false).await;
    is(&r, 500, "internal error");
}

#[tokio::test]
async fn reads_are_not_cached() {
    let d = D::new().await;
    for uri in ["/api/devices", "/api/firmware"] {
        let req = Request::get(uri).header("cookie", &d.admin).body(Body::empty()).unwrap();
        let res = d.f.app.clone().oneshot(req).await.unwrap();
        assert_eq!(res.headers().get("cache-control").unwrap(), "no-store", "{uri}");
    }
}

// ---- Secrecy ----

#[derive(Clone, Default)]
struct LogBuf(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for LogBuf {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Everything logged on the test's thread, at the most detailed level.
#[tokio::test]
async fn tokens_are_never_logged() {
    let (d, dev) = (D::new().await, Dev::new(ID_A).await);
    let log = LogBuf::default();
    let writer = log.clone();
    let sub = tracing_subscriber::fmt().with_max_level(tracing::Level::TRACE).with_writer(move || writer.clone()).finish();
    // With only one subscriber alive, tracing lets a thread that has none (another
    // test's) switch an event off for all; a second one prevents that.
    let _second = tracing::Dispatch::new(tracing_subscriber::fmt().with_writer(std::io::sink).finish());
    let _g = tracing::subscriber::set_default(sub);
    assert_eq!(d.add(&dev.addr()).await.status, StatusCode::CREATED);
    let id = d.f.store.devices().unwrap()[0].id;
    let uri = format!("/api/devices/{id}");
    d.call("PUT", &uri, json!({"name": "New", "address": dev.addr(), "token": OTHER})).await;
    d.call("PUT", &uri, json!({"name": "New", "address": dev.addr(), "token": [OTHER]})).await;
    d.call("PUT", &uri, json!({"name": "New", "address": "bad/", "token": OTHER})).await;
    let r = d.call("PUT", &uri, json!({"name": "New", "address": offline().await, "token": OTHER, "save_offline": true})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    d.call("DELETE", &uri, json!({})).await;
    let text = String::from_utf8_lossy(&log.0.lock().unwrap()).into_owned();
    for want in ["device added", "device edited", "device removed"] {
        assert!(text.contains(want), "{want} is missing from the log: {text}");
    }
    for t in [TOKEN, OTHER] {
        assert!(!text.contains(&t[4..]), "a token was logged");
    }
}

// ---- Offering to save offline ----

fn offers_offline(r: &Res) -> bool {
    r.body.contains("can_save_offline")
}

#[tokio::test]
async fn only_an_unreachable_device_may_be_saved_offline() {
    let d = D::new().await;
    let id = d.row("10.0.0.5", None);
    let gone = offline().await;
    for (m, uri) in [("POST", "/api/devices".to_string()), ("PUT", format!("/api/devices/{id}"))] {
        let call = |address: String, save: bool| {
            let body = json!({"name": "Shed", "address": address, "token": TOKEN, "save_offline": save});
            let (d, uri) = (&d, &uri);
            async move { d.call(m, uri, body).await }
        };
        let r = call(gone.clone(), false).await;
        assert_eq!(r.status, StatusCode::BAD_GATEWAY);
        assert_eq!(
            serde_json::from_str::<Value>(&r.body).unwrap(),
            json!({"error": UNREACHABLE, "can_save_offline": true}),
            "{m}"
        );
        for (break_it, text) in faults() {
            let dev = Dev::new(ID_A).await;
            dev.set(break_it);
            let r = call(dev.addr(), false).await;
            is(&r, 502, text);
            assert!(!offers_offline(&r), "{m} {}", r.body);
        }
        // Pinned to another row; and saved when asked.
        let dev = Dev::new(ID_B).await;
        let other = d.row("10.0.0.9", Some(ID_B));
        let r = call(dev.addr(), false).await;
        is(&r, 409, DUPLICATE);
        assert!(!offers_offline(&r), "{m} {}", r.body);
        assert!(d.f.store.delete_device(other).unwrap());
        let r = call(gone.clone(), true).await;
        assert!(r.status.is_success() && !offers_offline(&r), "{m} {}", r.body);
    }
    // This row's own pin.
    let pinned = d.row("10.0.0.6", Some(ID_A));
    let dev = Dev::new(ID_B).await;
    let r = d.call("PUT", &format!("/api/devices/{pinned}"), json!({"name": "Shed", "address": dev.addr()})).await;
    is(&r, 409, DIFFERENT);
    assert!(!offers_offline(&r), "{}", r.body);
    // The same text from a start isn't an offer.
    d.upload(image(2)).await;
    let r = d.call("POST", &format!("/api/devices/{pinned}/update"), json!({"build_id": build(2)})).await;
    is(&r, 502, UNREACHABLE);
    assert!(!offers_offline(&r), "{}", r.body);
}

// ---- Overlapping edits ----

const CHANGED: &str = "this device was changed meanwhile; reload and try again";

/// A new token or address saved while another edit is being tested.
#[tokio::test]
async fn edit_is_refused_if_what_was_tested_changed() {
    type Change = fn(&Store, i64);
    let cases: [Change; 2] = [
        |s, id| drop(s.edit_device(id, "Two", "10.0.0.5", Some(OTHER))),
        |s, id| drop(s.edit_device(id, "Two", "10.0.0.7", None)),
    ];
    for change in cases {
        for token in [None, Some(TOKEN)] {
            let (d, dev) = (D::new().await, Dev::new(ID_A).await);
            let id = d.row("10.0.0.5", None);
            let store = d.f.store.clone();
            dev.set(|c| c.hook = Some(Box::new(move || change(&store, id))));
            let r = d.call("PUT", &format!("/api/devices/{id}"), json!({"name": "One", "address": dev.addr(), "token": token})).await;
            is(&r, 409, CHANGED);
            assert!(!offers_offline(&r));
            let row = d.f.store.device(id).unwrap().unwrap();
            assert_eq!(row.name, "Two", "the first edit stands");
            assert_ne!(row.address, dev.addr());
            assert_eq!(row.device_id, None);
            assert!(!d.changed().await);
        }
    }
}

/// A PUT with `change` made between its read of the row and its write. The only
/// blocking thread is held while the PUT asks for its read. Once it is let go, a
/// later job ending means the read has ended, and the write is only asked for
/// when the PUT is polled again.
fn with_change_after_the_read(name: &str, address: &str, change: impl FnOnce(&Store, i64)) -> (Res, String) {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().max_blocking_threads(1).build().unwrap();
    rt.block_on(async {
        let d = D::new().await;
        let id = d.row("10.0.0.5", None);
        let uri = format!("/api/devices/{id}");
        let mut put = std::pin::pin!(d.call("PUT", &uri, json!({"name": name, "address": address})));
        let (release, held) = std::sync::mpsc::channel::<()>();
        tokio::task::spawn_blocking(move || held.recv());
        tokio::select! {
            biased;
            _ = &mut put => panic!("ended without waiting for the read"),
            _ = std::future::ready(()) => {}
        }
        release.send(()).unwrap();
        tokio::task::spawn_blocking(|| {}).await.unwrap();
        change(&d.f.store, id);
        let r = put.await;
        let row = d.f.store.device(id).unwrap().unwrap();
        (r, format!("{} {} {}", row.name, row.address, row.token))
    })
}

#[test]
fn a_name_only_edit_never_restores_an_old_address_or_token() {
    let (r, row) = with_change_after_the_read("One", "10.0.0.5", |s, id| drop(s.edit_device(id, "Two", "10.0.0.7", None)));
    is(&r, 409, CHANGED);
    assert_eq!(row, format!("Two 10.0.0.7 {TOKEN}"));
    let (r, row) = with_change_after_the_read("One", "10.0.0.5", |s, id| drop(s.edit_device(id, "Two", "10.0.0.5", Some(OTHER))));
    is(&r, 409, CHANGED);
    assert_eq!(row, format!("Two 10.0.0.5 {OTHER}"));
    // Another name, or a pin from the poller, is no conflict.
    let (r, row) = with_change_after_the_read("One", "10.0.0.5", |s, id| drop(s.edit_device(id, "Two", "10.0.0.5", None)));
    assert_eq!((r.status, row), (StatusCode::OK, format!("One 10.0.0.5 {TOKEN}")));
    let (r, _) = with_change_after_the_read("One", "10.0.0.5", |s, id| pin(s, id, ID_A));
    assert_eq!(r.status, StatusCode::OK);
    // Told apart from an update that began.
    let (r, _) = with_change_after_the_read("One", "10.0.0.5", |s, id| drop(s.begin_update(id, &build(2), 1)));
    is(&r, 409, PENDING);
}
