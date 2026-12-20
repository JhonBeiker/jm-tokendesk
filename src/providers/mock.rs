use crate::config::PricingConfig;
use crate::models::{ProviderError, TokenUsage};
use crate::providers::TokenProvider;
use std::sync::atomic::{AtomicU64, Ordering};

/// Proveedor de demostración con múltiples modelos para probar la interfaz,
/// el desglose por modelo y las alertas de color sin claves API.
pub struct MockProvider {
    pricing: PricingConfig,
    tick: AtomicU64,
}

impl MockProvider {
    pub fn new(pricing: PricingConfig) -> Self {
        Self {
            pricing,
            tick: AtomicU64::new(0),
        }
    }
}

impl TokenProvider for MockProvider {
    fn name(&self) -> &str {
        "Demo"
    }

    fn fetch_today_usage(&self) -> Result<TokenUsage, ProviderError> {
        let step = self.tick.fetch_add(1, Ordering::Relaxed);
        let mut acc = TokenUsage {
            source_label: "Demo".to_string(),
            ..Default::default()
        };

        let samples = [
            ("Claude", "claude-sonnet-4", 68_400 + step * 9_000, 18_200 + step * 2_400),
            ("Gemini", "gemini-2.5-flash", 44_000 + step * 6_500, 9_600 + step * 1_800),
            ("Cursor", "gpt-5", 22_500 + step * 3_000, 5_000 + step * 1_000),
        ];

        for (prov, model, inp, out) in samples {
            let (in_p, out_p) = self.pricing.resolve_for_model(
                model,
                self.pricing.default_input_per_million,
                self.pricing.default_output_per_million,
            );
            let cost = TokenUsage::calculate_cost(inp, out, in_p, out_p);
            acc.record_model(prov, model, inp, out, cost);
        }

        acc.sort_models();
        Ok(acc)
    }
}
