use crate::app_state::trim_working_set;
use crate::history::HistoryStore;
use crate::models::{FetchStatus, WidgetState};
use crate::providers::agy_quota::AgyQuotaProvider;
use crate::providers::TokenProvider;
use chrono::Local;
use eframe::egui;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

/// Comandos enviados desde la interfaz gráfica al hilo secundario.
#[derive(Debug, Clone, Copy)]
pub enum WorkerCommand {
    RefreshNow,
    SetPaused(bool),
    Stop,
}

/// Inicia el hilo en segundo plano que consulta cuota (`agy usage --json`) y
/// proveedores de tokens cada `interval` segundos sin bloquear la UI.
pub fn spawn_worker(
    quota_provider: Option<AgyQuotaProvider>,
    token_provider: Box<dyn TokenProvider>,
    state: Arc<Mutex<WidgetState>>,
    interval: Duration,
    egui_ctx: egui::Context,
) -> Sender<WorkerCommand> {
    let (tx, rx) = mpsc::channel::<WorkerCommand>();

    thread::spawn(move || {
        let history = HistoryStore::open_default();
        if let Some(ref store) = history {
            // Backfill automático de los últimos 31 días desde logs locales para poblar
            // la gráfica de 7 días y el acumulado mensual al instante.
            let since = Local::now().date_naive() - chrono::Duration::days(31);
            for (date, usage) in token_provider.fetch_daily_history(since) {
                let _ = store.record_day_usage(date, &usage);
            }

            let summary = store.load_summary();
            store.shrink_memory();
            if let Ok(mut guard) = state.lock() {
                guard.history = summary;
            }
            egui_ctx.request_repaint();
        }
        trim_working_set();

        let mut paused = false;

        // Primera consulta inmediata al iniciar el widget.
        run_fetch(
            quota_provider.as_ref(),
            token_provider.as_ref(),
            history.as_ref(),
            &state,
            &egui_ctx,
        );

        loop {
            let cmd = if paused {
                match rx.recv() {
                    Ok(c) => Some(c),
                    Err(_) => break,
                }
            } else {
                match rx.recv_timeout(interval) {
                    Ok(c) => Some(c),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            };

            match cmd {
                Some(WorkerCommand::Stop) => break,
                Some(WorkerCommand::SetPaused(next_paused)) => {
                    paused = next_paused;
                    if let Ok(mut guard) = state.lock() {
                        guard.paused = paused;
                        if paused {
                            guard.status = FetchStatus::Paused;
                        }
                    }
                    egui_ctx.request_repaint();

                    if !paused {
                        run_fetch(
                            quota_provider.as_ref(),
                            token_provider.as_ref(),
                            history.as_ref(),
                            &state,
                            &egui_ctx,
                        );
                    }
                }
                Some(WorkerCommand::RefreshNow) => {
                    run_fetch(
                        quota_provider.as_ref(),
                        token_provider.as_ref(),
                        history.as_ref(),
                        &state,
                        &egui_ctx,
                    );
                }
                None => {
                    if !paused {
                        run_fetch(
                            quota_provider.as_ref(),
                            token_provider.as_ref(),
                            history.as_ref(),
                            &state,
                            &egui_ctx,
                        );
                    }
                }
            }
        }
    });

    tx
}

/// Ejecuta consulta de cuota principal y consumo opcional de tokens.
fn run_fetch(
    quota_provider: Option<&AgyQuotaProvider>,
    token_provider: &dyn TokenProvider,
    history: Option<&HistoryStore>,
    state: &Arc<Mutex<WidgetState>>,
    egui_ctx: &egui::Context,
) {
    if let Ok(mut guard) = state.lock() {
        guard.status = FetchStatus::Loading;
    }
    egui_ctx.request_repaint();

    let quota_result = quota_provider.map(|q| q.fetch_quota());
    let token_result = token_provider.fetch_today_usage();

    let updated_history = match (&token_result, history) {
        (Ok(usage), Some(store)) => {
            store.record_today_usage(usage);
            let summary = store.load_summary();
            store.shrink_memory();
            Some(summary)
        }
        _ => None,
    };

    if let Ok(mut guard) = state.lock() {
        let mut any_ok = false;
        let mut primary_err = None;

        if let Some(hist) = updated_history {
            guard.history = hist;
        }

        if let Some(q_res) = quota_result {
            match q_res {
                Ok(groups) => {
                    guard.quota_groups = groups;
                    any_ok = true;
                }
                Err(err) => {
                    primary_err = Some(err);
                }
            }
        }

        match token_result {
            Ok(usage) => {
                guard.usage = usage;
                if quota_provider.is_none() {
                    any_ok = true;
                }
            }
            Err(err) => {
                if quota_provider.is_none() {
                    primary_err = Some(err);
                }
            }
        }

        if any_ok {
            guard.last_updated = Some(Local::now());
            guard.status = if guard.paused {
                FetchStatus::Paused
            } else {
                FetchStatus::Ok
            };
        } else if let Some(err) = primary_err {
            guard.status = FetchStatus::Error {
                short: err.short_label().to_string(),
                detail: err.to_string(),
            };
        }
    }

    egui_ctx.request_repaint();
    trim_working_set();
}
