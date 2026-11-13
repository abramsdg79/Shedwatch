use std::time::Duration;

use anyhow::{Context as _, anyhow};
use tokio_modbus::client::{Context, Reader, rtu};
use tokio_modbus::Slave;
use tokio_serial::SerialStream;

use crate::config::SerialConfig;
use crate::reading::Reading;
use crate::registers::{BLOCK1, BLOCK2, decode};

pub struct ModbusSource {
    cfg: SerialConfig,
    ctx: Context,
}

impl ModbusSource {
    pub fn open(cfg: &SerialConfig) -> anyhow::Result<Self> {
        Ok(Self { cfg: cfg.clone(), ctx: Self::connect(cfg)? })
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

    /// Re-open the serial port and re-attach the Modbus client.
    pub fn reconnect(&mut self) -> anyhow::Result<()> {
        self.ctx = Self::connect(&self.cfg)?;
        Ok(())
    }

    async fn read_block(&mut self, (start, count): (u16, u16)) -> anyhow::Result<Vec<u16>> {
        let timeout = Duration::from_millis(self.cfg.timeout_ms);
        // Only function 0x03 (read holding registers) is ever used.
        tokio::time::timeout(timeout, self.ctx.read_holding_registers(start, count))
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

    pub async fn read(&mut self) -> anyhow::Result<Reading> {
        let (b1, b2) = self.read_raw().await?;
        let ts_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        Ok(decode(ts_ms, &b1, &b2)?)
    }
}
