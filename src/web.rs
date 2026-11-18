use std::convert::Infallible;
use std::time::Duration;

use axum::extract::{Query, State};
use axum::http::{StatusCode, Uri, header};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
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
use crate::poller::{SettingsSnapshot, Tick};
use crate::store::Store;

#[derive(RustEmbed)]
#[folder = "web/dist"]
struct Assets;

#[derive(Clone)]
pub struct AppState {
    pub hub_tx: broadcast::Sender<Tick>,
    pub latest: watch::Receiver<Option<Tick>>,
    pub settings: watch::Receiver<Option<SettingsSnapshot>>,
    pub store: Store,
    pub system: SystemConfig,
    /// Sorted by `from` (config load sorts them).
    pub tariffs: Vec<Tariff>,
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/latest", get(latest))
        .route("/api/live", get(live))
        .route("/api/history", get(history))
        .route("/api/events", get(events))
        .route("/api/energy", get(energy))
        .route("/api/settings", get(settings))
        .route("/api/settings/history", get(settings_history))
        .route("/api/health", get(health))
        .route("/api/info", get(info))
        .route("/api/{*rest}", get(|| async { api_error(StatusCode::NOT_FOUND, "not found") }))
        .fallback(static_file)
        .with_state(state)
}

/// The app name, version and the described system (for the header and System card).
async fn info(State(s): State<AppState>) -> Response {
    Json(json!({ "name": s.system.name, "version": env!("CARGO_PKG_VERSION"), "system": s.system })).into_response()
}

fn api_error(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({ "error": msg }))).into_response()
}

fn internal(e: impl std::fmt::Display) -> Response {
    tracing::error!("web: {e}");
    api_error(StatusCode::INTERNAL_SERVER_ERROR, "internal error")
}

async fn latest(State(s): State<AppState>) -> Json<Option<Tick>> {
    Json(s.latest.borrow().clone())
}

/// The inverter's battery and System Mode settings, as last read (null until then).
async fn settings(State(s): State<AppState>) -> Json<Option<SettingsSnapshot>> {
    Json(s.settings.borrow().clone())
}

async fn live(State(s): State<AppState>) -> Sse<impl tokio_stream::Stream<Item = Result<SseEvent, Infallible>>> {
    // Subscribe before reading latest so no tick falls between the two.
    let rx = s.hub_tx.subscribe();
    let first = s.latest.borrow().clone();
    let updates = BroadcastStream::new(rx).filter_map(|r| r.ok()); // Lagged: skip
    let stream = tokio_stream::iter(first)
        .chain(updates)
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
    if !path.is_empty() {
        if let Some(r) = asset_response(path) {
            return r;
        }
    }
    asset_response("index.html").unwrap_or_else(|| Html(PLACEHOLDER).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aggregate::Sample;
    use crate::event::{Event, EventKind};
    use crate::poller::{CommsStatus, Hub, HubWriter};
    use crate::source::SimSource;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use http_body_util::BodyExt;
    use serde_json::{Value, json};
    use std::time::Duration;
    use tower::ServiceExt;

    struct Fx {
        app: Router,
        state: AppState,
        store: Store,
        writer: HubWriter,
        _dir: tempfile::TempDir,
    }

    fn fx() -> Fx {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("t.db")).unwrap();
        let (hub, writer) = Hub::new();
        let state = AppState {
            hub_tx: hub.tx,
            latest: hub.latest,
            settings: hub.settings,
            store: store.clone(),
            system: SystemConfig::default(),
            tariffs: Vec::new(),
        };
        let app = router(state.clone());
        Fx { app, state, store, writer, _dir: dir }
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
}
