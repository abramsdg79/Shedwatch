pub mod modbus;
pub mod sim;

#[cfg(test)]
use std::collections::VecDeque;
#[cfg(test)]
use std::sync::{Arc, atomic::AtomicUsize};

use crate::config::SerialConfig;
use crate::reading::Reading;

pub use modbus::ModbusSource;
pub use sim::SimSource;

pub enum Source {
    Modbus(ModbusSource),
    Sim(SimSource),
    #[cfg(test)]
    Scripted {
        queue: VecDeque<anyhow::Result<Reading>>,
        reconnects: Arc<AtomicUsize>,
    },
}

impl Source {
    pub fn from_config(cfg: &SerialConfig) -> anyhow::Result<Source> {
        if cfg.port == "simulate" {
            Ok(Source::Sim(SimSource::new()))
        } else {
            Ok(Source::Modbus(ModbusSource::open(cfg)?))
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

    pub async fn reconnect(&mut self) -> anyhow::Result<()> {
        match self {
            Source::Modbus(m) => m.reconnect(),
            #[cfg(test)]
            Source::Scripted { reconnects, .. } => {
                reconnects.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(())
            }
            _ => Ok(()),
        }
    }
}
