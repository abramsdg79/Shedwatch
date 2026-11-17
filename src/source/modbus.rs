use std::time::Duration;

use anyhow::{Context as _, anyhow};
use tokio_modbus::client::{Context, Reader, rtu};
use tokio_modbus::Slave;
use tokio_serial::SerialStream;

use crate::config::SerialConfig;
use crate::reading::Reading;
use crate::registers::{BLOCK1, BLOCK2, decode};
use crate::settings::{CLOCK_BLOCK, SETTINGS_BLOCK, Settings};

const RECONNECT_TIMEOUT: Duration = Duration::from_secs(2);

pub struct ModbusSource {
    cfg: SerialConfig,
    /// `None` while the serial port is not open (e.g. adapter unplugged at startup).
    ctx: Option<Context>,
    last_open_err: String,
}

impl ModbusSource {
    pub fn open(cfg: &SerialConfig) -> anyhow::Result<Self> {
        Ok(Self { cfg: cfg.clone(), ctx: Some(Self::connect(cfg)?), last_open_err: String::new() })
    }

    /// Like `open`, but a failed open starts the source disconnected; reads fail
    /// until `reconnect` succeeds.
    pub fn open_lenient(cfg: &SerialConfig) -> Self {
        match Self::connect(cfg) {
            Ok(ctx) => Self { cfg: cfg.clone(), ctx: Some(ctx), last_open_err: String::new() },
            Err(e) => {
                tracing::warn!("serial port not open, will keep retrying: {e:#}");
                Self { cfg: cfg.clone(), ctx: None, last_open_err: format!("{e:#}") }
            }
        }
    }

    fn connect(cfg: &SerialConfig) -> anyhow::Result<Context> {
        let stream = SerialStream::open(
            &tokio_serial::new(&cfg.port, cfg.baud)
                .data_bits(tokio_serial::DataBits::Eight)
                .parity(tokio_serial::Parity::None)
                .stop_bits(tokio_serial::StopBits::One)
                .flow_control(tokio_serial::FlowControl::None),
        )
        .with_context(|| format!("opening serial port {}", cfg.port))?;
        Ok(rtu::attach_slave(stream, Slave(cfg.slave_id)))
    }

    /// Re-open the serial port and re-attach the Modbus client. The open is
    /// blocking, so it runs on the blocking pool and is bounded by a timeout.
    pub async fn reconnect(&mut self) -> anyhow::Result<()> {
        let cfg = self.cfg.clone();
        let open = tokio::task::spawn_blocking(move || Self::connect(&cfg));
        let res = tokio::time::timeout(RECONNECT_TIMEOUT, open)
            .await
            .map_err(|_| anyhow!("timeout reopening serial port after {RECONNECT_TIMEOUT:?}"))?
            .map_err(|e| anyhow!("reopen task failed: {e}"))?;
        match res {
            Ok(ctx) => {
                self.ctx = Some(ctx);
                self.last_open_err.clear();
                Ok(())
            }
            Err(e) => {
                self.ctx = None;
                self.last_open_err = format!("{e:#}");
                Err(e)
            }
        }
    }

    async fn read_block(&mut self, (start, count): (u16, u16)) -> anyhow::Result<Vec<u16>> {
        let timeout = Duration::from_millis(self.cfg.timeout_ms);
        let ctx = self
            .ctx
            .as_mut()
            .ok_or_else(|| anyhow!("serial port not open: {}", self.last_open_err))?;
        // Only function 0x03 (read holding registers) is ever used.
        tokio::time::timeout(timeout, ctx.read_holding_registers(start, count))
            .await
            .map_err(|_| anyhow!("timeout reading registers {start}+{count} after {} ms", self.cfg.timeout_ms))?
            .map_err(|e| anyhow!("transport error reading registers {start}+{count}: {e}"))?
            .map_err(|e| anyhow!("modbus exception reading registers {start}+{count}: {e}"))
    }

    /// Read both raw register blocks.
    pub async fn read_raw(&mut self) -> anyhow::Result<(Vec<u16>, Vec<u16>)> {
        let b1 = self.read_block(BLOCK1).await?;
        let b2 = self.read_block(BLOCK2).await?;
        Ok((b1, b2))
    }

    /// Read the battery and System Mode settings (read-only).
    pub async fn read_settings(&mut self) -> anyhow::Result<Settings> {
        let b = self.read_block(SETTINGS_BLOCK).await?;
        crate::settings::decode(&b)
    }

    /// Read the inverter's clock (read-only); `None` if it holds no valid date.
    pub async fn read_clock(&mut self) -> anyhow::Result<Option<chrono::NaiveDateTime>> {
        Ok(crate::settings::decode_clock(&self.read_clock_raw().await?))
    }

    /// Registers 22..=24 as read (used by `probe`).
    pub async fn read_clock_raw(&mut self) -> anyhow::Result<Vec<u16>> {
        self.read_block(CLOCK_BLOCK).await
    }

    pub async fn read(&mut self) -> anyhow::Result<Reading> {
        let (b1, b2) = self.read_raw().await?;
        let ts_ms = crate::clock::now_ms();
        Ok(decode(ts_ms, &b1, &b2)?)
    }
}
