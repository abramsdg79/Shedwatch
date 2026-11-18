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
