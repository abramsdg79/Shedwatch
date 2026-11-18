use anyhow::Context;
use chrono::{NaiveDate, NaiveTime};
use serde::Deserialize;
use std::path::{Path, PathBuf};

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Config {
    pub serial: SerialConfig,
    pub poll: PollConfig,
    pub storage: StorageConfig,
    pub http: HttpConfig,
    pub discord: DiscordConfig,
    pub alerts: AlertsConfig,
    pub system: SystemConfig,
    /// Prepaid block tariffs, one per period (TOML `[[tariff]]`), sorted by `from` after load.
    pub tariff: Vec<Tariff>,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(default)]
pub struct SerialConfig {
    /// "simulate" selects the built-in simulator.
    pub port: String,
    pub baud: u32,
    pub slave_id: u8,
    pub timeout_ms: u64,
}

impl Default for SerialConfig {
    fn default() -> Self {
        Self { port: "/dev/ttyUSB0".into(), baud: 9600, slave_id: 1, timeout_ms: 500 }
    }
}

#[derive(Deserialize, Clone, Debug)]
#[serde(default)]
pub struct PollConfig {
    pub interval_ms: u64,
    pub store_every_s: u32,
}

impl Default for PollConfig {
    fn default() -> Self {
        Self { interval_ms: 1000, store_every_s: 30 }
    }
}

#[derive(Deserialize, Clone, Debug)]
#[serde(default)]
pub struct StorageConfig {
    pub path: PathBuf,
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self { path: PathBuf::from("/var/lib/shedwatch/shedwatch.db") }
    }
}

#[derive(Deserialize, Clone, Debug)]
#[serde(default)]
pub struct HttpConfig {
    pub bind: String,
}

impl Default for HttpConfig {
    fn default() -> Self {
        Self { bind: "0.0.0.0:8080".into() }
    }
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct DiscordConfig {
    pub webhook_url: Option<String>,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(default)]
pub struct AlertsConfig {
    pub grid_debounce_s: u64,
    pub soc_thresholds: Vec<u8>,
    pub soc_hysteresis: u8,
    pub soc_notify_recovery: bool,
    pub faults: bool,
    pub comms_lost_after_s: u64,
    /// During an outage, alert once when the estimated runtime drops low.
    pub outage_runtime: bool,
    /// Runtime (minutes) below which the outage alert fires (1..=600).
    pub outage_runtime_min: u32,
    /// Each evening, alert if the battery could not carry a typical night to sunrise.
    pub evening_check: bool,
    /// Local time ("HH:MM") of the evening check.
    pub evening_check_at: String,
    /// Each morning, send a summary of yesterday.
    pub daily_summary: bool,
    /// Local time ("HH:MM") of the daily summary.
    pub daily_summary_at: String,
}

/// Parses a local wall-clock time "HH:MM" (24 h).
pub fn parse_hhmm(s: &str) -> Option<NaiveTime> {
    NaiveTime::parse_from_str(s, "%H:%M").ok()
}

impl Default for AlertsConfig {
    fn default() -> Self {
        Self {
            grid_debounce_s: 5,
            soc_thresholds: vec![50, 20],
            soc_hysteresis: 5,
            soc_notify_recovery: true,
            faults: true,
            comms_lost_after_s: 60,
            outage_runtime: true,
            outage_runtime_min: 60,
            evening_check: true,
            evening_check_at: "21:00".into(),
            daily_summary: true,
            daily_summary_at: "07:00".into(),
        }
    }
}

/// The installed hardware, for the Energy panel's sizing and night planner.
#[derive(Deserialize, serde::Serialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct SystemConfig {
    /// Inverter continuous rating (W).
    pub inverter_w: f64,
    /// Usable battery energy at 100% (kWh); unset uses the estimate from discharge data.
    pub battery_kwh: Option<f64>,
    /// Solar array size (kWp), for reference.
    pub pv_kwp: Option<f64>,
    /// SoC (%) at which the inverter shuts the battery off.
    pub shutdown_soc: u8,
    /// Round-trip share of battery energy that reaches the home (inverter and battery losses).
    pub efficiency: f64,
}

impl Default for SystemConfig {
    fn default() -> Self {
        Self { inverter_w: 5000.0, battery_kwh: None, pv_kwp: None, shutdown_soc: 20, efficiency: 0.92 }
    }
}

/// A prepaid block tariff in force from a local date. Amounts exclude VAT.
#[derive(Deserialize, serde::Serialize, Clone, Debug, PartialEq)]
pub struct Tariff {
    /// Local date this tariff applies from ("YYYY-MM-DD").
    #[serde(with = "ymd")]
    pub from: NaiveDate,
    /// Added to every amount (0 if the amounts already include it).
    #[serde(default = "default_vat")]
    pub vat: f64,
    /// R per month, prorated by days.
    #[serde(default)]
    pub fixed_monthly: f64,
    /// R per day.
    #[serde(default)]
    pub fixed_daily: f64,
    /// Per calendar month: (kWh in this block, R/kWh); the last block's size is ignored.
    pub blocks: Vec<(f64, f64)>,
}

fn default_vat() -> f64 {
    0.15
}

mod ymd {
    use chrono::NaiveDate;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(d: &NaiveDate, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&d.format("%Y-%m-%d").to_string())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<NaiveDate, D::Error> {
        let text = String::deserialize(d)?;
        NaiveDate::parse_from_str(&text, "%Y-%m-%d")
            .map_err(|_| serde::de::Error::custom(format!("expected a date like \"2026-07-01\", got \"{text}\"")))
    }
}

fn validate_tariffs(tariffs: &mut [Tariff]) -> anyhow::Result<()> {
    for t in tariffs.iter() {
        let at = t.from.format("%Y-%m-%d");
        anyhow::ensure!(!t.blocks.is_empty(), "invalid config: tariff from {at}: blocks must not be empty");
        anyhow::ensure!(
            (0.0..1.0).contains(&t.vat),
            "invalid config: tariff from {at}: vat must be in [0, 1) (got {})",
            t.vat
        );
        anyhow::ensure!(
            t.fixed_monthly >= 0.0 && t.fixed_daily >= 0.0,
            "invalid config: tariff from {at}: fixed charges must be >= 0"
        );
        let last = t.blocks.len() - 1;
        for (i, &(size, price)) in t.blocks.iter().enumerate() {
            anyhow::ensure!(price >= 0.0, "invalid config: tariff from {at}: block prices must be >= 0");
            anyhow::ensure!(
                i == last || size > 0.0,
                "invalid config: tariff from {at}: block sizes must be > 0 (except the last)"
            );
        }
    }
    tariffs.sort_by_key(|t| t.from);
    if let Some(w) = tariffs.windows(2).find(|w| w[0].from == w[1].from) {
        anyhow::bail!("invalid config: two tariffs from {}", w[0].from.format("%Y-%m-%d"));
    }
    Ok(())
}

/// The first non-empty of env `new`, then the pre-rename name `old`.
pub fn env_var_with(new: &str, old: &str, get: impl Fn(&str) -> Option<String>) -> Option<String> {
    [new, old].into_iter().find_map(|k| get(k).filter(|v| !v.is_empty()))
}

/// `env_var_with` over the process environment.
pub fn env_var(new: &str, old: &str) -> Option<String> {
    env_var_with(new, old, |k| std::env::var(k).ok())
}

impl Config {
    /// Load config from `path`; env `SHEDWATCH_DISCORD_WEBHOOK` (or the old
    /// `SUNSYNK_DISCORD_WEBHOOK`) overrides `discord.webhook_url`.
    pub fn load(path: &Path) -> anyhow::Result<Config> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("reading config file {}", path.display()))?;
        let mut cfg: Config = toml::from_str(&text).map_err(|e| {
            // The toml error's Display quotes the source line, which may hold
            // the webhook secret; report only position and message.
            let (line, col) = e
                .span()
                .map(|s| {
                    let before = &text[..s.start.min(text.len())];
                    let line = before.matches('\n').count() + 1;
                    let col = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
                    (line, col)
                })
                .unwrap_or((0, 0));
            anyhow::anyhow!(
                "parsing config file {} (line {line}, column {col}): {}",
                path.display(),
                e.message()
            )
        })?;
        anyhow::ensure!(
            cfg.poll.interval_ms >= 100,
            "invalid config: poll.interval_ms must be >= 100 (got {})",
            cfg.poll.interval_ms
        );
        anyhow::ensure!(
            cfg.poll.store_every_s >= 1,
            "invalid config: poll.store_every_s must be >= 1 (got {})",
            cfg.poll.store_every_s
        );
        anyhow::ensure!(
            (1..=600).contains(&cfg.alerts.outage_runtime_min),
            "invalid config: alerts.outage_runtime_min must be in 1..=600 (got {})",
            cfg.alerts.outage_runtime_min
        );
        for (key, value) in [
            ("evening_check_at", &cfg.alerts.evening_check_at),
            ("daily_summary_at", &cfg.alerts.daily_summary_at),
        ] {
            anyhow::ensure!(
                parse_hhmm(value).is_some(),
                "invalid config: alerts.{key} must be a local time \"HH:MM\" (got \"{value}\")"
            );
        }
        let sys = &cfg.system;
        anyhow::ensure!(sys.inverter_w > 0.0, "invalid config: system.inverter_w must be > 0");
        anyhow::ensure!(
            sys.battery_kwh.is_none_or(|k| k > 0.0),
            "invalid config: system.battery_kwh must be > 0"
        );
        anyhow::ensure!(sys.shutdown_soc <= 90, "invalid config: system.shutdown_soc must be <= 90");
        anyhow::ensure!(
            sys.efficiency > 0.5 && sys.efficiency <= 1.0,
            "invalid config: system.efficiency must be in (0.5, 1]"
        );
        validate_tariffs(&mut cfg.tariff)?;
        if let Some(url) = env_var("SHEDWATCH_DISCORD_WEBHOOK", "SUNSYNK_DISCORD_WEBHOOK") {
            cfg.discord.webhook_url = Some(url);
        }
        Ok(cfg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn env_prefers_new_name_and_falls_back_to_old() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string())
        };
        assert_eq!(
            env_var_with("SHEDWATCH_X", "SUNSYNK_X", env(&[("SHEDWATCH_X", "new"), ("SUNSYNK_X", "old")])),
            Some("new".into())
        );
        assert_eq!(env_var_with("SHEDWATCH_X", "SUNSYNK_X", env(&[("SUNSYNK_X", "old")])), Some("old".into()));
        assert_eq!(env_var_with("SHEDWATCH_X", "SUNSYNK_X", env(&[("SHEDWATCH_X", "")])), None);
        assert_eq!(env_var_with("SHEDWATCH_X", "SUNSYNK_X", env(&[])), None);
    }

    #[test]
    fn defaults_match_spec() {
        let c: Config = toml::from_str("").unwrap();
        assert_eq!(c.serial.port, "/dev/ttyUSB0");
        assert_eq!((c.serial.baud, c.serial.slave_id, c.serial.timeout_ms), (9600, 1, 500));
        assert_eq!((c.poll.interval_ms, c.poll.store_every_s), (1000, 30));
        assert_eq!(c.storage.path, PathBuf::from("/var/lib/shedwatch/shedwatch.db"));
        assert_eq!(c.http.bind, "0.0.0.0:8080");
        assert_eq!(c.discord.webhook_url, None);
        assert_eq!(c.alerts.soc_thresholds, vec![50, 20]);
        assert_eq!((c.alerts.grid_debounce_s, c.alerts.soc_hysteresis, c.alerts.comms_lost_after_s), (5, 5, 60));
        assert!(c.alerts.soc_notify_recovery && c.alerts.faults);
    }

    #[test]
    fn partial_file_overrides_only_given_keys() {
        let c: Config = toml::from_str("[serial]\nport = \"simulate\"\n[alerts]\nsoc_thresholds = [40]").unwrap();
        assert_eq!(c.serial.port, "simulate");
        assert_eq!(c.serial.baud, 9600);
        assert_eq!(c.alerts.soc_thresholds, vec![40]);
    }

    fn load_str(text: &str) -> anyhow::Result<Config> {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.toml");
        std::fs::write(&p, text).unwrap();
        Config::load(&p)
    }

    #[test]
    fn rejects_zero_poll_interval() {
        let e = format!("{:#}", load_str("[poll]\ninterval_ms = 0").unwrap_err());
        assert!(e.contains("poll.interval_ms") && e.contains("100"), "{e}");
        assert!(load_str("[poll]\ninterval_ms = 99").is_err());
        assert!(load_str("[poll]\ninterval_ms = 100").is_ok());
    }

    #[test]
    fn rejects_zero_store_every() {
        let e = format!("{:#}", load_str("[poll]\nstore_every_s = 0").unwrap_err());
        assert!(e.contains("poll.store_every_s"), "{e}");
        assert!(load_str("[poll]\nstore_every_s = 1").is_ok());
    }

    #[test]
    fn system_defaults_and_validation() {
        let c: Config = toml::from_str("").unwrap();
        assert_eq!(c.system, SystemConfig::default());
        assert!(load_str("[system]\nbattery_kwh = 10.6\nshutdown_soc = 15").is_ok());
        assert!(load_str("[system]\nbattery_kwh = 0").is_err());
        assert!(load_str("[system]\nefficiency = 1.2").is_err());
        assert!(load_str("[system]\nshutdown_soc = 95").is_err());
    }

    #[test]
    fn outage_runtime_defaults_and_validation() {
        let c: Config = toml::from_str("").unwrap();
        assert!(c.alerts.outage_runtime);
        assert_eq!(c.alerts.outage_runtime_min, 60);
        let c = load_str("[alerts]\noutage_runtime = false\noutage_runtime_min = 600").unwrap();
        assert!(!c.alerts.outage_runtime);
        assert_eq!(c.alerts.outage_runtime_min, 600);
        assert!(load_str("[alerts]\noutage_runtime_min = 1").is_ok());
        let e = format!("{:#}", load_str("[alerts]\noutage_runtime_min = 0").unwrap_err());
        assert!(e.contains("alerts.outage_runtime_min"), "{e}");
        assert!(load_str("[alerts]\noutage_runtime_min = 601").is_err());
    }

    #[test]
    fn scheduled_alert_defaults_and_validation() {
        let c: Config = toml::from_str("").unwrap();
        assert!(c.alerts.evening_check && c.alerts.daily_summary);
        assert_eq!((c.alerts.evening_check_at.as_str(), c.alerts.daily_summary_at.as_str()), ("21:00", "07:00"));
        let c = load_str("[alerts]\nevening_check = false\nevening_check_at = \"20:30\"\ndaily_summary_at = \"06:05\"").unwrap();
        assert!(!c.alerts.evening_check);
        assert_eq!((c.alerts.evening_check_at.as_str(), c.alerts.daily_summary_at.as_str()), ("20:30", "06:05"));
        for bad in ["24:00", "9pm", "", "21:60", "21:00:00"] {
            let e = format!("{:#}", load_str(&format!("[alerts]\nevening_check_at = \"{bad}\"")).unwrap_err());
            assert!(e.contains("alerts.evening_check_at"), "{bad}: {e}");
        }
        let e = format!("{:#}", load_str("[alerts]\ndaily_summary_at = \"7\"").unwrap_err());
        assert!(e.contains("alerts.daily_summary_at"), "{e}");
        assert_eq!(parse_hhmm("05:20"), NaiveTime::from_hms_opt(5, 20, 0));
        assert_eq!(parse_hhmm("5:20"), NaiveTime::from_hms_opt(5, 20, 0));
    }

    const TARIFF: &str = "[[tariff]]\nfrom = \"2026-07-01\"\nvat = 0.15\nfixed_monthly = 210.0\n\
        blocks = [[350, 2.9046], [150, 3.3318], [0, 3.7964]]\n";

    #[test]
    fn parses_tariff_block() {
        let c = load_str(TARIFF).unwrap();
        assert_eq!(c.tariff.len(), 1);
        let t = &c.tariff[0];
        assert_eq!(t.from, NaiveDate::from_ymd_opt(2026, 7, 1).unwrap());
        assert_eq!((t.vat, t.fixed_monthly, t.fixed_daily), (0.15, 210.0, 0.0));
        assert_eq!(t.blocks, vec![(350.0, 2.9046), (150.0, 3.3318), (0.0, 3.7964)]);
        let j = serde_json::to_value(t).unwrap();
        assert_eq!(j["from"], "2026-07-01");
        assert_eq!(j["blocks"][1][0], 150.0);
        // vat defaults to 0.15, no tariff by default
        let d = load_str("[[tariff]]\nfrom = \"2026-07-01\"\nblocks = [[0, 3.0]]").unwrap();
        assert_eq!(d.tariff[0].vat, 0.15);
        assert!(load_str("").unwrap().tariff.is_empty());
    }

    #[test]
    fn example_config_tariff_parses() {
        let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/deploy/config.example.toml")).unwrap();
        assert!(load_str(&text).unwrap().tariff.is_empty(), "example tariff should be commented out");
        let start = text.find("# [[tariff]]").expect("example has a commented [[tariff]]");
        let uncommented: String =
            text[start..].lines().map(|l| l.strip_prefix("# ").unwrap_or(l)).collect::<Vec<_>>().join("\n");
        let c = load_str(&format!("{}\n{uncommented}", &text[..start])).unwrap();
        assert_eq!(c.tariff[0].blocks, vec![(350.0, 2.9046), (150.0, 3.3318), (0.0, 3.7964)]);
        assert_eq!(c.tariff[0].fixed_monthly, 210.0);
    }

    #[test]
    fn tariff_validation() {
        let e = format!("{:#}", load_str("[[tariff]]\nfrom = \"2026-07-01\"\nblocks = []").unwrap_err());
        assert!(e.contains("blocks"), "{e}");
        let e = format!("{:#}", load_str(&TARIFF.replace("vat = 0.15", "vat = 1.0")).unwrap_err());
        assert!(e.contains("vat"), "{e}");
        assert!(load_str(&TARIFF.replace("vat = 0.15", "vat = 0.0")).is_ok());
        assert!(load_str(&TARIFF.replace("2.9046", "-1")).is_err());
        assert!(load_str(&TARIFF.replace("[350,", "[0,")).is_err());
        assert!(load_str(&TARIFF.replace("2026-07-01", "2026-13-01")).is_err());
        let e = format!("{:#}", load_str(&format!("{TARIFF}{TARIFF}")).unwrap_err());
        assert!(e.contains("two tariffs"), "{e}");
        let later = TARIFF.replace("2026-07-01", "2027-07-01");
        let c = load_str(&format!("{later}{TARIFF}")).unwrap();
        assert_eq!(c.tariff[0].from, NaiveDate::from_ymd_opt(2026, 7, 1).unwrap(), "sorted by from");
    }

    #[test]
    fn parse_error_does_not_echo_secret() {
        let e = format!(
            "{:#}",
            load_str("[discord]\nwebhook_url = https://discord.com/api/webhooks/SECRET\n").unwrap_err()
        );
        assert!(!e.contains("SECRET"), "{e}");
        assert!(e.contains("c.toml") && e.contains("line 2"), "{e}");
    }
}
