# AssettoCorsaRPM-LED

A modular Rust application (CLI + native desktop GUI) that reads **Assetto Corsa** shared memory (`acpmf_physics` + `acpmf_static` + `acpmf_graphics`) in real time and drives an LED strip (**ESP32 + WLED**) according to how close the engine is to the active car's rev limiter.

## Features

- **Automatic game detection & reconnection** — Launch the app *before* or *after* Assetto Corsa; it automatically attaches when you enter a session and cleanly reconnects when you switch cars/tracks (e.g. via Content Manager).
- **Dynamic per-car rev limiter** — Automatically reads `currentMaxRpm` (`Local\acpmf_physics`), `maxRpm` / `carModel` / `track` (`Local\acpmf_static`), and session status (`Local\acpmf_graphics`). No manual car configuration required.
- **Anti-flicker rev-limiter hysteresis** — Downward hysteresis margin (default `1.5%`) prevents rapid color flickering when the engine bounces on the rev limiter while keeping upshift transitions instantaneous.
- **ESP32 WLED support + LAN auto-discovery** — Supports both:
  - **UDP Realtime (`DRGB` / `DNRGB`, port `21324`)** with automatic keepalive, per-LED **progressive shift-light bars** (`solid`, `left_to_right`, `edges_to_center` F1/GT3 style), and optional smooth gradients.
  - **HTTP JSON API (`POST /json/state`, port `80`)** for controlling a specific WLED segment directly.
  - **mDNS auto-discovery (`_wled._tcp.local.`)** to find your ESP32 IP automatically from the GUI or CLI (`--discover-wled`).
- **Native Desktop GUI (`egui` / `eframe`)** — Live virtual LED strip preview, zone spectrum bar, auto-detected car/limiter display, WLED IP + mDNS scan, brightness/LED count/port/polling controls, interactive percentage sliders, color pickers, hysteresis slider, and one-click `config.toml` saving.
- **Automated tag releases** — Pushing a version tag (`v*`, e.g. `git tag v0.2.0 && git push --tags`) runs tests + clippy and publishes prebuilt binaries for Windows, macOS, and Linux via GitHub Actions.
- **Extensible LED architecture** — Built around the `LedProvider` trait (`src/led/mod.rs`), ready for future backends (OpenRGB, Philips Hue, Serial/Arduino, MQTT, Zled, etc.).

## Quick Start

### Desktop GUI (Recommended)

```bash
cargo run --release --bin ac-rpm-led-gui
```

From the GUI you can:
1. Click **"Cerca WLED in rete"** (or enter your ESP32 IP manually).
2. Tune brightness, smooth gradient, anti-flicker hysteresis, percentage thresholds, and colors with live preview.
3. Click **"Salva config.toml"** to persist your settings.

### Headless CLI

```bash
# Scan your LAN for WLED ESP32 devices
cargo run --bin ac-rpm-led -- --discover-wled

# Generate a clean config.toml
cargo run --bin ac-rpm-led -- --init-config

# Run with Assetto Corsa (auto-waits and auto-reconnects)
cargo run --release --bin ac-rpm-led

# Test on any OS (macOS/Linux/Windows) with simulated RPM
cargo run --bin ac-rpm-led -- --simulate --console
cargo run --bin ac-rpm-led -- --simulate --wled-host 192.168.1.50 --wled-leds 60 --smooth
```

Run `cargo run --bin ac-rpm-led -- --help` for all CLI flags.

## Architecture

```text
src/
├── lib.rs                      # Core library crate shared by CLI and GUI
├── main.rs                     # Headless CLI binary (`ac-rpm-led`)
├── bin/
│   └── ac-rpm-led-gui.rs       # Native desktop GUI binary (`ac-rpm-led-gui`)
├── config.rs                   # Slim serializable AppConfig (TOML load/save)
├── color.rs                    # Rgb type, linear interpolation & brightness scaling
├── mapper.rs                   # Dynamic percentage-based RPM zones, gradients & hysteresis
├── engine.rs                   # Polling engine, deduplication, keepalive & EngineSnapshot
├── error.rs                    # Typed error hierarchy
├── telemetry/
│   ├── mod.rs                  # TelemetryProvider trait, TelemetrySample & GameStatus
│   ├── assetto_corsa.rs        # Non-blocking Windows shared memory reader (physics + static + graphics)
│   └── simulated.rs            # Simulated car telemetry for testing
└── led/
    ├── mod.rs                  # LedProvider trait, LedConfig enum & factory
    ├── console.rs              # Stdout debug provider
    ├── discovery.rs            # mDNS auto-discovery for WLED ESP32 devices
    └── wled.rs                 # ESP32 WLED provider (UDP DRGB/DNRGB + HTTP JSON API)
```

### Adding a New LED Provider

1. Create a new module under `src/led/` implementing `LedProvider` (`name`, `set_color`, and optional `keepalive_interval` / `shutdown`).
2. Add a serializable config variant to `LedConfig` in `src/led/mod.rs`.
3. Wire it into `build_provider()` in `src/led/mod.rs`.

## Roadmap

- [x] Structured Rust rewrite with modular telemetry & LED traits
- [x] Dynamic car rev limiter extraction (`acpmf_static` + `acpmf_physics`)
- [x] Non-blocking game auto-detection & session reconnection (`acpmf_graphics`)
- [x] Downward RPM hysteresis to eliminate rev-limiter flicker
- [x] ESP32 WLED provider (UDP Realtime + HTTP JSON API) + mDNS auto-discovery
- [x] Slim TOML configuration + native desktop GUI (`eframe` / `egui`)
- [ ] Additional LED providers (OpenRGB, Philips Hue, Serial/USB, MQTT, Zled)

## Credits

- Thanks to @dzosz for the original [Assetto Corsa telemetry](https://github.com/dzosz/OpenRacingHUD/blob/master/scripts/assetto_corsa_telemetry_reader.py) reference.
- Thanks to @jasonacox for [TinyTuya](https://github.com/jasonacox/tinytuya) used in the original Python prototype.
- Thanks to @zeroSal for helping out with the original Python scripts.
