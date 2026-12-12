use std::thread;
use std::time::Duration;

use crate::error::TelemetryError;
use crate::telemetry::{TelemetryProvider, TelemetrySample};

/// Windows shared memory object name for Assetto Corsa physics telemetry (`SPageFilePhysics`).
pub const PHYSICS_SHM_NAME: &str = "Local\\acpmf_physics";

/// Windows shared memory object name for Assetto Corsa static session/car info (`SPageFileStatic`).
pub const STATIC_SHM_NAME: &str = "Local\\acpmf_static";

/// Minimum byte length of `SPageFilePhysics` matching the AC1/ACC layout (193 x 4-byte fields).
pub const PHYSICS_SHM_SIZE: usize = 772;

/// Minimum byte length of `SPageFileStatic` required to read up through `maxFuel` (past `maxRpm`).
pub const STATIC_SHM_SIZE: usize = 420;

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
// smVersion[15] (0..30), acVersion[15] (30..60), numberOfSessions (60..64), numCars (64..68),
// carModel[33] (68..134), track[33] (134..200), playerName[33] (200..266),
// playerSurname[33] (266..332), playerNick[33] (332..398), 2 bytes padding (398..400),
// sectorCount (400..404), maxTorque (404..408), maxPower (408..412), maxRpm (412..416), maxFuel (416..420).
const STATIC_OFFSET_CAR_MODEL: usize = 68;
const STATIC_CHAR_LEN: usize = 33;
const STATIC_OFFSET_TRACK: usize = 134;
const STATIC_OFFSET_MAX_RPM: usize = 412;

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

/// Combines physics and static snapshots into a single [`TelemetrySample`].
///
/// Limiter priority:
/// 1. `physics.current_max_rpm` (supports dynamic/variable rev limiters)
/// 2. `static_info.max_rpm` (the car's static redline from `acpmf_static`)
pub fn combine_snapshots(
    physics: PhysicsSnapshot,
    static_info: Option<&StaticSnapshot>,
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
        car_model: static_info.and_then(|s| s.car_model.clone()),
        track: static_info.and_then(|s| s.track.clone()),
    }
}

/// Interprets `currentMaxRpm` safely across both AC1 (`f32`) and ACC (`i32`) binary layouts.
///
/// The bit representations of valid RPMs in `[1000, 30000]` never overlap between `i32` and
/// IEEE-754 `f32`, so both formats can be detected unambiguously.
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
    use super::{PHYSICS_SHM_NAME, PHYSICS_SHM_SIZE, STATIC_SHM_NAME, STATIC_SHM_SIZE};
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
}

/// Reads real-time engine telemetry and car limits from Assetto Corsa's Windows shared memory
/// (`Local\acpmf_physics` and `Local\acpmf_static`).
pub struct AssettoCorsaTelemetry {
    #[cfg(windows)]
    physics: platform::SharedMemoryRegion,
    #[cfg(windows)]
    static_shm: Option<platform::SharedMemoryRegion>,
    #[cfg(windows)]
    physics_buf: Vec<u8>,
    #[cfg(windows)]
    static_buf: Vec<u8>,
}

impl AssettoCorsaTelemetry {
    /// Connects immediately to Assetto Corsa shared memory, returning an error if the game
    /// is not running yet.
    #[cfg(windows)]
    pub fn connect() -> Result<Self, TelemetryError> {
        let physics = platform::open_physics()?;
        let static_shm = platform::open_static().ok();
        Ok(Self {
            physics,
            static_shm,
            physics_buf: vec![0u8; PHYSICS_SHM_SIZE],
            static_buf: vec![0u8; STATIC_SHM_SIZE],
        })
    }

    #[cfg(not(windows))]
    pub fn connect() -> Result<Self, TelemetryError> {
        Err(TelemetryError::UnsupportedPlatform)
    }

    /// Waits until Assetto Corsa opens its shared memory, polling every `retry_interval`.
    pub fn connect_or_wait(retry_interval: Duration) -> Result<Self, TelemetryError> {
        let mut notified = false;
        loop {
            match Self::connect() {
                Ok(ac) => return Ok(ac),
                Err(TelemetryError::NotAvailable { .. }) => {
                    if !notified {
                        println!("Waiting for Assetto Corsa to start...");
                        notified = true;
                    }
                    thread::sleep(retry_interval);
                }
                Err(other) => return Err(other),
            }
        }
    }
}

impl TelemetryProvider for AssettoCorsaTelemetry {
    fn name(&self) -> &str {
        "Assetto Corsa Shared Memory (physics + static)"
    }

    #[cfg(windows)]
    fn read_sample(&mut self) -> Result<TelemetrySample, TelemetryError> {
        self.physics.copy_into(&mut self.physics_buf);
        let physics = parse_physics_buffer(&self.physics_buf)?;

        // Lazily attach to `acpmf_static` if it wasn't ready at startup.
        if self.static_shm.is_none() {
            self.static_shm = platform::open_static().ok();
        }

        let static_info = self.static_shm.as_ref().and_then(|region| {
            region.copy_into(&mut self.static_buf);
            parse_static_buffer(&self.static_buf).ok()
        });

        Ok(combine_snapshots(physics, static_info.as_ref()))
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

    /// Mirror of Kunos's `#pragma pack(4)` `SPageFileStatic` header to verify our manual offsets
    /// at test time against Rust's `#[repr(C)]` layout (natural alignment is 4 bytes).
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

    #[test]
    fn static_offsets_match_c_pack_4_layout() {
        assert_eq!(offset_of!(StaticLayoutMirror, car_model), STATIC_OFFSET_CAR_MODEL);
        assert_eq!(offset_of!(StaticLayoutMirror, track), STATIC_OFFSET_TRACK);
        assert_eq!(offset_of!(StaticLayoutMirror, max_rpm), STATIC_OFFSET_MAX_RPM);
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
    fn parses_static_buffer_car_and_max_rpm() {
        let buf = make_static_buffer("ks_ferrari_488_gt3", "monza", 8_200);
        let static_info = parse_static_buffer(&buf).expect("valid static buffer should parse");

        assert_eq!(static_info.car_model.as_deref(), Some("ks_ferrari_488_gt3"));
        assert_eq!(static_info.track.as_deref(), Some("monza"));
        assert_eq!(static_info.max_rpm, Some(8_200));
    }

    #[test]
    fn combines_physics_and_static_with_dynamic_limiter_priority() {
        let static_info = StaticSnapshot {
            car_model: Some("ks_porsche_911_gt3_r".into()),
            track: Some("spa".into()),
            max_rpm: Some(9_000),
        };

        // When physics current_max_rpm is absent (AC1 default), use static max_rpm.
        let phys_no_dynamic = parse_physics_buffer(&make_physics_buffer(1, 7500, 4, 210.0)).unwrap();
        let combined = combine_snapshots(phys_no_dynamic, Some(&static_info));
        assert_eq!(combined.max_rpm, Some(9_000));
        assert_eq!(combined.car_model.as_deref(), Some("ks_porsche_911_gt3_r"));

        // When physics current_max_rpm is set (dynamic limiter), prefer it over static max_rpm.
        let mut phys_buf = make_physics_buffer(2, 7500, 4, 210.0);
        phys_buf[PHYS_OFFSET_CURRENT_MAX_RPM..PHYS_OFFSET_CURRENT_MAX_RPM + 4]
            .copy_from_slice(&8_400_i32.to_le_bytes());
        let phys_dynamic = parse_physics_buffer(&phys_buf).unwrap();
        let combined_dynamic = combine_snapshots(phys_dynamic, Some(&static_info));
        assert_eq!(combined_dynamic.max_rpm, Some(8_400));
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
    }
}
