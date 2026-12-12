use std::env;
use std::process;
use std::time::Duration;

use ac_rpm_led::engine::{RpmLedEngine, DEFAULT_POLL_INTERVAL};
use ac_rpm_led::led::console::ConsoleLedProvider;
use ac_rpm_led::mapper::RpmMapper;
use ac_rpm_led::telemetry::assetto_corsa::AssettoCorsaTelemetry;
use ac_rpm_led::telemetry::simulated::SimulatedTelemetry;
use ac_rpm_led::telemetry::TelemetryProvider;

fn main() {
    let simulate = env::args().any(|arg| arg == "--simulate");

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

    let led = ConsoleLedProvider::new();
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
