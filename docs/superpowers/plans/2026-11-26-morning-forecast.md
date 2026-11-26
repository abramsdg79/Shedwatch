# Morning Forecast Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A location setting drives an Open-Meteo forecast. It adds a "Today" block (weather, calibrated solar estimate, refill verdict) to the 07:00 Discord summary, and a weather + solar strip to the Live tab's power-flow panel.

**Architecture:** `src/forecast.rs` holds the HTTP side: geocoding, the forecast fetch and parse, and a `ForecastService` that keeps today's forecast and calibration in memory, refreshed every 30 minutes. `src/outlook.rs` is pure: calibration, expected solar, refill walk, message text and JSON. The scheduler, the `/api/forecast` endpoint and the System settings save all use the service. The location is never exposed on unauthenticated endpoints.

**Tech Stack:** Rust (tokio, axum, reqwest, chrono, serde_json), Svelte 5 + Vitest.

**Spec:** `docs/superpowers/specs/2026-11-26-morning-forecast-design.md`

## Global Constraints

- Open-Meteo only, no API key. Geocoding: `https://geocoding-api.open-meteo.com/v1/search`. Forecast: `https://api.open-meteo.com/v1/forecast`. Send no user agent with personal details (reqwest default is fine).
- HTTP timeout 10 s per request. The morning forecast step as a whole is bounded at 20 s. The daily summary is never delayed beyond that, never blocked and never dropped by the forecast.
- `location`, `latitude`, `longitude`, `location_label` never appear in `/api/info`, `/api/forecast`, `/api/events` or event `data`. They appear only in the login-protected `/api/config`.
- The real location is never committed. Examples use `"Suburb, City"`.
- Copy (exact):
  - `Today: {condition} · {min}–{max} °C · rain {p}%` (omit ` · rain {p}%` when unknown; temps rounded to whole °C)
  - `Solar ≈ {kwh} kWh · battery {soc}% → should be full by about {HH:MM}`
  - `Solar ≈ {kwh} kWh · battery {soc}% → unlikely to fill (≈ {n}% by sunset)`
  - `Solar ≈ {kwh} kWh · battery full`
  - `Solar ≈ {kwh} kWh` (no SoC or capacity)
  - `(estimate from a weather forecast; actual sun may differ)`
  - `(rough estimate from a weather forecast, not yet calibrated to your system; actual sun may differ)`
  - `Today: forecast unavailable`
  - Save errors: `No place found for "{name}"` (HTTP 400), `Couldn't look up the location (no internet?); try again` (HTTP 503)
  - Dashboard: `Solar today ≈ {kwh} kWh (est.)` / `(rough est.)`
- kWh format: `≥ 10` → whole number, else one decimal. Full-by time rounded to the nearest 30 min. "By sunset" SoC rounded to nearest 5, capped at 95.

## Review Focus

1. **No internet at 07:00:** the summary still goes out on time with `Today: forecast unavailable`. Covered by a test in Task 7.
2. **The held forecast is for yesterday** (fetched before midnight, refresh failing since): the dashboard strip hides and the morning summary does not use it. Covered by a test in Task 5.
3. **System save while offline with the location unchanged** must not trigger a lookup and must succeed. A changed name that matches nothing, or an unreachable lookup, saves nothing. Covered by tests in Task 6.
4. **Battery already full, SoC stale or missing, capacity unknown:** each gives its own line and never panics. Covered by tests in Task 3.
5. **Too little calibration data** (new install, or a fortnight with the battery full every day by 09:00): falls back to the rough estimate labelled as such, or weather only without `pv_kwp`. Covered by tests in Task 3.

---

### Task 1: Per-hour solar and "battery full" on `energy::Day`

**Files:**
- Modify: `src/energy.rs` (`Day` struct ~line 60, hourly accumulation in `analyse` ~line 164 and ~line 301)

**Interfaces:**
- Produces: `Day.pv_hourly: Vec<Option<f64>>`, the mean solar W per hour slot `[start + h*3600, +3600)`. It uses the same `HOUR_MIN_SAMPLES` rule as `load_hourly`, so it is None when the hour is short of samples. `Day.full_hourly: Vec<bool>` is true if any sample in that hour had `soc >= FULL_SOC`.

- [ ] **Step 1: Write the failing test** `pv_hourly_and_full_hourly` beside `load_hourly_means_and_gaps`. Build a day where hour 9 is fully sampled with `pv_w = 1200` and SoC 80, and hour 10 is fully sampled with `pv_w = 2000` and one sample at SoC 100. Hour 11 has a single sample. Assert:
  ```rust
  assert_eq!(d.pv_hourly[9], Some(1200.0));
  assert_eq!(d.pv_hourly[10], Some(2000.0));
  assert_eq!(d.pv_hourly[11], None);
  assert!(!d.full_hourly[9] && d.full_hourly[10]);
  assert_eq!((d.pv_hourly.len(), d.full_hourly.len()), (24, 24));
  ```
- [ ] **Step 2:** `cargo test energy::tests::pv_hourly_and_full_hourly`. Expected: FAIL (no field).
- [ ] **Step 3: Implement.** Extend the per-day `hourly` accumulator to also sum `pv_w` (clamped ≥ 0) and OR the full flag. Fill both vectors where `load_hourly` is filled.
- [ ] **Step 4:** `cargo test energy`. Expected: PASS.
- [ ] **Step 5: Commit** `feat: per-hour solar and battery-full flags on analysed days`

### Task 2: Location in `[system]`

**Files:**
- Modify: `src/config.rs` (`SystemSpec`, `SystemConfig`, `resolve`, `validate_system`), `src/web.rs` (test only)

**Interfaces:**
- Produces:
  - `SystemSpec { …, location: Option<String>, latitude: Option<f64>, longitude: Option<f64>, location_label: Option<String> }`
  - `pub struct Location { pub name: Option<String>, pub coords: Option<(f64, f64)> }` in `config.rs`
  - `SystemConfig.location: Option<Location>` with `#[serde(skip)]`. It is `None` when neither a name nor coordinates are set.

- [ ] **Step 1: Write failing tests** in `config.rs`:
  - `location_parses_and_resolves`: `[system]\nlocation = "Suburb, City"\nlatitude = -26.1\nlongitude = 28.0` gives `location == Some(Location { name: Some("Suburb, City".into()), coords: Some((-26.1, 28.0)) })`.
  - `location_name_only_has_no_coords`.
  - `location_rejects_half_coords_and_out_of_range`: latitude alone → error containing `latitude and longitude`. `latitude = 91` → error. `longitude = -181` → error. A name over 100 characters → error.
  - A blank `location = "  "` resolves to `None`.

  In `web.rs`, extend `info_returns_name_and_system`: with a location and coordinates configured, the body contains none of `location`, `latitude`, `longitude`.
- [ ] **Step 2:** `cargo test config:: web::tests::info_returns`. Expected: FAIL.
- [ ] **Step 3: Implement.** Add the fields and validation messages (`invalid config: system latitude and longitude must be set together`, `… latitude must be between -90 and 90`, `… longitude must be between -180 and 180`, `… location must be at most 100 characters`). `location_label` is stored as-is and not validated beyond 200 characters.
- [ ] **Step 4:** `cargo test`. Expected: PASS.
- [ ] **Step 5: Commit** `feat: location setting in [system], kept out of /api/info`

### Task 3: Pure outlook (`src/outlook.rs`)

**Files:**
- Create: `src/outlook.rs` (register in `src/lib.rs`)

**Interfaces:**
- Consumes: `energy::Day.pv_hourly/full_hourly/load_hourly` (Task 1); `forecast::TodayWeather` (define it here first and re-export from `forecast.rs` in Task 4, or put it in `outlook.rs`. **Decision: it lives in `outlook.rs`.**)
- Produces:
  ```rust
  pub struct TodayWeather { pub date: NaiveDate, pub code: u8, pub temp_min: f64, pub temp_max: f64, pub rain_pct: Option<u8> }
  /// Hourly radiation: (hour END unix s, mean W/m² over the preceding hour == Wh/m²).
  pub type Radiation = [(i64, f64)];
  pub struct Calibration { pub factor: Option<f64>, pub hours: usize, pub days: usize } // factor: kWh per Wh/m²
  pub enum Refill { Full, FullBy(i64 /*unix ms*/), Reaches(u8) }
  pub struct Outlook { pub weather: TodayWeather, pub solar_kwh: Option<f64>, pub calibrated: bool, pub soc: Option<u8>, pub refill: Option<Refill> }
  pub fn condition(code: u8) -> (&'static str, &'static str);              // (text, emoji)
  pub fn calibrate(days: &[Day], rad: &Radiation) -> Calibration;
  pub fn solar_factor(cal: &Calibration, pv_kwp: Option<f64>) -> Option<(f64, bool)>; // (factor, calibrated)
  pub fn radiation_between(rad: &Radiation, from_s: i64, to_s: i64) -> f64;  // Σ Wh/m² of hours whose END is in (from_s, to_s]
  pub fn typical_load(days: &[Day]) -> Vec<Option<f64>>;                    // 24 entries, median per hour, None if no data
  pub fn refill(now_s: i64, soc: u8, capacity_kwh: f64, factor: f64, rad: &Radiation, day_end_s: i64, load: &[Option<f64>], day_start_s: i64) -> Refill;
  pub fn morning_text(o: Option<&Outlook>) -> String;   // None → "Today: forecast unavailable"
  pub fn morning_data(o: Option<&Outlook>) -> serde_json::Value; // None → null
  pub fn fmt_kwh(k: f64) -> String;
  ```
- Constants: `MIN_RAD_WH = 50.0`, `MIN_HOURS = 20`, `MIN_DAYS = 3`, `RULE_OF_THUMB_PR = 0.75`, `TYPICAL_DAYS = 7`.

Algorithm notes (the signatures don't settle these):
- `calibrate`: hour `h` of day `d` counts when `pv_hourly[h]` is Some, `!full_hourly[h]`, and radiation with end `d.start + (h+1)*3600` is ≥ `MIN_RAD_WH`. factor = Σ(pv_mean_W / 1000) / Σ rad. `factor` is Some only with ≥ `MIN_HOURS` hours across ≥ `MIN_DAYS` distinct days.
- `solar_factor`: calibrated factor wins. Otherwise `pv_kwp * RULE_OF_THUMB_PR / 1000.0` (rough). Otherwise None.
- `typical_load`: use the last `TYPICAL_DAYS` days. If an hour has no data, fill it from the median of all known hours. If there's nothing at all, return 0 W for every hour.
- `refill`: if `soc >= 99`, `Full`. Need = `(100 − soc)/100 × capacity`. Walk from `now_s` hour by hour until `day_end_s`. For the current partial hour, prorate by the remaining fraction. Each hour, surplus = max(0, factor × rad − load_W/1000 × fraction) kWh is added to the battery. When the need is met, interpolate within the hour, round to the nearest 30 min and return `FullBy`. If the end is reached first, `Reaches(min(95, round5(soc + charged/capacity×100)))`.
- `morning_text`: the weather line. Then, if `solar_kwh` is Some: the solar line (form chosen by `soc`/`refill`) followed by the caveat line (calibrated vs rough). Lines are joined with `\n`. Times are local `%H:%M`.
- `morning_data`: `{date, code, condition, temp_min, temp_max, rain_pct, solar_kwh, calibrated, soc, full_at_ms, soc_by_sunset, battery_full}`, with **no location**.
- `condition`: the WMO table. 0 Clear ☀️, 1 Mostly clear 🌤️, 2 Partly cloudy ⛅, 3 Overcast ☁️, 45/48 Fog 🌫️, 51–57 Drizzle 🌦️, 61–67 Rain 🌧️, 71–77 Snow 🌨️, 80–82 Showers 🌦️, 85–86 Snow showers 🌨️, 95–99 Thunderstorm ⛈️, other → "Unknown" 🌡️.

- [ ] **Step 1: Write failing tests** (`#[cfg(test)] mod tests`), using hand-built `Day`s and radiation:
  - `calibrate_counts_only_hours_before_full`: 4 days, each with 6 hours of 2000 W against 500 Wh/m² (not full), plus 3 hours flagged full at 500 W against 900 Wh/m². Expect `factor == Some(0.004)`, `hours == 24`, `days == 4`.
  - `calibrate_needs_enough_hours_and_days`: 2 days of 12 good hours → `factor == None`. 5 days of 3 good hours → None.
  - `calibrate_skips_dim_hours`: hours with 40 Wh/m² are ignored.
  - `solar_factor_falls_back_then_none`: uncalibrated with `pv_kwp = Some(4.0)` → `Some((0.003, false))`. With `None` → None.
  - `radiation_between_uses_hour_end`: rad at end 08:00 counts for (07:00, 08:00] only.
  - `typical_load_median_and_fill`.
  - `refill_full_by_rounds_to_half_hour`: SoC 60, 10 kWh, load 0, enough sun to fill at 11:12 → `FullBy(11:00 local ms)`. At 11:17 → 11:30.
  - `refill_reaches_capped_and_rounded`: weak sun → `Reaches(70)`. A case that would compute 98 → `Reaches(95)`.
  - `refill_already_full` → `Full`.
  - `morning_text_variants`: assert exact strings from Global Constraints for: calibrated + FullBy, rough + Reaches, Full, no SoC (solar line only), no solar (weather line only, no caveat), `None` → `Today: forecast unavailable`, rain unknown (no rain part), `fmt_kwh(18.4) == "18"` and `fmt_kwh(6.25) == "6.3"`.
  - `morning_data_has_no_location_keys`.
- [ ] **Step 2:** `cargo test outlook`. Expected: FAIL (module missing).
- [ ] **Step 3: Implement** `src/outlook.rs` to the interfaces above.
- [ ] **Step 4:** `cargo test outlook`. Expected: PASS.
- [ ] **Step 5: Commit** `feat: calibrated solar outlook and morning forecast text`

### Task 4: Open-Meteo client (`src/forecast.rs`)

**Files:**
- Create: `src/forecast.rs` (register in `src/lib.rs`)

**Interfaces:**
- Consumes: `outlook::TodayWeather`.
- Produces:
  ```rust
  pub struct Place { pub lat: f64, pub lon: f64, pub label: String }
  pub enum LookupError { NotFound, Unreachable(String) }
  #[derive(Clone)] pub struct Client { /* reqwest::Client (10 s timeout), geo_base, api_base */ }
  impl Client {
      pub fn new() -> Client;                                   // Open-Meteo bases
      pub fn with_bases(geo_base: &str, api_base: &str) -> Client; // tests
      pub async fn geocode(&self, name: &str) -> Result<Place, LookupError>;
      pub async fn fetch(&self, lat: f64, lon: f64, now_ms: i64) -> anyhow::Result<RawForecast>;
  }
  #[derive(Clone)] pub struct RawForecast { pub fetched_ms: i64, pub today: TodayWeather, pub radiation: Vec<(i64, f64)> }
  pub fn parse_forecast(v: &serde_json::Value, fetched_ms: i64) -> anyhow::Result<RawForecast>;
  ```
- Geocode: `GET {geo}/v1/search?name=<urlencoded>&count=1&language=en&format=json`. A missing or empty `results` gives `NotFound`. Transport errors and non-2xx give `Unreachable`. Label = the non-empty parts of `name, admin1, country` joined by `", "`.
- Fetch: `GET {api}/v1/forecast?latitude=..&longitude=..&timezone=auto&timeformat=unixtime&past_days=14&forecast_days=1&daily=weather_code,temperature_2m_max,temperature_2m_min,precipitation_probability_max&hourly=shortwave_radiation`.
- Parse: today is the **last** `daily` entry. Its date = `daily.time[last] + utc_offset_seconds`, taken as a UTC date. Hourly `time[i]` is the hour **end** for radiation (Open-Meteo radiation is the mean over the preceding hour), so `radiation = zip(time, shortwave_radiation)`, skipping nulls. A null `precipitation_probability_max` gives `rain_pct: None`.

- [ ] **Step 1: Write failing tests:**
  - `parse_forecast_takes_last_daily_and_hour_ends`: a small inline JSON with 2 daily entries and 3 hourly entries (one null) and `utc_offset_seconds: 7200`. Assert date, code, temps, rain, and that `radiation` has 2 entries with the input times.
  - `parse_forecast_missing_daily_errors`.
  - `geocode_found_not_found_unreachable`: spin up an axum mock on `127.0.0.1:0` returning a result (`label == "Stellenbosch, Western Cape, South Africa"`) for one name and `{}` for another, which gives `NotFound`. `Client::with_bases("http://127.0.0.1:9", …)` gives `Unreachable`.
  - `fetch_sends_expected_query`: the mock asserts `past_days=14`, `timeformat=unixtime`, and the hourly and daily lists. It returns the fixture, and the parse succeeds.
- [ ] **Step 2:** `cargo test forecast`. Expected: FAIL.
- [ ] **Step 3: Implement.** Add the `url` encoding via `reqwest`'s `.query()`.
- [ ] **Step 4:** `cargo test forecast`. Expected: PASS.
- [ ] **Step 5: Commit** `feat: Open-Meteo geocoding and forecast client`

### Task 5: `ForecastService` (30-min refresh), `/api/forecast` and app wiring

**Files:**
- Modify: `src/forecast.rs`, `src/web.rs` (route + `AppState.forecast`), `src/app.rs` (spawn, pass to router and scheduler, stop on shutdown)

**Interfaces:**
- Consumes: Tasks 2–4. `energy::analyse`, `reports::local_midnights`, `Store::history`.
- Produces:
  ```rust
  #[derive(Clone)] pub struct Held { pub raw: RawForecast, pub calibration: Calibration }
  pub struct ForecastService { /* client, Option<Location>, store, system, Mutex<Option<(f64,f64)>> resolved coords, Mutex<Option<Held>> */ }
  impl ForecastService {
      pub fn new(client: Client, location: Option<Location>, store: Store, system: SystemConfig) -> Arc<Self>;
      pub fn configured(&self) -> bool;
      pub fn today(&self, now_ms: i64) -> Option<Held>;            // only if raw.today.date == local date of now_ms
      pub async fn refresh(&self, now_ms: i64) -> anyhow::Result<()>; // geocode if no coords (cache result), fetch, calibrate (spawn_blocking over the last 14 local days), store
      pub async fn fresh(&self, now_ms: i64, max_age_ms: i64) -> Option<Held>; // today() if younger than max_age, else refresh then today()
      pub async fn run(self: Arc<Self>, stop: watch::Receiver<bool>);  // refresh at start, then every 30 min (`REFRESH_EVERY = 30 min`); failures logged, last good kept
  }
  pub fn dashboard_json(h: &Held, pv_kwp: Option<f64>) -> serde_json::Value;
  // {for_date, code, condition, emoji, temp_min, temp_max, rain_pct, solar_kwh, calibrated}; solar_kwh null when no factor
  ```
- `AppState` gains `pub forecast: Arc<ForecastService>`. `GET /api/forecast` (no login, like `/api/latest`) returns `dashboard_json`, or JSON `null` when not configured or nothing is held for today.
- The calibration window is the 14 local days before today (`local_midnights(today − 14, 14)`). Expected solar = factor × `radiation_between(rad, today_start, today_end)`.

- [ ] **Step 1: Write failing tests:**
  - `today_ignores_yesterdays_forecast`: set the held forecast with yesterday's date. `today(now)` is None, and `/api/forecast` returns `null`.
  - `forecast_endpoint_null_when_unconfigured`.
  - `forecast_endpoint_has_weather_no_location`: hold a forecast. The body has `condition` and `solar_kwh`, and contains none of `location`, `latitude`, `longitude`, `label`.
  - `refresh_against_mock_holds_today`: a mock Open-Meteo returns a fixture dated today. After `refresh`, `today()` is Some.
  - `refresh_failure_keeps_last_good`.
- [ ] **Step 2:** `cargo test forecast web::tests::forecast`. Expected: FAIL.
- [ ] **Step 3: Implement.** Add a test-only setter `pub fn set_held_for_test(&self, h: Held)` behind `#[cfg(test)]`. In `app.rs`, build the service from `cfg.system.location` with `Client::new()`, spawn `run` with `stop_rx` and await it in shutdown like the other tasks. Update every `AppState { … }` construction (including tests) to include `forecast`.
- [ ] **Step 4:** `cargo test`. Expected: PASS.
- [ ] **Step 5: Commit** `feat: 30-minute forecast service and /api/forecast`

### Task 6: Look up the location when the System section is saved

**Files:**
- Modify: `src/web.rs` (`config_put`), `src/web.rs` tests

**Interfaces:**
- Consumes: `forecast::Client::geocode`. `AppState.forecast` exposes its client via `pub fn client(&self) -> &Client`. Tests build the service with `Client::with_bases(mock, mock)`.
- Rule: for `section == "system"`, after `parse_section` succeeds, compare the new trimmed `location` with the effective `system_spec.location`, case-insensitively.
  - Changed and non-empty, or unchanged but no coordinates: geocode, set `latitude`, `longitude`, `location_label` from the `Place` and save. `NotFound` → 400 `No place found for "{name}"`. `Unreachable` → 503 `Couldn't look up the location (no internet?); try again`. Nothing is saved in either case.
  - Cleared: clear `location_label`, keep any explicitly sent coordinates.
  - Unchanged with coordinates: no lookup.
- The reply stays `{ "restarting": true }`.

- [ ] **Step 1: Write failing tests:**
  - `system_save_geocodes_new_location`: the stored override has the mock's lat/lon/label.
  - `system_save_unknown_place_is_400_and_not_saved`: the store has no `system` override afterwards.
  - `system_save_unreachable_is_503_and_not_saved`.
  - `system_save_unchanged_location_needs_no_lookup`: the geo base is unreachable, the location equals the effective one and coordinates are present. Expect 200 with the override saved.
- [ ] **Step 2:** `cargo test web::tests::system_save`. Expected: FAIL.
- [ ] **Step 3: Implement** in `config_put` (the parsed section is `Section::System(SystemSpec)`; mutate it before `to_json`).
- [ ] **Step 4:** `cargo test`. Expected: PASS.
- [ ] **Step 5: Commit** `feat: look up the location when System settings are saved`

### Task 7: Forecast in the daily summary

**Files:**
- Modify: `src/scheduler.rs` (`run` signature, summary branch)

**Interfaces:**
- Consumes: `ForecastService::{configured, fresh}`, `outlook::{solar_factor, radiation_between, typical_load, refill, morning_text, morning_data, Outlook}`, the existing `analyse_recent`, `estimate_kwh`, `latest_state`.
- `run(…, forecast: Arc<ForecastService>, stop)`, with the new parameter before `stop`.
- New `async fn morning_outlook(store, system, forecast, now_ms) -> Option<Outlook>`: `fresh(now, 1_800_000)` bounded by `tokio::time::timeout(20 s)`. Then, in `blocking`: run `analyse_recent` for capacity (`system.battery_kwh` or `estimate_kwh`) and `typical_load(&a.days)`, and `latest_state` for SoC. Then build the `Outlook`. `refill` needs soc, capacity and factor all present.
- In the summary branch, only when `forecast.configured()`: append `"\n\n" + morning_text(o)` to `data["text"]` and set `data["forecast"] = morning_data(o)`. Do this before storing and notifying. The Discord embed description and the Events log both read `data.text` (`discord.rs:63`), so updating it is enough.

- [ ] **Step 1: Write failing tests:**
  - `summary_includes_unavailable_when_offline`: a service with coordinates and an unreachable base. `morning_outlook` returns None within 25 s (use `tokio::time::pause` or the real 10 s timeout). The text from the summary helper ends with `Today: forecast unavailable`.
  - `summary_unchanged_without_location`: the text has no `Today:` line and `data["forecast"]` is absent.
  - `summary_includes_outlook_when_held`: a held forecast via the test setter. The text contains `Solar ≈` and the caveat.

  Factor the "decorate summary" step into `fn add_forecast(text_and_data: &mut (String, Value), o: Option<&Outlook>)` so it can be tested without the loop.
- [ ] **Step 2:** `cargo test scheduler`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4:** `cargo test`. Expected: PASS.
- [ ] **Step 5: Commit** `feat: today's forecast and refill estimate in the daily summary`

### Task 8: Location fields in the System settings form

**Files:**
- Modify: `web/src/lib/settingsForm.ts` (+ `settingsForm.test.ts`), `web/src/lib/types.ts`, `web/src/components/settings/SystemSettings.svelte`

**Interfaces:**
- The system form model gains `location: string | null`, `latitude: number | null`, `longitude: number | null`, `location_label: string | null`, normalised like `name` (strings) and `pv_kwp` (numbers). `location_label` is passed through unchanged.
- UI: after Name, a "Location" text input (placeholder `Suburb, City`, maxlength 100) and a hint: "For the morning forecast; looked up when you save." Under it, Latitude and Longitude number inputs (`step="any"`). When `location_label` is set, show `Found: {label}` beneath. Save errors use the form's existing error display.

- [ ] **Step 1: Write failing tests** in `settingsForm.test.ts`: round-trips the four fields, blank strings become null, and numeric strings become numbers.
- [ ] **Step 2:** `cd web && npx vitest run src/lib/settingsForm.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement** the form model and the Svelte fields.
- [ ] **Step 4:** `cd web && npm test && npm run build`. Expected: PASS, build ok.
- [ ] **Step 5: Commit** `feat: location fields in System settings`

### Task 9: Weather strip in the power-flow panel

**Files:**
- Create: `web/src/lib/forecast.ts`, `web/src/lib/forecast.test.ts`
- Modify: `web/src/tabs/LiveTab.svelte`, `web/src/components/PowerFlow.svelte`

**Interfaces:**
- Consumes: `GET /api/forecast` (Task 5).
- Produces:
  ```ts
  export type Forecast = { for_date: string; code: number; condition: string; emoji: string; temp_min: number; temp_max: number; rain_pct: number | null; solar_kwh: number | null; calibrated: boolean }
  export function forecastLines(f: Forecast): { weather: string; solar: string | null }
  // weather: "⛅ Partly cloudy · 14–27 °C · rain 20%"; solar: "Solar today ≈ 18 kWh (est.)" | "(rough est.)" | null
  export async function fetchForecast(): Promise<Forecast | null>
  ```
- LiveTab fetches on mount and every 15 min and passes `forecast` to `PowerFlow`. PowerFlow renders the strip only when `forecast` is non-null. The strip is a row at the bottom of the panel: on desktop it sits in the empty space below Battery/Home (`margin-top: auto` in a column-flex figure, or equivalent). On narrow screens it adds a row under the diagram. Weather on the left, solar on the right, a divider between them, wrapping to two lines when narrow. Muted text, using the panel's existing tokens.

- [ ] **Step 1: Write failing tests** in `forecast.test.ts`: the exact weather line, the line without rain, solar `(est.)` vs `(rough est.)`, `solar_kwh: null` → `solar: null`, and kWh formatting (18.4 → `18`, 6.25 → `6.3`).
- [ ] **Step 2:** `cd web && npx vitest run src/lib/forecast.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement** `forecast.ts`, then the LiveTab/PowerFlow changes.
- [ ] **Step 4:** `cd web && npm test && npm run build`. Expected: PASS. Then run the app with the simulator and a held forecast (or a real location on the dev box) and check the strip at 1400 px and 400 px wide. Neither layout should overflow or overlap the labels.
- [ ] **Step 5: Commit** `feat: weather and solar strip on the Live tab`

### Task 10: Docs

**Files:**
- Modify: `deploy/config.example.toml` (`[system]` block), `README.md` (short "Morning forecast" note: Open-Meteo, the location is sent there, it is an estimate). Optionally refresh `docs/screenshots/live.png`.

- [ ] **Step 1:** Add the commented `location` / `latitude` / `longitude` lines exactly as in the spec, with a placeholder.
- [ ] **Step 2:** `make test`. Expected: all pass.
- [ ] **Step 3: Commit** `docs: morning forecast setting`
