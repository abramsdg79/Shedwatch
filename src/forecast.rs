//! Open-Meteo client: geocoding a place name and fetching the recent and
//! current-day forecast. No API key is needed.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, anyhow};
use chrono::{DateTime, Local, TimeZone};
use serde_json::json;
use tokio::sync::watch;

use crate::config::{Location, SystemConfig};
use crate::outlook::{Calibration, TodayWeather, calibrate, condition, day_radiation, solar_factor};
use crate::reports::local_midnights;
use crate::store::Store;

const GEO_BASE: &str = "https://geocoding-api.open-meteo.com";
const API_BASE: &str = "https://api.open-meteo.com";

/// How often the service fetches a new forecast.
pub const REFRESH_EVERY: Duration = Duration::from_secs(30 * 60);
/// Local days of history the solar factor is calibrated on.
const CALIBRATION_DAYS: usize = 14;
/// One stored slot (s); the analysis takes one sample before the first edge.
const SLOT_S: i64 = 30;

#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub lat: f64,
    pub lon: f64,
    pub label: String,
}

#[derive(Debug, PartialEq)]
pub enum LookupError {
    NotFound,
    Unreachable(String),
}

#[derive(Clone)]
pub struct RawForecast {
    pub fetched_ms: i64,
    pub today: TodayWeather,
    /// (hour-end unix seconds, mean W/m² over the preceding hour).
    pub radiation: Vec<(i64, f64)>,
}

#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    geo_base: String,
    api_base: String,
}

impl Client {
    pub fn new() -> Client {
        Client::with_bases(GEO_BASE, API_BASE)
    }

    pub fn with_bases(geo_base: &str, api_base: &str) -> Client {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .expect("reqwest client");
        Client {
            http,
            geo_base: geo_base.trim_end_matches('/').to_string(),
            api_base: api_base.trim_end_matches('/').to_string(),
        }
    }

    /// Looks a place name up. Open-Meteo only understands a comma when what
    /// follows is a region or country, so a "Suburb, City" that finds nothing
    /// is retried as "Suburb", preferring a result in the named region.
    pub async fn geocode(&self, name: &str) -> Result<Place, LookupError> {
        let results = self.search(name, 1).await?;
        if let Some(p) = results.first().and_then(place) {
            return Ok(p);
        }
        let Some((head, rest)) = name.split_once(',') else {
            return Err(LookupError::NotFound);
        };
        let head = head.trim();
        if head.is_empty() {
            return Err(LookupError::NotFound);
        }
        let hints: Vec<String> =
            rest.split(',').map(|h| h.trim().to_lowercase()).filter(|h| !h.is_empty()).collect();
        let results = self.search(head, 10).await?;
        let in_region = |r: &&serde_json::Value| {
            ["admin1", "admin2", "country"].iter().any(|k| {
                r.get(*k)
                    .and_then(|x| x.as_str())
                    .is_some_and(|v| hints.iter().any(|h| v.to_lowercase().contains(h.as_str())))
            })
        };
        results
            .iter()
            .filter(in_region)
            .chain(results.iter())
            .find_map(place)
            .ok_or(LookupError::NotFound)
    }

    async fn search(&self, name: &str, count: u8) -> Result<Vec<serde_json::Value>, LookupError> {
        let unreachable = |e: reqwest::Error| LookupError::Unreachable(e.without_url().to_string());
        let count = count.to_string();
        let resp = self
            .http
            .get(format!("{}/v1/search", self.geo_base))
            .query(&[("name", name), ("count", count.as_str()), ("language", "en"), ("format", "json")])
            .send()
            .await
            .map_err(unreachable)?
            .error_for_status()
            .map_err(unreachable)?;
        let v: serde_json::Value = resp.json().await.map_err(unreachable)?;
        Ok(v.get("results").and_then(|r| r.as_array()).cloned().unwrap_or_default())
    }

    pub async fn fetch(&self, lat: f64, lon: f64, now_ms: i64) -> anyhow::Result<RawForecast> {
        let resp = self
            .http
            .get(format!("{}/v1/forecast", self.api_base))
            .query(&[
                ("latitude", lat.to_string()),
                ("longitude", lon.to_string()),
                ("timezone", "auto".to_string()),
                ("timeformat", "unixtime".to_string()),
                ("past_days", "14".to_string()),
                ("forecast_days", "1".to_string()),
                (
                    "daily",
                    "weather_code,temperature_2m_max,temperature_2m_min,precipitation_probability_max".to_string(),
                ),
                ("hourly", "shortwave_radiation".to_string()),
            ])
            .send()
            .await
            .map_err(|e| anyhow!("forecast request failed: {}", e.without_url()))?
            .error_for_status()
            .map_err(|e| anyhow!("forecast request failed: {}", e.without_url()))?;
        let v: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| anyhow!("forecast response unreadable: {}", e.without_url()))?;
        parse_forecast(&v, now_ms)
    }
}

impl Default for Client {
    fn default() -> Self {
        Client::new()
    }
}

fn place(r: &serde_json::Value) -> Option<Place> {
    let lat = r.get("latitude")?.as_f64()?;
    let lon = r.get("longitude")?.as_f64()?;
    let label = ["name", "admin1", "country"]
        .iter()
        .filter_map(|k| r.get(*k).and_then(|x| x.as_str()))
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(", ");
    Some(Place { lat, lon, label })
}

pub fn parse_forecast(v: &serde_json::Value, fetched_ms: i64) -> anyhow::Result<RawForecast> {
    let offset = v.get("utc_offset_seconds").and_then(|x| x.as_i64()).unwrap_or(0);
    let daily = v.get("daily").context("no daily block")?;
    let times = daily.get("time").and_then(|x| x.as_array()).context("no daily.time")?;
    let last = times.len().checked_sub(1).context("empty daily.time")?;
    let at = |key: &str| -> anyhow::Result<&serde_json::Value> {
        daily
            .get(key)
            .and_then(|a| a.get(last))
            .with_context(|| format!("no daily.{key}"))
    };
    let t = times[last].as_i64().context("bad daily.time")?;
    let date = DateTime::from_timestamp(t + offset, 0).context("daily.time out of range")?.date_naive();
    let code = at("weather_code")?.as_f64().context("null weather_code")? as u8;
    let temp_max = at("temperature_2m_max")?.as_f64().context("null temperature_2m_max")?;
    let temp_min = at("temperature_2m_min")?.as_f64().context("null temperature_2m_min")?;
    let rain_pct = at("precipitation_probability_max")
        .ok()
        .and_then(|x| x.as_f64())
        .map(|p| p.clamp(0.0, 100.0) as u8);

    let hourly = v.get("hourly").context("no hourly block")?;
    let ht = hourly.get("time").and_then(|x| x.as_array()).context("no hourly.time")?;
    let hr = hourly.get("shortwave_radiation").and_then(|x| x.as_array()).context("no hourly.shortwave_radiation")?;
    let radiation: Vec<(i64, f64)> =
        ht.iter().zip(hr).filter_map(|(t, r)| Some((t.as_i64()?, r.as_f64()?))).collect();
    anyhow::ensure!(!radiation.is_empty(), "no usable hourly.shortwave_radiation");
    Ok(RawForecast {
        fetched_ms,
        today: TodayWeather { date, code, temp_min, temp_max, rain_pct },
        radiation,
    })
}

/// A fetched forecast with the solar calibration worked out when it was fetched.
#[derive(Clone)]
pub struct Held {
    pub raw: RawForecast,
    pub calibration: Calibration,
}

/// Keeps today's forecast: fetched at start and every `REFRESH_EVERY`, the
/// last good one kept while a refresh fails. Never logs the location.
pub struct ForecastService {
    client: Client,
    location: Option<Location>,
    store: Store,
    system: SystemConfig,
    /// Coordinates once known (configured, or geocoded from the name).
    coords: Mutex<Option<(f64, f64)>>,
    held: Mutex<Option<Held>>,
}

fn local_date(ts_ms: i64) -> Option<chrono::NaiveDate> {
    Local.timestamp_millis_opt(ts_ms).single().map(|d| d.date_naive())
}

impl ForecastService {
    pub fn new(client: Client, location: Option<Location>, store: Store, system: SystemConfig) -> Arc<Self> {
        let coords = location.as_ref().and_then(|l| l.coords);
        Arc::new(ForecastService {
            client,
            location,
            store,
            system,
            coords: Mutex::new(coords),
            held: Mutex::new(None),
        })
    }

    pub fn client(&self) -> &Client {
        &self.client
    }

    /// Whether there is a location to forecast for.
    pub fn configured(&self) -> bool {
        self.location.as_ref().is_some_and(|l| l.coords.is_some() || l.name.as_deref().is_some_and(|n| !n.is_empty()))
    }

    /// The held forecast, only if it is for the local day of `now_ms`.
    pub fn today(&self, now_ms: i64) -> Option<Held> {
        let held = self.held.lock().unwrap().clone()?;
        (Some(held.raw.today.date) == local_date(now_ms)).then_some(held)
    }

    #[cfg(test)]
    pub fn set_held_for_test(&self, h: Held) {
        *self.held.lock().unwrap() = Some(h);
    }

    async fn resolve(&self) -> anyhow::Result<(f64, f64)> {
        if let Some(c) = *self.coords.lock().unwrap() {
            return Ok(c);
        }
        let name = self
            .location
            .as_ref()
            .and_then(|l| l.name.as_deref())
            .filter(|n| !n.is_empty())
            .context("no location configured")?;
        let place = match self.client.geocode(name).await {
            Ok(p) => p,
            Err(LookupError::NotFound) => anyhow::bail!("place not found"),
            Err(LookupError::Unreachable(e)) => anyhow::bail!("geocoding unreachable: {e}"),
        };
        let c = (place.lat, place.lon);
        *self.coords.lock().unwrap() = Some(c);
        Ok(c)
    }

    /// Fetches a new forecast and calibrates it on the last `CALIBRATION_DAYS`
    /// local days. On error the held forecast is left as it was.
    pub async fn refresh(&self, now_ms: i64) -> anyhow::Result<()> {
        let (lat, lon) = self.resolve().await?;
        let raw = self.client.fetch(lat, lon, now_ms).await?;
        let today = local_date(now_ms).with_context(|| format!("invalid time {now_ms}"))?;
        let first = today - chrono::Days::new(CALIBRATION_DAYS as u64);
        let (store, system, rad) = (self.store.clone(), self.system.clone(), raw.radiation.clone());
        let calibration = tokio::task::spawn_blocking(move || -> anyhow::Result<Calibration> {
            let edges = local_midnights(first, CALIBRATION_DAYS);
            let samples = store.history(edges[0] - SLOT_S, edges[CALIBRATION_DAYS] - 1, usize::MAX)?;
            let a = crate::energy::analyse(&samples, &edges, &system);
            Ok(calibrate(&a.days, &rad))
        })
        .await
        .context("calibration task failed")??;
        *self.held.lock().unwrap() = Some(Held { raw, calibration });
        Ok(())
    }

    /// Today's forecast, refreshed first if the held one is older than `max_age_ms`
    /// (or missing). A failed refresh falls back to what is held for today.
    pub async fn fresh(&self, now_ms: i64, max_age_ms: i64) -> Option<Held> {
        if let Some(h) = self.today(now_ms).filter(|h| now_ms - h.raw.fetched_ms < max_age_ms) {
            return Some(h);
        }
        if self.configured()
            && let Err(e) = self.refresh(now_ms).await
        {
            tracing::warn!("forecast refresh failed: {e:#}");
        }
        self.today(now_ms)
    }

    /// Refreshes at start and every `REFRESH_EVERY` until `stop` is set.
    pub async fn run(self: Arc<Self>, mut stop: watch::Receiver<bool>) {
        if !self.configured() {
            tracing::info!("forecast: no location set; disabled");
            let _ = stop.wait_for(|s| *s).await;
            return;
        }
        let mut every = tokio::time::interval(REFRESH_EVERY);
        every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = every.tick() => {}
                _ = stop.wait_for(|s| *s) => return,
            }
            tokio::select! {
                r = self.refresh(crate::clock::now_ms()) => {
                    if let Err(e) = r {
                        tracing::warn!("forecast refresh failed: {e:#}");
                    }
                }
                _ = stop.wait_for(|s| *s) => return,
            }
        }
    }
}

/// Today's forecast for the dashboard. Carries no location.
pub fn dashboard_json(h: &Held, pv_kwp: Option<f64>) -> serde_json::Value {
    let w = &h.raw.today;
    let (text, emoji) = condition(w.code);
    let factor = solar_factor(&h.calibration, pv_kwp);
    let edges = local_midnights(w.date, 1);
    let rad = day_radiation(&h.raw.radiation, edges[0], edges[1]);
    let solar_kwh = factor.zip(rad).map(|((f, _), r)| (f * r * 10.0).round() / 10.0);
    json!({
        "for_date": w.date.to_string(),
        "code": w.code,
        "condition": text,
        "emoji": emoji,
        "temp_min": w.temp_min,
        "temp_max": w.temp_max,
        "rain_pct": w.rain_pct,
        "solar_kwh": solar_kwh,
        "calibrated": factor.is_some_and(|(_, c)| c),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, extract::Query, routing::get};
    use chrono::{NaiveDate, TimeZone};
    use serde_json::json;
    use std::collections::HashMap;

    fn fixture() -> serde_json::Value {
        // 2026-11-25 22:00 UTC = 2026-11-26 00:00 local (+02:00)
        json!({
            "utc_offset_seconds": 7200,
            "daily": {
                "time": [1795557600i64, 1795644000i64],
                "weather_code": [1, 61],
                "temperature_2m_max": [30.0, 24.5],
                "temperature_2m_min": [15.0, 14.0],
                "precipitation_probability_max": [10, null]
            },
            "hourly": {
                "time": [1795647600i64, 1795651200i64, 1795654800i64],
                "shortwave_radiation": [0.0, null, 123.5]
            }
        })
    }

    async fn serve(app: Router) -> String {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        format!("http://{addr}")
    }

    #[test]
    fn parse_forecast_takes_last_daily_and_hour_ends() {
        let f = parse_forecast(&fixture(), 42).unwrap();
        assert_eq!(f.fetched_ms, 42);
        assert_eq!(f.today.date, NaiveDate::from_ymd_opt(2026, 11, 26).unwrap());
        assert_eq!(f.today.code, 61);
        assert_eq!(f.today.temp_max, 24.5);
        assert_eq!(f.today.temp_min, 14.0);
        assert_eq!(f.today.rain_pct, None);
        // Times pass through unchanged (hour ends); the null hour is skipped.
        assert_eq!(f.radiation, vec![(1795647600, 0.0), (1795654800, 123.5)]);
    }

    #[test]
    fn parse_forecast_keeps_rain_pct() {
        let mut v = fixture();
        v["daily"]["precipitation_probability_max"] = json!([10, 55]);
        assert_eq!(parse_forecast(&v, 0).unwrap().today.rain_pct, Some(55));
    }

    #[test]
    fn parse_forecast_missing_daily_errors() {
        assert!(parse_forecast(&json!({"utc_offset_seconds": 0}), 0).is_err());
        assert!(parse_forecast(&json!({"daily": {"time": []}}), 0).is_err());
    }

    #[tokio::test]
    async fn geocode_found_not_found_unreachable() {
        let app = Router::new().route(
            "/v1/search",
            get(|Query(q): Query<HashMap<String, String>>| async move {
                if q.get("name").map(String::as_str) == Some("Suburb Name") {
                    Json(json!({"results": [{
                        "name": "Stellenbosch", "admin1": "Western Cape", "country": "South Africa",
                        "latitude": -26.09, "longitude": 28.0
                    }]}))
                } else {
                    Json(json!({}))
                }
            }),
        );
        let base = serve(app).await;
        let c = Client::with_bases(&base, &base);
        let p = c.geocode("Suburb Name").await.unwrap();
        assert_eq!(p.label, "Stellenbosch, Western Cape, South Africa");
        assert_eq!(p.lat, -26.09);
        assert_eq!(p.lon, 28.0);
        assert_eq!(c.geocode("Nowhere").await, Err(LookupError::NotFound));
        let dead = Client::with_bases("http://127.0.0.1:9", "http://127.0.0.1:9");
        assert!(matches!(dead.geocode("x").await, Err(LookupError::Unreachable(_))));
    }

    #[test]
    fn parse_forecast_without_radiation_errors() {
        let mut v = fixture();
        v.as_object_mut().unwrap().remove("hourly");
        assert!(parse_forecast(&v, 0).is_err());
        let mut v = fixture();
        v["hourly"]["shortwave_radiation"] = json!([null, null, null]);
        assert!(parse_forecast(&v, 0).is_err());
        let mut v = fixture();
        v["hourly"] = json!({"time": "x", "shortwave_radiation": 5});
        assert!(parse_forecast(&v, 0).is_err());
    }

    /// A search mock that records each query's (name, count).
    async fn search_mock(
        respond: fn(&str) -> (axum::http::StatusCode, serde_json::Value),
    ) -> (String, std::sync::Arc<Mutex<Vec<(String, String)>>>) {
        let seen = std::sync::Arc::new(Mutex::new(Vec::new()));
        let s2 = seen.clone();
        let app = Router::new().route(
            "/v1/search",
            get(move |Query(q): Query<HashMap<String, String>>| async move {
                let name = q.get("name").cloned().unwrap_or_default();
                s2.lock().unwrap().push((name.clone(), q.get("count").cloned().unwrap_or_default()));
                let (code, body) = respond(&name);
                (code, Json(body))
            }),
        );
        (serve(app).await, seen)
    }

    #[tokio::test]
    async fn geocode_suburb_city_falls_back_to_suburb_in_that_city() {
        let (base, seen) = search_mock(|name| {
            let ok = axum::http::StatusCode::OK;
            match name {
                "Suburb" => (
                    ok,
                    json!({"results": [
                        {"name": "Suburb", "admin1": "Elsewhere", "admin2": "Othertown", "country": "Country",
                         "latitude": 1.0, "longitude": 2.0},
                        {"name": "Suburb", "admin1": "Province", "admin2": "City", "country": "Country",
                         "latitude": -26.5, "longitude": 28.25}
                    ]}),
                ),
                _ => (ok, json!({})),
            }
        })
        .await;
        let c = Client::with_bases(&base, &base);
        let p = c.geocode("Suburb, City").await.unwrap();
        assert_eq!((p.lat, p.lon), (-26.5, 28.25));
        assert_eq!(p.label, "Suburb, Province, Country");
        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen, vec![("Suburb, City".into(), "1".into()), ("Suburb".into(), "10".into())]);
    }

    #[tokio::test]
    async fn geocode_fallback_without_a_region_match_takes_the_first() {
        let (base, _) = search_mock(|name| {
            let ok = axum::http::StatusCode::OK;
            match name {
                "Suburb" => (
                    ok,
                    json!({"results": [
                        {"name": "Suburb", "admin1": "Elsewhere", "latitude": 1.0, "longitude": 2.0},
                        {"name": "Suburb", "admin1": "Further", "latitude": 3.0, "longitude": 4.0}
                    ]}),
                ),
                _ => (ok, json!({})),
            }
        })
        .await;
        let c = Client::with_bases(&base, &base);
        assert_eq!(c.geocode("Suburb, City").await.unwrap().lat, 1.0);
        assert_eq!(c.geocode("Nowhere, City").await, Err(LookupError::NotFound));
    }

    #[tokio::test]
    async fn geocode_no_comma_no_results_is_not_found_after_one_query() {
        let (base, seen) = search_mock(|_| (axum::http::StatusCode::OK, json!({}))).await;
        let c = Client::with_bases(&base, &base);
        assert_eq!(c.geocode("Nowhere").await, Err(LookupError::NotFound));
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn geocode_server_error_on_fallback_is_unreachable() {
        let (base, _) = search_mock(|name| match name {
            "Suburb" => (axum::http::StatusCode::INTERNAL_SERVER_ERROR, json!({"error": true})),
            _ => (axum::http::StatusCode::OK, json!({})),
        })
        .await;
        let c = Client::with_bases(&base, &base);
        assert!(matches!(c.geocode("Suburb, City").await, Err(LookupError::Unreachable(_))));
    }

    #[tokio::test]
    async fn geocode_server_error_is_unreachable() {
        let app = Router::new().route(
            "/v1/search",
            get(|| async { (axum::http::StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": true, "reason": "boom"}))) }),
        );
        let base = serve(app).await;
        let c = Client::with_bases(&base, &base);
        assert!(matches!(c.geocode("Suburb Name").await, Err(LookupError::Unreachable(_))));
    }

    fn local_today(now_ms: i64) -> NaiveDate {
        chrono::Local.timestamp_millis_opt(now_ms).single().unwrap().date_naive()
    }

    /// A forecast response whose last daily entry is `date` (UTC offset 0).
    fn fixture_for(date: NaiveDate) -> serde_json::Value {
        let t = date.and_time(chrono::NaiveTime::MIN).and_utc().timestamp();
        json!({
            "utc_offset_seconds": 0,
            "daily": {
                "time": [t],
                "weather_code": [2],
                "temperature_2m_max": [26.0],
                "temperature_2m_min": [12.0],
                "precipitation_probability_max": [20]
            },
            "hourly": {"time": [t + 3600 * 12], "shortwave_radiation": [600.0]}
        })
    }

    fn held_for(date: NaiveDate, fetched_ms: i64) -> Held {
        Held {
            raw: RawForecast {
                fetched_ms,
                today: TodayWeather { date, code: 3, temp_min: 10.0, temp_max: 20.0, rain_pct: Some(40) },
                radiation: vec![],
            },
            calibration: Calibration { factor: None, hours: 0, days: 0 },
        }
    }

    fn tmp_store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("f.db")).unwrap();
        (dir, store)
    }

    fn coords() -> Option<Location> {
        Some(Location { name: None, coords: Some((-26.5, 28.25)) })
    }

    #[test]
    fn today_ignores_yesterdays_forecast() {
        let (_d, store) = tmp_store();
        let svc = ForecastService::new(Client::new(), coords(), store, SystemConfig::default());
        let now = crate::clock::now_ms();
        let today = local_today(now);
        svc.set_held_for_test(held_for(today.pred_opt().unwrap(), now));
        assert!(svc.today(now).is_none());
        svc.set_held_for_test(held_for(today, now));
        assert!(svc.today(now).is_some());
    }

    #[test]
    fn configured_needs_a_name_or_coords() {
        let (_d, store) = tmp_store();
        let sys = SystemConfig::default();
        assert!(!ForecastService::new(Client::new(), None, store.clone(), sys.clone()).configured());
        let empty = Some(Location { name: None, coords: None });
        assert!(!ForecastService::new(Client::new(), empty, store.clone(), sys.clone()).configured());
        assert!(ForecastService::new(Client::new(), coords(), store, sys).configured());
    }

    #[test]
    fn dashboard_json_shape() {
        let today = NaiveDate::from_ymd_opt(2026, 11, 26).unwrap();
        let mut h = held_for(today, 0);
        let start = crate::reports::local_midnights(today, 1)[0];
        h.raw.radiation = vec![(start, 999.0), (start + 3600 * 10, 500.0), (start + 3600 * 11, 300.0)];
        let v = dashboard_json(&h, None);
        assert_eq!(v["for_date"], "2026-11-26");
        assert_eq!(v["condition"], "Overcast");
        assert_eq!(v["rain_pct"], 40);
        assert!(v["solar_kwh"].is_null());
        assert_eq!(v["calibrated"], false);
        h.calibration.factor = Some(0.01);
        let v = dashboard_json(&h, None);
        // 800 Wh/m² × 0.01 (the hour ending at midnight belongs to yesterday).
        assert_eq!(v["solar_kwh"], 8.0);
        assert_eq!(v["calibrated"], true);
        // No radiation hour inside today: unknown, not 0.
        h.raw.radiation = vec![(start, 999.0)];
        assert!(dashboard_json(&h, None)["solar_kwh"].is_null());
    }

    #[tokio::test]
    async fn refresh_against_mock_holds_today() {
        let now = crate::clock::now_ms();
        let today = local_today(now);
        let app = Router::new().route("/v1/forecast", get(move || async move { Json(fixture_for(today)) }));
        let base = serve(app).await;
        let (_d, store) = tmp_store();
        let svc = ForecastService::new(Client::with_bases(&base, &base), coords(), store, SystemConfig::default());
        svc.refresh(now).await.unwrap();
        let h = svc.today(now).expect("held for today");
        assert_eq!(h.raw.today.code, 2);
        assert_eq!(h.calibration.factor, None);
        // fresh() returns the held one without refetching while it is young.
        assert!(svc.fresh(now, 60_000).await.is_some());
    }

    #[tokio::test]
    async fn refresh_geocodes_a_name_once() {
        let now = crate::clock::now_ms();
        let today = local_today(now);
        let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let h2 = hits.clone();
        let app = Router::new()
            .route(
                "/v1/search",
                get(move || {
                    h2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    async { Json(json!({"results": [{"name": "Place", "latitude": -26.0, "longitude": 28.0}]})) }
                }),
            )
            .route("/v1/forecast", get(move || async move { Json(fixture_for(today)) }));
        let base = serve(app).await;
        let (_d, store) = tmp_store();
        let loc = Some(Location { name: Some("Suburb Name".into()), coords: None });
        let svc = ForecastService::new(Client::with_bases(&base, &base), loc, store, SystemConfig::default());
        svc.refresh(now).await.unwrap();
        svc.refresh(now).await.unwrap();
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(svc.today(now).is_some());
    }

    #[tokio::test]
    async fn refresh_failure_keeps_last_good() {
        let now = crate::clock::now_ms();
        let today = local_today(now);
        let (_d, store) = tmp_store();
        let dead = Client::with_bases("http://127.0.0.1:9", "http://127.0.0.1:9");
        let svc = ForecastService::new(dead, coords(), store, SystemConfig::default());
        svc.set_held_for_test(held_for(today, now - 3_600_000));
        assert!(svc.refresh(now).await.is_err());
        let h = svc.today(now).expect("last good kept");
        assert_eq!(h.raw.fetched_ms, now - 3_600_000);
        // fresh() tries again when it is stale, and still falls back to it.
        assert!(svc.fresh(now, 60_000).await.is_some());
    }

    #[tokio::test]
    async fn run_stops_when_asked() {
        let (_d, store) = tmp_store();
        let svc = ForecastService::new(Client::new(), None, store, SystemConfig::default());
        let (stop, rx) = watch::channel(false);
        let task = tokio::spawn(svc.run(rx));
        stop.send(true).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), task).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn fetch_sends_expected_query() {
        let app = Router::new().route(
            "/v1/forecast",
            get(|Query(q): Query<HashMap<String, String>>| async move {
                let ok = q["past_days"] == "14"
                    && q["forecast_days"] == "1"
                    && q["timeformat"] == "unixtime"
                    && q["timezone"] == "auto"
                    && q["latitude"] == "-26.5"
                    && q["longitude"] == "28.25"
                    && q["hourly"] == "shortwave_radiation"
                    && q["daily"]
                        == "weather_code,temperature_2m_max,temperature_2m_min,precipitation_probability_max";
                if ok {
                    Ok(Json(fixture()))
                } else {
                    Err(axum::http::StatusCode::BAD_REQUEST)
                }
            }),
        );
        let base = serve(app).await;
        let c = Client::with_bases(&base, &base);
        let f = c.fetch(-26.5, 28.25, 7).await.unwrap();
        assert_eq!(f.today.code, 61);
        assert_eq!(f.radiation.len(), 2);
    }
}
