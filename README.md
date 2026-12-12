# AssettoCorsaRPM-LED

A modular Rust application that reads **Assetto Corsa** shared memory (`acpmf_physics` + `acpmf_static`) in real time and drives an LED strip (starting with **ESP32 + WLED**) according to how close the engine is to the active car's rev limiter.

## Features

- **Dynamic per-car rev limiter** — Automatically reads `currentMaxRpm` from `Local\acpmf_physics` and `maxRpm` / `carModel` from `Local\acpmf_static`, scaling RPM shift zones dynamically for every car (street cars, GT3, F1, etc.).
- **Wait for game startup** — Automatically waits until Assetto Corsa opens its shared memory instead of crashing if started before the game.
- **ESP32 WLED support** — Supports both:
  - **UDP Realtime (`DRGB` / `DNRGB`, port `21324`)** for ultra-low-latency updates, automatic keepalive, and smooth gradients without overwhelming the microcontroller.
  - **HTTP JSON API (`POST /json/state`, port `80`)** for controlling a specific WLED segment directly.
- **Extensible LED architecture** — Built around the `LedProvider` trait (`src/led/mod.rs`), making it straightforward to add future backends (OpenRGB, Philips Hue, Serial/Arduino, MQTT, Zled, etc.).
- **Configurable TOML zones & GUI-ready core** — Percentage-based RPM zones, colors, smooth gradient mode, and provider settings live in `config.toml` and in a library crate (`ac_rpm_led`) designed to plug directly into a future desktop GUI (`egui`/`eframe`, `iced`, or `tauri`).
- **Cross-platform simulation mode** — Includes a `--simulate` telemetry source so you can develop and test LED strips on macOS, Linux, or Windows without launching Assetto Corsa.

## Quick Start

### 1. Build

```bash
cargo build --release
```

### 2. Generate and customize `config.toml`

```bash
cargo run -- --init-config
```

Or copy [`config.example.toml`](config.example.toml) to `config.toml` and set your ESP32 WLED IP address (`host = "192.168.x.x"`).

### 3. Run

With Assetto Corsa (Windows) using `config.toml`:

```bash
cargo run --release
```

Quick CLI overrides (no config file needed):

```bash
# Test with simulated RPM in the terminal (any OS)
cargo run -- --simulate --console

# Drive an ESP32 running WLED over UDP realtime with simulated RPM
cargo run -- --simulate --wled-host 192.168.1.50 --wled-leds 60 --smooth

# Drive an ESP32 running WLED over HTTP JSON API
cargo run -- --wled-host 192.168.1.50 --wled-transport http
```

Run `cargo run -- --help` to see all CLI options.

## Architecture

```text
src/
├── lib.rs                      # Library crate (reusable by CLI and future GUI)
├── main.rs                     # CLI entry point (clap + config overrides)
├── config.rs                   # Serializable AppConfig (TOML load/save)
├── color.rs                    # Rgb type, linear interpolation & brightness scaling
├── mapper.rs                   # Dynamic percentage-based RPM zones & smooth gradients
├── engine.rs                   # Polling engine, deduplication, keepalive & EngineSnapshot
├── error.rs                    # Typed error hierarchy
├── telemetry/
│   ├── mod.rs                  # TelemetryProvider trait & TelemetrySample
│   ├── assetto_corsa.rs        # Windows shared memory reader (acpmf_physics + acpmf_static)
│   └── simulated.rs            # Simulated car telemetry for testing
└── led/
    ├── mod.rs                  # LedProvider trait, LedConfig enum & factory
    ├── console.rs              # Stdout debug provider
    └── wled.rs                 # ESP32 WLED provider (UDP DRGB/DNRGB + HTTP JSON API)
```

### Adding a New LED Provider

1. Create a new module under `src/led/` implementing `LedProvider` (`name`, `set_color`, and optional `keepalive_interval` / `shutdown`).
2. Add a serializable config variant to `LedConfig` in `src/led/mod.rs`.
3. Wire it into `build_provider()` in `src/led/mod.rs`.

## Roadmap

- [x] Structured Rust rewrite with modular telemetry & LED traits
- [x] Dynamic car rev limiter extraction (`acpmf_static` + `acpmf_physics`)
- [x] Automatic wait-for-game startup detection
- [x] ESP32 WLED provider (UDP Realtime + HTTP JSON API)
- [x] TOML configuration for colors, percentage zones, and smooth gradients
- [ ] Additional LED providers (OpenRGB, Philips Hue, Serial/USB, MQTT, Zled)
- [ ] Desktop GUI for live RPM preview and editing colors/thresholds interactively

## Credits

- Thanks to @dzosz for the original [Assetto Corsa telemetry](https://github.com/dzosz/OpenRacingHUD/blob/master/scripts/assetto_corsa_telemetry_reader.py) reference.
- Thanks to @jasonacox for [TinyTuya](https://github.com/jasonacox/tinytuya) used in the original Python prototype.
- Thanks to @zeroSal for helping out with the original Python scripts.
