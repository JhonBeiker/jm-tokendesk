//! Persistencia del historial diario de tokens y costo USD en SQLite (`%LOCALAPPDATA%\jm-tokendesk\history.db`).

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

/// Resumen agregado de los últimos 7 días y del mes calendario actual.
#[derive(Debug, Clone, Default)]
pub struct HistorySummary {
    pub last_7_days: Vec<DayUsage>,
    pub week_tokens: u64,
    pub week_cost_usd: f64,
    pub month_tokens: u64,
    pub month_cost_usd: f64,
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
            "CREATE TABLE IF NOT EXISTS daily_usage (
                date TEXT PRIMARY KEY,
                total_tokens INTEGER NOT NULL,
                input_tokens INTEGER NOT NULL,
                output_tokens INTEGER NOT NULL,
                cost_usd REAL NOT NULL,
                updated_at TEXT NOT NULL
            );",
        )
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

    /// Registra el consumo del día de hoy.
    pub fn record_today(&self, input_tokens: u64, output_tokens: u64, cost_usd: f64) {
        let today = Local::now().date_naive();
        let _ = self.record_day(today, input_tokens, output_tokens, cost_usd);
    }

    /// Calcula el resumen de los últimos 7 días y el acumulado del mes actual.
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

        HistorySummary {
            last_7_days,
            week_tokens,
            week_cost_usd,
            month_tokens,
            month_cost_usd,
        }
    }

    pub fn load_summary(&self) -> HistorySummary {
        self.load_summary_for(Local::now().date_naive())
    }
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
    fn records_and_aggregates_week_and_month() {
        let store = HistoryStore::open_in_memory();
        let today = NaiveDate::from_ymd_opt(2026, 12, 20).unwrap();

        store.record_day(today - Duration::days(10), 100_000, 20_000, 1.50).unwrap();
        store.record_day(today - Duration::days(2), 50_000, 10_000, 0.75).unwrap();
        store.record_day(today, 80_000, 20_000, 1.25).unwrap();

        let summary = store.load_summary_for(today);
        assert_eq!(summary.last_7_days.len(), 7);
        assert!(summary.last_7_days.last().unwrap().is_today);
        assert_eq!(summary.last_7_days.last().unwrap().total_tokens, 100_000);
        assert_eq!(summary.week_tokens, 160_000);
        assert!((summary.week_cost_usd - 2.00).abs() < 1e-6);
        assert_eq!(summary.month_tokens, 280_000);
        assert!((summary.month_cost_usd - 3.50).abs() < 1e-6);
    }
}
