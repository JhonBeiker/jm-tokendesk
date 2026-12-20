use crate::config::PricingConfig;
use crate::models::{ProviderError, TokenUsage};
use crate::providers::TokenProvider;
use chrono::{DateTime, Local, NaiveDate, TimeZone};
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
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

    fn record_for_date(
        &self,
        by_day: &mut BTreeMap<NaiveDate, TokenUsage>,
        active_sources: &mut BTreeSet<&'static str>,
        date: NaiveDate,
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
        let acc = by_day.entry(date).or_default();
        acc.record_model(provider, &clean_model, input_tokens, output_tokens, cost);
        active_sources.insert(provider);
    }

    /// Escanea logs JSONL de Claude Code (`~/.claude/projects`) deduplicando chunks por `message.id`.
    fn scan_claude(
        &self,
        root: &Path,
        since: NaiveDate,
        until: NaiveDate,
        by_day: &mut BTreeMap<NaiveDate, TokenUsage>,
        active: &mut BTreeSet<&'static str>,
    ) {
        for path in collect_files_modified_since(root, since, "jsonl") {
            let file = match File::open(&path) {
                Ok(f) => f,
                Err(_) => continue,
            };
            let reader = BufReader::new(file);
            // Deduplica múltiples eventos de streaming del mismo `message.id` conservando el último/máximo.
            let mut deduped: HashMap<String, (NaiveDate, String, u64, u64)> = HashMap::new();
            let mut anonymous: Vec<(NaiveDate, String, u64, u64)> = Vec::new();

            for line in reader.lines().map_while(Result::ok) {
                let trimmed = line.trim();
                if trimmed.is_empty() || !trimmed.contains("usage") {
                    continue;
                }
                let val: Value = match serde_json::from_str(trimmed) {
                    Ok(v) => v,
                    Err(_) => continue,
                };
                let Some(event_date) = parse_event_date(&val, "timestamp") else {
                    continue;
                };
                if event_date < since || event_date > until {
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
                if inp == 0 && out == 0 {
                    continue;
                }

                if let Some(msg_id) = msg.and_then(|m| m.get("id")).and_then(|v| v.as_str()) {
                    deduped
                        .entry(msg_id.to_string())
                        .and_modify(|entry| {
                            entry.2 = entry.2.max(inp);
                            entry.3 = entry.3.max(out);
                        })
                        .or_insert_with(|| (event_date, model.to_string(), inp, out));
                } else {
                    anonymous.push((event_date, model.to_string(), inp, out));
                }
            }

            for (date, model, inp, out) in deduped.into_values().chain(anonymous) {
                self.record_for_date(by_day, active, date, "Claude Code", &model, inp, out);
            }
        }
    }

    /// Escanea logs JSONL de Codex CLI (`~/.codex/sessions`).
    fn scan_codex_dir(
        &self,
        root: &Path,
        since: NaiveDate,
        until: NaiveDate,
        by_day: &mut BTreeMap<NaiveDate, TokenUsage>,
        active: &mut BTreeSet<&'static str>,
    ) {
        for path in collect_files_modified_since(root, since, "jsonl") {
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
                let Some(event_date) = parse_event_date(&val, "timestamp") else {
                    continue;
                };
                if event_date < since || event_date > until {
                    continue;
                }

                let usage = val
                    .get("payload")
                    .and_then(|p| p.get("info"))
                    .and_then(|i| i.get("last_token_usage"))
                    .or_else(|| val.get("usage"));

                if let Some(u) = usage {
                    let (inp, out) = extract_standard_usage(u);
                    self.record_for_date(by_day, active, event_date, "Codex", &session_model, inp, out);
                }
            }
        }
    }

    /// Escanea chats JSON de Gemini CLI (`~/.gemini/tmp/*/chats/session-*.json`).
    fn scan_gemini(
        &self,
        root: &Path,
        since: NaiveDate,
        until: NaiveDate,
        by_day: &mut BTreeMap<NaiveDate, TokenUsage>,
        active: &mut BTreeSet<&'static str>,
    ) {
        for path in collect_files_modified_since(root, since, "json") {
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
                let Some(event_date) = parse_event_date(msg, "timestamp") else {
                    continue;
                };
                if event_date < since || event_date > until {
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

                // Excluimos `cached` para no inflar el consumo real con relecturas del prefijo en caché.
                let input = tokens.get("input").and_then(|v| v.as_u64()).unwrap_or(0);
                let output = tokens.get("output").and_then(|v| v.as_u64()).unwrap_or(0);
                let thoughts = tokens.get("thoughts").and_then(|v| v.as_u64()).unwrap_or(0);
                let tool = tokens.get("tool").and_then(|v| v.as_u64()).unwrap_or(0);

                let total_out = output.saturating_add(thoughts).saturating_add(tool);
                self.record_for_date(by_day, active, event_date, "Gemini CLI", model, input, total_out);
            }
        }
    }

    /// Escanea logs de Antigravity (`~/.gemini/antigravity*/brain/*/.system_generated/logs/transcript.jsonl`).
    fn scan_antigravity_brain(
        &self,
        brain_dir: &Path,
        since: NaiveDate,
        until: NaiveDate,
        by_day: &mut BTreeMap<NaiveDate, TokenUsage>,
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
            if !transcript.is_file() || !is_modified_since(&transcript, since) {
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
                let Some(event_date) = parse_event_date(&val, "created_at") else {
                    continue;
                };
                if event_date < since || event_date > until {
                    continue;
                }
                // Contamos únicamente tokens nuevos (`input_tokens` + `output_tokens`),
                // sin sumar `cache_read_tokens` (relectura de contexto en caché que inflaba x10-x20).
                let inp = val
                    .get("input_tokens")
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

                self.record_for_date(by_day, active, event_date, "Antigravity", model, inp, out);
            }
        }
    }

    /// Lee consumo desde SQLite de Cursor (`%APPDATA%\Cursor\User\globalStorage\state.vscdb`)
    /// en modo solo lectura para no bloquear el IDE.
    fn scan_cursor_db(
        &self,
        db_path: &Path,
        since: NaiveDate,
        until: NaiveDate,
        by_day: &mut BTreeMap<NaiveDate, TokenUsage>,
        active: &mut BTreeSet<&'static str>,
    ) {
        if !db_path.is_file() || !is_modified_since(db_path, since) {
            return;
        }
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = match Connection::open_with_flags(db_path, flags) {
            Ok(c) => c,
            Err(_) => return,
        };
        let _ = conn.busy_timeout(Duration::from_millis(500));
        let _ = conn.execute_batch("PRAGMA cache_size = -256; PRAGMA mmap_size = 0;");

        // En consultas frecuentes del día actual, prefiltramos en SQL para evitar deserializar
        // miles de registros históricos de Cursor en cada ciclo de 60s.
        let single_day_query = since == until;
        let local_pat = format!("%{}%", since.format("%Y-%m-%d"));
        let utc_pat = format!("%{}%", chrono::Utc::now().format("%Y-%m-%d"));

        let mut rows_raw: Vec<String> = Vec::new();
        if single_day_query {
            if let Ok(mut stmt) = conn.prepare(
                "SELECT value FROM cursorDiskKV \
                 WHERE key LIKE 'bubbleId:%' \
                 AND value LIKE '%tokenCount%' \
                 AND (value LIKE ?1 OR value LIKE ?2 OR value LIKE '%\"createdAt\":1%')",
            ) {
                if let Ok(rows) = stmt.query_map([&local_pat, &utc_pat], |row| row.get::<_, String>(0)) {
                    for raw in rows.flatten() {
                        rows_raw.push(raw);
                    }
                }
            }
        } else if let Ok(mut stmt) = conn.prepare(
            "SELECT value FROM cursorDiskKV \
             WHERE key LIKE 'bubbleId:%' \
             AND value LIKE '%tokenCount%'",
        ) {
            if let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(0)) {
                for raw in rows.flatten() {
                    rows_raw.push(raw);
                }
            }
        }

        for raw in rows_raw {
            let val: Value = match serde_json::from_str(&raw) {
                Ok(v) => v,
                Err(_) => continue,
            };
            let Some(event_date) = parse_event_date(&val, "createdAt") else {
                continue;
            };
            if event_date < since || event_date > until {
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

            self.record_for_date(by_day, active, event_date, "Cursor", model, inp, out);
        }
    }

    fn scan_range(
        &self,
        since: NaiveDate,
        until: NaiveDate,
    ) -> (BTreeMap<NaiveDate, TokenUsage>, Vec<String>, BTreeSet<&'static str>) {
        let mut by_day: BTreeMap<NaiveDate, TokenUsage> = BTreeMap::new();
        let mut detected_providers: Vec<String> = Vec::new();
        let mut active_sources: BTreeSet<&'static str> = BTreeSet::new();

        if let Some(home) = dirs::home_dir() {
            if self.scan_claude_code {
                let p = home.join(".claude").join("projects");
                if p.exists() {
                    detected_providers.push("Claude Code".to_string());
                    self.scan_claude(&p, since, until, &mut by_day, &mut active_sources);
                }
            }
            if self.scan_codex {
                let p = home.join(".codex").join("sessions");
                if p.exists() {
                    detected_providers.push("Codex".to_string());
                    self.scan_codex_dir(&p, since, until, &mut by_day, &mut active_sources);
                }
            }
            if self.scan_gemini_cli {
                let p = home.join(".gemini").join("tmp");
                if p.exists() {
                    detected_providers.push("Gemini CLI".to_string());
                    self.scan_gemini(&p, since, until, &mut by_day, &mut active_sources);
                }
            }
            if self.scan_antigravity {
                let gemini_root = home.join(".gemini");
                let mut found_ag = false;
                for sub in ["antigravity-cli", "antigravity", "antigravity-ide"] {
                    let brain = gemini_root.join(sub).join("brain");
                    if brain.exists() {
                        found_ag = true;
                        self.scan_antigravity_brain(
                            &brain,
                            since,
                            until,
                            &mut by_day,
                            &mut active_sources,
                        );
                    }
                }
                if found_ag {
                    detected_providers.push("Antigravity".to_string());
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
                    detected_providers.push("Cursor".to_string());
                    self.scan_cursor_db(&db, since, until, &mut by_day, &mut active_sources);
                }
            }
        }

        for raw in &self.extra_paths {
            let p = PathBuf::from(raw);
            if p.exists() {
                self.scan_claude(&p, since, until, &mut by_day, &mut active_sources);
            }
        }

        (by_day, detected_providers, active_sources)
    }
}

impl TokenProvider for LocalCliProvider {
    fn name(&self) -> &str {
        "Local"
    }

    fn fetch_today_usage(&self) -> Result<TokenUsage, ProviderError> {
        let today = Local::now().date_naive();
        let (mut by_day, detected_providers, active_sources) = self.scan_range(today, today);

        let mut acc = by_day.remove(&today).unwrap_or_default();
        acc.detected_providers = detected_providers;
        acc.sort_models();
        acc.source_label = if active_sources.is_empty() {
            "Local".to_string()
        } else {
            active_sources.into_iter().collect::<Vec<_>>().join(" + ")
        };

        Ok(acc)
    }

    fn fetch_daily_history(&self, since: NaiveDate) -> BTreeMap<NaiveDate, TokenUsage> {
        let today = Local::now().date_naive();
        if since > today {
            return BTreeMap::new();
        }
        let (by_day, _, _) = self.scan_range(since, today);
        by_day
    }
}

/// Extrae tokens nuevos facturables (`input` + `cache_creation`, y `output`),
/// excluyendo `cache_read_input_tokens` / `cached_input_tokens` para evitar inflar el total x10-x20.
fn extract_standard_usage(usage: &Value) -> (u64, u64) {
    let inp = usage
        .get("input_tokens")
        .or_else(|| usage.get("prompt_tokens"))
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

    (inp.saturating_add(cache_create), out)
}

/// Parsea una fecha local desde un campo RFC3339 o timestamp Unix (segundos o milisegundos).
/// Si falta o es inválido devuelve `None` en lugar de atribuirlo erróneamente al día de hoy.
fn parse_event_date(val: &Value, field: &str) -> Option<NaiveDate> {
    let raw = val.get(field)?;
    if let Some(ts_str) = raw.as_str() {
        if let Ok(parsed) = DateTime::parse_from_rfc3339(ts_str) {
            return Some(parsed.with_timezone(&Local).date_naive());
        }
        if let Ok(num) = ts_str.trim().parse::<i64>() {
            return unix_to_local_date(num);
        }
        return None;
    }
    if let Some(num) = raw.as_i64() {
        return unix_to_local_date(num);
    }
    None
}

fn unix_to_local_date(raw: i64) -> Option<NaiveDate> {
    if raw <= 0 {
        return None;
    }
    // > 10^11 indica milisegundos (ej. 1766265949000); en caso contrario segundos.
    let dt = if raw > 100_000_000_000 {
        Local.timestamp_millis_opt(raw).single()?
    } else {
        Local.timestamp_opt(raw, 0).single()?
    };
    Some(dt.date_naive())
}

fn collect_files_modified_since(root: &Path, since: NaiveDate, ext: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    walk_dir(root, since, ext, &mut out);
    out
}

fn walk_dir(path: &Path, since: NaiveDate, ext: &str, out: &mut Vec<PathBuf>) {
    if path.is_file() {
        if has_ext(path, ext) && is_modified_since(path, since) {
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
            walk_dir(&p, since, ext, out);
        } else if has_ext(&p, ext) && is_modified_since(&p, since) {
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

fn is_modified_since(path: &Path, since: NaiveDate) -> bool {
    let meta = match fs::metadata(path) {
        Ok(m) => m,
        Err(_) => return false,
    };
    let modified = match meta.modified() {
        Ok(t) => t,
        Err(_) => return false,
    };
    let dt: DateTime<Local> = modified.into();
    dt.date_naive() >= since
}

fn clean_model_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "desconocido".to_string();
    }
    trimmed.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn extract_usage_excludes_cache_reads() {
        let u = json!({
            "input_tokens": 2500,
            "cache_read_input_tokens": 150000,
            "cache_creation_input_tokens": 500,
            "output_tokens": 400
        });
        assert_eq!(extract_standard_usage(&u), (3000, 400));

        let codex_u = json!({
            "input_tokens": 4000,
            "cached_input_tokens": 3500,
            "output_tokens": 250
        });
        assert_eq!(extract_standard_usage(&codex_u), (4000, 250));
    }

    #[test]
    fn parse_event_date_rejects_missing_and_parses_rfc3339_and_unix() {
        let missing = json!({ "other": 123 });
        assert_eq!(parse_event_date(&missing, "created_at"), None);

        let invalid = json!({ "created_at": "not-a-date" });
        assert_eq!(parse_event_date(&invalid, "created_at"), None);

        let rfc = json!({ "created_at": "2026-12-20T15:00:00Z" });
        assert!(parse_event_date(&rfc, "created_at").is_some());

        let unix_ms = json!({ "createdAt": 1766242800000_i64 });
        assert!(parse_event_date(&unix_ms, "createdAt").is_some());
    }
}
