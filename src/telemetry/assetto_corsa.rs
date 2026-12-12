use crate::error::TelemetryError;
use crate::telemetry::{TelemetryProvider, TelemetrySample};

/// Windows shared memory object name for Assetto Corsa physics telemetry.
pub const PHYSICS_SHM_NAME: &str = "Local\\acpmf_physics";

/// Minimum byte length of the `SPageFilePhysics` shared memory block
/// matching the original `ac_interface.py` layout (193 x 4-byte fields).
pub const PHYSICS_SHM_SIZE: usize = 772;

// Byte offsets inside `SPageFilePhysics` (all 4-byte aligned, little-endian).
const OFFSET_PACKET_ID: usize = 0;
const OFFSET_THROTTLE: usize = 4;
const OFFSET_BRAKE: usize = 8;
const OFFSET_GEAR: usize = 16;
const OFFSET_RPM: usize = 20;
const OFFSET_SPEED_KMH: usize = 28;
const OFFSET_PIT_LIMITER_ON: usize = 248;

/// Parses a raw `SPageFilePhysics` shared memory byte buffer into a [`TelemetrySample`].
pub fn parse_physics_buffer(buf: &[u8]) -> Result<TelemetrySample, TelemetryError> {
    if buf.len() < PHYSICS_SHM_SIZE {
        return Err(TelemetryError::BufferTooSmall {
            expected: PHYSICS_SHM_SIZE,
            actual: buf.len(),
        });
    }

    let packet_id = read_i32_le(buf, OFFSET_PACKET_ID);
    let throttle = read_f32_le(buf, OFFSET_THROTTLE);
    let brake = read_f32_le(buf, OFFSET_BRAKE);
    let gear = read_i32_le(buf, OFFSET_GEAR);
    let raw_rpm = read_i32_le(buf, OFFSET_RPM);
    let speed_kmh = read_f32_le(buf, OFFSET_SPEED_KMH);
    let pit_limiter_on = read_i32_le(buf, OFFSET_PIT_LIMITER_ON) != 0;

    Ok(TelemetrySample {
        packet_id,
        rpm: raw_rpm.max(0) as u32,
        gear,
        speed_kmh,
        throttle,
        brake,
        pit_limiter_on,
    })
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
    use super::{PHYSICS_SHM_NAME, PHYSICS_SHM_SIZE};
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
                std::ptr::copy_nonoverlapping(self.view.Value.cast::<u8>(), dst.as_mut_ptr(), dst.len());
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
}

/// Reads real-time engine telemetry from Assetto Corsa's Windows shared memory (`Local\acpmf_physics`).
pub struct AssettoCorsaTelemetry {
    #[cfg(windows)]
    physics: platform::SharedMemoryRegion,
    #[cfg(windows)]
    buffer: Vec<u8>,
}

impl AssettoCorsaTelemetry {
    #[cfg(windows)]
    pub fn connect() -> Result<Self, TelemetryError> {
        let physics = platform::open_physics()?;
        Ok(Self {
            physics,
            buffer: vec![0u8; PHYSICS_SHM_SIZE],
        })
    }

    #[cfg(not(windows))]
    pub fn connect() -> Result<Self, TelemetryError> {
        Err(TelemetryError::UnsupportedPlatform)
    }
}

impl TelemetryProvider for AssettoCorsaTelemetry {
    fn name(&self) -> &str {
        "Assetto Corsa Shared Memory"
    }

    #[cfg(windows)]
    fn read_sample(&mut self) -> Result<TelemetrySample, TelemetryError> {
        self.physics.copy_into(&mut self.buffer);
        parse_physics_buffer(&self.buffer)
    }

    #[cfg(not(windows))]
    fn read_sample(&mut self) -> Result<TelemetrySample, TelemetryError> {
        Err(TelemetryError::UnsupportedPlatform)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_physics_buffer(packet_id: i32, rpm: i32, gear: i32, speed_kmh: f32) -> Vec<u8> {
        let mut buf = vec![0u8; PHYSICS_SHM_SIZE];
        buf[OFFSET_PACKET_ID..OFFSET_PACKET_ID + 4].copy_from_slice(&packet_id.to_le_bytes());
        buf[OFFSET_THROTTLE..OFFSET_THROTTLE + 4].copy_from_slice(&0.85_f32.to_le_bytes());
        buf[OFFSET_BRAKE..OFFSET_BRAKE + 4].copy_from_slice(&0.0_f32.to_le_bytes());
        buf[OFFSET_GEAR..OFFSET_GEAR + 4].copy_from_slice(&gear.to_le_bytes());
        buf[OFFSET_RPM..OFFSET_RPM + 4].copy_from_slice(&rpm.to_le_bytes());
        buf[OFFSET_SPEED_KMH..OFFSET_SPEED_KMH + 4].copy_from_slice(&speed_kmh.to_le_bytes());
        buf[OFFSET_PIT_LIMITER_ON..OFFSET_PIT_LIMITER_ON + 4].copy_from_slice(&1_i32.to_le_bytes());
        buf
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
    }

    #[test]
    fn clamps_negative_rpm_to_zero() {
        let buf = make_physics_buffer(1, -100, 0, 0.0);
        let sample = parse_physics_buffer(&buf).expect("valid buffer should parse");
        assert_eq!(sample.rpm, 0);
    }

    #[test]
    fn rejects_undersized_buffer() {
        let buf = vec![0u8; 16];
        let err = parse_physics_buffer(&buf).unwrap_err();
        assert!(matches!(
            err,
            TelemetryError::BufferTooSmall {
                expected: PHYSICS_SHM_SIZE,
                actual: 16
            }
        ));
    }
}
