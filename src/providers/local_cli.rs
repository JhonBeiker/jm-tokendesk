use crate::config::PricingConfig;
use crate::models::{ProviderError, TokenUsage};
use crate::providers::TokenProvider;
use chrono::{DateTime, Local, NaiveDate, Utc};
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Proveedor local que escanea logs y bases locales de herramientas de IA instaladas:
/// - Claude Code (`~/.claude/projects/**/*.jsonl`)
/// - Codex CLI (`~/.codex/sessions/**/*.jsonl`)
/// - Gemini CLI (`~/.gemini/tmp/*/chats/session-*.json`)
/// - Antigravity (`~/.gemini/antigravity*/brain/*/.system_generated/logs/transcript.jsonl`)
/// - Cursor (`%APPDATA%\Cursor\User\globalStorage\state.vscdb`)
pub struct LocalCliProvider {
    scan_claude_code: bool,
    scan_codex: bool,
    scan_gemini_cli: bool,
    scan_antigravity: bool,
    scan_cursor: bool,
    extra_paths: Vec<String>,
    fallback_input_price: f64,
    fallback_output_price: f64,
    pricing: PricingConfig,
}

impl LocalCliProvider {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        scan_claude_code: bool,
        scan_codex: bool,
        scan_gemini_cli: bool,
        scan_antigravity: bool,
        scan_cursor: bool,
        extra_paths: Vec<String>,
        fallback_input_price: f64,
        fallback_output_price: f64,
        pricing: PricingConfig,
    ) -> Self {
        Self {
            scan_claude_code,
            scan_codex,
            scan_gemini_cli,
            scan_antigravity,
            scan_cursor,
            extra_paths,
            fallback_input_price,
            fallback_output_price,
            pricing,
        }
    }

    fn record(
        &self,
        acc: &mut TokenUsage,
        active_sources: &mut BTreeSet<&'static str>,
        provider: &'static str,
        model: &str,
        input_tokens: u64,
        output_tokens: u64,
    ) {
        if input_tokens == 0 && output_tokens == 0 {
            return;
        }
        let clean_model = clean_model_name(model);
        let (in_price, out_price) = self.pricing.resolve_for_model(
            &clean_model,
            self.fallback_input_price,
            self.fallback_output_price,
        );
        let cost = TokenUsage::calculate_cost(input_tokens, output_tokens, in_price, out_price);
        acc.record_model(provider, &clean_model, input_tokens, output_tokens, cost);
        active_sources.insert(provider);
    }

    /// Escanea logs JSONL de Claude Code (`~/.claude/projects`).
    fn scan_claude(
        &self,
        root: &Path,
        today: NaiveDate,
        acc: &mut TokenUsage,
        active: &mut BTreeSet<&'static str>,
    ) {
        for path in collect_files_modified_today(root, today, "jsonl") {
            let file = match File::open(&path) {
                Ok(f) => f,
                Err(_) => continue,
            };
            let reader = BufReader::new(file);
            for line in reader.lines().map_while(Result::ok) {
                let trimmed = line.trim();
                if trimmed.is_empty() || !trimmed.contains("usage") {
                    continue;
                }
                let val: Value = match serde_json::from_str(trimmed) {
                    Ok(v) => v,
                    Err(_) => continue,
                };
                if !is_event_today(&val, "timestamp", today) {
                    continue;
                }
                let msg = val.get("message");
                let model = msg
                    .and_then(|m| m.get("model"))
                    .and_then(|v| v.as_str())
                    .or_else(|| val.get("model").and_then(|v| v.as_str()))
                    .unwrap_or("claude");
                if model.eq_ignore_ascii_case("<synthetic>") {
                    continue;
                }

                let usage = match msg.and_then(|m| m.get("usage")).or_else(|| val.get("usage")) {
                    Some(u) => u,
                    None => continue,
                };
                let (inp, out) = extract_standard_usage(usage);
                self.record(acc, active, "Claude Code", model, inp, out);
            }
        }
    }

    /// Escanea logs JSONL de Codex CLI (`~/.codex/sessions`).
    fn scan_codex_dir(
        &self,
        root: &Path,
        today: NaiveDate,
        acc: &mut TokenUsage,
        active: &mut BTreeSet<&'static str>,
    ) {
        for path in collect_files_modified_today(root, today, "jsonl") {
            let file = match File::open(&path) {
                Ok(f) => f,
                Err(_) => continue,
            };
            let reader = BufReader::new(file);
            let mut session_model = String::from("codex");

            for line in reader.lines().map_while(Result::ok) {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let val: Value = match serde_json::from_str(trimmed) {
                    Ok(v) => v,
                    Err(_) => continue,
                };

                // Detecta el modelo activo en eventos de contexto/sesión.
                if let Some(m) = val
                    .get("payload")
                    .and_then(|p| p.get("model"))
                    .or_else(|| val.get("model"))
                    .and_then(|v| v.as_str())
                {
                    if !m.trim().is_empty() {
                        session_model = m.trim().to_string();
                    }
                }

                if !trimmed.contains("tokens") {
                    continue;
                }
                if !is_event_today(&val, "timestamp", today) {
                    continue;
                }

                let usage = val
                    .get("payload")
                    .and_then(|p| p.get("info"))
                    .and_then(|i| i.get("last_token_usage"))
                    .or_else(|| val.get("usage"));

                if let Some(u) = usage {
                    let (inp, out) = extract_standard_usage(u);
                    self.record(acc, active, "Codex", &session_model, inp, out);
                }
            }
        }
    }

    /// Escanea chats JSON de Gemini CLI (`~/.gemini/tmp/*/chats/session-*.json`).
    fn scan_gemini(
        &self,
        root: &Path,
        today: NaiveDate,
        acc: &mut TokenUsage,
        active: &mut BTreeSet<&'static str>,
    ) {
        for path in collect_files_modified_today(root, today, "json") {
            // Filtramos solo archivos de sesión dentro de carpetas `chats`.
            let is_chat = path
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .map(|n| n.eq_ignore_ascii_case("chats"))
                .unwrap_or(false);
            if !is_chat {
                continue;
            }

            let content = match fs::read_to_string(&path) {
                Ok(c) => c,
                Err(_) => continue,
            };
            let val: Value = match serde_json::from_str(&content) {
                Ok(v) => v,
                Err(_) => continue,
            };

            let messages = match val.get("messages").and_then(|m| m.as_array()) {
                Some(arr) => arr,
                None => continue,
            };

            for msg in messages {
                if !is_event_today(msg, "timestamp", today) {
                    continue;
                }
                let tokens = match msg.get("tokens") {
                    Some(t) => t,
                    None => continue,
                };
                let model = msg
                    .get("model")
                    .and_then(|v| v.as_str())
                    .unwrap_or("gemini");

                let input = tokens.get("input").and_then(|v| v.as_u64()).unwrap_or(0);
                let cached = tokens.get("cached").and_then(|v| v.as_u64()).unwrap_or(0);
                let output = tokens.get("output").and_then(|v| v.as_u64()).unwrap_or(0);
                let thoughts = tokens.get("thoughts").and_then(|v| v.as_u64()).unwrap_or(0);
                let tool = tokens.get("tool").and_then(|v| v.as_u64()).unwrap_or(0);

                let total_in = input.saturating_add(cached);
                let total_out = output.saturating_add(thoughts).saturating_add(tool);
                self.record(acc, active, "Gemini CLI", model, total_in, total_out);
            }
        }
    }

    /// Escanea logs de Antigravity (`~/.gemini/antigravity*/brain/*/.system_generated/logs/transcript.jsonl`).
    fn scan_antigravity_brain(
        &self,
        brain_dir: &Path,
        today: NaiveDate,
        acc: &mut TokenUsage,
        active: &mut BTreeSet<&'static str>,
    ) {
        let entries = match fs::read_dir(brain_dir) {
            Ok(e) => e,
            Err(_) => return,
        };

        for entry in entries.flatten() {
            let transcript = entry
                .path()
                .join(".system_generated")
                .join("logs")
                .join("transcript.jsonl");
            if !transcript.is_file() || !is_modified_today(&transcript, today) {
                continue;
            }

            let file = match File::open(&transcript) {
                Ok(f) => f,
                Err(_) => continue,
            };
            let reader = BufReader::new(file);
            for line in reader.lines().map_while(Result::ok) {
                let trimmed = line.trim();
                if trimmed.is_empty() || !trimmed.contains("input_tokens") {
                    continue;
                }
                let val: Value = match serde_json::from_str(trimmed) {
                    Ok(v) => v,
                    Err(_) => continue,
                };
                if !is_event_today(&val, "created_at", today) {
                    continue;
                }
                let inp = val
                    .get("input_tokens")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                let cache = val
                    .get("cache_read_tokens")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                let out = val
                    .get("output_tokens")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                let model = val
                    .get("model")
                    .and_then(|v| v.as_str())
                    .unwrap_or("antigravity");

                self.record(
                    acc,
                    active,
                    "Antigravity",
                    model,
                    inp.saturating_add(cache),
                    out,
                );
            }
        }
    }

    /// Lee consumo diario desde SQLite de Cursor (`%APPDATA%\Cursor\User\globalStorage\state.vscdb`)
    /// en modo solo lectura para no bloquear el IDE.
    fn scan_cursor_db(
        &self,
        db_path: &Path,
        today: NaiveDate,
        acc: &mut TokenUsage,
        active: &mut BTreeSet<&'static str>,
    ) {
        if !db_path.is_file() {
            return;
        }
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = match Connection::open_with_flags(db_path, flags) {
            Ok(c) => c,
            Err(_) => return,
        };
        let _ = conn.busy_timeout(Duration::from_millis(500));

        let local_date = format!("%{}%", today.format("%Y-%m-%d"));
        let utc_date = format!("%{}%", Utc::now().format("%Y-%m-%d"));

        let mut stmt = match conn.prepare(
            "SELECT value FROM cursorDiskKV \
             WHERE key LIKE 'bubbleId:%' \
             AND value LIKE '%tokenCount%' \
             AND (value LIKE ?1 OR value LIKE ?2)",
        ) {
            Ok(s) => s,
            Err(_) => return,
        };

        let rows = match stmt.query_map([&local_date, &utc_date], |row| row.get::<_, String>(0)) {
            Ok(r) => r,
            Err(_) => return,
        };

        for raw in rows.flatten() {
            let val: Value = match serde_json::from_str(&raw) {
                Ok(v) => v,
                Err(_) => continue,
            };
            if !is_event_today(&val, "createdAt", today) {
                continue;
            }
            let tc = match val.get("tokenCount") {
                Some(t) => t,
                None => continue,
            };
            let inp = tc.get("inputTokens").and_then(|v| v.as_u64()).unwrap_or(0);
            let out = tc.get("outputTokens").and_then(|v| v.as_u64()).unwrap_or(0);
            if inp == 0 && out == 0 {
                continue;
            }

            let model = val
                .get("modelInfo")
                .and_then(|m| m.get("modelName"))
                .and_then(|v| v.as_str())
                .or_else(|| val.get("model").and_then(|v| v.as_str()))
                .unwrap_or("cursor");

            self.record(acc, active, "Cursor", model, inp, out);
        }
    }
}

impl TokenProvider for LocalCliProvider {
    fn name(&self) -> &str {
        "Local"
    }

    fn fetch_today_usage(&self) -> Result<TokenUsage, ProviderError> {
        let today = Local::now().date_naive();
        let mut acc = TokenUsage::default();
        let mut active_sources: BTreeSet<&'static str> = BTreeSet::new();

        if let Some(home) = dirs::home_dir() {
            if self.scan_claude_code {
                let p = home.join(".claude").join("projects");
                if p.exists() {
                    acc.detected_providers.push("Claude Code".to_string());
                    self.scan_claude(&p, today, &mut acc, &mut active_sources);
                }
            }
            if self.scan_codex {
                let p = home.join(".codex").join("sessions");
                if p.exists() {
                    acc.detected_providers.push("Codex".to_string());
                    self.scan_codex_dir(&p, today, &mut acc, &mut active_sources);
                }
            }
            if self.scan_gemini_cli {
                let p = home.join(".gemini").join("tmp");
                if p.exists() {
                    acc.detected_providers.push("Gemini CLI".to_string());
                    self.scan_gemini(&p, today, &mut acc, &mut active_sources);
                }
            }
            if self.scan_antigravity {
                let gemini_root = home.join(".gemini");
                let mut found_ag = false;
                for sub in ["antigravity-cli", "antigravity", "antigravity-ide"] {
                    let brain = gemini_root.join(sub).join("brain");
                    if brain.exists() {
                        found_ag = true;
                        self.scan_antigravity_brain(&brain, today, &mut acc, &mut active_sources);
                    }
                }
                if found_ag {
                    acc.detected_providers.push("Antigravity".to_string());
                }
            }
        }

        if self.scan_cursor {
            if let Some(cfg_dir) = dirs::config_dir() {
                let db = cfg_dir
                    .join("Cursor")
                    .join("User")
                    .join("globalStorage")
                    .join("state.vscdb");
                if db.is_file() {
                    acc.detected_providers.push("Cursor".to_string());
                    self.scan_cursor_db(&db, today, &mut acc, &mut active_sources);
                }
            }
        }

        for raw in &self.extra_paths {
            let p = PathBuf::from(raw);
            if p.exists() {
                self.scan_claude(&p, today, &mut acc, &mut active_sources);
            }
        }

        acc.sort_models();
        acc.source_label = if active_sources.is_empty() {
            "Local".to_string()
        } else {
            active_sources.into_iter().collect::<Vec<_>>().join(" + ")
        };

        Ok(acc)
    }
}

fn extract_standard_usage(usage: &Value) -> (u64, u64) {
    let inp = usage
        .get("input_tokens")
        .or_else(|| usage.get("prompt_tokens"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let cache_read = usage
        .get("cache_read_input_tokens")
        .or_else(|| usage.get("cached_input_tokens"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let cache_create = usage
        .get("cache_creation_input_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let out = usage
        .get("output_tokens")
        .or_else(|| usage.get("completion_tokens"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);

    (
        inp.saturating_add(cache_read).saturating_add(cache_create),
        out,
    )
}

fn is_event_today(val: &Value, field: &str, today: NaiveDate) -> bool {
    match val.get(field).and_then(|v| v.as_str()) {
        Some(ts_str) => match DateTime::parse_from_rfc3339(ts_str) {
            Ok(parsed) => parsed.with_timezone(&Local).date_naive() == today,
            Err(_) => true,
        },
        None => true,
    }
}

fn collect_files_modified_today(root: &Path, today: NaiveDate, ext: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    walk_dir(root, today, ext, &mut out);
    out
}

fn walk_dir(path: &Path, today: NaiveDate, ext: &str, out: &mut Vec<PathBuf>) {
    if path.is_file() {
        if has_ext(path, ext) && is_modified_today(path, today) {
            out.push(path.to_path_buf());
        }
        return;
    }

    let entries = match fs::read_dir(path) {
        Ok(e) => e,
        Err(_) => return,
    };

    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            walk_dir(&p, today, ext, out);
        } else if has_ext(&p, ext) && is_modified_today(&p, today) {
            out.push(p);
        }
    }
}

fn has_ext(path: &Path, expected: &str) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|ext| ext.eq_ignore_ascii_case(expected))
        .unwrap_or(false)
}

fn is_modified_today(path: &Path, today: NaiveDate) -> bool {
    let meta = match fs::metadata(path) {
        Ok(m) => m,
        Err(_) => return false,
    };
    let modified = match meta.modified() {
        Ok(t) => t,
        Err(_) => return false,
    };
    let dt: DateTime<Local> = modified.into();
    dt.date_naive() == today
}

/// Acorta sufijos de fecha largos en nombres de modelos para mejor legibilidad en el widget.
fn clean_model_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "desconocido".to_string();
    }
    trimmed.to_string()
}
