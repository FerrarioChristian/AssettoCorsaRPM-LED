use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use eframe::egui;

use ac_rpm_led::color::Rgb;
use ac_rpm_led::config::AppConfig;
use ac_rpm_led::engine::{EngineSnapshot, RpmLedEngine};
use ac_rpm_led::led::discovery::{discover_wled_devices, DiscoveredWled};
use ac_rpm_led::led::wled::{
    WledConfig, WledTransport, DEFAULT_WLED_HTTP_PORT, DEFAULT_WLED_UDP_PORT,
};
use ac_rpm_led::led::{build_provider, LedConfig, LedProvider};
use ac_rpm_led::mapper::{MappedRpm, RpmMapper, RpmZone, StripLayout};
use ac_rpm_led::telemetry::assetto_corsa::AssettoCorsaTelemetry;
use ac_rpm_led::telemetry::simulated::SimulatedTelemetry;
use ac_rpm_led::telemetry::{GameStatus, TelemetryProvider};

const DEFAULT_CONFIG_PATH: &str = "config.toml";

const BG_PANEL: egui::Color32 = egui::Color32::from_rgb(17, 19, 24);
const BG_CARD: egui::Color32 = egui::Color32::from_rgb(24, 27, 34);
const BORDER_CARD: egui::Color32 = egui::Color32::from_rgb(42, 47, 58);
const TEXT_MUTED: egui::Color32 = egui::Color32::from_rgb(150, 158, 174);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TelemetryMode {
    AssettoCorsa,
    Simulated,
}

impl TelemetryMode {
    fn default_for_platform() -> Self {
        #[cfg(windows)]
        {
            Self::AssettoCorsa
        }
        #[cfg(not(windows))]
        {
            Self::Simulated
        }
    }
}

enum WorkerCommand {
    UpdateMapper(RpmMapper),
    RebuildPipeline {
        mode: TelemetryMode,
        led_config: LedConfig,
        poll_interval: Duration,
    },
    Shutdown,
}

#[derive(Debug, Clone)]
struct SharedEngineState {
    snapshot: EngineSnapshot,
    last_error: Option<String>,
}

impl Default for SharedEngineState {
    fn default() -> Self {
        Self {
            snapshot: EngineSnapshot::waiting(),
            last_error: None,
        }
    }
}

fn spawn_engine_worker(
    initial_mode: TelemetryMode,
    initial_config: AppConfig,
    shared: Arc<Mutex<SharedEngineState>>,
) -> (Sender<WorkerCommand>, JoinHandle<()>) {
    let (tx, rx) = mpsc::channel::<WorkerCommand>();

    let handle = thread::spawn(move || {
        worker_loop(initial_mode, initial_config, rx, shared);
    });

    (tx, handle)
}

fn build_telemetry_provider(mode: TelemetryMode) -> Box<dyn TelemetryProvider> {
    match mode {
        TelemetryMode::AssettoCorsa => Box::new(AssettoCorsaTelemetry::new()),
        TelemetryMode::Simulated => Box::new(SimulatedTelemetry::default()),
    }
}

type DynEngine = RpmLedEngine<Box<dyn TelemetryProvider>, Box<dyn LedProvider>>;

fn try_build_engine(
    mode: TelemetryMode,
    led_config: &LedConfig,
    mapper: RpmMapper,
    poll_interval: Duration,
) -> Result<DynEngine, String> {
    let telemetry = build_telemetry_provider(mode);
    let led = build_provider(led_config).map_err(|e| e.to_string())?;
    Ok(RpmLedEngine::new(telemetry, led, mapper, poll_interval))
}

fn worker_loop(
    mut mode: TelemetryMode,
    mut config: AppConfig,
    rx: Receiver<WorkerCommand>,
    shared: Arc<Mutex<SharedEngineState>>,
) {
    let mut engine = match try_build_engine(
        mode,
        &config.led,
        config.rpm.clone(),
        config.telemetry.poll_interval(),
    ) {
        Ok(e) => Some(e),
        Err(err) => {
            if let Ok(mut state) = shared.lock() {
                state.last_error = Some(err);
            }
            None
        }
    };

    loop {
        while let Ok(cmd) = rx.try_recv() {
            match cmd {
                WorkerCommand::UpdateMapper(mapper) => {
                    config.rpm = mapper.normalized();
                    if let Some(eng) = engine.as_mut() {
                        eng.set_mapper(config.rpm.clone());
                    }
                }
                WorkerCommand::RebuildPipeline {
                    mode: new_mode,
                    led_config,
                    poll_interval,
                } => {
                    mode = new_mode;
                    config.led = led_config;
                    config.telemetry.poll_interval_ms = poll_interval.as_millis().max(1) as u64;
                    match try_build_engine(mode, &config.led, config.rpm.clone(), poll_interval) {
                        Ok(new_eng) => {
                            engine = Some(new_eng);
                            if let Ok(mut state) = shared.lock() {
                                state.last_error = None;
                            }
                        }
                        Err(err) => {
                            engine = None;
                            if let Ok(mut state) = shared.lock() {
                                state.snapshot = EngineSnapshot::waiting();
                                state.last_error = Some(err);
                            }
                        }
                    }
                }
                WorkerCommand::Shutdown => {
                    if let Some(eng) = engine.as_mut() {
                        let _ = eng.led_mut().shutdown();
                    }
                    return;
                }
            }
        }

        if let Some(eng) = engine.as_mut() {
            match eng.tick() {
                Ok(tick) => {
                    let snapshot = tick.snapshot();
                    if let Ok(mut state) = shared.lock() {
                        state.snapshot = snapshot;
                        state.last_error = None;
                    }
                }
                Err(err) => {
                    if let Ok(mut state) = shared.lock() {
                        state.last_error = Some(err.to_string());
                    }
                    thread::sleep(Duration::from_millis(250));
                }
            }
        } else {
            thread::sleep(Duration::from_millis(100));
        }

        thread::sleep(config.telemetry.poll_interval());
    }
}

fn configure_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG_PANEL;
    visuals.window_fill = BG_CARD;
    visuals.extreme_bg_color = egui::Color32::from_rgb(14, 16, 21);
    visuals.widgets.noninteractive.bg_fill = BG_CARD;
    visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0_f32, BORDER_CARD);
    visuals.widgets.inactive.bg_fill = egui::Color32::from_rgb(33, 38, 48);
    visuals.widgets.hovered.bg_fill = egui::Color32::from_rgb(44, 51, 65);
    visuals.widgets.active.bg_fill = egui::Color32::from_rgb(56, 66, 84);
    visuals.selection.bg_fill = egui::Color32::from_rgb(52, 120, 246);
    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = egui::vec2(8.0, 7.0);
    style.spacing.button_padding = egui::vec2(10.0, 5.0);
    ctx.set_style(style);
}

fn card_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(BG_CARD)
        .stroke(egui::Stroke::new(1.0_f32, BORDER_CARD))
        .corner_radius(egui::CornerRadius::same(10))
        .inner_margin(egui::Margin::same(14))
}

struct RpmLedGuiApp {
    config: AppConfig,
    config_path: PathBuf,
    telemetry_mode: TelemetryMode,
    wled_draft: WledConfig,
    port_text: String,
    use_wled: bool,
    shared: Arc<Mutex<SharedEngineState>>,
    cmd_tx: Sender<WorkerCommand>,
    worker: Option<JoinHandle<()>>,
    discovered_wled: Vec<DiscoveredWled>,
    discovery_rx: Option<Receiver<Result<Vec<DiscoveredWled>, String>>>,
    discovery_status: Option<String>,
    save_banner: Option<(String, bool, Instant)>,
}

impl RpmLedGuiApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        configure_theme(&cc.egui_ctx);

        let config_path = PathBuf::from(DEFAULT_CONFIG_PATH);
        let config = if config_path.exists() {
            AppConfig::load_from_file(&config_path).unwrap_or_default()
        } else {
            AppConfig::default()
        };

        let (use_wled, wled_draft) = match &config.led {
            LedConfig::Wled(w) => (true, w.clone()),
            LedConfig::Console => (false, WledConfig::default()),
        };
        let port_text = wled_draft
            .port
            .map(|p| p.to_string())
            .unwrap_or_default();

        let telemetry_mode = TelemetryMode::default_for_platform();
        let shared = Arc::new(Mutex::new(SharedEngineState::default()));
        let (cmd_tx, worker) = spawn_engine_worker(telemetry_mode, config.clone(), shared.clone());

        Self {
            config,
            config_path,
            telemetry_mode,
            wled_draft,
            port_text,
            use_wled,
            shared,
            cmd_tx,
            worker: Some(worker),
            discovered_wled: Vec::new(),
            discovery_rx: None,
            discovery_status: None,
            save_banner: None,
        }
    }

    fn current_led_config(&self) -> LedConfig {
        if self.use_wled {
            LedConfig::Wled(self.wled_draft.clone())
        } else {
            LedConfig::Console
        }
    }

    fn push_pipeline_update(&mut self) {
        self.wled_draft.port = self.port_text.trim().parse::<u16>().ok();
        self.config.led = self.current_led_config();
        let _ = self.cmd_tx.send(WorkerCommand::RebuildPipeline {
            mode: self.telemetry_mode,
            led_config: self.config.led.clone(),
            poll_interval: self.config.telemetry.poll_interval(),
        });
    }

    fn push_mapper_update(&mut self) {
        self.config.rpm = self.config.rpm.clone().normalized();
        let _ = self
            .cmd_tx
            .send(WorkerCommand::UpdateMapper(self.config.rpm.clone()));
    }

    fn start_wled_discovery(&mut self) {
        if self.discovery_rx.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.discovery_rx = Some(rx);
        self.discovery_status = Some("Scansione rete locale mDNS in corso...".to_string());

        thread::spawn(move || {
            let res = discover_wled_devices(Duration::from_secs(3)).map_err(|e| e.to_string());
            let _ = tx.send(res);
        });
    }

    fn poll_discovery(&mut self) {
        let Some(rx) = &self.discovery_rx else {
            return;
        };

        match rx.try_recv() {
            Ok(Ok(devices)) => {
                if devices.is_empty() {
                    self.discovery_status =
                        Some("Nessun dispositivo WLED trovato via mDNS.".to_string());
                } else {
                    self.discovery_status = Some(format!(
                        "Trovati {} dispositivi WLED — clicca per selezionare:",
                        devices.len()
                    ));
                }
                self.discovered_wled = devices;
                self.discovery_rx = None;
            }
            Ok(Err(err)) => {
                self.discovery_status = Some(format!("Errore ricerca mDNS: {err}"));
                self.discovery_rx = None;
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => {
                self.discovery_rx = None;
            }
        }
    }

    fn save_config(&mut self) {
        self.wled_draft.port = self.port_text.trim().parse::<u16>().ok();
        self.config.led = self.current_led_config();
        self.config.rpm = self.config.rpm.clone().normalized();
        match self.config.save_to_file(&self.config_path) {
            Ok(()) => {
                self.save_banner = Some((
                    format!("Salvato in {}", self.config_path.display()),
                    true,
                    Instant::now(),
                ));
            }
            Err(err) => {
                self.save_banner = Some((
                    format!("Errore salvataggio: {err}"),
                    false,
                    Instant::now(),
                ));
            }
        }
    }
}

impl Drop for RpmLedGuiApp {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(WorkerCommand::Shutdown);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

impl eframe::App for RpmLedGuiApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_discovery();
        ctx.request_repaint_after(Duration::from_millis(33));

        let state = self.shared.lock().map(|s| s.clone()).unwrap_or_default();

        egui::TopBottomPanel::top("header_bar")
            .frame(
                egui::Frame::new()
                    .fill(BG_CARD)
                    .stroke(egui::Stroke::new(1.0_f32, BORDER_CARD))
                    .inner_margin(egui::Margin::symmetric(16, 10)),
            )
            .show(ctx, |ui| {
                self.render_header(ui, &state.snapshot);
            });

        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.add_space(6.0);

                    if let Some((msg, ok, at)) = &self.save_banner {
                        if at.elapsed() < Duration::from_secs(4) {
                            let col = if *ok {
                                egui::Color32::from_rgb(80, 220, 120)
                            } else {
                                egui::Color32::LIGHT_RED
                            };
                            ui.colored_label(col, msg);
                            ui.add_space(4.0);
                        }
                    }

                    if let Some(err) = &state.last_error {
                        egui::Frame::new()
                            .fill(egui::Color32::from_rgb(60, 24, 28))
                            .stroke(egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(160, 55, 65)))
                            .corner_radius(egui::CornerRadius::same(8))
                            .inner_margin(egui::Margin::symmetric(12, 8))
                            .show(ui, |ui| {
                                ui.colored_label(
                                    egui::Color32::from_rgb(255, 165, 165),
                                    format!("⚠ {err}"),
                                );
                            });
                        ui.add_space(8.0);
                    }

                    // 1. Live Telemetry & Virtual LED Strip Preview
                    card_frame().show(ui, |ui| {
                        self.render_live_dashboard(ui, &state.snapshot);
                    });

                    ui.add_space(10.0);

                    // 2. LED Controller Card
                    card_frame().show(ui, |ui| {
                        self.render_led_section(ui);
                    });

                    ui.add_space(10.0);

                    // 3. RPM Strip Effect & Zones Card
                    card_frame().show(ui, |ui| {
                        self.render_zones_section(ui, &state.snapshot);
                    });

                    ui.add_space(12.0);
                });
        });
    }
}

impl RpmLedGuiApp {
    fn render_header(&mut self, ui: &mut egui::Ui, snap: &EngineSnapshot) {
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new("AssettoCorsaRPM-LED")
                    .size(18.0)
                    .strong(),
            );

            ui.add_space(8.0);
            let (badge_text, badge_color) = if !snap.connected {
                (
                    "In attesa di AC...",
                    egui::Color32::from_rgb(235, 180, 50),
                )
            } else if self.telemetry_mode == TelemetryMode::Simulated {
                ("Simulazione", egui::Color32::from_rgb(80, 175, 255))
            } else {
                match snap.game_status {
                    GameStatus::Live => ("LIVE", egui::Color32::from_rgb(70, 215, 115)),
                    GameStatus::Pause => ("PAUSA", egui::Color32::from_rgb(235, 180, 50)),
                    GameStatus::Replay => ("REPLAY", egui::Color32::from_rgb(165, 150, 255)),
                    _ => ("Connesso", egui::Color32::LIGHT_GRAY),
                }
            };

            egui::Frame::new()
                .fill(badge_color.gamma_multiply(0.18))
                .stroke(egui::Stroke::new(1.0_f32, badge_color.gamma_multiply(0.6)))
                .corner_radius(egui::CornerRadius::same(12))
                .inner_margin(egui::Margin::symmetric(9, 3))
                .show(ui, |ui| {
                    ui.colored_label(badge_color, format!("● {badge_text}"));
                });

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let save_btn = egui::Button::new(
                    egui::RichText::new("Salva config.toml").strong(),
                )
                .fill(egui::Color32::from_rgb(40, 110, 225));
                if ui.add(save_btn).clicked() {
                    self.save_config();
                }

                let mut mode_changed = false;
                egui::ComboBox::from_id_salt("telemetry_mode")
                    .selected_text(match self.telemetry_mode {
                        TelemetryMode::AssettoCorsa => "Assetto Corsa (Auto)",
                        TelemetryMode::Simulated => "Simulazione",
                    })
                    .show_ui(ui, |ui| {
                        mode_changed |= ui
                            .selectable_value(
                                &mut self.telemetry_mode,
                                TelemetryMode::AssettoCorsa,
                                "Assetto Corsa (Auto)",
                            )
                            .changed();
                        mode_changed |= ui
                            .selectable_value(
                                &mut self.telemetry_mode,
                                TelemetryMode::Simulated,
                                "Simulazione",
                            )
                            .changed();
                    });
                if mode_changed {
                    self.push_pipeline_update();
                }
            });
        });
    }

    fn render_live_dashboard(&self, ui: &mut egui::Ui, snap: &EngineSnapshot) {
        // Top row: Big RPM readout + auto-detected telemetry pills
        ui.horizontal(|ui| {
            let rpm_text = if snap.connected {
                format!("{} RPM", snap.rpm)
            } else {
                "— RPM".to_string()
            };
            ui.label(egui::RichText::new(rpm_text).size(26.0).strong().monospace());

            if snap.connected {
                ui.label(
                    egui::RichText::new(format!(
                        "/ {}  ({:.1}%)",
                        snap.effective_max_rpm,
                        snap.rpm_ratio * 100.0
                    ))
                    .size(15.0)
                    .color(TEXT_MUTED)
                    .monospace(),
                );
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if snap.connected {
                    let gear_str = match snap.gear {
                        0 => "R".to_string(),
                        1 => "N".to_string(),
                        g if g > 1 => (g - 1).to_string(),
                        _ => "-".to_string(),
                    };
                    stat_pill(ui, "Marcia", &gear_str);
                    stat_pill(ui, "Velocità", &format!("{:.0} km/h", snap.speed_kmh));
                    if let Some(car) = &snap.car_model {
                        stat_pill(ui, "Auto", car);
                    }
                } else {
                    ui.label(
                        egui::RichText::new(
                            "Avvia Assetto Corsa (o passa a Simulazione in alto)",
                        )
                        .color(TEXT_MUTED),
                    );
                }
            });
        });

        ui.add_space(8.0);

        // Live visual LED strip preview
        let preview_leds = usize::from(self.wled_draft.led_count).clamp(8, 48);
        let preview_frame = if snap.connected {
            let mapped = MappedRpm {
                zone_index: self
                    .config
                    .rpm
                    .zones()
                    .iter()
                    .position(|z| z.label == snap.zone_label)
                    .unwrap_or(0),
                zone_label: snap.zone_label.clone(),
                color: snap.active_color,
                rpm_ratio: snap.rpm_ratio,
                effective_max_rpm: snap.effective_max_rpm.max(1),
            };
            self.config.rpm.render_strip(&mapped, preview_leds)
        } else {
            vec![Rgb::OFF; preview_leds]
        };

        let brightness = if self.use_wled {
            self.wled_draft.brightness
        } else {
            255
        };

        render_led_strip_preview(ui, &preview_frame, brightness);

        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let layout_label = match self.config.rpm.strip_layout() {
                StripLayout::Solid => "Colore unico",
                StripLayout::LeftToRight => "Barra progressiva (sinistra → destra)",
                StripLayout::EdgesToCenter => "Barra simmetrica F1/GT3 (lati → centro)",
            };
            ui.label(
                egui::RichText::new(format!("Anteprima striscia • {layout_label}"))
                    .small()
                    .color(TEXT_MUTED),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if snap.connected {
                    ui.label(
                        egui::RichText::new(format!(
                            "Zona: {} • #{:02X}{:02X}{:02X}",
                            snap.zone_label,
                            snap.active_color.r,
                            snap.active_color.g,
                            snap.active_color.b
                        ))
                        .small()
                        .monospace()
                        .color(TEXT_MUTED),
                    );
                }
            });
        });
    }

    fn render_led_section(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Controller LED").size(15.0).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let mut changed = false;
                changed |= ui
                    .selectable_value(&mut self.use_wled, false, "Console (Test)")
                    .changed();
                changed |= ui
                    .selectable_value(&mut self.use_wled, true, "WLED (ESP32)")
                    .changed();
                if changed {
                    self.push_pipeline_update();
                }
            });
        });

        if !self.use_wled {
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(
                    "Modalità Console attiva: i cambi colore vengono loggati senza inviare pacchetti di rete.",
                )
                .small()
                .color(TEXT_MUTED),
            );
            return;
        }

        ui.add_space(6.0);
        let mut changed = false;

        // Host + mDNS discovery
        ui.horizontal(|ui| {
            ui.label("IP / Host ESP32:");
            let resp = ui.add(
                egui::TextEdit::singleline(&mut self.wled_draft.host)
                    .desired_width(170.0)
                    .hint_text("192.168.1.50"),
            );
            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                changed = true;
            }
            if ui.button("Applica").clicked() {
                changed = true;
            }

            let scanning = self.discovery_rx.is_some();
            if ui
                .add_enabled(!scanning, egui::Button::new("Cerca WLED in rete"))
                .clicked()
            {
                self.start_wled_discovery();
            }
        });

        if let Some(status) = &self.discovery_status {
            ui.label(egui::RichText::new(status).small().color(TEXT_MUTED));
        }

        if !self.discovered_wled.is_empty() {
            let mut selected_ip = None;
            ui.horizontal_wrapped(|ui| {
                for dev in &self.discovered_wled {
                    if ui.button(format!("{} ({})", dev.name, dev.ip)).clicked() {
                        selected_ip = Some(dev.host_string());
                    }
                }
            });
            if let Some(ip) = selected_ip {
                self.wled_draft.host = ip;
                changed = true;
            }
        }

        ui.add_space(4.0);

        // Protocol, LED count / segment, Brightness
        egui::Grid::new("wled_settings_grid")
            .num_columns(2)
            .spacing([14.0, 8.0])
            .show(ui, |ui| {
                ui.label("Protocollo:");
                ui.horizontal(|ui| {
                    changed |= ui
                        .radio_value(
                            &mut self.wled_draft.transport,
                            WledTransport::Udp,
                            "UDP Realtime (consigliato)",
                        )
                        .changed();
                    changed |= ui
                        .radio_value(
                            &mut self.wled_draft.transport,
                            WledTransport::Http,
                            "HTTP JSON API",
                        )
                        .changed();
                });
                ui.end_row();

                match self.wled_draft.transport {
                    WledTransport::Udp => {
                        ui.label("Numero di LED:");
                        ui.horizontal(|ui| {
                            changed |= ui
                                .add(
                                    egui::DragValue::new(&mut self.wled_draft.led_count)
                                        .range(1..=2000)
                                        .speed(1),
                                )
                                .changed();
                            ui.label(
                                egui::RichText::new("LED sulla striscia")
                                    .small()
                                    .color(TEXT_MUTED),
                            );
                        });
                        ui.end_row();
                    }
                    WledTransport::Http => {
                        ui.label("Segmento WLED:");
                        ui.horizontal(|ui| {
                            changed |= ui
                                .add(
                                    egui::DragValue::new(&mut self.wled_draft.segment_id)
                                        .range(0..=31),
                                )
                                .changed();
                            ui.label(
                                egui::RichText::new("(in HTTP la barra progressiva usa colore unico)")
                                    .small()
                                    .color(TEXT_MUTED),
                            );
                        });
                        ui.end_row();
                    }
                }

                ui.label("Luminosità:");
                ui.horizontal(|ui| {
                    changed |= ui
                        .add(egui::Slider::new(&mut self.wled_draft.brightness, 0..=255))
                        .changed();
                    let pct = (f32::from(self.wled_draft.brightness) / 255.0) * 100.0;
                    ui.label(
                        egui::RichText::new(format!("{pct:.0}%"))
                            .small()
                            .color(TEXT_MUTED),
                    );
                });
                ui.end_row();
            });

        // Collapsible advanced network & polling parameters
        ui.add_space(4.0);
        egui::CollapsingHeader::new(
            egui::RichText::new("Opzioni avanzate (porta, timeout, frequenza polling)")
                .small()
                .color(TEXT_MUTED),
        )
        .default_open(false)
        .show(ui, |ui| {
            egui::Grid::new("wled_advanced_grid")
                .num_columns(2)
                .spacing([14.0, 6.0])
                .show(ui, |ui| {
                    let default_port = match self.wled_draft.transport {
                        WledTransport::Udp => DEFAULT_WLED_UDP_PORT,
                        WledTransport::Http => DEFAULT_WLED_HTTP_PORT,
                    };
                    ui.label("Porta personalizzata:");
                    ui.horizontal(|ui| {
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut self.port_text)
                                .desired_width(80.0)
                                .hint_text(format!("{default_port}")),
                        );
                        if resp.lost_focus() {
                            changed = true;
                        }
                        ui.label(
                            egui::RichText::new(format!("vuoto = default ({default_port})"))
                                .small()
                                .color(TEXT_MUTED),
                        );
                    });
                    ui.end_row();

                    match self.wled_draft.transport {
                        WledTransport::Udp => {
                            ui.label("Timeout UDP (s):");
                            changed |= ui
                                .add(
                                    egui::Slider::new(
                                        &mut self.wled_draft.udp_timeout_secs,
                                        1..=255,
                                    )
                                    .suffix(" s"),
                                )
                                .changed();
                            ui.end_row();
                        }
                        WledTransport::Http => {
                            ui.label("Transizione HTTP:");
                            changed |= ui
                                .add(
                                    egui::Slider::new(&mut self.wled_draft.transition_ds, 0..=30)
                                        .suffix(" ds"),
                                )
                                .changed();
                            ui.end_row();
                        }
                    }

                    ui.label("Polling telemetria:");
                    ui.horizontal(|ui| {
                        changed |= ui
                            .add(
                                egui::Slider::new(
                                    &mut self.config.telemetry.poll_interval_ms,
                                    5..=100,
                                )
                                .suffix(" ms"),
                            )
                            .changed();
                        let hz = 1000.0 / (self.config.telemetry.poll_interval_ms.max(1) as f32);
                        ui.label(
                            egui::RichText::new(format!("({hz:.0} Hz)"))
                                .small()
                                .color(TEXT_MUTED),
                        );
                    });
                    ui.end_row();
                });
        });

        if changed {
            self.push_pipeline_update();
        }
    }

    fn render_zones_section(&mut self, ui: &mut egui::Ui, snap: &EngineSnapshot) {
        ui.label(
            egui::RichText::new("Effetto Striscia & Fasce RPM (%)")
                .size(15.0)
                .strong(),
        );
        ui.label(
            egui::RichText::new(
                "Le percentuali si adattano automaticamente al limitatore di ogni auto.",
            )
            .small()
            .color(TEXT_MUTED),
        );
        ui.add_space(6.0);

        let mut mapper_changed = false;

        // Strip layout selector
        ui.horizontal_wrapped(|ui| {
            ui.label("Modalità striscia:");
            let mut layout = self.config.rpm.strip_layout();
            if ui
                .radio_value(&mut layout, StripLayout::Solid, "Colore unico")
                .changed()
                | ui.radio_value(&mut layout, StripLayout::LeftToRight, "Barra progressiva")
                    .changed()
                | ui.radio_value(
                    &mut layout,
                    StripLayout::EdgesToCenter,
                    "Simmetrica F1/GT3",
                )
                .changed()
            {
                self.config.rpm.set_strip_layout(layout);
                mapper_changed = true;
            }
        });

        if self.config.rpm.strip_layout() != StripLayout::Solid {
            ui.horizontal(|ui| {
                ui.label("Inizio barra:");
                let mut start_pct = self.config.rpm.bar_start_ratio() * 100.0;
                if ui
                    .add(
                        egui::Slider::new(&mut start_pct, 0.0..=90.0)
                            .suffix("%")
                            .fixed_decimals(0),
                    )
                    .on_hover_text("Percentuale di RPM da cui iniziano ad accendersi i primi LED.")
                    .changed()
                {
                    self.config.rpm.set_bar_start_ratio(start_pct / 100.0);
                    mapper_changed = true;
                }

                ui.separator();
                let mut reversed = self.config.rpm.reverse_strip();
                if ui.checkbox(&mut reversed, "Inverti direzione").changed() {
                    self.config.rpm.set_reverse_strip(reversed);
                    mapper_changed = true;
                }
            });
        }

        ui.horizontal_wrapped(|ui| {
            let mut smooth = self.config.rpm.smooth_gradient();
            if ui
                .checkbox(&mut smooth, "Gradiente fluido tra fasce")
                .changed()
            {
                self.config.rpm.set_smooth_gradient(smooth);
                mapper_changed = true;
            }

            ui.separator();
            ui.label("Margine anti-sfarfallio:");
            let mut hyst_pct = self.config.rpm.hysteresis_ratio() * 100.0;
            if ui
                .add(
                    egui::Slider::new(&mut hyst_pct, 0.0..=5.0)
                        .suffix("%")
                        .fixed_decimals(1),
                )
                .on_hover_text(
                    "Isteresi verso il basso: evita lo sfarfallio quando il motore rimbalza sul limitatore.",
                )
                .changed()
            {
                self.config.rpm.set_hysteresis_ratio(hyst_pct / 100.0);
                mapper_changed = true;
            }
        });

        ui.add_space(6.0);

        // Visual spectrum bar of zones with live RPM marker
        render_zone_spectrum(
            ui,
            &self.config.rpm,
            snap.connected.then_some(snap.rpm_ratio),
        );

        ui.add_space(8.0);

        let mut remove_idx: Option<usize> = None;
        let zone_count = self.config.rpm.zones().len();

        egui::Grid::new("rpm_zones_grid")
            .num_columns(4)
            .spacing([10.0, 6.0])
            .striped(true)
            .show(ui, |ui| {
                ui.strong("Etichetta");
                ui.strong("Soglia (% max RPM)");
                ui.strong("Colore");
                ui.strong("");
                ui.end_row();

                for (idx, zone) in self.config.rpm.zones_mut().iter_mut().enumerate() {
                    if ui
                        .add(egui::TextEdit::singleline(&mut zone.label).desired_width(120.0))
                        .changed()
                    {
                        mapper_changed = true;
                    }

                    let mut pct = zone.min_ratio * 100.0;
                    if ui
                        .add(
                            egui::Slider::new(&mut pct, 0.0..=100.0)
                                .suffix("%")
                                .fixed_decimals(1),
                        )
                        .changed()
                    {
                        zone.min_ratio = pct / 100.0;
                        mapper_changed = true;
                    }

                    let mut srgb = [zone.color.r, zone.color.g, zone.color.b];
                    if ui.color_edit_button_srgb(&mut srgb).changed() {
                        zone.color = Rgb::from(srgb);
                        mapper_changed = true;
                    }

                    if ui
                        .add_enabled(zone_count > 1, egui::Button::new("✕"))
                        .on_hover_text("Rimuovi fascia")
                        .clicked()
                    {
                        remove_idx = Some(idx);
                    }
                    ui.end_row();
                }
            });

        if let Some(idx) = remove_idx {
            self.config.rpm.zones_mut().remove(idx);
            mapper_changed = true;
        }

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.button("+ Aggiungi fascia").clicked() {
                self.config
                    .rpm
                    .zones_mut()
                    .push(RpmZone::new("custom", 0.80, Rgb::new(0, 180, 255)));
                mapper_changed = true;
            }
            if ui.button("Ripristina predefiniti").clicked() {
                self.config.rpm = RpmMapper::default();
                mapper_changed = true;
            }
        });

        if mapper_changed {
            self.push_mapper_update();
        }
    }
}

fn stat_pill(ui: &mut egui::Ui, label: &str, value: &str) {
    egui::Frame::new()
        .fill(egui::Color32::from_rgb(31, 35, 45))
        .stroke(egui::Stroke::new(1.0_f32, BORDER_CARD))
        .corner_radius(egui::CornerRadius::same(6))
        .inner_margin(egui::Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(label).small().color(TEXT_MUTED));
                ui.label(egui::RichText::new(value).small().strong());
            });
        });
}

/// Draws a realistic LED strip preview matching the exact per-LED frame and brightness.
fn render_led_strip_preview(ui: &mut egui::Ui, frame: &[Rgb], brightness: u8) {
    let desired_size = egui::vec2(ui.available_width(), 34.0);
    let (rect, _) = ui.allocate_exact_size(desired_size, egui::Sense::hover());
    let painter = ui.painter();

    // Dark LED strip housing
    painter.rect_filled(rect, 8.0, egui::Color32::from_rgb(11, 13, 17));
    painter.rect_stroke(
        rect,
        8.0,
        egui::Stroke::new(1.0_f32, BORDER_CARD),
        egui::StrokeKind::Inside,
    );

    let count = frame.len().max(1);
    let pad_x = 10.0;
    let inner_w = (rect.width() - pad_x * 2.0).max(1.0);
    let step = inner_w / count as f32;
    let radius = (step * 0.34).clamp(2.5, 9.0);
    let cy = rect.center().y;

    for (idx, pixel) in frame.iter().enumerate() {
        let cx = rect.left() + pad_x + (idx as f32 + 0.5) * step;
        let center = egui::pos2(cx, cy);
        let scaled = pixel.scale_brightness(brightness);

        if scaled == Rgb::OFF {
            painter.circle_filled(center, radius, egui::Color32::from_rgb(28, 31, 38));
        } else {
            let c = egui::Color32::from_rgb(scaled.r, scaled.g, scaled.b);
            // Subtle outer glow
            painter.circle_filled(
                center,
                radius * 1.45,
                egui::Color32::from_rgba_unmultiplied(scaled.r, scaled.g, scaled.b, 48),
            );
            painter.circle_filled(center, radius, c);
        }
    }
}

/// Draws a horizontal 0%..100% spectrum bar of the configured RPM zones with an optional live marker.
fn render_zone_spectrum(ui: &mut egui::Ui, mapper: &RpmMapper, live_ratio: Option<f32>) {
    let desired_size = egui::vec2(ui.available_width(), 14.0);
    let (rect, _) = ui.allocate_exact_size(desired_size, egui::Sense::hover());
    let painter = ui.painter();

    let segments = 80usize;
    let seg_w = rect.width() / segments as f32;
    for i in 0..segments {
        let ratio = (i as f32 + 0.5) / segments as f32;
        let col = mapper.color_for_ratio(ratio);
        let seg_rect = egui::Rect::from_min_max(
            egui::pos2(rect.left() + i as f32 * seg_w, rect.top()),
            egui::pos2(rect.left() + (i + 1) as f32 * seg_w + 0.5, rect.bottom()),
        );
        painter.rect_filled(seg_rect, 0.0, egui::Color32::from_rgb(col.r, col.g, col.b));
    }

    painter.rect_stroke(
        rect,
        3.0,
        egui::Stroke::new(1.0_f32, BORDER_CARD),
        egui::StrokeKind::Inside,
    );

    if let Some(ratio) = live_ratio {
        let x = rect.left() + ratio.clamp(0.0, 1.0) * rect.width();
        painter.line_segment(
            [
                egui::pos2(x, rect.top() - 2.0),
                egui::pos2(x, rect.bottom() + 2.0),
            ],
            egui::Stroke::new(2.5_f32, egui::Color32::WHITE),
        );
    }
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("AssettoCorsaRPM-LED")
            .with_inner_size([720.0, 720.0])
            .with_min_inner_size([560.0, 520.0]),
        ..Default::default()
    };

    eframe::run_native(
        "AssettoCorsaRPM-LED",
        options,
        Box::new(|cc| Ok(Box::new(RpmLedGuiApp::new(cc)))),
    )
}
