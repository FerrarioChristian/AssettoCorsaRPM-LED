use thiserror::Error;

#[derive(Debug, Error)]
pub enum TelemetryError {
    #[error("Assetto Corsa shared memory '{name}' is not available (is the game running?)")]
    NotAvailable { name: String },

    #[error("shared memory buffer too small: expected at least {expected} bytes, got {actual}")]
    BufferTooSmall { expected: usize, actual: usize },

    #[error("Assetto Corsa Windows shared memory is only supported on Windows (use --simulate to test on other platforms)")]
    UnsupportedPlatform,

    #[error("telemetry I/O error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Error)]
pub enum LedError {
    #[error("LED communication failed: {0}")]
    Communication(String),

    #[error("LED I/O error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Error)]
pub enum AppError {
    #[error(transparent)]
    Telemetry(#[from] TelemetryError),

    #[error(transparent)]
    Led(#[from] LedError),
}
