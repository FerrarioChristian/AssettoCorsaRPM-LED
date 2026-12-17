use crate::error::TelemetryError;
use crate::telemetry::{GameStatus, TelemetryProvider, TelemetrySample};

/// Windows shared memory object name for Assetto Corsa physics telemetry (`SPageFilePhysics`).
pub const PHYSICS_SHM_NAME: &str = "Local\\acpmf_physics";

/// Windows shared memory object name for Assetto Corsa static session/car info (`SPageFileStatic`).
pub const STATIC_SHM_NAME: &str = "Local\\acpmf_static";

/// Windows shared memory object name for Assetto Corsa graphics/session state (`SPageFileGraphic`).
pub const GRAPHICS_SHM_NAME: &str = "Local\\acpmf_graphics";

/// Minimum byte length of `SPageFilePhysics` matching the AC1/ACC layout (193 x 4-byte fields).
pub const PHYSICS_SHM_SIZE: usize = 772;

/// Minimum byte length of `SPageFileStatic` required to read up through `maxFuel` (past `maxRpm`).
pub const STATIC_SHM_SIZE: usize = 420;

/// Minimum byte length of `SPageFileGraphic` required to read `packetId`, `status`, and `session`.
pub const GRAPHICS_SHM_SIZE: usize = 12;

// Byte offsets inside `SPageFilePhysics` (all 4-byte aligned, little-endian).
const PHYS_OFFSET_PACKET_ID: usize = 0;
const PHYS_OFFSET_THROTTLE: usize = 4;
const PHYS_OFFSET_BRAKE: usize = 8;
const PHYS_OFFSET_GEAR: usize = 16;
const PHYS_OFFSET_RPM: usize = 20;
const PHYS_OFFSET_SPEED_KMH: usize = 28;
const PHYS_OFFSET_PIT_LIMITER_ON: usize = 248;
const PHYS_OFFSET_CURRENT_MAX_RPM: usize = 588;

// Byte offsets inside `SPageFileStatic` (`#pragma pack(4)` / MSVC default 4-byte alignment).
const STATIC_OFFSET_CAR_MODEL: usize = 68;
const STATIC_CHAR_LEN: usize = 33;
const STATIC_OFFSET_TRACK: usize = 134;
const STATIC_OFFSET_MAX_RPM: usize = 412;

// Byte offsets inside `SPageFileGraphic` (all 4-byte aligned, little-endian).
const GRAPHICS_OFFSET_PACKET_ID: usize = 0;
const GRAPHICS_OFFSET_STATUS: usize = 4;

// Sanity bounds for interpreting `currentMaxRpm` (which is `f32` in AC1 docs and `i32` in ACC).
const MIN_VALID_LIMITER_RPM: u32 = 1_000;
const MAX_VALID_LIMITER_RPM: u32 = 30_000;

/// Parsed subset of `SPageFilePhysics`.
#[derive(Debug, Clone, PartialEq)]
pub struct PhysicsSnapshot {
    pub packet_id: i32,
    pub rpm: u32,
    pub gear: i32,
    pub speed_kmh: f32,
    pub throttle: f32,
    pub brake: f32,
    pub pit_limiter_on: bool,
    pub current_max_rpm: Option<u32>,
}

/// Parsed subset of `SPageFileStatic`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaticSnapshot {
    pub car_model: Option<String>,
    pub track: Option<String>,
    pub max_rpm: Option<u32>,
}

/// Parsed subset of `SPageFileGraphic`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphicsSnapshot {
    pub packet_id: i32,
    pub status: GameStatus,
}

/// Parses a raw `SPageFilePhysics` byte buffer into a [`PhysicsSnapshot`].
pub fn parse_physics_buffer(buf: &[u8]) -> Result<PhysicsSnapshot, TelemetryError> {
    if buf.len() < PHYSICS_SHM_SIZE {
        return Err(TelemetryError::BufferTooSmall {
            expected: PHYSICS_SHM_SIZE,
            actual: buf.len(),
        });
    }

    let packet_id = read_i32_le(buf, PHYS_OFFSET_PACKET_ID);
    let throttle = read_f32_le(buf, PHYS_OFFSET_THROTTLE);
    let brake = read_f32_le(buf, PHYS_OFFSET_BRAKE);
    let gear = read_i32_le(buf, PHYS_OFFSET_GEAR);
    let raw_rpm = read_i32_le(buf, PHYS_OFFSET_RPM);
    let speed_kmh = read_f32_le(buf, PHYS_OFFSET_SPEED_KMH);
    let pit_limiter_on = read_i32_le(buf, PHYS_OFFSET_PIT_LIMITER_ON) != 0;
    let current_max_rpm = parse_current_max_rpm(buf, PHYS_OFFSET_CURRENT_MAX_RPM);

    Ok(PhysicsSnapshot {
        packet_id,
        rpm: raw_rpm.max(0) as u32,
        gear,
        speed_kmh,
        throttle,
        brake,
        pit_limiter_on,
        current_max_rpm,
    })
}

/// Parses a raw `SPageFileStatic` byte buffer into a [`StaticSnapshot`].
pub fn parse_static_buffer(buf: &[u8]) -> Result<StaticSnapshot, TelemetryError> {
    if buf.len() < STATIC_SHM_SIZE {
        return Err(TelemetryError::BufferTooSmall {
            expected: STATIC_SHM_SIZE,
            actual: buf.len(),
        });
    }

    let car_model = decode_utf16_field(buf, STATIC_OFFSET_CAR_MODEL, STATIC_CHAR_LEN);
    let track = decode_utf16_field(buf, STATIC_OFFSET_TRACK, STATIC_CHAR_LEN);
    let raw_max_rpm = read_i32_le(buf, STATIC_OFFSET_MAX_RPM);
    let max_rpm = if raw_max_rpm >= MIN_VALID_LIMITER_RPM as i32
        && raw_max_rpm <= MAX_VALID_LIMITER_RPM as i32
    {
        Some(raw_max_rpm as u32)
    } else {
        None
    };

    Ok(StaticSnapshot {
        car_model,
        track,
        max_rpm,
    })
}

/// Parses a raw `SPageFileGraphic` byte buffer into a [`GraphicsSnapshot`].
pub fn parse_graphics_buffer(buf: &[u8]) -> Result<GraphicsSnapshot, TelemetryError> {
    if buf.len() < GRAPHICS_SHM_SIZE {
        return Err(TelemetryError::BufferTooSmall {
            expected: GRAPHICS_SHM_SIZE,
            actual: buf.len(),
        });
    }

    let packet_id = read_i32_le(buf, GRAPHICS_OFFSET_PACKET_ID);
    let status = GameStatus::from_ac_code(read_i32_le(buf, GRAPHICS_OFFSET_STATUS));
    Ok(GraphicsSnapshot { packet_id, status })
}

/// Combines physics, static, and graphics snapshots into a single [`TelemetrySample`].
///
/// Limiter priority:
/// 1. `physics.current_max_rpm` (supports dynamic/variable rev limiters)
/// 2. `static_info.max_rpm` (the car's static redline from `acpmf_static`)
pub fn combine_snapshots(
    physics: PhysicsSnapshot,
    static_info: Option<&StaticSnapshot>,
    graphics_info: Option<&GraphicsSnapshot>,
) -> TelemetrySample {
    let max_rpm = physics
        .current_max_rpm
        .or_else(|| static_info.and_then(|s| s.max_rpm));

    TelemetrySample {
        packet_id: physics.packet_id,
        rpm: physics.rpm,
        max_rpm,
        gear: physics.gear,
        speed_kmh: physics.speed_kmh,
        throttle: physics.throttle,
        brake: physics.brake,
        pit_limiter_on: physics.pit_limiter_on,
        status: graphics_info.map(|g| g.status).unwrap_or(GameStatus::Live),
        car_model: static_info.and_then(|s| s.car_model.clone()),
        track: static_info.and_then(|s| s.track.clone()),
    }
}

/// Interprets `currentMaxRpm` safely across both AC1 (`f32`) and ACC (`i32`) binary layouts.
fn parse_current_max_rpm(buf: &[u8], offset: usize) -> Option<u32> {
    let as_i32 = read_i32_le(buf, offset);
    if (MIN_VALID_LIMITER_RPM as i32..=MAX_VALID_LIMITER_RPM as i32).contains(&as_i32) {
        return Some(as_i32 as u32);
    }

    let as_f32 = read_f32_le(buf, offset);
    if as_f32.is_finite()
        && (MIN_VALID_LIMITER_RPM as f32..=MAX_VALID_LIMITER_RPM as f32).contains(&as_f32)
    {
        return Some(as_f32.round() as u32);
    }

    None
}

fn decode_utf16_field(buf: &[u8], byte_offset: usize, max_units: usize) -> Option<String> {
    let mut units = Vec::with_capacity(max_units);
    for idx in 0..max_units {
        let pos = byte_offset + idx * 2;
        let code_unit = u16::from_le_bytes([buf[pos], buf[pos + 1]]);
        if code_unit == 0 {
            break;
        }
        units.push(code_unit);
    }

    if units.is_empty() {
        return None;
    }

    let decoded = String::from_utf16_lossy(&units).trim().to_string();
    if decoded.is_empty() {
        None
    } else {
        Some(decoded)
    }
}

#[inline]
fn read_i32_le(buf: &[u8], offset: usize) -> i32 {
    let bytes: [u8; 4] = buf[offset..offset + 4]
        .try_into()
        .expect("slice length checked upfront");
    i32::from_le_bytes(bytes)
}

#[inline]
fn read_f32_le(buf: &[u8], offset: usize) -> f32 {
    let bytes: [u8; 4] = buf[offset..offset + 4]
        .try_into()
        .expect("slice length checked upfront");
    f32::from_le_bytes(bytes)
}

#[cfg(windows)]
mod platform {
    use super::{
        GRAPHICS_SHM_NAME, GRAPHICS_SHM_SIZE, PHYSICS_SHM_NAME, PHYSICS_SHM_SIZE, STATIC_SHM_NAME,
        STATIC_SHM_SIZE,
    };
    use crate::error::TelemetryError;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::Memory::{
        MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS,
    };

    pub struct SharedMemoryRegion {
        handle: HANDLE,
        view: MEMORY_MAPPED_VIEW_ADDRESS,
        size: usize,
    }

    // SAFETY: `SharedMemoryRegion` owns its Windows handle and read-only view exclusively.
    // Moving it across threads (e.g. into a GUI background worker) is safe.
    unsafe impl Send for SharedMemoryRegion {}

    impl SharedMemoryRegion {
        pub fn open(name: &str, size: usize) -> Result<Self, TelemetryError> {
            let wide_name: Vec<u16> = OsStr::new(name)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();

            // SAFETY: `wide_name` is a valid null-terminated UTF-16 string.
            let handle = unsafe { OpenFileMappingW(FILE_MAP_READ, 0, wide_name.as_ptr()) };
            if handle.is_null() {
                return Err(TelemetryError::NotAvailable {
                    name: name.to_string(),
                });
            }

            // SAFETY: `handle` is a valid file mapping handle returned by `OpenFileMappingW`.
            let view = unsafe { MapViewOfFile(handle, FILE_MAP_READ, 0, 0, size) };
            if view.Value.is_null() {
                unsafe { CloseHandle(handle) };
                return Err(TelemetryError::NotAvailable {
                    name: name.to_string(),
                });
            }

            Ok(Self { handle, view, size })
        }

        pub fn copy_into(&self, dst: &mut [u8]) {
            assert!(dst.len() <= self.size);
            // SAFETY: `view.Value` points to at least `self.size` readable mapped bytes
            // for the lifetime of `self`.
            unsafe {
                std::ptr::copy_nonoverlapping(
                    self.view.Value.cast::<u8>(),
                    dst.as_mut_ptr(),
                    dst.len(),
                );
            }
        }
    }

    impl Drop for SharedMemoryRegion {
        fn drop(&mut self) {
            unsafe {
                UnmapViewOfFile(self.view);
                CloseHandle(self.handle);
            }
        }
    }

    pub fn open_physics() -> Result<SharedMemoryRegion, TelemetryError> {
        SharedMemoryRegion::open(PHYSICS_SHM_NAME, PHYSICS_SHM_SIZE)
    }

    pub fn open_static() -> Result<SharedMemoryRegion, TelemetryError> {
        SharedMemoryRegion::open(STATIC_SHM_NAME, STATIC_SHM_SIZE)
    }

    pub fn open_graphics() -> Result<SharedMemoryRegion, TelemetryError> {
        SharedMemoryRegion::open(GRAPHICS_SHM_NAME, GRAPHICS_SHM_SIZE)
    }
}

/// Non-blocking, self-reconnecting reader for Assetto Corsa's Windows shared memory
/// (`Local\acpmf_physics`, `Local\acpmf_static`, and `Local\acpmf_graphics`).
///
/// Can be started *before* Assetto Corsa is launched: it polls cleanly for shared memory
/// availability and automatically reconnects when switching sessions or cars (e.g. via
/// Content Manager).
pub struct AssettoCorsaTelemetry {
    #[cfg(windows)]
    physics: Option<platform::SharedMemoryRegion>,
    #[cfg(windows)]
    static_shm: Option<platform::SharedMemoryRegion>,
    #[cfg(windows)]
    graphics_shm: Option<platform::SharedMemoryRegion>,
    #[cfg(windows)]
    physics_buf: Vec<u8>,
    #[cfg(windows)]
    static_buf: Vec<u8>,
    #[cfg(windows)]
    graphics_buf: Vec<u8>,
    #[cfg(windows)]
    last_probe: Option<std::time::Instant>,
    #[cfg(windows)]
    last_packet_id: Option<i32>,
    #[cfg(windows)]
    last_packet_change: Option<std::time::Instant>,
}

impl AssettoCorsaTelemetry {
    /// Creates a new non-blocking telemetry reader.
    ///
    /// Does not require Assetto Corsa to be running yet; it will attach automatically
    /// as soon as a session starts.
    #[cfg(windows)]
    pub fn new() -> Self {
        Self {
            physics: None,
            static_shm: None,
            graphics_shm: None,
            physics_buf: vec![0u8; PHYSICS_SHM_SIZE],
            static_buf: vec![0u8; STATIC_SHM_SIZE],
            graphics_buf: vec![0u8; GRAPHICS_SHM_SIZE],
            last_probe: None,
            last_packet_id: None,
            last_packet_change: None,
        }
    }

    #[cfg(not(windows))]
    pub fn new() -> Self {
        Self {}
    }

    #[cfg(windows)]
    fn detach(&mut self) {
        self.physics = None;
        self.static_shm = None;
        self.graphics_shm = None;
        self.last_packet_id = None;
        self.last_packet_change = None;
    }

    #[cfg(windows)]
    fn try_attach(&mut self) -> Result<(), TelemetryError> {
        let now = std::time::Instant::now();
        if let Some(prev) = self.last_probe {
            if now.saturating_duration_since(prev) < std::time::Duration::from_millis(500) {
                return Err(TelemetryError::NotAvailable {
                    name: PHYSICS_SHM_NAME.to_string(),
                });
            }
        }
        self.last_probe = Some(now);

        let physics = platform::open_physics()?;
        self.physics = Some(physics);
        self.static_shm = platform::open_static().ok();
        self.graphics_shm = platform::open_graphics().ok();
        self.last_packet_id = None;
        self.last_packet_change = Some(now);
        Ok(())
    }
}

impl Default for AssettoCorsaTelemetry {
    fn default() -> Self {
        Self::new()
    }
}

impl TelemetryProvider for AssettoCorsaTelemetry {
    fn name(&self) -> &str {
        "Assetto Corsa Shared Memory (physics + static + graphics)"
    }

    #[cfg(windows)]
    fn read_sample(&mut self) -> Result<TelemetrySample, TelemetryError> {
        if self.physics.is_none() {
            self.try_attach()?;
        }

        let physics_region = self
            .physics
            .as_ref()
            .expect("physics region attached above");
        physics_region.copy_into(&mut self.physics_buf);
        let physics = parse_physics_buffer(&self.physics_buf)?;

        // Lazily attach static & graphics regions if they appeared right after physics.
        if self.static_shm.is_none() {
            self.static_shm = platform::open_static().ok();
        }
        if self.graphics_shm.is_none() {
            self.graphics_shm = platform::open_graphics().ok();
        }

        let static_info = self.static_shm.as_ref().and_then(|region| {
            region.copy_into(&mut self.static_buf);
            parse_static_buffer(&self.static_buf).ok()
        });

        let graphics_info = self.graphics_shm.as_ref().and_then(|region| {
            region.copy_into(&mut self.graphics_buf);
            parse_graphics_buffer(&self.graphics_buf).ok()
        });

        // If the game explicitly reports AC_OFF, detach so we cleanly re-attach on the next session.
        if let Some(g) = &graphics_info {
            if g.status == GameStatus::Off {
                self.detach();
                return Err(TelemetryError::NotAvailable {
                    name: PHYSICS_SHM_NAME.to_string(),
                });
            }
        }

        // Detect when `ac.exe` exits without setting AC_OFF (e.g. closing session in Content Manager):
        // if physics packet_id hasn't changed for > 2s, verify the mapping still exists.
        let now = std::time::Instant::now();
        if self.last_packet_id != Some(physics.packet_id) {
            self.last_packet_id = Some(physics.packet_id);
            self.last_packet_change = Some(now);
        } else if let Some(since) = self.last_packet_change {
            let is_paused = matches!(
                graphics_info.map(|g| g.status),
                Some(GameStatus::Pause | GameStatus::Replay)
            );
            if !is_paused
                && now.saturating_duration_since(since) >= std::time::Duration::from_secs(2)
            {
                // Probe if a fresh handle can still be opened (fails if ac.exe closed).
                if platform::open_physics().is_err() {
                    self.detach();
                    return Err(TelemetryError::NotAvailable {
                        name: PHYSICS_SHM_NAME.to_string(),
                    });
                }
                self.last_packet_change = Some(now);
            }
        }

        Ok(combine_snapshots(
            physics,
            static_info.as_ref(),
            graphics_info.as_ref(),
        ))
    }

    #[cfg(not(windows))]
    fn read_sample(&mut self) -> Result<TelemetrySample, TelemetryError> {
        Err(TelemetryError::UnsupportedPlatform)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::offset_of;

    #[repr(C)]
    struct StaticLayoutMirror {
        sm_version: [u16; 15],
        ac_version: [u16; 15],
        number_of_sessions: i32,
        num_cars: i32,
        car_model: [u16; 33],
        track: [u16; 33],
        player_name: [u16; 33],
        player_surname: [u16; 33],
        player_nick: [u16; 33],
        sector_count: i32,
        max_torque: f32,
        max_power: f32,
        max_rpm: i32,
        max_fuel: f32,
    }

    fn write_utf16(buf: &mut [u8], byte_offset: usize, text: &str) {
        for (idx, unit) in text.encode_utf16().enumerate() {
            let pos = byte_offset + idx * 2;
            buf[pos..pos + 2].copy_from_slice(&unit.to_le_bytes());
        }
    }

    fn make_physics_buffer(packet_id: i32, rpm: i32, gear: i32, speed_kmh: f32) -> Vec<u8> {
        let mut buf = vec![0u8; PHYSICS_SHM_SIZE];
        buf[PHYS_OFFSET_PACKET_ID..PHYS_OFFSET_PACKET_ID + 4]
            .copy_from_slice(&packet_id.to_le_bytes());
        buf[PHYS_OFFSET_THROTTLE..PHYS_OFFSET_THROTTLE + 4]
            .copy_from_slice(&0.85_f32.to_le_bytes());
        buf[PHYS_OFFSET_BRAKE..PHYS_OFFSET_BRAKE + 4].copy_from_slice(&0.0_f32.to_le_bytes());
        buf[PHYS_OFFSET_GEAR..PHYS_OFFSET_GEAR + 4].copy_from_slice(&gear.to_le_bytes());
        buf[PHYS_OFFSET_RPM..PHYS_OFFSET_RPM + 4].copy_from_slice(&rpm.to_le_bytes());
        buf[PHYS_OFFSET_SPEED_KMH..PHYS_OFFSET_SPEED_KMH + 4]
            .copy_from_slice(&speed_kmh.to_le_bytes());
        buf[PHYS_OFFSET_PIT_LIMITER_ON..PHYS_OFFSET_PIT_LIMITER_ON + 4]
            .copy_from_slice(&1_i32.to_le_bytes());
        buf
    }

    fn make_static_buffer(car_model: &str, track: &str, max_rpm: i32) -> Vec<u8> {
        let mut buf = vec![0u8; STATIC_SHM_SIZE];
        write_utf16(&mut buf, STATIC_OFFSET_CAR_MODEL, car_model);
        write_utf16(&mut buf, STATIC_OFFSET_TRACK, track);
        buf[STATIC_OFFSET_MAX_RPM..STATIC_OFFSET_MAX_RPM + 4]
            .copy_from_slice(&max_rpm.to_le_bytes());
        buf
    }

    fn make_graphics_buffer(packet_id: i32, status_code: i32) -> Vec<u8> {
        let mut buf = vec![0u8; GRAPHICS_SHM_SIZE];
        buf[GRAPHICS_OFFSET_PACKET_ID..GRAPHICS_OFFSET_PACKET_ID + 4]
            .copy_from_slice(&packet_id.to_le_bytes());
        buf[GRAPHICS_OFFSET_STATUS..GRAPHICS_OFFSET_STATUS + 4]
            .copy_from_slice(&status_code.to_le_bytes());
        buf
    }

    #[test]
    fn static_offsets_match_c_pack_4_layout() {
        assert_eq!(
            offset_of!(StaticLayoutMirror, car_model),
            STATIC_OFFSET_CAR_MODEL
        );
        assert_eq!(offset_of!(StaticLayoutMirror, track), STATIC_OFFSET_TRACK);
        assert_eq!(
            offset_of!(StaticLayoutMirror, max_rpm),
            STATIC_OFFSET_MAX_RPM
        );
        assert_eq!(std::mem::size_of::<StaticLayoutMirror>(), STATIC_SHM_SIZE);
    }

    #[test]
    fn parses_valid_physics_buffer() {
        let buf = make_physics_buffer(42, 6540, 4, 182.5);
        let sample = parse_physics_buffer(&buf).expect("valid buffer should parse");

        assert_eq!(sample.packet_id, 42);
        assert_eq!(sample.rpm, 6540);
        assert_eq!(sample.gear, 4);
        assert!((sample.speed_kmh - 182.5).abs() < f32::EPSILON);
        assert!((sample.throttle - 0.85).abs() < f32::EPSILON);
        assert!(sample.pit_limiter_on);
        assert_eq!(sample.current_max_rpm, None);
    }

    #[test]
    fn parses_current_max_rpm_as_float_and_int() {
        let mut float_buf = make_physics_buffer(1, 7000, 3, 150.0);
        float_buf[PHYS_OFFSET_CURRENT_MAX_RPM..PHYS_OFFSET_CURRENT_MAX_RPM + 4]
            .copy_from_slice(&8_500.0_f32.to_le_bytes());
        let phys_float = parse_physics_buffer(&float_buf).unwrap();
        assert_eq!(phys_float.current_max_rpm, Some(8_500));

        let mut int_buf = make_physics_buffer(2, 7000, 3, 150.0);
        int_buf[PHYS_OFFSET_CURRENT_MAX_RPM..PHYS_OFFSET_CURRENT_MAX_RPM + 4]
            .copy_from_slice(&9_250_i32.to_le_bytes());
        let phys_int = parse_physics_buffer(&int_buf).unwrap();
        assert_eq!(phys_int.current_max_rpm, Some(9_250));
    }

    #[test]
    fn parses_static_and_graphics_buffers() {
        let static_buf = make_static_buffer("ks_ferrari_488_gt3", "monza", 8_200);
        let static_info = parse_static_buffer(&static_buf).unwrap();
        assert_eq!(static_info.car_model.as_deref(), Some("ks_ferrari_488_gt3"));
        assert_eq!(static_info.track.as_deref(), Some("monza"));
        assert_eq!(static_info.max_rpm, Some(8_200));

        let gfx_live = parse_graphics_buffer(&make_graphics_buffer(10, 2)).unwrap();
        assert_eq!(gfx_live.status, GameStatus::Live);

        let gfx_pause = parse_graphics_buffer(&make_graphics_buffer(11, 3)).unwrap();
        assert_eq!(gfx_pause.status, GameStatus::Pause);

        let gfx_off = parse_graphics_buffer(&make_graphics_buffer(12, 0)).unwrap();
        assert_eq!(gfx_off.status, GameStatus::Off);
    }

    #[test]
    fn combines_physics_static_and_graphics() {
        let static_info = StaticSnapshot {
            car_model: Some("ks_porsche_911_gt3_r".into()),
            track: Some("spa".into()),
            max_rpm: Some(9_000),
        };
        let graphics = GraphicsSnapshot {
            packet_id: 99,
            status: GameStatus::Pause,
        };

        let phys_no_dynamic = parse_physics_buffer(&make_physics_buffer(1, 7500, 4, 210.0)).unwrap();
        let combined = combine_snapshots(phys_no_dynamic, Some(&static_info), Some(&graphics));
        assert_eq!(combined.max_rpm, Some(9_000));
        assert_eq!(combined.status, GameStatus::Pause);
        assert_eq!(combined.car_model.as_deref(), Some("ks_porsche_911_gt3_r"));

        let mut phys_buf = make_physics_buffer(2, 7500, 4, 210.0);
        phys_buf[PHYS_OFFSET_CURRENT_MAX_RPM..PHYS_OFFSET_CURRENT_MAX_RPM + 4]
            .copy_from_slice(&8_400_i32.to_le_bytes());
        let phys_dynamic = parse_physics_buffer(&phys_buf).unwrap();
        let combined_dynamic = combine_snapshots(phys_dynamic, Some(&static_info), None);
        assert_eq!(combined_dynamic.max_rpm, Some(8_400));
        assert_eq!(combined_dynamic.status, GameStatus::Live);
    }

    #[test]
    fn clamps_negative_rpm_to_zero() {
        let buf = make_physics_buffer(1, -100, 0, 0.0);
        let sample = parse_physics_buffer(&buf).expect("valid buffer should parse");
        assert_eq!(sample.rpm, 0);
    }

    #[test]
    fn rejects_undersized_buffers() {
        let err = parse_physics_buffer(&[0u8; 16]).unwrap_err();
        assert!(matches!(
            err,
            TelemetryError::BufferTooSmall {
                expected: PHYSICS_SHM_SIZE,
                actual: 16
            }
        ));

        let err = parse_static_buffer(&[0u8; 32]).unwrap_err();
        assert!(matches!(
            err,
            TelemetryError::BufferTooSmall {
                expected: STATIC_SHM_SIZE,
                actual: 32
            }
        ));

        let err = parse_graphics_buffer(&[0u8; 4]).unwrap_err();
        assert!(matches!(
            err,
            TelemetryError::BufferTooSmall {
                expected: GRAPHICS_SHM_SIZE,
                actual: 4
            }
        ));
    }
}
