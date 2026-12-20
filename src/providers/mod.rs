pub mod agy_quota;
pub mod anthropic;
pub mod local_cli;
pub mod mock;
pub mod openai;

use crate::config::AppConfig;
use crate::models::{ProviderError, TokenUsage};
use chrono::NaiveDate;
use std::collections::BTreeMap;

/// Contrato modular para cualquier fuente de datos de consumo de tokens.
/// Debe ser `Send + Sync` para ejecutarse de forma segura en el hilo secundario.
pub trait TokenProvider: Send + Sync {
    /// Nombre corto del proveedor (ej. "OpenAI", "Anthropic", "Local").
    fn name(&self) -> &str;

    /// Consulta el consumo acumulado del día actual.
    fn fetch_today_usage(&self) -> Result<TokenUsage, ProviderError>;

    /// Consulta el historial diario desde `since` hasta hoy (opcional; usado para poblar la gráfica de 7 días y el mes).
    fn fetch_daily_history(&self, _since: NaiveDate) -> BTreeMap<NaiveDate, TokenUsage> {
        BTreeMap::new()
    }
}

/// Proveedor compuesto que combina múltiples fuentes en una sola vista agregada.
pub struct CompositeProvider {
    providers: Vec<Box<dyn TokenProvider>>,
}

impl CompositeProvider {
    pub fn new(providers: Vec<Box<dyn TokenProvider>>) -> Self {
        Self { providers }
    }
}

impl TokenProvider for CompositeProvider {
    fn name(&self) -> &str {
        "Combinado"
    }

    fn fetch_today_usage(&self) -> Result<TokenUsage, ProviderError> {
        if self.providers.is_empty() {
            return Err(ProviderError::ConfigError(
                "No hay proveedores configurados".to_string(),
            ));
        }

        let mut combined = TokenUsage::default();
        let mut ok_labels: Vec<String> = Vec::new();
        let mut last_err: Option<ProviderError> = None;

        for provider in &self.providers {
            match provider.fetch_today_usage() {
                Ok(usage) => {
                    for prov in usage.detected_providers {
                        if !combined.detected_providers.contains(&prov) {
                            combined.detected_providers.push(prov);
                        }
                    }
                    if usage.by_model.is_empty() {
                        combined.input_tokens =
                            combined.input_tokens.saturating_add(usage.input_tokens);
                        combined.output_tokens =
                            combined.output_tokens.saturating_add(usage.output_tokens);
                        combined.estimated_cost_usd += usage.estimated_cost_usd;
                    } else {
                        for m in usage.by_model {
                            combined.record_model(
                                &m.provider,
                                &m.model,
                                m.input_tokens,
                                m.output_tokens,
                                m.estimated_cost_usd,
                            );
                        }
                    }

                    let label = if usage.source_label.is_empty() {
                        provider.name().to_string()
                    } else {
                        usage.source_label
                    };
                    if !ok_labels.contains(&label) {
                        ok_labels.push(label);
                    }
                }
                Err(err) => {
                    last_err = Some(err);
                }
            }
        }

        if !ok_labels.is_empty() {
            combined.sort_models();
            combined.source_label = ok_labels.join(" + ");
            return Ok(combined);
        }

        Err(last_err.unwrap_or_else(|| {
            ProviderError::ConfigError("Ningún proveedor devolvió datos".to_string())
        }))
    }

    fn fetch_daily_history(&self, since: NaiveDate) -> BTreeMap<NaiveDate, TokenUsage> {
        let mut combined: BTreeMap<NaiveDate, TokenUsage> = BTreeMap::new();
        for provider in &self.providers {
            for (date, usage) in provider.fetch_daily_history(since) {
                let entry = combined.entry(date).or_default();
                if usage.by_model.is_empty() {
                    entry.input_tokens = entry.input_tokens.saturating_add(usage.input_tokens);
                    entry.output_tokens = entry.output_tokens.saturating_add(usage.output_tokens);
                    entry.estimated_cost_usd += usage.estimated_cost_usd;
                } else {
                    for m in usage.by_model {
                        entry.record_model(
                            &m.provider,
                            &m.model,
                            m.input_tokens,
                            m.output_tokens,
                            m.estimated_cost_usd,
                        );
                    }
                }
            }
        }
        combined
    }
}

/// Construye el proveedor (individual o compuesto) a partir de `AppConfig`.
pub fn build_provider(cfg: &AppConfig) -> Box<dyn TokenProvider> {
    let mut list: Vec<Box<dyn TokenProvider>> = Vec::new();

    for name in &cfg.general.providers {
        match name.trim().to_lowercase().as_str() {
            "openai" => {
                let input_price = cfg
                    .providers
                    .openai
                    .input_price_per_million
                    .unwrap_or(cfg.pricing.default_input_per_million);
                let output_price = cfg
                    .providers
                    .openai
                    .output_price_per_million
                    .unwrap_or(cfg.pricing.default_output_per_million);
                list.push(Box::new(openai::OpenAiProvider::new(
                    cfg.providers.openai.api_key.clone(),
                    cfg.providers.openai.endpoint.clone(),
                    input_price,
                    output_price,
                    cfg.pricing.clone(),
                )));
            }
            "anthropic" => {
                let input_price = cfg
                    .providers
                    .anthropic
                    .input_price_per_million
                    .unwrap_or(cfg.pricing.default_input_per_million);
                let output_price = cfg
                    .providers
                    .anthropic
                    .output_price_per_million
                    .unwrap_or(cfg.pricing.default_output_per_million);
                list.push(Box::new(anthropic::AnthropicProvider::new(
                    cfg.providers.anthropic.api_key.clone(),
                    cfg.providers.anthropic.endpoint.clone(),
                    input_price,
                    output_price,
                    cfg.pricing.clone(),
                )));
            }
            "local_cli" | "local" => {
                let input_price = cfg
                    .providers
                    .local_cli
                    .input_price_per_million
                    .unwrap_or(cfg.pricing.default_input_per_million);
                let output_price = cfg
                    .providers
                    .local_cli
                    .output_price_per_million
                    .unwrap_or(cfg.pricing.default_output_per_million);
                list.push(Box::new(local_cli::LocalCliProvider::new(
                    cfg.providers.local_cli.scan_claude_code,
                    cfg.providers.local_cli.scan_codex,
                    cfg.providers.local_cli.scan_gemini_cli,
                    cfg.providers.local_cli.scan_antigravity,
                    cfg.providers.local_cli.scan_cursor,
                    cfg.providers.local_cli.extra_paths.clone(),
                    input_price,
                    output_price,
                    cfg.pricing.clone(),
                )));
            }
            "mock" | "demo" => {
                list.push(Box::new(mock::MockProvider::new(cfg.pricing.clone())));
            }
            _ => {}
        }
    }

    if list.len() == 1 {
        list.remove(0)
    } else {
        Box::new(CompositeProvider::new(list))
    }
}
