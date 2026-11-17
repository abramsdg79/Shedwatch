use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use sunsynk_monitor::config::Config;
use sunsynk_monitor::registers::{BLOCK1, BLOCK2, decode};
use sunsynk_monitor::source::Source;

#[derive(Parser)]
#[command(version, about = "Sunsynk inverter monitor")]
struct Cli {
    /// Path to the TOML config file.
    #[arg(long, global = true, default_value = "/etc/sunsynk-monitor/config.toml")]
    config: PathBuf,
    #[command(subcommand)]
    command: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the monitor (default).
    Run,
    /// Read both register blocks once and print them with the decoded reading.
    Probe,
    /// Send one test message to the configured Discord webhook.
    TestAlert,
}

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    let cli = Cli::parse();
    let result = match cli.command.unwrap_or(Cmd::Run) {
        Cmd::Run => run(&cli.config).await,
        Cmd::Probe => probe(&cli.config).await,
        Cmd::TestAlert => test_alert(&cli.config).await,
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run(path: &std::path::Path) -> anyhow::Result<()> {
    let cfg = Config::load(path)?;
    sunsynk_monitor::app::run(cfg, sunsynk_monitor::app::shutdown_signal()).await
}

async fn test_alert(path: &std::path::Path) -> anyhow::Result<()> {
    use sunsynk_monitor::event::{Event, EventKind};
    let cfg = Config::load(path)?;
    let url = cfg
        .discord
        .webhook_url
        .ok_or_else(|| anyhow::anyhow!("no Discord webhook configured (discord.webhook_url or SUNSYNK_DISCORD_WEBHOOK)"))?;
    let host = std::fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "unknown host".into());
    let e = Event {
        id: None,
        ts_ms: sunsynk_monitor::clock::now_ms(),
        kind: EventKind::GridRestored,
        message: format!("🔔 Test alert from sunsynk-monitor on {host}"),
        data: serde_json::json!({"text": host}),
    };
    sunsynk_monitor::discord::DiscordNotifier::send_once(&url, &e).await?;
    println!("sent");
    Ok(())
}

fn print_block(name: &str, start: u16, regs: &[u16]) {
    println!("{name}:");
    for (i, v) in regs.iter().enumerate() {
        println!("  {:>4}  0x{v:04x}  {v}", start as usize + i);
    }
}

async fn probe(path: &std::path::Path) -> anyhow::Result<()> {
    let cfg = Config::load(path)?;
    let mut src = Source::from_config(&cfg.serial)?;
    let reading = match &mut src {
        Source::Modbus(m) => {
            let (b1, b2) = m.read_raw().await?;
            print_block("block 1", BLOCK1.0, &b1);
            print_block("block 2", BLOCK2.0, &b2);
            let ts_ms = sunsynk_monitor::clock::now_ms();
            decode(ts_ms, &b1, &b2)?
        }
        other => other.read().await?,
    };
    println!("{}", serde_json::to_string_pretty(&reading)?);
    match src.read_settings().await {
        Ok(Some(mut s)) => {
            print_block("settings", sunsynk_monitor::settings::SETTINGS_BLOCK.0, &s.raw);
            s.raw.clear();
            println!("{}", serde_json::to_string_pretty(&s)?);
        }
        Ok(None) => {}
        Err(e) => eprintln!("settings: {e:#}"),
    }
    let now = chrono::DateTime::from_timestamp_millis(sunsynk_monitor::clock::now_ms())
        .map(|t| t.format("%Y-%m-%d %H:%M:%S UTC").to_string())
        .unwrap_or_default();
    if let Source::Modbus(m) = &mut src {
        match m.read_clock_raw().await {
            Ok(b) => print_block("clock", sunsynk_monitor::settings::CLOCK_BLOCK.0, &b),
            Err(e) => eprintln!("clock registers: {e:#}"),
        }
    }
    match src.read_clock().await {
        Ok(Some(t)) => println!("inverter clock: {} (this machine: {now})", t.format("%Y-%m-%d %H:%M:%S")),
        Ok(None) => println!("inverter clock: none or not a valid date"),
        Err(e) => eprintln!("clock: {e:#}"),
    }
    Ok(())
}
