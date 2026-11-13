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

impl Config {
    /// Load config from `path`; env `SUNSYNK_DISCORD_WEBHOOK` overrides `discord.webhook_url`.
    pub fn load(path: &Path) -> anyhow::Result<Config> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("reading config file {}", path.display()))?;
        let mut cfg: Config = toml::from_str(&text)
            .with_context(|| format!("parsing config file {}", path.display()))?;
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
}
