//! The Claude Code telemetry env fno points at its local OTLP receiver, kept
//! in one place so the supervisor birth and the Claude settings writer
//! cannot disagree on a key.

use std::path::Path;

pub const KEYS: [&str; 6] = [
    "CLAUDE_CODE_ENABLE_TELEMETRY",
    "OTEL_LOGS_EXPORTER",
    "OTEL_METRICS_EXPORTER",
    "OTEL_EXPORTER_OTLP_LOGS_PROTOCOL",
    LOGS_ENDPOINT,
    "OTEL_LOG_TOOL_DETAILS",
];

pub const LOGS_ENDPOINT: &str = "OTEL_EXPORTER_OTLP_LOGS_ENDPOINT";

/// Why the port record could not be read.
#[derive(Debug, PartialEq, Eq)]
pub struct PortRecordError(pub String);

impl std::fmt::Display for PortRecordError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// The port a bound receiver published. `None` when no record exists: with
/// no record 4318 may belong to another collector, which would get
/// unredacted tool detail.
pub fn published_port(port_file: &Path) -> Result<Option<u16>, PortRecordError> {
    if !port_file.is_file() {
        return Ok(None);
    }
    std::fs::read_to_string(port_file)
        .map_err(|error| PortRecordError(format!("cannot read OTEL port record: {error}")))?
        .trim()
        .parse::<u16>()
        .ok()
        .filter(|port| *port != 0)
        .map(Some)
        .ok_or_else(|| {
            PortRecordError(format!("invalid OTEL port record: {}", port_file.display()))
        })
}

pub fn receiver_env(port: u16) -> Vec<(String, String)> {
    let values = [
        "1".to_string(),
        "otlp".to_string(),
        "none".to_string(),
        "http/json".to_string(),
        format!("http://127.0.0.1:{port}/v1/logs"),
        "1".to_string(),
    ];
    KEYS.iter().map(|key| key.to_string()).zip(values).collect()
}
