use crate::models::{ProviderError, QuotaBucket, QuotaGroup};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use std::process::Command;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Proveedor oficial de cuota que ejecuta `agy usage --json` en segundo plano
/// sin abrir ventana de consola en Windows.
pub struct AgyQuotaProvider {
    command: String,
}

impl AgyQuotaProvider {
    pub fn new(command: String) -> Self {
        let cmd = if command.trim().is_empty() {
            "agy".to_string()
        } else {
            command.trim().to_string()
        };
        Self { command: cmd }
    }

    pub fn fetch_quota(&self) -> Result<Vec<QuotaGroup>, ProviderError> {
        let mut cmd = Command::new(&self.command);
        cmd.args(["usage", "--json"]);

        #[cfg(windows)]
        {
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let output = cmd.output().map_err(|err| {
            ProviderError::ConfigError(format!("No se pudo ejecutar '{}': {err}", self.command))
        })?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let snippet: String = stderr.trim().chars().take(120).collect();
            return Err(ProviderError::ApiError(if snippet.is_empty() {
                format!("{} salió con código {:?}", self.command, output.status.code())
            } else {
                snippet
            }));
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        let parsed: AgyUsageOutput = serde_json::from_str(stdout.trim())
            .map_err(|err| ProviderError::IoOrParse(format!("JSON agy usage inválido: {err}")))?;

        let raw_groups = parsed
            .command
            .and_then(|c| c.data)
            .map(|d| d.groups)
            .unwrap_or_default();

        if raw_groups.is_empty() {
            return Err(ProviderError::ApiError(
                "Sin grupos de cuota en agy usage".to_string(),
            ));
        }

        let groups = raw_groups
            .into_iter()
            .map(|g| QuotaGroup {
                name: g.name,
                description: g.description.unwrap_or_default(),
                buckets: g
                    .buckets
                    .into_iter()
                    .map(|b| {
                        let reset_time = b
                            .reset_time
                            .as_deref()
                            .filter(|s| !s.trim().is_empty())
                            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                            .map(|dt| dt.with_timezone(&Utc));

                        QuotaBucket {
                            id: b.id,
                            name: b.name,
                            window: b.window.unwrap_or_default(),
                            remaining_fraction: b.remaining_fraction.clamp(0.0, 1.0),
                            reset_time,
                        }
                    })
                    .collect(),
            })
            .collect();

        Ok(groups)
    }
}

#[derive(Debug, Deserialize)]
struct AgyUsageOutput {
    #[serde(default)]
    command: Option<AgyCommand>,
}

#[derive(Debug, Deserialize)]
struct AgyCommand {
    #[serde(default)]
    data: Option<AgyUsageData>,
}

#[derive(Debug, Deserialize)]
struct AgyUsageData {
    #[serde(default)]
    groups: Vec<AgyGroup>,
}

#[derive(Debug, Deserialize)]
struct AgyGroup {
    name: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    buckets: Vec<AgyBucket>,
}

#[derive(Debug, Deserialize)]
struct AgyBucket {
    id: String,
    name: String,
    #[serde(default)]
    window: Option<String>,
    #[serde(default)]
    remaining_fraction: f32,
    #[serde(default)]
    reset_time: Option<String>,
}
