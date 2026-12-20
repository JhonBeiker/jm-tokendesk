use crate::config::PricingConfig;
use crate::models::{ProviderError, TokenUsage};
use crate::providers::TokenProvider;
use chrono::{TimeZone, Utc};
use serde::Deserialize;
use std::time::Duration;

/// Proveedor oficial para la API de uso de organización de OpenAI.
/// Requiere una Admin API Key (`sk-admin-...`) con permisos de lectura de Usage.
pub struct OpenAiProvider {
    api_key: String,
    endpoint: String,
    fallback_input_price: f64,
    fallback_output_price: f64,
    pricing: PricingConfig,
    agent: ureq::Agent,
}

impl OpenAiProvider {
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
struct OpenAiUsageResponse {
    #[serde(default)]
    data: Vec<OpenAiBucket>,
}

#[derive(Debug, Deserialize)]
struct OpenAiBucket {
    #[serde(default)]
    results: Vec<OpenAiUsageResult>,
}

#[derive(Debug, Deserialize)]
struct OpenAiUsageResult {
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
    #[serde(default)]
    input_cached_tokens: u64,
}

impl TokenProvider for OpenAiProvider {
    fn name(&self) -> &str {
        "OpenAI"
    }

    fn fetch_today_usage(&self) -> Result<TokenUsage, ProviderError> {
        if self.api_key.trim().is_empty() {
            return Err(ProviderError::ConfigError(
                "Falta OPENAI_ADMIN_API_KEY en config.toml o .env".to_string(),
            ));
        }

        let today = Utc::now().date_naive();
        let start_ts = match today.and_hms_opt(0, 0, 0) {
            Some(naive) => Utc.from_utc_datetime(&naive).timestamp(),
            None => Utc::now().timestamp() - 86_400,
        };

        let url = format!(
            "{}?start_time={}&bucket_width=1d&group_by[]=model&limit=1",
            self.endpoint.trim_end_matches('/'),
            start_ts
        );

        let response = self
            .agent
            .get(&url)
            .set("Authorization", &format!("Bearer {}", self.api_key))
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

        let parsed: OpenAiUsageResponse = resp
            .into_json()
            .map_err(|e| ProviderError::IoOrParse(format!("JSON OpenAI inválido: {e}")))?;

        let mut acc = TokenUsage {
            source_label: "OpenAI".to_string(),
            ..Default::default()
        };

        for bucket in parsed.data {
            for item in bucket.results {
                let model = item.model.as_deref().unwrap_or("openai");
                let inp = item.input_tokens.saturating_add(item.input_cached_tokens);
                let out = item.output_tokens;
                let (in_p, out_p) = self.pricing.resolve_for_model(
                    model,
                    self.fallback_input_price,
                    self.fallback_output_price,
                );
                let cost = TokenUsage::calculate_cost(inp, out, in_p, out_p);
                acc.record_model("OpenAI", model, inp, out, cost);
            }
        }

        acc.sort_models();
        Ok(acc)
    }
}
