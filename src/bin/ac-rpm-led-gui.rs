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
use ac_rpm_led::led::wled::{WledConfig, WledTransport};
use ac_rpm_led::led::{build_provider, LedConfig, LedProvider};
use ac_rpm_led::mapper::{RpmMapper, RpmZone};
use ac_rpm_led::telemetry::assetto_corsa::AssettoCorsaTelemetry;
use ac_rpm_led::telemetry::simulated::SimulatedTelemetry;
use ac_rpm_led::telemetry::{GameStatus, TelemetryProvider};

const DEFAULT_CONFIG_PATH: &str = "config.toml";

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
        // Drain pending UI commands first so settings apply immediately.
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

struct RpmLedGuiApp {
    config: AppConfig,
    config_path: PathBuf,
    telemetry_mode: TelemetryMode,
    wled_draft: WledConfig,
    use_wled: bool,
    shared: Arc<Mutex<SharedEngineState>>,
    cmd_tx: Sender<WorkerCommand>,
    worker: Option<JoinHandle<()>>,
    discovered_wled: Vec<DiscoveredWled>,
    discovery_rx: Option<Receiver<Result<Vec<DiscoveredWled>, String>>>,
    discovery_status: Option<String>,
    save_banner: Option<(String, Instant)>,
}

impl RpmLedGuiApp {
    fn new() -> Self {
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

        let telemetry_mode = TelemetryMode::default_for_platform();
        let shared = Arc::new(Mutex::new(SharedEngineState::default()));
        let (cmd_tx, worker) = spawn_engine_worker(telemetry_mode, config.clone(), shared.clone());

        Self {
            config,
            config_path,
            telemetry_mode,
            wled_draft,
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
        self.discovery_status = Some("Ricerca dispositivi WLED in rete locale...".to_string());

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
                        "Trovati {} dispositivi WLED (clicca per selezionare):",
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
        self.config.led = self.current_led_config();
        self.config.rpm = self.config.rpm.clone().normalized();
        match self.config.save_to_file(&self.config_path) {
            Ok(()) => {
                self.save_banner = Some((
                    format!("Configurazione salvata in {}", self.config_path.display()),
                    Instant::now(),
                ));
            }
            Err(err) => {
                self.save_banner = Some((format!("Errore salvataggio: {err}"), Instant::now()));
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
        ctx.request_repaint_after(Duration::from_millis(33)); // ~30 FPS live preview

        let state = self
            .shared
            .lock()
            .map(|s| s.clone())
            .unwrap_or_default();

        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                // Header
                ui.horizontal(|ui| {
                    ui.heading("AssettoCorsaRPM-LED");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Salva config.toml").clicked() {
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

                if let Some((msg, at)) = &self.save_banner {
                    if at.elapsed() < Duration::from_secs(4) {
                        ui.colored_label(egui::Color32::LIGHT_GREEN, msg);
                    }
                }

                if let Some(err) = &state.last_error {
                    ui.colored_label(egui::Color32::LIGHT_RED, format!("⚠ {err}"));
                }

                ui.separator();

                // Live Telemetry & Color Preview
                self.render_live_dashboard(ui, &state.snapshot);

                ui.add_space(10.0);
                ui.separator();

                // LED Controller (WLED / Console)
                self.render_led_section(ui);

                ui.add_space(10.0);
                ui.separator();

                // RPM Zones & Colors
                self.render_zones_section(ui);
            });
        });
    }
}

impl RpmLedGuiApp {
    fn render_live_dashboard(&self, ui: &mut egui::Ui, snap: &EngineSnapshot) {
        ui.horizontal(|ui| {
            let (status_text, status_color) = if !snap.connected {
                (
                    "In attesa di Assetto Corsa...",
                    egui::Color32::from_rgb(230, 180, 50),
                )
            } else if self.telemetry_mode == TelemetryMode::Simulated {
                ("Simulazione attiva", egui::Color32::from_rgb(100, 190, 255))
            } else {
                match snap.game_status {
                    GameStatus::Live => ("Connesso • LIVE", egui::Color32::from_rgb(80, 220, 110)),
                    GameStatus::Pause => ("Connesso • PAUSA", egui::Color32::from_rgb(230, 180, 50)),
                    GameStatus::Replay => {
                        ("Connesso • REPLAY", egui::Color32::from_rgb(160, 160, 255))
                    }
                    _ => ("Connesso", egui::Color32::LIGHT_GRAY),
                }
            };
            ui.colored_label(status_color, format!("● {status_text}"));

            if snap.connected {
                ui.separator();
                let car = snap.car_model.as_deref().unwrap_or("sconosciuta");
                ui.label(format!("Auto: {car}"));
                if let Some(track) = &snap.track {
                    ui.separator();
                    ui.label(format!("Pista: {track}"));
                }
                ui.separator();
                ui.label(format!("Limitatore auto: {} RPM", snap.effective_max_rpm));
            }
        });

        ui.add_space(6.0);

        let color32 = egui::Color32::from_rgb(
            snap.active_color.r,
            snap.active_color.g,
            snap.active_color.b,
        );

        ui.horizontal(|ui| {
            // Color preview swatch
            let (rect, _) = ui.allocate_exact_size(egui::vec2(52.0, 34.0), egui::Sense::hover());
            ui.painter().rect_filled(rect, 6.0, color32);
            ui.painter().rect_stroke(
                rect,
                6.0,
                egui::Stroke::new(1.0, egui::Color32::DARK_GRAY),
                egui::StrokeKind::Inside,
            );

            ui.vertical(|ui| {
                let ratio_clamped = snap.rpm_ratio.clamp(0.0, 1.0);
                let label = if snap.connected {
                    format!(
                        "{} / {} RPM  ({:.1}% — {})",
                        snap.rpm,
                        snap.effective_max_rpm,
                        snap.rpm_ratio * 100.0,
                        snap.zone_label
                    )
                } else {
                    "Avvia Assetto Corsa (o passa a Simulazione) per vedere gli RPM live"
                        .to_string()
                };

                let bar = egui::ProgressBar::new(ratio_clamped)
                    .text(label)
                    .fill(color32);
                ui.add(bar);

                if snap.connected {
                    let gear_str = match snap.gear {
                        0 => "R".to_string(),
                        1 => "N".to_string(),
                        g if g > 1 => (g - 1).to_string(),
                        _ => "-".to_string(),
                    };
                    ui.small(format!(
                        "Marcia: {}  •  Velocità: {:.0} km/h  •  Colore LED: #{:02X}{:02X}{:02X}",
                        gear_str,
                        snap.speed_kmh,
                        snap.active_color.r,
                        snap.active_color.g,
                        snap.active_color.b
                    ));
                }
            });
        });
    }

    fn render_led_section(&mut self, ui: &mut egui::Ui) {
        ui.heading("Controller LED");
        ui.add_space(4.0);

        let mut changed = false;

        ui.horizontal(|ui| {
            ui.label("Provider:");
            changed |= ui
                .radio_value(&mut self.use_wled, true, "WLED (ESP32)")
                .changed();
            changed |= ui
                .radio_value(&mut self.use_wled, false, "Console (Test)")
                .changed();
        });

        if self.use_wled {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label("IP / Host WLED:");
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut self.wled_draft.host)
                        .desired_width(180.0)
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
                ui.small(status);
            }

            if !self.discovered_wled.is_empty() {
                let mut selected_ip = None;
                ui.horizontal_wrapped(|ui| {
                    for dev in &self.discovered_wled {
                        let label = format!("{} ({})", dev.name, dev.ip);
                        if ui.button(label).clicked() {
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
            ui.horizontal(|ui| {
                ui.label("Protocollo:");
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

            ui.horizontal(|ui| {
                match self.wled_draft.transport {
                    WledTransport::Udp => {
                        ui.label("Numero LED:");
                        changed |= ui
                            .add(
                                egui::DragValue::new(&mut self.wled_draft.led_count)
                                    .range(1..=2000),
                            )
                            .changed();
                    }
                    WledTransport::Http => {
                        ui.label("Segmento WLED:");
                        changed |= ui
                            .add(
                                egui::DragValue::new(&mut self.wled_draft.segment_id)
                                    .range(0..=31),
                            )
                            .changed();
                    }
                }

                ui.separator();
                ui.label("Luminosità:");
                changed |= ui
                    .add(egui::Slider::new(&mut self.wled_draft.brightness, 0..=255))
                    .changed();
            });
        }

        if changed {
            self.push_pipeline_update();
        }
    }

    fn render_zones_section(&mut self, ui: &mut egui::Ui) {
        ui.heading("Fasce RPM (%) e Colori");
        ui.small("Le percentuali si adattano automaticamente al limitatore di ogni auto.");
        ui.add_space(4.0);

        let mut mapper_changed = false;

        ui.horizontal(|ui| {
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
                    "Evita lo sfarfallio sul limitatore: il colore scende alla fascia inferiore solo quando gli RPM scendono sotto la soglia meno questo margine.",
                )
                .changed()
            {
                self.config.rpm.set_hysteresis_ratio(hyst_pct / 100.0);
                mapper_changed = true;
            }
        });

        ui.add_space(6.0);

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

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("AssettoCorsaRPM-LED")
            .with_inner_size([640.0, 620.0])
            .with_min_inner_size([520.0, 480.0]),
        ..Default::default()
    };

    eframe::run_native(
        "AssettoCorsaRPM-LED",
        options,
        Box::new(|_cc| Ok(Box::new(RpmLedGuiApp::new()))),
    )
}
