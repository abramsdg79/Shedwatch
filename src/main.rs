use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use shedwatch::config::Config;
use shedwatch::registers::{BLOCK1, BLOCK2, decode};
use shedwatch::source::Source;

#[derive(Parser)]
#[command(version, about = "Shedwatch: power-outage and battery monitor for Sunsynk / Deye inverters")]
struct Cli {
    /// Path to the TOML config file.
    #[arg(long, global = true, default_value = "/etc/shedwatch/config.toml")]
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
    /// Remove the Settings admin password and log everyone out, so a new one
    /// can be set in the app. Run as the service user:
    /// sudo -u shedwatch shedwatch reset-password
    ResetPassword,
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
        Cmd::ResetPassword => reset_password(&cli.config),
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
    // Lenient: an invalid [system]/[alerts]/[tariff] may be replaced by
    // settings saved in the app; start-up checks that.
    let cfg = Config::load_lenient(path)?;
    shedwatch::app::run(cfg, shedwatch::app::shutdown_signal()).await
}

fn reset_password(path: &std::path::Path) -> anyhow::Result<()> {
    use std::os::unix::fs::MetadataExt;
    // The effective uid of this process.
    shedwatch::auth::not_root(std::fs::metadata("/proc/self")?.uid())?;
    let cfg = Config::load(path)?;
    let store = shedwatch::store::Store::open(&cfg.storage.path)?;
    store.reset_admin()?;
    println!(
        "Admin password removed (the User password, if set, is kept) and every device logged out. Open the \
         Settings tab to set a new one; it asks for a setup code, which the monitor writes to its log: sudo journalctl -u shedwatch | grep 'setup code'"
    );
    Ok(())
}

async fn test_alert(path: &std::path::Path) -> anyhow::Result<()> {
    use shedwatch::event::{Event, EventKind};
    let cfg = Config::load(path)?;
    let url = cfg
        .discord
        .webhook_url
        .ok_or_else(|| anyhow::anyhow!("no Discord webhook configured (discord.webhook_url or SHEDWATCH_DISCORD_WEBHOOK)"))?;
    let host = std::fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "unknown host".into());
    let e = Event {
        id: None,
        ts_ms: shedwatch::clock::now_ms(),
        kind: EventKind::GridRestored,
        message: format!("🔔 Test alert from Shedwatch on {host}"),
        data: serde_json::json!({"text": host}),
    };
    shedwatch::discord::DiscordNotifier::send_once(&url, &e).await?;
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
            let ts_ms = shedwatch::clock::now_ms();
            decode(ts_ms, &b1, &b2)?
        }
        other => other.read().await?,
    };
    println!("{}", serde_json::to_string_pretty(&reading)?);
    match src.read_settings().await {
        Ok(Some(mut s)) => {
            print_block("settings", shedwatch::settings::SETTINGS_BLOCK.0, &s.raw);
            s.raw.clear();
            println!("{}", serde_json::to_string_pretty(&s)?);
        }
        Ok(None) => {}
        Err(e) => eprintln!("settings: {e:#}"),
    }
    let now = chrono::DateTime::from_timestamp_millis(shedwatch::clock::now_ms())
        .map(|t| t.format("%Y-%m-%d %H:%M:%S UTC").to_string())
        .unwrap_or_default();
    if let Source::Modbus(m) = &mut src {
        match m.read_clock_raw().await {
            Ok(b) => print_block("clock", shedwatch::settings::CLOCK_BLOCK.0, &b),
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
