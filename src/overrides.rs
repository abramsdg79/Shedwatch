//! Settings saved in the app (database) replace whole sections of the config
//! file at start-up: `system`, `discord`, `alerts`, `tariff`. A stored section
//! that no longer parses or validates is ignored with a warning, so a bad save
//! can never stop the monitor starting. The webhook from the environment wins
//! over both.

use serde::Serialize;

use crate::config::{AlertsConfig, Config, DiscordConfig, SystemSpec, Tariff, validate_alerts, validate_tariffs};

/// The sections that can be saved in the app.
pub const SECTIONS: [&str; 4] = ["system", "discord", "alerts", "tariff"];

/// Where a section's values come from.
#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    #[default]
    File,
    App,
    Env,
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Sources {
    pub system: Source,
    pub discord: Source,
    pub alerts: Source,
    pub tariff: Source,
}

/// A parsed and validated section.
#[derive(Debug, Clone)]
pub enum Section {
    System(SystemSpec),
    Discord(DiscordConfig),
    Alerts(AlertsConfig),
    Tariff(Vec<Tariff>),
}

impl Section {
    /// The section as stored: only the known fields, normalised.
    pub fn to_json(&self) -> anyhow::Result<String> {
        Ok(match self {
            Section::System(v) => serde_json::to_string(v)?,
            Section::Discord(v) => serde_json::to_string(v)?,
            Section::Alerts(v) => serde_json::to_string(v)?,
            Section::Tariff(v) => serde_json::to_string(v)?,
        })
    }
}

/// Parses and validates one section's JSON with the same rules as the file.
pub fn parse_section(section: &str, json: &str) -> anyhow::Result<Section> {
    let bad = |e: serde_json::Error| anyhow::anyhow!("invalid {section} settings: {e}");
    Ok(match section {
        "system" => {
            let spec: SystemSpec = serde_json::from_str(json).map_err(bad)?;
            spec.resolve()?;
            Section::System(spec)
        }
        "discord" => {
            let d: DiscordConfig = serde_json::from_str(json).map_err(bad)?;
            if let Some(u) = d.webhook_url.as_deref() {
                anyhow::ensure!(u.starts_with("https://"), "invalid discord settings: the webhook URL must start with https://");
            }
            Section::Discord(d)
        }
        "alerts" => {
            let a: AlertsConfig = serde_json::from_str(json).map_err(bad)?;
            validate_alerts(&a)?;
            Section::Alerts(a)
        }
        "tariff" => {
            let mut t: Vec<Tariff> = serde_json::from_str(json).map_err(bad)?;
            validate_tariffs(&mut t)?;
            Section::Tariff(t)
        }
        other => anyhow::bail!("unknown settings section \"{other}\""),
    })
}

/// Puts a parsed section into `cfg`.
pub fn set_section(cfg: &mut Config, s: Section) -> anyhow::Result<()> {
    match s {
        Section::System(spec) => {
            cfg.system = spec.resolve()?;
            cfg.system_spec = spec;
        }
        Section::Discord(d) => cfg.discord = d,
        Section::Alerts(a) => cfg.alerts = a,
        Section::Tariff(t) => cfg.tariff = t,
    }
    Ok(())
}

/// Applies the stored sections to `cfg`, then the environment webhook.
pub fn apply(cfg: &mut Config, rows: &[(String, String)], env_webhook: Option<String>) -> Sources {
    let mut sources = Sources::default();
    for (section, json) in rows {
        let applied = parse_section(section, json).and_then(|s| set_section(cfg, s));
        match applied {
            Ok(()) => match section.as_str() {
                "system" => sources.system = Source::App,
                "discord" => sources.discord = Source::App,
                "alerts" => sources.alerts = Source::App,
                _ => sources.tariff = Source::App,
            },
            Err(e) => tracing::warn!("ignoring the {section} settings saved in the app: {e:#}"),
        }
    }
    if let Some(url) = env_webhook {
        cfg.discord.webhook_url = Some(url);
        sources.discord = Source::Env;
    }
    sources
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file_cfg() -> Config {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.toml");
        std::fs::write(
            &p,
            "[system]\nbattery_kwh = 10.6\n[discord]\nwebhook_url = \"https://file.invalid/x\"\n[alerts]\nsoc_thresholds = [40]\n",
        )
        .unwrap();
        Config::load(&p).unwrap()
    }

    fn row(s: &str, j: &str) -> (String, String) {
        (s.to_string(), j.to_string())
    }

    #[test]
    fn no_overrides_keeps_file() {
        let mut c = file_cfg();
        let before = format!("{c:?}");
        assert_eq!(apply(&mut c, &[], None), Sources::default());
        assert_eq!(format!("{c:?}"), before);
    }

    #[test]
    fn override_replaces_section() {
        let mut c = file_cfg();
        let rows = [
            row("system", r#"{"name":"Cabin","battery":[{"make":"Hubble","kwh":5.5,"count":2}]}"#),
            row("tariff", r#"[{"from":"2026-07-01","vat":0.15,"blocks":[[0,3.0]]}]"#),
            row("alerts", r#"{"soc_thresholds":[30,15]}"#),
            row("discord", r#"{"webhook_url":"https://app.invalid/y"}"#),
        ];
        let s = apply(&mut c, &rows, None);
        assert_eq!(s, Sources { system: Source::App, discord: Source::App, alerts: Source::App, tariff: Source::App });
        assert_eq!(c.system.name, "Cabin");
        // the whole section is replaced: the file's battery_kwh no longer applies
        assert_eq!(c.system.battery_kwh, Some(11.0));
        assert_eq!(c.tariff.len(), 1);
        assert_eq!(c.alerts.soc_thresholds, vec![30, 15]);
        assert_eq!(c.alerts.grid_debounce_s, 5, "unset alert fields take defaults");
        assert_eq!(c.discord.webhook_url.as_deref(), Some("https://app.invalid/y"));
    }

    #[test]
    fn invalid_override_ignored() {
        let mut c = file_cfg();
        let rows = [
            row("system", r#"{"battery":[{"kwh":-1}]}"#),
            row("alerts", r#"{"evening_check_at":"25:99"}"#),
            row("tariff", r#"not json"#),
            row("unknown", r#"{}"#),
        ];
        assert_eq!(apply(&mut c, &rows, None), Sources::default());
        assert_eq!(c.system.battery_kwh, Some(10.6));
        assert_eq!(c.alerts.soc_thresholds, vec![40]);
    }

    #[test]
    fn env_webhook_wins() {
        let mut c = file_cfg();
        let s = apply(&mut c, &[row("discord", r#"{"webhook_url":"https://app.invalid/y"}"#)], Some("https://env.invalid/z".into()));
        assert_eq!(s.discord, Source::Env);
        assert_eq!(c.discord.webhook_url.as_deref(), Some("https://env.invalid/z"));
    }

    #[test]
    fn parse_section_reports_errors() {
        assert!(parse_section("system", r#"{"name":"x"}"#).is_ok());
        let e = format!("{:#}", parse_section("alerts", r#"{"outage_runtime_min":0}"#).unwrap_err());
        assert!(e.contains("outage_runtime_min"), "{e}");
        assert!(parse_section("serial", "{}").is_err());
        let e = format!("{:#}", parse_section("tariff", r#"[{"from":"2026-07-01","blocks":[]}]"#).unwrap_err());
        assert!(e.contains("tariff") || e.contains("block"), "{e}");
    }
}
