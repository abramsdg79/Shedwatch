# Morning forecast in the daily summary — design

## Intent

The 07:00 Discord daily summary covers yesterday. Add a short look at
**today**, so the owner can see at a glance **whether today's sun is likely
to refill the battery**, plus a one-line weather forecast. The answer comes
from a weather forecast, so it is an estimate and the message must say so.

## Goals

- A location setting (city or suburb, free text) in the config file and the
  Settings tab.
- When a location is set, the daily summary gets a "Today" block:
  - a weather line: conditions, low–high °C, rain chance;
  - expected solar kWh for today, **calibrated against this system's own
    recorded solar**;
  - whether the battery should reach full, and roughly when (or roughly how
    far it should get);
  - a short note that this is a forecast-based estimate.
- A weather strip at the bottom of the Live tab's power-flow panel: the day's
  weather plus today's expected solar.
- Nothing changes when no location is set.

## Non-goals

- No change to the evening check's sunrise estimate (a possible follow-up:
  replace the median of past nights with the forecast sunrise).
- No multi-day outlook and no separate forecast alert.

## Anti-goals

- The forecast must never delay, block or drop the daily summary. If the
  weather service is down, the summary goes out as today, with
  "Forecast unavailable".
- The message must not sound precise. Round the figures and say it is an
  estimate.
- The real location must never be committed to the repo. The example
  config uses a placeholder.

## Constraints

- Rust service, `reqwest` already in use (Discord). Runs on a home box whose
  internet may be down during load shedding.
- Weather service: **Open-Meteo** (free, no API key). Geocoding:
  `geocoding-api.open-meteo.com/v1/search?name=…&count=1`. Forecast:
  `api.open-meteo.com/v1/forecast`. Sending the location to Open-Meteo is
  inherent to the feature. Send nothing else: no user agent with personal
  details.
- Stored samples are 30 s. `energy::Day` already has `totals.pv`, `coverage`,
  `full_daylight_min` (battery full in daylight, solar likely throttled) and
  `load_hourly`.

## Approaches considered

- **A. Rule of thumb from `pv_kwp`.** Forecast radiation × kWp × a fixed loss
  factor. Simple, but generic and easily 20–30% off for this roof.
- **B. Calibrated to this system (chosen).** Each morning the same forecast
  request returns the last 14 days of radiation (`past_days=14`). A
  kWh-per-unit-of-sun factor comes from those days against the solar
  Shedwatch recorded. It is right for this roof, corrects itself with the
  season, needs no new table and works from the first morning.
- **C. Weather only.** Trivial, but it doesn't answer "will it refill".

The owner picked B.

## Design

### Setting

`[system]` gains:

```toml
# location = "Suburb, City"   # for the morning forecast; looked up by name
# latitude = -26.0             # filled in by the lookup; set both to skip it
# longitude = 28.0
```

It lives in `system`, so it is saved from the Settings tab like the rest of
that section. The System section gets a "Location" text field, plus latitude
and longitude fields under it (editable, so a file-set or corrected position
survives an app save, which replaces the whole section).

**Lookup on save (decided by Claude):** when the System section is saved with a
changed location name, the server geocodes it *before* saving and restarting.
The resolved latitude, longitude and place label (name, region, country) are
saved with the setting. That way nothing depends on a lookup after the restart,
and the Settings tab can show the match ("Found: Stellenbosch, Western Cape, South
Africa"). If the name matches nothing, the save is rejected with "No place
found for '…'". If the lookup can't reach the service, the save is rejected
with "Couldn't look up the location (no internet?); try again". The other
System fields can still be saved by leaving the location unchanged. If the
location comes only from the file without coordinates, it is geocoded at
forecast time and held in memory.

**Privacy (decided by Claude):** the dashboard's `/api/info` and `/api/events`
can be read without logging in, and the dashboard is reachable from the
internet. So `location`, `latitude`, `longitude` and the place label are
**left out of `/api/info`** (skipped when serialising, or by a separate type),
and the summary event's `forecast` data carries **no location**. The settings
endpoints, which require login, return them as usual.

### Forecast request (at daily summary time)

One request with a ~10 s timeout, `timezone=auto`, `past_days=14`,
`forecast_days=1`:

- daily: `weather_code`, `temperature_2m_max`, `temperature_2m_min`,
  `precipitation_probability_max`, `shortwave_radiation_sum`, `sunrise`,
  `sunset`;
- hourly: `shortwave_radiation`.

The summary runs in the scheduler's minute loop. The fetch must be bounded by
the timeout and, on any failure, the summary is sent without the forecast
part. It is not retried for the same morning.

### Calibration factor

**Decided by Claude:** calibrate only on the hours before the battery was full,
so it works whether or not the inverter exports and doesn't throw away sunny
days. Once the battery is full with zero export, the inverter throttles solar,
so recorded solar after that point understates the sun.

For each of the last 14 days (`past_days=14` also returns past *hourly*
radiation), take each daylight hour where the battery was below full
(`FULL_SOC`) for the whole hour and the hour has enough samples. Add up the
solar recorded in those hours (needs a per-hour solar figure on `energy::Day`,
like `load_hourly`) and the radiation in the same hours.

factor = Σ solar kWh / Σ radiation, over all counting hours of the 14 days.
At least 20 counting hours, from at least 3 days, are needed. Otherwise
fall back to rule A (`pv_kwp` × radiation in kWh/m² × 0.75). If `pv_kwp` isn't
set either, show the weather line only. The 14-day analysis is a separate
`analyse` call from the summary's month-to-date one.

### Refill estimate

- Expected solar today = factor × today's `shortwave_radiation_sum`.
- Battery need = (100 − SoC now) % × usable capacity (`battery_kwh`, else the
  existing capacity estimate). Without a capacity, give expected solar but
  no refill verdict.
- Walk today's hours from now: hour solar = factor × that hour's
  radiation (scaled so the hours sum to the daily figure); hour load =
  median of that hour's `load_hourly` over the last 7 days. Surplus
  (solar − load, ≥ 0) goes into the battery until the need is met.
- Result: "should reach full by about HH:MM", with the time **rounded to the
  half hour**. Or "unlikely to fill (≈ NN% by sunset)", with SoC rounded to
  the nearest 5%.
- No grid-charge or export modelling; it is an estimate.

### Message

Appended to the existing summary text, after yesterday's lines:

```
Today: Partly cloudy · 14–27 °C · rain 20%
Solar ≈ 18 kWh · battery 62% → should be full by about 11:30
(estimate from a weather forecast; actual sun may differ)
```

Fallback wording: `Solar ≈ 6 kWh · battery 40% → unlikely to fill (≈ 70% by sunset)`.
Weather only: `Today: Rain · 12–18 °C · rain 80%`.
Failure: `Today: forecast unavailable`.

When the rule-of-thumb fallback is used, the caveat line also says
"not yet calibrated to your system".

WMO `weather_code` maps to short text (Clear, Mostly clear, Partly cloudy,
Overcast, Fog, Drizzle, Rain, Showers, Thunderstorm, …).

The event `data` gains a `forecast` object (weather fields, no location,
`solar_kwh`, `factor`, `calibrated_days`, `full_at_ms` or `soc_by_sunset`),
or `null`.

### Dashboard strip (Live tab)

A thin strip inside the power-flow panel (`PowerFlow.svelte`), across its
bottom edge, in the empty space under Battery and Home on desktop. It stays at
the bottom of the same panel on narrow screens. It is shown only when a
location is configured and a forecast is held. It never shows the location.

```
⛅ Partly cloudy · 14–27 °C · rain 20%  │  Solar today ≈ 18 kWh (est.)
```

- The solar figure uses the same calibration as the morning message. With
  the rule-of-thumb fallback it reads "≈ 18 kWh (rough est.)". Without either,
  it is weather only.
- No "full by" time: it would keep shifting as SoC changes during the day.
  That stays in the morning message.
- The server keeps the latest forecast in memory, fetched at start-up and
  then every 30 minutes (and at the daily summary). After a failed fetch, the last good
  forecast is kept while it is still for today. After that, the strip is
  hidden.
- Served by a new `GET /api/forecast` (same access as the other dashboard
  reads). It returns weather fields, `solar_kwh`, `calibrated` and `for_date`,
  and **no location or coordinates**. It returns 204/`null` when there is no
  location or no forecast for today.
- The morning message reuses the in-memory forecast when it is for today and
  less than 30 minutes old. Otherwise it fetches fresh, with the same
  never-delay rule.

## Left to the builder

- Module layout (e.g. a `forecast.rs` holding the HTTP client, geocoding and
  the pure calibration/refill functions, with the pure parts unit-tested
  against fixed JSON).
- The exact radiation floor, the WMO text table, and how the Settings tab
  shows the resolved place.
- Whether the geocode-on-save goes through a new endpoint or the existing
  settings save response.
