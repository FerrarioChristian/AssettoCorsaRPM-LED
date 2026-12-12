use std::env;
use std::process;
use std::time::Duration;

use ac_rpm_led::engine::{RpmLedEngine, DEFAULT_POLL_INTERVAL};
use ac_rpm_led::led::wled::{WledConfig, WledTransport};
use ac_rpm_led::led::{build_provider, LedConfig};
use ac_rpm_led::mapper::RpmMapper;
use ac_rpm_led::telemetry::assetto_corsa::AssettoCorsaTelemetry;
use ac_rpm_led::telemetry::simulated::SimulatedTelemetry;
use ac_rpm_led::telemetry::TelemetryProvider;

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let simulate = args.iter().any(|arg| arg == "--simulate");
    let use_http = args.iter().any(|arg| arg == "--wled-http");
    let wled_host = args
        .windows(2)
        .find(|w| w[0] == "--wled")
        .map(|w| w[1].clone());

    let telemetry: Box<dyn TelemetryProvider> = if simulate {
        Box::new(SimulatedTelemetry::default())
    } else {
        match AssettoCorsaTelemetry::connect_or_wait(Duration::from_secs(1)) {
            Ok(ac) => Box::new(ac),
            Err(err) => {
                eprintln!("Error: {err}");
                process::exit(1);
            }
        }
    };

    let led_config = match wled_host {
        Some(host) => LedConfig::Wled(WledConfig {
            host,
            transport: if use_http {
                WledTransport::Http
            } else {
                WledTransport::Udp
            },
            ..WledConfig::default()
        }),
        None => LedConfig::Console,
    };

    let led = match build_provider(&led_config) {
        Ok(provider) => provider,
        Err(err) => {
            eprintln!("LED provider error: {err}");
            process::exit(1);
        }
    };

    let mut engine = RpmLedEngine::new(
        telemetry,
        led,
        RpmMapper::default(),
        DEFAULT_POLL_INTERVAL,
    );

    if let Err(err) = engine.run_forever() {
        eprintln!("Fatal error: {err}");
        process::exit(1);
    }
}
