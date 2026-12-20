use crate::config::PricingConfig;
use crate::models::{ProviderError, TokenUsage};
use crate::providers::TokenProvider;
use chrono::Utc;
use serde::Deserialize;
use std::time::Duration;

/// Proveedor oficial para la API de reportes de uso de organización de Anthropic.
/// Requiere una Admin API Key (`sk-ant-admin...`).
pub struct AnthropicProvider {
    api_key: String,
    endpoint: String,
    fallback_input_price: f64,
    fallback_output_price: f64,
    pricing: PricingConfig,
    agent: ureq::Agent,
}

impl AnthropicProvider {
    pub fn new(
        api_key: String,
        endpoint: String,
        fallback_input_price: f64,
        fallback_output_price: f64,
        pricing: PricingConfig,
    ) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(8))
            .timeout_read(Duration::from_secs(15))
            .build();
        Self {
            api_key,
            endpoint,
            fallback_input_price,
            fallback_output_price,
            pricing,
            agent,
        }
    }
}

#[derive(Debug, Deserialize)]
struct AnthropicUsageResponse {
    #[serde(default)]
    data: Vec<AnthropicBucket>,
}

#[derive(Debug, Deserialize)]
struct AnthropicBucket {
    #[serde(default)]
    results: Vec<AnthropicUsageResult>,
}

#[derive(Debug, Deserialize)]
struct AnthropicUsageResult {
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    uncached_input_tokens: u64,
    #[serde(default)]
    cache_read_input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
}

impl TokenProvider for AnthropicProvider {
    fn name(&self) -> &str {
        "Anthropic"
    }

    fn fetch_today_usage(&self) -> Result<TokenUsage, ProviderError> {
        if self.api_key.trim().is_empty() {
            return Err(ProviderError::ConfigError(
                "Falta ANTHROPIC_ADMIN_API_KEY en config.toml o .env".to_string(),
            ));
        }

        let starting_at = format!("{}T00:00:00Z", Utc::now().format("%Y-%m-%d"));
        let url = format!(
            "{}?starting_at={}&bucket_width=1d&group_by[]=model",
            self.endpoint.trim_end_matches('/'),
            starting_at
        );

        let response = self
            .agent
            .get(&url)
            .set("x-api-key", &self.api_key)
            .set("anthropic-version", "2023-06-01")
            .set("Content-Type", "application/json")
            .call();

        let resp = match response {
            Ok(r) => r,
            Err(ureq::Error::Status(code, r)) => {
                let body = r.into_string().unwrap_or_default();
                let snippet: String = body.chars().take(120).collect();
                return Err(ProviderError::ApiError(format!("HTTP {code}: {snippet}")));
            }
            Err(ureq::Error::Transport(err)) => {
                return Err(ProviderError::NoConnection(err.to_string()));
            }
        };

        let parsed: AnthropicUsageResponse = resp
            .into_json()
            .map_err(|e| ProviderError::IoOrParse(format!("JSON Anthropic inválido: {e}")))?;

        let mut acc = TokenUsage {
            source_label: "Anthropic".to_string(),
            ..Default::default()
        };

        for bucket in parsed.data {
            for item in bucket.results {
                let model = item.model.as_deref().unwrap_or("claude");
                let inp = item
                    .uncached_input_tokens
                    .saturating_add(item.cache_read_input_tokens);
                let out = item.output_tokens;
                let (in_p, out_p) = self.pricing.resolve_for_model(
                    model,
                    self.fallback_input_price,
                    self.fallback_output_price,
                );
                let cost = TokenUsage::calculate_cost(inp, out, in_p, out_p);
                acc.record_model("Anthropic", model, inp, out, cost);
            }
        }

        acc.sort_models();
        Ok(acc)
    }
}
