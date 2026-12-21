//! Persistencia del historial diario de tokens y costo USD en SQLite (`%LOCALAPPDATA%\jm-tokendesk\history.db`),
//! con desglose por proveedor y exportación a CSV.

use crate::models::TokenUsage;
use chrono::{Datelike, Duration, Local, NaiveDate, Weekday};
use rusqlite::{params, Connection};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

/// Consumo registrado para un día concreto.
#[derive(Debug, Clone, Default)]
pub struct DayUsage {
    pub date: String,
    pub short_day: String,
    pub total_tokens: u64,
    pub cost_usd: f64,
    pub is_today: bool,
}

/// Desglose acumulado por proveedor para los últimos 7 días y el mes actual.
#[derive(Debug, Clone, Default)]
pub struct ProviderHistorySummary {
    pub provider: String,
    pub week_tokens: u64,
    pub week_cost_usd: f64,
    pub month_tokens: u64,
    pub month_cost_usd: f64,
}

/// Resumen agregado de los últimos 7 días, mes calendario actual y desglose por proveedor.
#[derive(Debug, Clone, Default)]
pub struct HistorySummary {
    pub last_7_days: Vec<DayUsage>,
    pub week_tokens: u64,
    pub week_cost_usd: f64,
    pub month_tokens: u64,
    pub month_cost_usd: f64,
    pub by_provider: Vec<ProviderHistorySummary>,
}

pub struct HistoryStore {
    conn: Connection,
}

impl HistoryStore {
    fn db_path() -> Option<PathBuf> {
        let base = dirs::data_local_dir().or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        })?;
        Some(base.join("jm-tokendesk").join("history.db"))
    }

    pub fn open_default() -> Option<Self> {
        let path = Self::db_path()?;
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let conn = Connection::open(&path).ok()?;
        let store = Self { conn };
        store.init_schema().ok()?;
        Some(store)
    }

    #[cfg(test)]
    fn open_in_memory() -> Self {
        let conn = Connection::open_in_memory().expect("sqlite in-memory");
        let store = Self { conn };
        store.init_schema().expect("init schema");
        store
    }

    fn init_schema(&self) -> rusqlite::Result<()> {
        self.conn.execute_batch(
            "PRAGMA cache_size = -256;
             PRAGMA mmap_size = 0;
             CREATE TABLE IF NOT EXISTS daily_usage (
                date TEXT PRIMARY KEY,
                total_tokens INTEGER NOT NULL,
                input_tokens INTEGER NOT NULL,
                output_tokens INTEGER NOT NULL,
                cost_usd REAL NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS daily_provider_usage (
                date TEXT NOT NULL,
                provider TEXT NOT NULL,
                total_tokens INTEGER NOT NULL,
                input_tokens INTEGER NOT NULL,
                output_tokens INTEGER NOT NULL,
                cost_usd REAL NOT NULL,
                PRIMARY KEY (date, provider)
            );",
        )
    }

    pub fn shrink_memory(&self) {
        let _ = self.conn.execute_batch("PRAGMA shrink_memory;");
    }

    /// Registra o actualiza el consumo total diario y el desglose por proveedor para `date`.
    pub fn record_day_usage(&self, date: NaiveDate, usage: &TokenUsage) -> rusqlite::Result<()> {
        self.record_day(
            date,
            usage.input_tokens,
            usage.output_tokens,
            usage.estimated_cost_usd,
        )?;

        let date_str = date.format("%Y-%m-%d").to_string();
        let summaries = usage.provider_summaries();
        if !summaries.is_empty() {
            self.conn.execute(
                "DELETE FROM daily_provider_usage WHERE date = ?1",
                params![date_str],
            )?;
            for item in summaries {
                let total = item.total_tokens();
                if total == 0 && item.estimated_cost_usd <= 0.0 {
                    continue;
                }
                self.conn.execute(
                    "INSERT INTO daily_provider_usage
                        (date, provider, total_tokens, input_tokens, output_tokens, cost_usd)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT(date, provider) DO UPDATE SET
                        total_tokens = excluded.total_tokens,
                        input_tokens = excluded.input_tokens,
                        output_tokens = excluded.output_tokens,
                        cost_usd = excluded.cost_usd",
                    params![
                        date_str,
                        item.name,
                        total as i64,
                        item.input_tokens as i64,
                        item.output_tokens as i64,
                        item.estimated_cost_usd
                    ],
                )?;
            }
        }
        Ok(())
    }

    /// Registra o actualiza el consumo acumulado para `date` (formato `YYYY-MM-DD`).
    pub fn record_day(
        &self,
        date: NaiveDate,
        input_tokens: u64,
        output_tokens: u64,
        cost_usd: f64,
    ) -> rusqlite::Result<()> {
        let total_tokens = input_tokens.saturating_add(output_tokens);
        let date_str = date.format("%Y-%m-%d").to_string();
        let now_str = Local::now().to_rfc3339();

        self.conn.execute(
            "INSERT INTO daily_usage (date, total_tokens, input_tokens, output_tokens, cost_usd, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(date) DO UPDATE SET
                 total_tokens = excluded.total_tokens,
                 input_tokens = excluded.input_tokens,
                 output_tokens = excluded.output_tokens,
                 cost_usd = excluded.cost_usd,
                 updated_at = excluded.updated_at",
            params![
                date_str,
                total_tokens as i64,
                input_tokens as i64,
                output_tokens as i64,
                cost_usd,
                now_str
            ],
        )?;
        Ok(())
    }

    /// Registra el consumo completo del día de hoy.
    pub fn record_today_usage(&self, usage: &TokenUsage) {
        let today = Local::now().date_naive();
        let _ = self.record_day_usage(today, usage);
    }

    /// Calcula el resumen de los últimos 7 días, el mes actual y el desglose por proveedor.
    pub fn load_summary_for(&self, today: NaiveDate) -> HistorySummary {
        let start_7 = today - Duration::days(6);
        let start_7_str = start_7.format("%Y-%m-%d").to_string();
        let today_str = today.format("%Y-%m-%d").to_string();

        let mut by_date: HashMap<String, (u64, f64)> = HashMap::new();
        if let Ok(mut stmt) = self.conn.prepare(
            "SELECT date, total_tokens, cost_usd
             FROM daily_usage
             WHERE date >= ?1 AND date <= ?2",
        ) {
            if let Ok(rows) = stmt.query_map(params![start_7_str, today_str], |row| {
                let d: String = row.get(0)?;
                let t: i64 = row.get(1)?;
                let c: f64 = row.get(2)?;
                Ok((d, t.max(0) as u64, c.max(0.0)))
            }) {
                for (d, t, c) in rows.flatten() {
                    by_date.insert(d, (t, c));
                }
            }
        }

        let mut last_7_days = Vec::with_capacity(7);
        let mut week_tokens = 0u64;
        let mut week_cost_usd = 0.0f64;

        for offset in (0..7).rev() {
            let day = today - Duration::days(offset);
            let key = day.format("%Y-%m-%d").to_string();
            let (tokens, cost) = by_date.get(&key).copied().unwrap_or((0, 0.0));
            week_tokens = week_tokens.saturating_add(tokens);
            week_cost_usd += cost;
            last_7_days.push(DayUsage {
                date: key,
                short_day: spanish_weekday_short(day.weekday()).to_string(),
                total_tokens: tokens,
                cost_usd: cost,
                is_today: offset == 0,
            });
        }

        let month_prefix = format!("{:04}-{:02}-", today.year(), today.month());
        let (month_tokens, month_cost_usd) = self
            .conn
            .query_row(
                "SELECT COALESCE(SUM(total_tokens), 0), COALESCE(SUM(cost_usd), 0.0)
                 FROM daily_usage
                 WHERE date LIKE ?1",
                params![format!("{month_prefix}%")],
                |row| {
                    let t: i64 = row.get(0)?;
                    let c: f64 = row.get(1)?;
                    Ok((t.max(0) as u64, c.max(0.0)))
                },
            )
            .unwrap_or((week_tokens, week_cost_usd));

        let mut provider_map: HashMap<String, ProviderHistorySummary> = HashMap::new();

        if let Ok(mut stmt) = self.conn.prepare(
            "SELECT provider, COALESCE(SUM(total_tokens), 0), COALESCE(SUM(cost_usd), 0.0)
             FROM daily_provider_usage
             WHERE date >= ?1 AND date <= ?2
             GROUP BY provider",
        ) {
            if let Ok(rows) = stmt.query_map(params![start_7_str, today_str], |row| {
                let p: String = row.get(0)?;
                let t: i64 = row.get(1)?;
                let c: f64 = row.get(2)?;
                Ok((p, t.max(0) as u64, c.max(0.0)))
            }) {
                for (p, t, c) in rows.flatten() {
                    let entry = provider_map
                        .entry(p.clone())
                        .or_insert_with(|| ProviderHistorySummary {
                            provider: p,
                            ..Default::default()
                        });
                    entry.week_tokens = t;
                    entry.week_cost_usd = c;
                }
            }
        }

        if let Ok(mut stmt) = self.conn.prepare(
            "SELECT provider, COALESCE(SUM(total_tokens), 0), COALESCE(SUM(cost_usd), 0.0)
             FROM daily_provider_usage
             WHERE date LIKE ?1
             GROUP BY provider",
        ) {
            if let Ok(rows) = stmt.query_map(params![format!("{month_prefix}%")], |row| {
                let p: String = row.get(0)?;
                let t: i64 = row.get(1)?;
                let c: f64 = row.get(2)?;
                Ok((p, t.max(0) as u64, c.max(0.0)))
            }) {
                for (p, t, c) in rows.flatten() {
                    let entry = provider_map
                        .entry(p.clone())
                        .or_insert_with(|| ProviderHistorySummary {
                            provider: p,
                            ..Default::default()
                        });
                    entry.month_tokens = t;
                    entry.month_cost_usd = c;
                }
            }
        }

        let mut by_provider: Vec<ProviderHistorySummary> = provider_map.into_values().collect();
        by_provider.sort_by(|a, b| {
            b.week_tokens
                .cmp(&a.week_tokens)
                .then_with(|| b.month_tokens.cmp(&a.month_tokens))
                .then_with(|| a.provider.cmp(&b.provider))
        });

        HistorySummary {
            last_7_days,
            week_tokens,
            week_cost_usd,
            month_tokens,
            month_cost_usd,
            by_provider,
        }
    }

    pub fn load_summary(&self) -> HistorySummary {
        self.load_summary_for(Local::now().date_naive())
    }

    /// Genera el contenido CSV del historial (por proveedor si existe, o total diario).
    pub fn build_csv(&self) -> Result<String, String> {
        let mut out = String::from("date,provider,input_tokens,output_tokens,total_tokens,cost_usd\n");

        let mut has_provider_rows = false;
        if let Ok(mut stmt) = self.conn.prepare(
            "SELECT date, provider, input_tokens, output_tokens, total_tokens, cost_usd
             FROM daily_provider_usage
             ORDER BY date DESC, total_tokens DESC",
        ) {
            if let Ok(rows) = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, f64>(5)?,
                ))
            }) {
                for (date, prov, inp, out_t, total, cost) in rows.flatten() {
                    has_provider_rows = true;
                    let safe_prov = prov.replace('"', "\"\"");
                    out.push_str(&format!(
                        "{date},\"{safe_prov}\",{inp},{out_t},{total},{cost:.4}\n"
                    ));
                }
            }
        }

        if !has_provider_rows {
            if let Ok(mut stmt) = self.conn.prepare(
                "SELECT date, input_tokens, output_tokens, total_tokens, cost_usd
                 FROM daily_usage
                 ORDER BY date DESC",
            ) {
                if let Ok(rows) = stmt.query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, f64>(4)?,
                    ))
                }) {
                    for (date, inp, out_t, total, cost) in rows.flatten() {
                        out.push_str(&format!(
                            "{date},\"Total\",{inp},{out_t},{total},{cost:.4}\n"
                        ));
                    }
                }
            }
        }

        Ok(out)
    }
}

/// Exporta el historial a un archivo CSV en Descargas (o `%LOCALAPPDATA%\jm-tokendesk`) y lo selecciona en el Explorador.
pub fn export_history_csv() -> Result<PathBuf, String> {
    let store = HistoryStore::open_default()
        .ok_or_else(|| "No se pudo abrir la base de historial (history.db)".to_string())?;
    let csv = store.build_csv()?;

    let target_dir = dirs::download_dir()
        .or_else(|| dirs::data_local_dir().map(|d| d.join("jm-tokendesk")))
        .unwrap_or_else(|| PathBuf::from("."));
    let _ = fs::create_dir_all(&target_dir);

    let filename = format!(
        "jm-tokendesk-historial-{}.csv",
        Local::now().format("%Y-%m-%d")
    );
    let path = target_dir.join(filename);
    fs::write(&path, csv).map_err(|e| format!("No se pudo escribir CSV: {e}"))?;

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new("explorer.exe")
            .arg(format!("/select,{}", path.to_string_lossy()))
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open")
            .args(["-R", &path.to_string_lossy()])
            .spawn();
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        if let Some(parent) = path.parent() {
            let _ = std::process::Command::new("xdg-open")
                .arg(parent)
                .spawn();
        }
    }

    Ok(path)
}

fn spanish_weekday_short(day: Weekday) -> &'static str {
    match day {
        Weekday::Mon => "L",
        Weekday::Tue => "M",
        Weekday::Wed => "X",
        Weekday::Thu => "J",
        Weekday::Fri => "V",
        Weekday::Sat => "S",
        Weekday::Sun => "D",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_and_aggregates_week_month_and_providers() {
        let store = HistoryStore::open_in_memory();
        let today = NaiveDate::from_ymd_opt(2026, 12, 20).unwrap();

        let mut old_day = TokenUsage::default();
        old_day.record_model("Antigravity", "gemini-4", 100_000, 20_000, 1.50);
        store.record_day_usage(today - Duration::days(10), &old_day).unwrap();

        let mut prev_day = TokenUsage::default();
        prev_day.record_model("Claude Code", "claude-sonnet", 50_000, 10_000, 0.75);
        store.record_day_usage(today - Duration::days(2), &prev_day).unwrap();

        let mut cur_day = TokenUsage::default();
        cur_day.record_model("Antigravity", "gemini-4", 80_000, 20_000, 1.25);
        store.record_day_usage(today, &cur_day).unwrap();

        let summary = store.load_summary_for(today);
        assert_eq!(summary.last_7_days.len(), 7);
        assert!(summary.last_7_days.last().unwrap().is_today);
        assert_eq!(summary.week_tokens, 160_000);
        assert!((summary.week_cost_usd - 2.00).abs() < 1e-6);
        assert_eq!(summary.month_tokens, 280_000);
        assert!((summary.month_cost_usd - 3.50).abs() < 1e-6);

        assert_eq!(summary.by_provider.len(), 2);
        assert_eq!(summary.by_provider[0].provider, "Antigravity");
        assert_eq!(summary.by_provider[0].week_tokens, 100_000);
        assert_eq!(summary.by_provider[0].month_tokens, 220_000);

        let csv = store.build_csv().unwrap();
        assert!(csv.contains("date,provider,input_tokens,output_tokens,total_tokens,cost_usd"));
        assert!(csv.contains("\"Antigravity\""));
        assert!(csv.contains("\"Claude Code\""));
    }
}
