use std::path::PathBuf;
use std::process;
use std::sync::atomic::{AtomicBool, Ordering};

use clap::{Parser, ValueEnum};

use ac_rpm_led::config::AppConfig;
use ac_rpm_led::engine::{print_cli_tick, RpmLedEngine};
use ac_rpm_led::led::discovery::discover_wled_devices;
use ac_rpm_led::led::wled::{WledConfig, WledTransport};
use ac_rpm_led::led::{build_provider, LedConfig};
use ac_rpm_led::mapper::RpmMapper;
use ac_rpm_led::telemetry::assetto_corsa::AssettoCorsaTelemetry;
use ac_rpm_led::telemetry::simulated::SimulatedTelemetry;
use ac_rpm_led::telemetry::TelemetryProvider;

const DEFAULT_CONFIG_PATH: &str = "config.toml";

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliWledTransport {
    Udp,
    Http,
}

impl From<CliWledTransport> for WledTransport {
    fn from(value: CliWledTransport) -> Self {
        match value {
            CliWledTransport::Udp => Self::Udp,
            CliWledTransport::Http => Self::Http,
        }
    }
}

/// Monitor Assetto Corsa engine RPM via shared memory and drive LED strips (WLED / Console).
#[derive(Debug, Parser)]
#[command(name = "ac-rpm-led", version, about)]
struct Cli {
    /// Path to a TOML configuration file (loads `config.toml` automatically if it exists).
    #[arg(short, long, value_name = "PATH")]
    config: Option<PathBuf>,

    /// Generate a default TOML configuration file and exit.
    #[arg(long, value_name = "PATH", num_args = 0..=1, default_missing_value = DEFAULT_CONFIG_PATH)]
    init_config: Option<PathBuf>,

    /// Scan the local network via mDNS for ESP32 devices running WLED and exit.
    #[arg(long)]
    discover_wled: bool,

    /// Use simulated telemetry instead of Assetto Corsa shared memory (works on macOS/Linux/Windows).
    #[arg(long)]
    simulate: bool,

    /// Force Console (stdout) LED output instead of the configured hardware LED provider.
    #[arg(long)]
    console: bool,

    /// Override WLED ESP32 host/IP (switches LED provider to WLED).
    #[arg(long, value_name = "HOST")]
    wled_host: Option<String>,

    /// WLED transport mode when using WLED (`udp` realtime or `http` JSON API).
    #[arg(long, value_enum)]
    wled_transport: Option<CliWledTransport>,

    /// Number of LEDs in the WLED strip (UDP mode).
    #[arg(long, value_name = "COUNT")]
    wled_leds: Option<u16>,

    /// LED brightness (0..=255).
    #[arg(long)]
    brightness: Option<u8>,

    /// Enable smooth RGB interpolation between RPM zones.
    #[arg(long)]
    smooth: bool,

    /// Downward hysteresis margin as a percentage of max RPM (e.g. `1.5` = 1.5%).
    #[arg(long, value_name = "PERCENT")]
    hysteresis: Option<f32>,

    /// Override the car's dynamic rev limiter with a fixed RPM value.
    #[arg(long, value_name = "RPM")]
    max_rpm: Option<u32>,

    /// Polling interval in milliseconds (default: 20).
    #[arg(long, value_name = "MS")]
    poll_ms: Option<u64>,

    /// Stop automatically after N ticks (useful for testing/scripting).
    #[arg(long, value_name = "N")]
    max_ticks: Option<u64>,
}

fn load_config(cli: &Cli) -> AppConfig {
    let path = match &cli.config {
        Some(explicit) => Some(explicit.clone()),
        None => {
            let default_path = PathBuf::from(DEFAULT_CONFIG_PATH);
            default_path.exists().then_some(default_path)
        }
    };

    match path {
        Some(p) => match AppConfig::load_from_file(&p) {
            Ok(cfg) => {
                println!("Loaded configuration from {}", p.display());
                cfg
            }
            Err(err) => {
                eprintln!("Error: {err}");
                process::exit(1);
            }
        },
        None => AppConfig::default(),
    }
}

fn apply_cli_overrides(cfg: &mut AppConfig, cli: &Cli) {
    if let Some(poll_ms) = cli.poll_ms {
        cfg.telemetry.poll_interval_ms = poll_ms;
    }

    if cli.console {
        cfg.led = LedConfig::Console;
    } else if cli.wled_host.is_some()
        || cli.wled_transport.is_some()
        || cli.wled_leds.is_some()
        || cli.brightness.is_some()
    {
        let mut wled = match &cfg.led {
            LedConfig::Wled(existing) => existing.clone(),
            LedConfig::Console => WledConfig::default(),
        };
        if let Some(host) = &cli.wled_host {
            wled.host = host.clone();
        }
        if let Some(transport) = cli.wled_transport {
            wled.transport = transport.into();
        }
        if let Some(leds) = cli.wled_leds {
            wled.led_count = leds;
        }
        if let Some(brightness) = cli.brightness {
            wled.brightness = brightness;
        }
        cfg.led = LedConfig::Wled(wled);
    }

    if cli.smooth || cli.max_rpm.is_some() || cli.hysteresis.is_some() {
        cfg.rpm = RpmMapper::with_hysteresis(
            cfg.rpm.zones().to_vec(),
            cfg.rpm.fallback_max_rpm(),
            cli.max_rpm.or_else(|| cfg.rpm.max_rpm_override()),
            cli.smooth || cfg.rpm.smooth_gradient(),
            cli.hysteresis
                .map(|pct| pct / 100.0)
                .unwrap_or_else(|| cfg.rpm.hysteresis_ratio()),
        );
    }
}

fn main() {
    let cli = Cli::parse();

    if let Some(out_path) = cli.init_config {
        let default_cfg = AppConfig::default();
        if let Err(err) = default_cfg.save_to_file(&out_path) {
            eprintln!("Error: {err}");
            process::exit(1);
        }
        println!("Wrote default configuration to {}", out_path.display());
        return;
    }

    if cli.discover_wled {
        println!("Scanning local network for WLED ESP32 devices (mDNS)...");
        match discover_wled_devices(std::time::Duration::from_secs(3)) {
            Ok(devices) if devices.is_empty() => {
                println!("No WLED devices found on the local network.");
            }
            Ok(devices) => {
                for dev in devices {
                    println!(
                        "  - {} -> {} ({}:{})",
                        dev.name, dev.ip, dev.hostname, dev.port
                    );
                }
            }
            Err(err) => {
                eprintln!("Discovery error: {err}");
                process::exit(1);
            }
        }
        return;
    }

    let mut cfg = load_config(&cli);
    apply_cli_overrides(&mut cfg, &cli);

    let telemetry: Box<dyn TelemetryProvider> = if cli.simulate {
        Box::new(SimulatedTelemetry::default())
    } else {
        Box::new(AssettoCorsaTelemetry::new())
    };

    let led = match build_provider(&cfg.led) {
        Ok(provider) => provider,
        Err(err) => {
            eprintln!("LED provider error: {err}");
            process::exit(1);
        }
    };

    let mut engine = RpmLedEngine::new(
        telemetry,
        led,
        cfg.rpm.clone(),
        cfg.telemetry.poll_interval(),
    );

    if let Some(limit) = cli.max_ticks {
        let stop = AtomicBool::new(false);
        let mut count = 0u64;
        if let Err(err) = engine.run_until(&stop, |tick| {
            print_cli_tick(tick);
            count += 1;
            if count >= limit {
                stop.store(true, Ordering::Relaxed);
            }
        }) {
            eprintln!("Fatal error: {err}");
            process::exit(1);
        }
    } else if let Err(err) = engine.run_forever() {
        eprintln!("Fatal error: {err}");
        process::exit(1);
    }
}
