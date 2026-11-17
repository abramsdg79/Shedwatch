use anyhow::Context;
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
        Self { path: PathBuf::from("/var/lib/sunsynk-monitor/sunsynk.db") }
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

impl Config {
    /// Load config from `path`; env `SUNSYNK_DISCORD_WEBHOOK` overrides `discord.webhook_url`.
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
        if let Ok(url) = std::env::var("SUNSYNK_DISCORD_WEBHOOK") {
            if !url.is_empty() {
                cfg.discord.webhook_url = Some(url);
            }
        }
        Ok(cfg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn defaults_match_spec() {
        let c: Config = toml::from_str("").unwrap();
        assert_eq!(c.serial.port, "/dev/ttyUSB0");
        assert_eq!((c.serial.baud, c.serial.slave_id, c.serial.timeout_ms), (9600, 1, 500));
        assert_eq!((c.poll.interval_ms, c.poll.store_every_s), (1000, 30));
        assert_eq!(c.storage.path, PathBuf::from("/var/lib/sunsynk-monitor/sunsynk.db"));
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
    fn parse_error_does_not_echo_secret() {
        let e = format!(
            "{:#}",
            load_str("[discord]\nwebhook_url = https://discord.com/api/webhooks/SECRET\n").unwrap_err()
        );
        assert!(!e.contains("SECRET"), "{e}");
        assert!(e.contains("c.toml") && e.contains("line 2"), "{e}");
    }
}
