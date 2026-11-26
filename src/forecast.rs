//! Open-Meteo client: geocoding a place name and fetching the recent and
//! current-day forecast. No API key is needed.

use std::time::Duration;

use anyhow::{Context, anyhow};
use chrono::DateTime;

use crate::outlook::TodayWeather;

const GEO_BASE: &str = "https://geocoding-api.open-meteo.com";
const API_BASE: &str = "https://api.open-meteo.com";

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

    pub async fn geocode(&self, name: &str) -> Result<Place, LookupError> {
        let unreachable = |e: reqwest::Error| LookupError::Unreachable(e.without_url().to_string());
        let resp = self
            .http
            .get(format!("{}/v1/search", self.geo_base))
            .query(&[("name", name), ("count", "1"), ("language", "en"), ("format", "json")])
            .send()
            .await
            .map_err(unreachable)?
            .error_for_status()
            .map_err(unreachable)?;
        let v: serde_json::Value = resp.json().await.map_err(unreachable)?;
        parse_geocode(&v).ok_or(LookupError::NotFound)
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

fn parse_geocode(v: &serde_json::Value) -> Option<Place> {
    let r = v.get("results")?.as_array()?.first()?;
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

    let mut radiation = Vec::new();
    if let Some(h) = v.get("hourly") {
        let ht = h.get("time").and_then(|x| x.as_array());
        let hr = h.get("shortwave_radiation").and_then(|x| x.as_array());
        if let (Some(ht), Some(hr)) = (ht, hr) {
            for (t, r) in ht.iter().zip(hr) {
                if let (Some(t), Some(r)) = (t.as_i64(), r.as_f64()) {
                    radiation.push((t, r));
                }
            }
        }
    }
    Ok(RawForecast {
        fetched_ms,
        today: TodayWeather { date, code, temp_min, temp_max, rain_pct },
        radiation,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, extract::Query, routing::get};
    use chrono::NaiveDate;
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
