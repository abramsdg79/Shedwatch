pub mod modbus;
pub mod sim;

#[cfg(test)]
use std::collections::VecDeque;
#[cfg(test)]
use std::sync::{Arc, Mutex};

use crate::config::SerialConfig;
use crate::reading::Reading;
use crate::settings::Settings;

pub use modbus::ModbusSource;
pub use sim::SimSource;

pub enum Source {
    Modbus(ModbusSource),
    Sim(SimSource),
    #[cfg(test)]
    Scripted {
        queue: VecDeque<anyhow::Result<Reading>>,
        reconnect_results: VecDeque<anyhow::Result<()>>,
        /// Time of every reconnect attempt.
        reconnects: Arc<Mutex<Vec<tokio::time::Instant>>>,
    },
}

impl Source {
    /// Strict: fails if the serial port cannot be opened (used by `probe`).
    pub fn from_config(cfg: &SerialConfig) -> anyhow::Result<Source> {
        if cfg.port == "simulate" {
            Ok(Source::Sim(SimSource::new()))
        } else {
            Ok(Source::Modbus(ModbusSource::open(cfg)?))
        }
    }

    /// Lenient: a missing serial port starts disconnected and the poller
    /// keeps reconnecting (used by the service).
    pub fn from_config_lenient(cfg: &SerialConfig) -> Source {
        if cfg.port == "simulate" {
            Source::Sim(SimSource::new())
        } else {
            Source::Modbus(ModbusSource::open_lenient(cfg))
        }
    }

    pub async fn read(&mut self) -> anyhow::Result<Reading> {
        match self {
            Source::Modbus(m) => m.read().await,
            Source::Sim(s) => Ok(s.read()),
            #[cfg(test)]
            Source::Scripted { queue, .. } => queue
                .pop_front()
                .unwrap_or_else(|| Err(anyhow::anyhow!("scripted source exhausted"))),
        }
    }

    /// The inverter's settings; `None` where the source has none.
    pub async fn read_settings(&mut self) -> anyhow::Result<Option<Settings>> {
        match self {
            Source::Modbus(m) => m.read_settings().await.map(Some),
            Source::Sim(_) => Ok(Some(crate::settings::simulated())),
            #[cfg(test)]
            Source::Scripted { .. } => Ok(None),
        }
    }

    /// The inverter's clock (registers 22..=24), read-only; `None` where the
    /// source has none or the registers hold no valid date.
    pub async fn read_clock(&mut self) -> anyhow::Result<Option<chrono::NaiveDateTime>> {
        match self {
            Source::Modbus(m) => m.read_clock().await,
            Source::Sim(s) => Ok(s.clock()),
            #[cfg(test)]
            Source::Scripted { .. } => Ok(None),
        }
    }

    pub async fn reconnect(&mut self) -> anyhow::Result<()> {
        match self {
            Source::Modbus(m) => m.reconnect().await,
            #[cfg(test)]
            Source::Scripted { reconnect_results, reconnects, .. } => {
                reconnects.lock().unwrap().push(tokio::time::Instant::now());
                reconnect_results.pop_front().unwrap_or(Ok(()))
            }
            _ => Ok(()),
        }
    }
}
