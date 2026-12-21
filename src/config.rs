use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

/// Configuración raíz del widget cargada desde `config.toml` y variables de entorno.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct AppConfig {
    pub general: GeneralConfig,
    pub ui: UiConfig,
    pub pricing: PricingConfig,
    pub providers: ProvidersConfig,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            general: GeneralConfig::default(),
            ui: UiConfig::default(),
            pricing: PricingConfig::default(),
            providers: ProvidersConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct GeneralConfig {
    /// Lista de proveedores activos: "openai", "anthropic", "local_cli", "mock".
    pub providers: Vec<String>,
    /// Intervalo de consulta en segundos.
    pub refresh_interval_secs: u64,
    /// Límite diario de tokens para alertas visuales.
    pub daily_token_limit: u64,
    /// Umbral de alerta amarilla (por defecto 0.70 = 70%).
    pub warning_threshold: f32,
    /// Umbral de alerta roja (por defecto 0.90 = 90%).
    pub critical_threshold: f32,
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            providers: vec!["local_cli".to_string()],
            refresh_interval_secs: 60,
            daily_token_limit: 500_000,
            warning_threshold: 0.70,
            critical_threshold: 0.90,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct UiConfig {
    /// Opacidad del fondo (0.45 a 1.0).
    pub opacity: f32,
    /// Mantener siempre visible encima de otras ventanas.
    pub always_on_top: bool,
    /// Mostrar ícono en la barra de tareas.
    pub show_in_taskbar: bool,
    /// Mostrar panel opcional de tokens/costo diario debajo de la cuota.
    pub show_tokens_panel: bool,
    /// Mostrar desglose por modelo cuando el panel de tokens está visible.
    pub show_models_by_default: bool,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            opacity: 0.92,
            always_on_top: true,
            show_in_taskbar: false,
            show_tokens_panel: false,
            show_models_by_default: true,
        }
    }
}

/// Tarifas en USD por cada 1,000,000 de tokens para un modelo específico.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ModelPricing {
    pub input_per_million: f64,
    pub output_per_million: f64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct PricingConfig {
    pub default_input_per_million: f64,
    pub default_output_per_million: f64,
    /// Mapa opcional de tarifas personalizadas por modelo (ej. `"claude-sonnet"` -> `{ input_per_million = 3.0, output_per_million = 15.0 }`).
    pub models: HashMap<String, ModelPricing>,
}

impl Default for PricingConfig {
    fn default() -> Self {
        Self {
            default_input_per_million: 2.50,
            default_output_per_million: 10.00,
            models: HashMap::new(),
        }
    }
}

impl PricingConfig {
    /// Resuelve tarifas (input, output) en USD/1M para un nombre de modelo.
    /// Prioridad: coincidencia exacta/subcadena en `config.toml` -> tabla interna -> fallback.
    pub fn resolve_for_model(
        &self,
        model: &str,
        fallback_in: f64,
        fallback_out: f64,
    ) -> (f64, f64) {
        let m = model.to_lowercase();

        // 1. Coincidencia exacta en config.toml
        if let Some(p) = self.models.get(model).or_else(|| self.models.get(&m)) {
            return (p.input_per_million, p.output_per_million);
        }

        // 2. Coincidencia por prefijo/subcadena más específica en config.toml
        let mut best_match: Option<(usize, &ModelPricing)> = None;
        for (pattern, pricing) in &self.models {
            let pat = pattern.to_lowercase();
            if !pat.is_empty() && m.contains(&pat) {
                match best_match {
                    Some((len, _)) if len >= pat.len() => {}
                    _ => best_match = Some((pat.len(), pricing)),
                }
            }
        }
        if let Some((_, p)) = best_match {
            return (p.input_per_million, p.output_per_million);
        }

        // 3. Tarifas de referencia por familia de modelo (USD / 1M tokens)
        if m.contains("claude") && m.contains("opus") {
            return (15.0, 75.0);
        }
        if m.contains("claude") && m.contains("sonnet") {
            return (3.0, 15.0);
        }
        if m.contains("claude") && m.contains("haiku") {
            return (0.80, 4.0);
        }
        if m.contains("gemini") && m.contains("flash") {
            return (0.15, 0.60);
        }
        if m.contains("gemini") {
            return (1.25, 10.0);
        }
        if m.contains("gpt-5") || m.contains("gpt-4.1") {
            return (2.0, 8.0);
        }
        if m.contains("gpt-4o-mini") || m.contains("o4-mini") || m.contains("o3-mini") {
            return (0.15, 0.60);
        }
        if m.contains("gpt-4o") || m.contains("o3") {
            return (2.50, 10.0);
        }
        if m.contains("grok") {
            return (3.0, 15.0);
        }

        (fallback_in, fallback_out)
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[serde(default)]
pub struct ProvidersConfig {
    pub agy_quota: AgyQuotaConfig,
    pub openai: OpenAiConfig,
    pub anthropic: AnthropicConfig,
    pub local_cli: LocalCliConfig,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct AgyQuotaConfig {
    /// Activa lectura oficial de cuota con `agy usage --json`.
    pub enabled: bool,
    /// Comando o ruta completa al binario `agy`.
    pub command: String,
}

impl Default for AgyQuotaConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            command: "agy".to_string(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct OpenAiConfig {
    pub api_key: String,
    pub endpoint: String,
    pub input_price_per_million: Option<f64>,
    pub output_price_per_million: Option<f64>,
}

impl Default for OpenAiConfig {
    fn default() -> Self {
        Self {
            api_key: String::new(),
            endpoint: "https://api.openai.com/v1/organization/usage/completions".to_string(),
            input_price_per_million: Some(2.50),
            output_price_per_million: Some(10.00),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct AnthropicConfig {
    pub api_key: String,
    pub endpoint: String,
    pub input_price_per_million: Option<f64>,
    pub output_price_per_million: Option<f64>,
}

impl Default for AnthropicConfig {
    fn default() -> Self {
        Self {
            api_key: String::new(),
            endpoint: "https://api.anthropic.com/v1/organizations/usage_report/messages"
                .to_string(),
            input_price_per_million: Some(3.00),
            output_price_per_million: Some(15.00),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct LocalCliConfig {
    pub scan_claude_code: bool,
    pub scan_codex: bool,
    pub scan_gemini_cli: bool,
    pub scan_antigravity: bool,
    pub scan_cursor: bool,
    pub extra_paths: Vec<String>,
    pub input_price_per_million: Option<f64>,
    pub output_price_per_million: Option<f64>,
}

impl Default for LocalCliConfig {
    fn default() -> Self {
        Self {
            scan_claude_code: true,
            scan_codex: true,
            scan_gemini_cli: true,
            scan_antigravity: true,
            scan_cursor: true,
            extra_paths: Vec::new(),
            input_price_per_million: Some(3.00),
            output_price_per_million: Some(15.00),
        }
    }
}

impl AppConfig {
    /// Carga `.env` (si existe) y `config.toml` buscando junto al ejecutable o en el directorio actual.
    /// Si `config.toml` no existe, devuelve valores por defecto funcionales sin fallar.
    pub fn load() -> (Self, Option<String>) {
        let _ = dotenvy::dotenv();
        if let Ok(exe_path) = env::current_exe() {
            if let Some(dir) = exe_path.parent() {
                let exe_env = dir.join(".env");
                if exe_env.is_file() {
                    let _ = dotenvy::from_path(exe_env);
                }
            }
        }
        #[cfg(not(windows))]
        if let Some(cfg_dir) = dirs::config_dir() {
            let user_env = cfg_dir.join("jm-tokendesk").join(".env");
            if user_env.is_file() {
                let _ = dotenvy::from_path(user_env);
            }
        }

        let mut config_warning: Option<String> = None;
        let mut cfg = match find_config_path() {
            Some(path) => match fs::read_to_string(&path) {
                Ok(content) => match toml::from_str::<AppConfig>(&content) {
                    Ok(parsed) => parsed,
                    Err(err) => {
                        config_warning = Some(format!("config.toml inválido: {err}"));
                        AppConfig::default()
                    }
                },
                Err(err) => {
                    config_warning = Some(format!("No se pudo leer config.toml: {err}"));
                    AppConfig::default()
                }
            },
            None => AppConfig::default(),
        };

        cfg.apply_env_overrides();
        cfg.sanitize();
        (cfg, config_warning)
    }

    /// Guarda la configuración actual en el archivo `config.toml` activo.
    pub fn save_to_active_path(&mut self) -> Result<PathBuf, String> {
        self.sanitize();
        let path = resolve_or_create_config_path()?;
        let content = toml::to_string_pretty(self)
            .map_err(|e| format!("No se pudo serializar config.toml: {e}"))?;
        fs::write(&path, content)
            .map_err(|e| format!("No se pudo guardar config.toml: {e}"))?;
        Ok(path)
    }

    fn apply_env_overrides(&mut self) {
        if let Ok(key) = env::var("OPENAI_ADMIN_API_KEY") {
            if !key.trim().is_empty() {
                self.providers.openai.api_key = key.trim().to_string();
            }
        }
        if let Ok(key) = env::var("ANTHROPIC_ADMIN_API_KEY") {
            if !key.trim().is_empty() {
                self.providers.anthropic.api_key = key.trim().to_string();
            }
        }
        if let Ok(raw) = env::var("TOKENDESK_PROVIDERS") {
            let parsed: Vec<String> = raw
                .split(',')
                .map(|s| s.trim().to_lowercase())
                .filter(|s| !s.is_empty())
                .collect();
            if !parsed.is_empty() {
                self.general.providers = parsed;
            }
        }
        if let Ok(raw) = env::var("TOKENDESK_REFRESH_SECS") {
            if let Ok(secs) = raw.trim().parse::<u64>() {
                self.general.refresh_interval_secs = secs;
            }
        }
        if let Ok(raw) = env::var("TOKENDESK_DAILY_LIMIT") {
            if let Ok(limit) = raw.trim().parse::<u64>() {
                self.general.daily_token_limit = limit;
            }
        }
    }

    fn sanitize(&mut self) {
        self.general.refresh_interval_secs = self.general.refresh_interval_secs.max(5);
        self.general.daily_token_limit = self.general.daily_token_limit.max(1);
        self.general.warning_threshold = self.general.warning_threshold.clamp(0.05, 0.99);
        self.general.critical_threshold = self
            .general
            .critical_threshold
            .clamp(self.general.warning_threshold, 1.0);
        self.ui.opacity = self.ui.opacity.clamp(0.45, 1.0);
        if self.general.providers.is_empty() {
            self.general.providers.push("local_cli".to_string());
        }
    }
}

pub fn find_config_path() -> Option<PathBuf> {
    let cwd_candidate = Path::new("config.toml");
    if cwd_candidate.is_file() {
        return Some(cwd_candidate.to_path_buf());
    }

    if let Ok(exe_path) = env::current_exe() {
        if let Some(dir) = exe_path.parent() {
            let exe_candidate = dir.join("config.toml");
            if exe_candidate.is_file() {
                return Some(exe_candidate);
            }
        }
    }

    #[cfg(not(windows))]
    if let Some(cfg_dir) = dirs::config_dir() {
        let user_candidate = cfg_dir.join("jm-tokendesk").join("config.toml");
        if user_candidate.is_file() {
            return Some(user_candidate);
        }
    }

    None
}

/// Devuelve la ruta de `config.toml` activa o crea una nueva a partir de `config.example.toml`.
/// En macOS/Linux usa el directorio de configuración del usuario (`dirs::config_dir()/jm-tokendesk/config.toml`)
/// para sobrevivir a actualizaciones del paquete.
pub fn resolve_or_create_config_path() -> Result<PathBuf, String> {
    if let Some(existing) = find_config_path() {
        return Ok(existing);
    }

    let exe_dir = env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));

    #[cfg(not(windows))]
    let base_dir = dirs::config_dir()
        .map(|d| d.join("jm-tokendesk"))
        .unwrap_or_else(|| exe_dir.clone());

    #[cfg(windows)]
    let base_dir = exe_dir.clone();

    fs::create_dir_all(&base_dir)
        .map_err(|e| format!("No se pudo crear directorio de configuración: {e}"))?;

    let target = base_dir.join("config.toml");

    let example_candidates = [
        exe_dir.join("config.example.toml"),
        exe_dir.join("../Resources/config.example.toml"),
        exe_dir.join("../share/jm-tokendesk/config.example.toml"),
        PathBuf::from("/usr/share/jm-tokendesk/config.example.toml"),
    ];
    if let Some(example) = example_candidates.iter().find(|p| p.is_file()) {
        fs::copy(example, &target)
            .map_err(|e| format!("No se pudo copiar config.example.toml: {e}"))?;
    } else {
        let minimal = "# Configuración de jm-tokendesk\n[general]\nproviders = [\"local_cli\"]\nrefresh_interval_secs = 60\ndaily_token_limit = 500000\n";
        fs::write(&target, minimal)
            .map_err(|e| format!("No se pudo crear config.toml: {e}"))?;
    }

    Ok(target)
}

/// Abre `config.toml` con el editor predeterminado del sistema.
pub fn open_config_in_editor() -> Result<(), String> {
    let path = resolve_or_create_config_path()?;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::process::Command::new("cmd")
            .args(["/C", "start", "", &path.to_string_lossy()])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("No se pudo abrir config.toml: {e}"))?;
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(&path)
            .spawn()
            .map_err(|e| format!("No se pudo abrir config.toml: {e}"))?;
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(&path)
            .spawn()
            .map_err(|e| format!("No se pudo abrir config.toml: {e}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pricing_prefers_custom_model_over_defaults() {
        let mut pricing = PricingConfig::default();
        pricing.models.insert(
            "claude-sonnet".to_string(),
            ModelPricing {
                input_per_million: 4.5,
                output_per_million: 20.0,
            },
        );

        assert_eq!(
            pricing.resolve_for_model("claude-sonnet-4-5", 1.0, 2.0),
            (4.5, 20.0)
        );
        assert_eq!(
            pricing.resolve_for_model("gemini-2.5-flash", 1.0, 2.0),
            (0.15, 0.60)
        );
        assert_eq!(
            pricing.resolve_for_model("unknown-custom-model", 1.25, 5.0),
            (1.25, 5.0)
        );
    }

    #[test]
    fn sanitize_clamps_invalid_values() {
        let mut cfg = AppConfig::default();
        cfg.general.refresh_interval_secs = 0;
        cfg.general.daily_token_limit = 0;
        cfg.general.warning_threshold = 0.85;
        cfg.general.critical_threshold = 0.50;
        cfg.general.providers.clear();
        cfg.ui.opacity = 0.10;

        cfg.sanitize();

        assert_eq!(cfg.general.refresh_interval_secs, 5);
        assert_eq!(cfg.general.daily_token_limit, 1);
        assert_eq!(cfg.general.warning_threshold, 0.85);
        assert_eq!(cfg.general.critical_threshold, 0.85);
        assert_eq!(cfg.general.providers, vec!["local_cli".to_string()]);
        assert_eq!(cfg.ui.opacity, 0.45);
    }
}
