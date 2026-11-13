use std::time::Duration;

use sunsynk_monitor::app;
use sunsynk_monitor::config::Config;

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

    let to = sunsynk_monitor::clock::now_ms() / 1000 + 10;
    let hist = get_json(addr, &format!("/api/history?from=0&to={to}")).await;
    assert!(!hist.as_array().unwrap().is_empty(), "{hist}");

    tokio::time::timeout(Duration::from_secs(10), running.shutdown())
        .await
        .expect("shutdown completes");

    // The flushed final window is persisted: DB still readable after shutdown.
    let store = sunsynk_monitor::store::Store::open(&dir.path().join("test.db")).unwrap();
    assert!(!store.history(0, to + 10, 1000).unwrap().is_empty());
}
