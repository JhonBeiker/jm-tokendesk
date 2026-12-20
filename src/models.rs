use crate::history::HistorySummary;
use chrono::{DateTime, Local, Utc};
use std::fmt;

/// Ventana individual de cuota restante (ej. Weekly o 5-Hour).
#[derive(Debug, Clone)]
pub struct QuotaBucket {
    #[allow(dead_code)]
    pub id: String,
    pub name: String,
    pub window: String,
    /// Fracción restante entre 0.0 y 1.0 (ej. 0.1709 = 17.09%).
    pub remaining_fraction: f32,
    /// Instante UTC en que se reinicia la cuota (si está parcialmente consumida).
    pub reset_time: Option<DateTime<Utc>>,
}

impl QuotaBucket {
    /// Etiqueta en español para la ventana de cuota.
    pub fn display_name(&self) -> &str {
        let lower = self.name.to_lowercase();
        if self.window == "weekly" || lower.contains("weekly") {
            "Límite semanal restante"
        } else if self.window == "5h" || lower.contains("five hour") {
            "Límite de 5 horas restante"
        } else if !self.name.is_empty() {
            &self.name
        } else {
            "Límite restante"
        }
    }

    /// Texto dinámico de reinicio en español calculado respecto a `Utc::now()`.
    pub fn refresh_label(&self, now: DateTime<Utc>) -> String {
        if self.remaining_fraction >= 0.9999 {
            return "Cuota disponible".to_string();
        }
        match self.reset_time {
            Some(target) => {
                let secs = (target - now).num_seconds();
                if secs <= 0 {
                    return "Actualizando...".to_string();
                }
                let days = secs / 86_400;
                let hours = (secs % 86_400) / 3_600;
                let mins = (secs % 3_600) / 60;
                if days > 0 {
                    format!("Se reinicia en {days}d {hours}h {mins}m")
                } else if hours > 0 {
                    format!("Se reinicia en {hours}h {mins}m")
                } else {
                    format!("Se reinicia en {mins}m")
                }
            }
            None => "Cuota disponible".to_string(),
        }
    }
}

/// Grupo de modelos que comparten cuota (ej. "Gemini Models", "Claude and GPT models").
#[derive(Debug, Clone)]
pub struct QuotaGroup {
    pub name: String,
    pub description: String,
    pub buckets: Vec<QuotaBucket>,
}

impl QuotaGroup {
    /// Título del grupo en español.
    pub fn display_name(&self) -> String {
        match self.name.to_lowercase().as_str() {
            "gemini models" => "MODELOS GEMINI".to_string(),
            "claude and gpt models" => "MODELOS CLAUDE Y GPT".to_string(),
            _ => self.name.to_uppercase(),
        }
    }

    /// Nombre corto para mostrar en la cápsula minimizada (ej. "Gemini", "Claude/GPT").
    pub fn short_name(&self) -> String {
        let lower = self.name.to_lowercase();
        if lower.contains("gemini") {
            "Gemini".to_string()
        } else if lower.contains("claude") && lower.contains("gpt") {
            "Claude/GPT".to_string()
        } else if lower.contains("claude") {
            "Claude".to_string()
        } else if lower.contains("gpt") || lower.contains("openai") {
            "OpenAI".to_string()
        } else {
            self.name.clone()
        }
    }

    /// Descripción del grupo traducida para el tooltip.
    pub fn display_description(&self) -> String {
        self.description
            .replace("Models within this group:", "Modelos en este grupo:")
    }
}

/// Resumen de consumo de tokens agrupado por un proveedor específico (local o API).
#[derive(Debug, Clone)]
pub struct ProviderSummary {
    pub name: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub estimated_cost_usd: f64,
    pub models: Vec<ModelUsage>,
}

impl ProviderSummary {
    pub fn total_tokens(&self) -> u64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }
}

/// Consumo desglosado por modelo y proveedor para el día actual.
#[derive(Debug, Clone)]
pub struct ModelUsage {
    pub model: String,
    pub provider: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub estimated_cost_usd: f64,
}

impl ModelUsage {
    pub fn total_tokens(&self) -> u64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }
}

/// Consumo acumulado de tokens para el día actual.
#[derive(Debug, Clone, Default)]
pub struct TokenUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// Costo estimado en USD calculado según las tarifas configuradas.
    pub estimated_cost_usd: f64,
    /// Etiqueta descriptiva de la(s) fuente(s) consultada(s).
    pub source_label: String,
    /// Desglose por modelo ordenado de mayor a menor consumo.
    pub by_model: Vec<ModelUsage>,
    /// Proveedores detectados en el equipo (aunque tengan 0 tokens hoy).
    pub detected_providers: Vec<String>,
}

impl TokenUsage {
    /// Total combinado de tokens de entrada y salida.
    #[allow(dead_code)]
    pub fn total_tokens(&self) -> u64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }

    /// Calcula el costo en USD dado precios por millón de tokens.
    pub fn calculate_cost(
        input_tokens: u64,
        output_tokens: u64,
        input_per_million: f64,
        output_per_million: f64,
    ) -> f64 {
        let input_cost = (input_tokens as f64 / 1_000_000.0) * input_per_million;
        let output_cost = (output_tokens as f64 / 1_000_000.0) * output_per_million;
        input_cost + output_cost
    }

    /// Agrega o fusiona consumo de un modelo específico y actualiza los totales globales.
    pub fn record_model(
        &mut self,
        provider: &str,
        model: &str,
        input_tokens: u64,
        output_tokens: u64,
        cost_usd: f64,
    ) {
        if input_tokens == 0 && output_tokens == 0 {
            return;
        }
        self.input_tokens = self.input_tokens.saturating_add(input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(output_tokens);
        self.estimated_cost_usd += cost_usd;

        if let Some(existing) = self
            .by_model
            .iter_mut()
            .find(|m| m.provider == provider && m.model == model)
        {
            existing.input_tokens = existing.input_tokens.saturating_add(input_tokens);
            existing.output_tokens = existing.output_tokens.saturating_add(output_tokens);
            existing.estimated_cost_usd += cost_usd;
        } else {
            self.by_model.push(ModelUsage {
                model: model.to_string(),
                provider: provider.to_string(),
                input_tokens,
                output_tokens,
                estimated_cost_usd: cost_usd,
            });
        }
    }

    /// Ordena `by_model` de mayor a menor total de tokens.
    pub fn sort_models(&mut self) {
        self.by_model
            .sort_by(|a, b| b.total_tokens().cmp(&a.total_tokens()));
    }

    /// Agrupa el consumo por proveedor (incluyendo los detectados con 0 tokens hoy).
    pub fn provider_summaries(&self) -> Vec<ProviderSummary> {
        let mut list: Vec<ProviderSummary> = Vec::new();

        for prov in &self.detected_providers {
            if !list.iter().any(|p| p.name == *prov) {
                list.push(ProviderSummary {
                    name: prov.clone(),
                    input_tokens: 0,
                    output_tokens: 0,
                    estimated_cost_usd: 0.0,
                    models: Vec::new(),
                });
            }
        }

        for m in &self.by_model {
            if let Some(entry) = list.iter_mut().find(|p| p.name == m.provider) {
                entry.input_tokens = entry.input_tokens.saturating_add(m.input_tokens);
                entry.output_tokens = entry.output_tokens.saturating_add(m.output_tokens);
                entry.estimated_cost_usd += m.estimated_cost_usd;
                entry.models.push(m.clone());
            } else {
                list.push(ProviderSummary {
                    name: m.provider.clone(),
                    input_tokens: m.input_tokens,
                    output_tokens: m.output_tokens,
                    estimated_cost_usd: m.estimated_cost_usd,
                    models: vec![m.clone()],
                });
            }
        }

        for item in &mut list {
            item.models
                .sort_by(|a, b| b.total_tokens().cmp(&a.total_tokens()));
        }

        // Ordena poniendo primero los que tienen consumo hoy, luego alfabético.
        list.sort_by(|a, b| {
            b.total_tokens()
                .cmp(&a.total_tokens())
                .then_with(|| a.name.cmp(&b.name))
        });

        list
    }
}

/// Errores tipados para los proveedores de datos.
#[derive(Debug, Clone)]
pub enum ProviderError {
    /// Sin conexión a internet o timeout de red.
    NoConnection(String),
    /// Respuesta HTTP de error o clave API inválida.
    ApiError(String),
    /// Error de configuración (por ejemplo, API key faltante).
    ConfigError(String),
    /// Error de lectura local o parseo de archivos.
    IoOrParse(String),
}

impl ProviderError {
    /// Mensaje corto y amigable para mostrar en el widget sin desbordar la UI.
    pub fn short_label(&self) -> &'static str {
        match self {
            ProviderError::NoConnection(_) => "Sin conexión",
            ProviderError::ApiError(_) => "Error API",
            ProviderError::ConfigError(_) => "Config faltante",
            ProviderError::IoOrParse(_) => "Error lectura",
        }
    }
}

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProviderError::NoConnection(msg) => write!(f, "Sin conexión: {msg}"),
            ProviderError::ApiError(msg) => write!(f, "Error API: {msg}"),
            ProviderError::ConfigError(msg) => write!(f, "Configuración: {msg}"),
            ProviderError::IoOrParse(msg) => write!(f, "Lectura/Parseo: {msg}"),
        }
    }
}

/// Estado actual de la consulta en segundo plano.
#[derive(Debug, Clone)]
pub enum FetchStatus {
    Loading,
    Ok,
    Paused,
    Error { short: String, detail: String },
}

/// Estado compartido de forma segura entre el hilo de red y el hilo de la UI.
#[derive(Debug, Clone)]
pub struct WidgetState {
    pub quota_groups: Vec<QuotaGroup>,
    pub usage: TokenUsage,
    pub history: HistorySummary,
    pub status: FetchStatus,
    pub paused: bool,
    pub last_updated: Option<DateTime<Local>>,
    pub daily_token_limit: u64,
    pub warning_threshold: f32,
    pub critical_threshold: f32,
}

impl WidgetState {
    pub fn new(daily_token_limit: u64, warning_threshold: f32, critical_threshold: f32) -> Self {
        Self {
            quota_groups: Vec::new(),
            usage: TokenUsage::default(),
            history: HistorySummary::default(),
            status: FetchStatus::Loading,
            paused: false,
            last_updated: None,
            daily_token_limit: daily_token_limit.max(1),
            warning_threshold,
            critical_threshold,
        }
    }

    /// Fracción consumida del límite diario (0.0 a 1.0+ sin truncar).
    #[allow(dead_code)]
    pub fn usage_ratio(&self) -> f32 {
        if self.daily_token_limit == 0 {
            return 0.0;
        }
        self.usage.total_tokens() as f32 / self.daily_token_limit as f32
    }
}

/// Formatea un entero con separador de miles usando comas (ej. `145200` -> `"145,200"`).
pub fn format_with_commas(value: u64) -> String {
    let digits = value.to_string();
    let len = digits.len();
    let mut out = String::with_capacity(len + len / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (len - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Formatea números grandes de forma compacta para filas de desglose (ej. `145200` -> `"145.2k"`).
pub fn format_compact(value: u64) -> String {
    if value >= 1_000_000 {
        format!("{:.2}M", value as f64 / 1_000_000.0)
    } else if value >= 1_000 {
        format!("{:.1}k", value as f64 / 1_000.0)
    } else {
        value.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_numbers_with_commas() {
        assert_eq!(format_with_commas(0), "0");
        assert_eq!(format_with_commas(999), "999");
        assert_eq!(format_with_commas(1_000), "1,000");
        assert_eq!(format_with_commas(145_200), "145,200");
        assert_eq!(format_with_commas(12_345_678), "12,345,678");
    }

    #[test]
    fn calculates_token_cost_correctly() {
        let cost = TokenUsage::calculate_cost(500_000, 100_000, 2.0, 10.0);
        assert!((cost - 2.0).abs() < 1e-6);
    }

    #[test]
    fn merges_and_sorts_models() {
        let mut usage = TokenUsage::default();
        usage.record_model("Claude", "claude-sonnet-4", 10_000, 2_000, 0.06);
        usage.record_model("Gemini", "gemini-2.5-flash", 50_000, 5_000, 0.02);
        usage.record_model("Claude", "claude-sonnet-4", 5_000, 1_000, 0.03);
        usage.sort_models();

        assert_eq!(usage.total_tokens(), 73_000);
        assert_eq!(usage.by_model.len(), 2);
        assert_eq!(usage.by_model[0].model, "gemini-2.5-flash");
        assert_eq!(usage.by_model[1].total_tokens(), 18_000);
    }
}
