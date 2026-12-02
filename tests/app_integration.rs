use std::time::Duration;

use shedwatch::app;
use shedwatch::config::Config;

async fn get_json(addr: std::net::SocketAddr, path: &str) -> serde_json::Value {
    reqwest::get(format!("http://{addr}{path}"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

#[tokio::test]
async fn simulator_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = Config::default();
    cfg.serial.port = "simulate".into();
    cfg.poll.interval_ms = 100;
    cfg.poll.store_every_s = 1;
    cfg.storage.path = dir.path().join("test.db");
    cfg.http.bind = "127.0.0.1:0".into();

    let running = app::start(cfg).await.unwrap();
    let addr = running.addr();
    tokio::time::sleep(Duration::from_millis(2500)).await;

    let latest = get_json(addr, "/api/latest").await;
    assert!(latest["reading"]["battery_soc"].is_number(), "{latest}");

    let to = shedwatch::clock::now_ms() / 1000 + 10;
    let hist = get_json(addr, &format!("/api/history?from=0&to={to}")).await;
    assert!(!hist.as_array().unwrap().is_empty(), "{hist}");

    let db = dir.path().join("test.db");
    let max_ts = |to: i64| {
        shedwatch::store::Store::open(&db)
            .unwrap()
            .history(0, to, 1000)
            .unwrap()
            .iter()
            .map(|s| s.ts)
            .max()
    };
    let before = max_ts(to + 3600).expect("rows before shutdown");

    tokio::time::timeout(Duration::from_secs(10), running.shutdown())
        .await
        .expect("shutdown completes");

    // The final partial window is flushed on shutdown: a newer sample exists.
    let after = max_ts(to + 3600).unwrap();
    assert!(after > before, "flush stored a newer window: {before} -> {after}");
}

#[tokio::test]
async fn starts_with_missing_serial_port() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = Config::default();
    cfg.serial.port = "/nonexistent/ttyUSB9".into();
    cfg.poll.interval_ms = 100;
    cfg.storage.path = dir.path().join("test.db");
    cfg.http.bind = "127.0.0.1:0".into();

    let running = app::start(cfg).await.expect("app starts without the serial port");
    let addr = running.addr();
    tokio::time::sleep(Duration::from_millis(600)).await;

    let latest = get_json(addr, "/api/latest").await;
    assert_eq!(latest["comms"]["ok"], false, "{latest}");
    let err = latest["comms"]["last_error"].as_str().unwrap_or_default();
    assert!(err.contains("serial port"), "{latest}");

    tokio::time::timeout(Duration::from_secs(10), running.shutdown())
        .await
        .expect("shutdown completes");
}

#[tokio::test]
async fn settings_saved_in_the_app_apply_at_start() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("test.db");
    let store = shedwatch::store::Store::open(&db).unwrap();
    store.put_override("system", r#"{"name":"Cabin","battery":[{"kwh":5.0,"count":2}]}"#, 1).unwrap();
    // A broken saved section must not stop the start.
    store.put_override("alerts", r#"{"evening_check_at":"nope"}"#, 1).unwrap();
    drop(store);

    let mut cfg = Config::default();
    cfg.serial.port = "simulate".into();
    cfg.storage.path = db;
    cfg.http.bind = "127.0.0.1:0".into();
    let running = app::start(cfg).await.expect("starts");
    let info = get_json(running.addr(), "/api/info").await;
    assert_eq!(info["name"], "Cabin");
    assert_eq!(info["system"]["battery_kwh"], 10.0);
    tokio::time::timeout(Duration::from_secs(10), running.shutdown()).await.unwrap();
}

#[tokio::test]
async fn login_lockout_is_per_device() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("test.db");
    let store = shedwatch::store::Store::open(&db).unwrap();
    store.set_admin_hash_if_none(&shedwatch::auth::hash_password("rightpass1").unwrap()).unwrap();
    drop(store);
    let mut cfg = Config::default();
    cfg.serial.port = "simulate".into();
    cfg.storage.path = db;
    cfg.http.bind = "127.0.0.1:0".into();
    let running = app::start(cfg).await.expect("starts");
    let port = running.addr().port();
    let client = |ip: [u8; 4]| {
        reqwest::Client::builder().local_address(std::net::IpAddr::from(ip)).build().unwrap()
    };
    let login = |c: reqwest::Client, pw: &'static str| async move {
        c.post(format!("http://127.0.0.1:{port}/api/auth/login"))
            .header("x-shedwatch", "1")
            .json(&serde_json::json!({ "password": pw }))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16()
    };
    let (a, b) = (client([127, 0, 0, 1]), client([127, 0, 0, 2]));
    // Every failure briefly slows everyone (the global floor, at most 5 s): wait it out.
    let max_wait = Duration::from_millis(shedwatch::auth::SHARED_MAX_DELAY_MS as u64 + 200);
    for _ in 0..5 {
        let started = std::time::Instant::now();
        let mut status = login(a.clone(), "wrongpass").await;
        while status == 429 {
            assert!(started.elapsed() < max_wait, "the floor never holds longer than 5 s");
            tokio::time::sleep(Duration::from_millis(100)).await;
            status = login(a.clone(), "wrongpass").await;
        }
        assert_eq!(status, 401);
    }
    tokio::time::sleep(max_wait).await;
    assert_eq!(login(a.clone(), "rightpass1").await, 429, "the guessing device is locked out");
    assert_eq!(login(b.clone(), "rightpass1").await, 200, "another device can still log in");
    tokio::time::timeout(Duration::from_secs(10), running.shutdown()).await.unwrap();
}

fn lenient_cfg(dir: &std::path::Path, alerts: &str) -> Config {
    let p = dir.join("c.toml");
    std::fs::write(&p, format!("[serial]\nport = \"simulate\"\n[http]\nbind = \"127.0.0.1:0\"\n[storage]\npath = \"{}\"\n[alerts]\n{alerts}\n", dir.join("t.db").display())).unwrap();
    Config::load_lenient(&p).unwrap()
}

#[tokio::test]
async fn invalid_file_section_is_fine_when_the_app_replaces_it() {
    let dir = tempfile::tempdir().unwrap();
    let store = shedwatch::store::Store::open(&dir.path().join("t.db")).unwrap();
    store.put_override("alerts", r#"{"evening_check_at":"21:30"}"#, 1).unwrap();
    drop(store);
    let running = app::start(lenient_cfg(dir.path(), "evening_check_at = \"25:00\"")).await.expect("starts on the app's alerts");
    tokio::time::timeout(Duration::from_secs(10), running.shutdown()).await.unwrap();
}

#[tokio::test]
async fn invalid_file_section_without_a_replacement_stops_start_up() {
    let dir = tempfile::tempdir().unwrap();
    let e = app::start(lenient_cfg(dir.path(), "evening_check_at = \"25:00\"")).await.err().expect("refuses to start");
    assert!(format!("{e:#}").contains("evening_check_at"), "{e:#}");
}
