use crate::app_state::{is_valid_window_pos, trim_working_set, PersistedState};
use crate::config::{open_config_in_editor, AppConfig};
use crate::history::{export_history_csv, HistorySummary};
use crate::models::{
    format_compact, format_with_commas, FetchStatus, ProviderSummary, QuotaGroup, WidgetState,
};
use crate::providers::agy_quota::AgyQuotaProvider;
use crate::providers::build_provider;
use crate::tray::{TrayAction, TrayHandle};
use crate::updater::{open_url_in_browser, spawn_update_check, UpdateInfo};
use crate::worker::{spawn_worker, WorkerCommand};
use chrono::Utc;
use eframe::egui::{self, Color32, CornerRadius, Margin, PointerButton, RichText, Sense, Stroke};
use std::collections::HashSet;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// Paleta oscura moderna alineada con la vista de cuota
const COLOR_QUOTA_OK: Color32 = Color32::from_rgb(132, 240, 107); // Verde lima brillante
const COLOR_QUOTA_WARN: Color32 = Color32::from_rgb(251, 191, 36); // Amarillo ámbar
const COLOR_QUOTA_LOW: Color32 = Color32::from_rgb(248, 113, 113); // Rojo coral
const COLOR_MUTED: Color32 = Color32::from_rgb(148, 163, 184);
const COLOR_SUBTLE: Color32 = Color32::from_rgb(100, 116, 139);
const COLOR_TEXT_PRIMARY: Color32 = Color32::from_rgb(241, 245, 249);
const COLOR_TEXT_SECONDARY: Color32 = Color32::from_rgb(203, 213, 225);
const COLOR_TRACK: Color32 = Color32::from_rgb(36, 42, 56);
const COLOR_DIVIDER: Color32 = Color32::from_rgb(38, 45, 60);
const COLOR_BTN_BG: Color32 = Color32::from_rgb(30, 36, 48);
const COLOR_DOT_INACTIVE: Color32 = Color32::from_rgb(65, 76, 98);

pub const WIDGET_WIDTH: f32 = 348.0;
pub const BASE_HEIGHT: f32 = 232.0;
const PILL_WIDTH: f32 = 264.0;
const PILL_HEIGHT: f32 = 38.0;
const MAX_MODELS_SHOWN: usize = 4;

/// Tarjeta individual dentro del carrusel de proveedores.
enum ProviderSlide<'a> {
    Quota(&'a QuotaGroup),
    Tokens(ProviderSummary),
    History(&'a HistorySummary),
}

/// Borrador editable en la vista de Configuración rápida.
struct SettingsDraft {
    use_local_cli: bool,
    use_openai: bool,
    use_anthropic: bool,
    use_mock: bool,
    agy_quota_enabled: bool,
    daily_limit_text: String,
    refresh_secs_text: String,
    openai_key: String,
    anthropic_key: String,
    error: Option<String>,
}

impl SettingsDraft {
    fn from_config(cfg: &AppConfig) -> Self {
        let has = |name: &str| cfg.general.providers.iter().any(|p| p.eq_ignore_ascii_case(name));
        Self {
            use_local_cli: has("local_cli"),
            use_openai: has("openai"),
            use_anthropic: has("anthropic"),
            use_mock: has("mock"),
            agy_quota_enabled: cfg.providers.agy_quota.enabled,
            daily_limit_text: cfg.general.daily_token_limit.to_string(),
            refresh_secs_text: cfg.general.refresh_interval_secs.to_string(),
            openai_key: cfg.providers.openai.api_key.clone(),
            anthropic_key: cfg.providers.anthropic.api_key.clone(),
            error: None,
        }
    }

    fn apply_to_config(&self, cfg: &mut AppConfig) -> Result<(), String> {
        let limit = self
            .daily_limit_text
            .trim()
            .replace(',', "")
            .parse::<u64>()
            .map_err(|_| "Límite diario inválido (usa solo números)".to_string())?;
        let secs = self
            .refresh_secs_text
            .trim()
            .parse::<u64>()
            .map_err(|_| "Intervalo inválido (segundos)".to_string())?;

        let mut providers = Vec::new();
        if self.use_local_cli {
            providers.push("local_cli".to_string());
        }
        if self.use_openai {
            providers.push("openai".to_string());
        }
        if self.use_anthropic {
            providers.push("anthropic".to_string());
        }
        if self.use_mock {
            providers.push("mock".to_string());
        }
        if providers.is_empty() {
            return Err("Selecciona al menos un proveedor".to_string());
        }

        cfg.general.providers = providers;
        cfg.general.daily_token_limit = limit;
        cfg.general.refresh_interval_secs = secs;
        cfg.providers.agy_quota.enabled = self.agy_quota_enabled;
        cfg.providers.openai.api_key = self.openai_key.trim().to_string();
        cfg.providers.anthropic.api_key = self.anthropic_key.trim().to_string();
        Ok(())
    }
}

/// Aplicación gráfica principal del widget flotante.
pub struct TokenWidgetApp {
    state: Arc<Mutex<WidgetState>>,
    cmd_tx: Sender<WorkerCommand>,
    tray: TrayHandle,
    tray_rx: Receiver<TrayAction>,
    update_rx: Receiver<UpdateInfo>,
    available_update: Option<UpdateInfo>,
    current_config: AppConfig,
    settings_draft: Option<SettingsDraft>,
    hidden_to_tray: bool,
    opacity: f32,
    bg_alpha: u8,
    always_on_top: bool,
    config_warning: Option<String>,
    minimized: bool,
    active_slide: usize,
    last_window_size: egui::Vec2,
    last_pos: Option<(f32, f32)>,
    last_saved_state: PersistedState,
    last_state_save: Instant,
    notified_alerts: HashSet<String>,
}

impl TokenWidgetApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        cfg: AppConfig,
        config_warning: Option<String>,
        persisted: PersistedState,
    ) -> Self {
        configure_visuals(&cc.egui_ctx);

        let state = Arc::new(Mutex::new(WidgetState::new(
            cfg.general.daily_token_limit,
            cfg.general.warning_threshold,
            cfg.general.critical_threshold,
        )));

        let cmd_tx = Self::start_worker(&cfg, Arc::clone(&state), cc.egui_ctx.clone());
        let (tray, tray_rx) = TrayHandle::spawn(cc.egui_ctx.clone());
        let update_rx = spawn_update_check(cc.egui_ctx.clone());
        let opacity = persisted
            .opacity
            .unwrap_or(cfg.ui.opacity)
            .clamp(0.45, 1.0);
        let bg_alpha = (opacity * 255.0).round() as u8;
        let always_on_top = persisted.always_on_top.unwrap_or(cfg.ui.always_on_top);
        let last_pos = persisted.pos_x.zip(persisted.pos_y);

        Self {
            state,
            cmd_tx,
            tray,
            tray_rx,
            update_rx,
            available_update: None,
            current_config: cfg,
            settings_draft: None,
            hidden_to_tray: false,
            opacity,
            bg_alpha,
            always_on_top,
            config_warning,
            minimized: persisted.minimized,
            active_slide: persisted.active_slide,
            last_window_size: egui::vec2(WIDGET_WIDTH, BASE_HEIGHT),
            last_pos,
            last_saved_state: persisted,
            last_state_save: Instant::now(),
            notified_alerts: HashSet::new(),
        }
    }

    fn start_worker(
        cfg: &AppConfig,
        state: Arc<Mutex<WidgetState>>,
        ctx: egui::Context,
    ) -> Sender<WorkerCommand> {
        let quota_provider = if cfg.providers.agy_quota.enabled {
            Some(AgyQuotaProvider::new(cfg.providers.agy_quota.command.clone()))
        } else {
            None
        };
        let token_provider = build_provider(cfg);
        let interval = Duration::from_secs(cfg.general.refresh_interval_secs);
        spawn_worker(quota_provider, token_provider, state, interval, ctx)
    }

    fn reload_config(&mut self, ctx: &egui::Context) {
        let _ = self.cmd_tx.send(WorkerCommand::Stop);
        let (cfg, warning) = AppConfig::load();
        self.apply_loaded_config(cfg, warning, ctx);
    }

    fn apply_loaded_config(
        &mut self,
        cfg: AppConfig,
        warning: Option<String>,
        ctx: &egui::Context,
    ) {
        self.opacity = cfg.ui.opacity.clamp(0.45, 1.0);
        self.bg_alpha = (self.opacity * 255.0).round() as u8;
        self.config_warning = warning;
        self.notified_alerts.clear();

        if let Ok(mut guard) = self.state.lock() {
            guard.daily_token_limit = cfg.general.daily_token_limit;
            guard.warning_threshold = cfg.general.warning_threshold;
            guard.critical_threshold = cfg.general.critical_threshold;
            guard.paused = false;
            guard.status = FetchStatus::Loading;
        }

        self.cmd_tx = Self::start_worker(&cfg, Arc::clone(&self.state), ctx.clone());
        self.current_config = cfg;
        ctx.request_repaint();
    }

    fn open_settings(&mut self, ctx: &egui::Context) {
        self.minimized = false;
        self.settings_draft = Some(SettingsDraft::from_config(&self.current_config));
        ctx.request_repaint();
    }

    fn quit_app(&mut self, ctx: &egui::Context) {
        self.maybe_persist_state(ctx, true);
        self.tray.shutdown();
        let _ = self.cmd_tx.send(WorkerCommand::Stop);
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn trigger_export_csv(&mut self) {
        match export_history_csv() {
            Ok(path) => {
                self.tray.notify(
                    "jm-tokendesk · CSV exportado",
                    format!("Guardado en {}", path.display()),
                );
            }
            Err(err) => {
                self.config_warning = Some(err);
            }
        }
    }

    fn current_persisted_state(&self) -> PersistedState {
        PersistedState {
            pos_x: self.last_pos.map(|(x, _)| x),
            pos_y: self.last_pos.map(|(_, y)| y),
            minimized: self.minimized,
            active_slide: self.active_slide,
            always_on_top: Some(self.always_on_top),
            opacity: Some(self.opacity),
        }
    }

    fn set_visible(&mut self, ctx: &egui::Context, visible: bool) {
        self.hidden_to_tray = !visible;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(visible));
        if visible {
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        } else {
            trim_working_set();
        }
        ctx.request_repaint();
    }

    fn process_tray_actions(&mut self, ctx: &egui::Context) {
        let mut actions = Vec::new();
        while let Ok(action) = self.tray_rx.try_recv() {
            actions.push(action);
        }
        for action in actions {
            match action {
                TrayAction::ToggleVisible => {
                    let next_visible = self.hidden_to_tray;
                    self.set_visible(ctx, next_visible);
                }
                TrayAction::SetVisible(visible) => {
                    self.set_visible(ctx, visible);
                }
                TrayAction::RefreshNow => {
                    let _ = self.cmd_tx.send(WorkerCommand::RefreshNow);
                }
                TrayAction::OpenConfig => {
                    if let Err(err) = open_config_in_editor() {
                        self.config_warning = Some(err);
                    }
                }
                TrayAction::Quit => {
                    self.maybe_persist_state(ctx, true);
                    self.tray.shutdown();
                    let _ = self.cmd_tx.send(WorkerCommand::Stop);
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
    }

    fn check_and_notify_alerts(&mut self, snapshot: &WidgetState) {
        if snapshot.paused || !matches!(snapshot.status, FetchStatus::Ok) {
            return;
        }

        for group in &snapshot.quota_groups {
            for bucket in &group.buckets {
                let key = format!("quota:{}:{}", group.name, bucket.id);
                if bucket.remaining_fraction <= 0.20 {
                    if self.notified_alerts.insert(key) {
                        let pct = (bucket.remaining_fraction * 100.0).round() as i32;
                        self.tray.notify(
                            "jm-tokendesk · Cuota baja",
                            format!("{} ({}) quedó en {}% restante.", group.name, bucket.name, pct),
                        );
                    }
                } else if bucket.remaining_fraction > 0.25 {
                    self.notified_alerts.remove(&key);
                }
            }
        }

        for summary in snapshot.usage.provider_summaries() {
            let ratio = summary.total_tokens() as f32 / snapshot.daily_token_limit.max(1) as f32;
            let warn_key = format!("tok_warn:{}", summary.name);
            let crit_key = format!("tok_crit:{}", summary.name);

            if ratio >= snapshot.critical_threshold {
                self.notified_alerts.insert(warn_key);
                if self.notified_alerts.insert(crit_key) {
                    let pct = (ratio * 100.0).round() as i32;
                    self.tray.notify(
                        "jm-tokendesk · Límite crítico",
                        format!(
                            "{} alcanzó {}% del límite diario ({} tokens).",
                            summary.name,
                            pct,
                            format_compact(summary.total_tokens())
                        ),
                    );
                }
            } else if ratio >= snapshot.warning_threshold {
                if self.notified_alerts.insert(warn_key) {
                    let pct = (ratio * 100.0).round() as i32;
                    self.tray.notify(
                        "jm-tokendesk · Aviso de consumo",
                        format!(
                            "{} alcanzó {}% del límite diario ({} tokens).",
                            summary.name,
                            pct,
                            format_compact(summary.total_tokens())
                        ),
                    );
                }
            } else if ratio < (snapshot.warning_threshold - 0.05).max(0.0) {
                self.notified_alerts.remove(&warn_key);
                self.notified_alerts.remove(&crit_key);
            }
        }
    }

    fn maybe_persist_state(&mut self, ctx: &egui::Context, force: bool) {
        if let Some(rect) = ctx.input(|i| i.viewport().outer_rect) {
            let x = rect.min.x.round();
            let y = rect.min.y.round();
            if is_valid_window_pos(x, y) {
                self.last_pos = Some((x, y));
            }
        }

        let current = self.current_persisted_state();
        if current != self.last_saved_state
            && (force || self.last_state_save.elapsed() >= Duration::from_secs(1))
        {
            current.save();
            self.last_saved_state = current;
            self.last_state_save = Instant::now();
        }
    }

    /// Color según fracción RESTANTE de cuota (verde > 45%, amarillo 21-45%, rojo <= 20%).
    fn quota_color(remaining: f32) -> Color32 {
        if remaining <= 0.20 {
            COLOR_QUOTA_LOW
        } else if remaining <= 0.45 {
            COLOR_QUOTA_WARN
        } else {
            COLOR_QUOTA_OK
        }
    }

    /// Color según fracción CONSUMIDA de tokens diarios.
    fn token_alert_color(ratio: f32, warning_threshold: f32, critical_threshold: f32) -> Color32 {
        if ratio >= critical_threshold {
            COLOR_QUOTA_LOW
        } else if ratio >= warning_threshold {
            COLOR_QUOTA_WARN
        } else {
            COLOR_QUOTA_OK
        }
    }

    fn sync_window_size(&mut self, ctx: &egui::Context, target: egui::Vec2) {
        if (target.x - self.last_window_size.x).abs() > 1.0
            || (target.y - self.last_window_size.y).abs() > 1.0
        {
            self.last_window_size = target;
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(target));
        }
    }

    /// Construye la lista ordenada de slides: cuotas oficiales, proveedores locales/API e historial.
    fn build_slides(snapshot: &WidgetState) -> Vec<ProviderSlide<'_>> {
        let mut slides = Vec::new();
        for group in &snapshot.quota_groups {
            slides.push(ProviderSlide::Quota(group));
        }
        for summary in snapshot.usage.provider_summaries() {
            slides.push(ProviderSlide::Tokens(summary));
        }
        if !snapshot.history.last_7_days.is_empty() {
            slides.push(ProviderSlide::History(&snapshot.history));
        }
        slides
    }

    fn slide_dot_color(slide: Option<&ProviderSlide<'_>>, snapshot: &WidgetState) -> Color32 {
        match &snapshot.status {
            FetchStatus::Error { .. } => return COLOR_QUOTA_LOW,
            FetchStatus::Paused => return COLOR_MUTED,
            FetchStatus::Loading => return COLOR_QUOTA_WARN,
            FetchStatus::Ok => {}
        }

        match slide {
            Some(ProviderSlide::Quota(group)) => {
                let min_rem = group
                    .buckets
                    .iter()
                    .map(|b| b.remaining_fraction)
                    .fold(1.0_f32, f32::min);
                Self::quota_color(min_rem)
            }
            Some(ProviderSlide::Tokens(summary)) => {
                let ratio = summary.total_tokens() as f32 / snapshot.daily_token_limit.max(1) as f32;
                Self::token_alert_color(ratio, snapshot.warning_threshold, snapshot.critical_threshold)
            }
            Some(ProviderSlide::History(_)) => COLOR_QUOTA_OK,
            None => COLOR_MUTED,
        }
    }
}

impl eframe::App for TokenWidgetApp {
    /// Fondo de ventana 100% transparente para que solo se vean las esquinas redondeadas.
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.current_persisted_state().save();
        self.tray.shutdown();
        let _ = self.cmd_tx.send(WorkerCommand::Stop);
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.process_tray_actions(ctx);
        if let Ok(info) = self.update_rx.try_recv() {
            self.available_update = Some(info);
        }

        // Cuando está oculto en la bandeja no programamos repintados periódicos (0% CPU).
        if !self.hidden_to_tray {
            ctx.request_repaint_after(Duration::from_secs(60));
        }

        self.maybe_persist_state(ctx, false);

        let snapshot = match self.state.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        };

        self.check_and_notify_alerts(&snapshot);

        let slides = Self::build_slides(&snapshot);
        if !slides.is_empty() && self.active_slide >= slides.len() {
            self.active_slide = 0;
        }

        let current_slide = slides.get(self.active_slide);
        let dot_color = Self::slide_dot_color(current_slide, &snapshot);

        let panel_bg = Color32::from_rgba_unmultiplied(13, 17, 23, self.bg_alpha);
        let border_stroke =
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 42));

        if self.settings_draft.is_some() {
            self.render_settings_card(ctx, panel_bg, border_stroke);
        } else if self.minimized {
            self.render_minimized_pill(
                ctx,
                &snapshot,
                current_slide,
                slides.len(),
                dot_color,
                panel_bg,
                border_stroke,
            );
        } else {
            self.render_expanded_card(
                ctx,
                &snapshot,
                &slides,
                dot_color,
                panel_bg,
                border_stroke,
            );
        }
    }
}

impl TokenWidgetApp {
    /// Cápsula flotante compacta que muestra el proveedor/modelo activo en el slide.
    #[allow(clippy::too_many_arguments)]
    fn render_minimized_pill(
        &mut self,
        ctx: &egui::Context,
        snapshot: &WidgetState,
        current_slide: Option<&ProviderSlide<'_>>,
        total_slides: usize,
        dot_color: Color32,
        panel_bg: Color32,
        border_stroke: Stroke,
    ) {
        self.sync_window_size(ctx, egui::vec2(PILL_WIDTH, PILL_HEIGHT));

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| {
                let interact = ui.interact(
                    ui.max_rect(),
                    ui.id().with("pill_surface"),
                    Sense::click_and_drag(),
                );

                // Rueda del mouse sobre la cápsula también permite cambiar de proveedor.
                if total_slides > 1 && interact.hovered() {
                    let scroll_y = ctx.input(|i| i.smooth_scroll_delta.y);
                    if scroll_y > 8.0 {
                        self.active_slide = (self.active_slide + total_slides - 1) % total_slides;
                        ctx.request_repaint();
                    } else if scroll_y < -8.0 {
                        self.active_slide = (self.active_slide + 1) % total_slides;
                        ctx.request_repaint();
                    }
                }

                let pill_frame = egui::Frame::NONE
                    .fill(panel_bg)
                    .stroke(border_stroke)
                    .corner_radius(CornerRadius::same(18))
                    .outer_margin(Margin::same(2))
                    .inner_margin(Margin::symmetric(12, 6));

                pill_frame.show(ui, |ui| {
                    ui.set_min_size(egui::vec2(PILL_WIDTH - 28.0, PILL_HEIGHT - 16.0));
                    ui.horizontal_centered(|ui| {
                        let (dot_rect, _) =
                            ui.allocate_exact_size(egui::vec2(9.0, 9.0), Sense::hover());
                        ui.painter()
                            .circle_filled(dot_rect.center(), 4.5, dot_color);

                        match current_slide {
                            Some(ProviderSlide::Quota(group)) => {
                                ui.label(
                                    RichText::new(truncate_label(&group.short_name(), 12))
                                        .size(13.0)
                                        .strong()
                                        .color(COLOR_TEXT_PRIMARY),
                                );
                                for (i, b) in group.buckets.iter().take(2).enumerate() {
                                    if i > 0 {
                                        ui.label(
                                            RichText::new("·").size(12.5).color(COLOR_SUBTLE),
                                        );
                                    }
                                    let pct =
                                        (b.remaining_fraction.clamp(0.0, 1.0) * 100.0).round();
                                    ui.label(
                                        RichText::new(format!("{pct:.0}%"))
                                            .size(13.0)
                                            .strong()
                                            .color(Self::quota_color(b.remaining_fraction)),
                                    );
                                }
                            }
                            Some(ProviderSlide::Tokens(summary)) => {
                                ui.label(
                                    RichText::new(truncate_label(&summary.name, 12))
                                        .size(13.0)
                                        .strong()
                                        .color(COLOR_TEXT_PRIMARY),
                                );
                                let ratio = summary.total_tokens() as f32
                                    / snapshot.daily_token_limit.max(1) as f32;
                                let tok_color = Self::token_alert_color(
                                    ratio,
                                    snapshot.warning_threshold,
                                    snapshot.critical_threshold,
                                );
                                ui.label(
                                    RichText::new(format_compact(summary.total_tokens()))
                                        .size(13.0)
                                        .strong()
                                        .color(tok_color),
                                );
                                if summary.estimated_cost_usd > 0.004 {
                                    ui.label(
                                        RichText::new(format!("${:.2}", summary.estimated_cost_usd))
                                            .size(11.5)
                                            .color(COLOR_MUTED),
                                    );
                                }
                            }
                            Some(ProviderSlide::History(hist)) => {
                                ui.label(
                                    RichText::new("7d")
                                        .size(12.5)
                                        .strong()
                                        .color(COLOR_TEXT_PRIMARY),
                                );
                                ui.label(
                                    RichText::new(format_compact(hist.week_tokens))
                                        .size(13.0)
                                        .strong()
                                        .color(COLOR_QUOTA_OK),
                                );
                                ui.label(
                                    RichText::new(format!("${:.2}", hist.week_cost_usd))
                                        .size(11.5)
                                        .color(COLOR_MUTED),
                                );
                            }
                            None => {
                                ui.label(RichText::new("Cuota").size(12.5).color(COLOR_MUTED));
                            }
                        }

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let close_btn = ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("×")
                                            .size(14.5)
                                            .strong()
                                            .color(COLOR_TEXT_SECONDARY),
                                    )
                                    .fill(COLOR_BTN_BG)
                                    .corner_radius(CornerRadius::same(6))
                                    .min_size(egui::vec2(22.0, 21.0)),
                                )
                                .on_hover_text("Cerrar jm-tokendesk");

                            if close_btn.clicked() {
                                self.quit_app(ctx);
                            }

                            let expand_btn = ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("+")
                                            .size(14.0)
                                            .strong()
                                            .color(COLOR_TEXT_PRIMARY),
                                    )
                                    .fill(COLOR_BTN_BG)
                                    .corner_radius(CornerRadius::same(6))
                                    .min_size(egui::vec2(24.0, 21.0)),
                                )
                                .on_hover_text("Expandir widget");

                            if expand_btn.clicked() {
                                self.minimized = false;
                                ctx.request_repaint();
                            }
                        });
                    });
                });

                if interact.drag_started_by(PointerButton::Primary) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
                if interact.double_clicked_by(PointerButton::Primary) {
                    self.minimized = false;
                    ctx.request_repaint();
                }

                self.attach_context_menu(ctx, &interact, snapshot);
            });
    }

    /// Tarjeta expandida con carrusel deslizable entre proveedores.
    fn render_expanded_card(
        &mut self,
        ctx: &egui::Context,
        snapshot: &WidgetState,
        slides: &[ProviderSlide<'_>],
        header_dot_color: Color32,
        panel_bg: Color32,
        border_stroke: Stroke,
    ) {
        let now_utc = Utc::now();
        let total_slides = slides.len();

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| {
                // Interacción de fondo registrada ANTES del contenido para no robar clics a botones.
                let interact = ui.interact(
                    ui.max_rect(),
                    ui.id().with("widget_surface"),
                    Sense::click_and_drag(),
                );

                // Permite cambiar de slide con la rueda del mouse sobre la tarjeta.
                if total_slides > 1 && interact.hovered() {
                    let scroll_y = ctx.input(|i| i.smooth_scroll_delta.y);
                    if scroll_y > 8.0 {
                        self.active_slide = (self.active_slide + total_slides - 1) % total_slides;
                        ctx.request_repaint();
                    } else if scroll_y < -8.0 {
                        self.active_slide = (self.active_slide + 1) % total_slides;
                        ctx.request_repaint();
                    }
                }

                let card_frame = egui::Frame::NONE
                    .fill(panel_bg)
                    .stroke(border_stroke)
                    .corner_radius(CornerRadius::same(14))
                    .outer_margin(Margin::same(2))
                    .inner_margin(Margin::symmetric(14, 12));

                let frame_resp = card_frame.show(ui, |ui| {
                    ui.set_width(WIDGET_WIDTH - 32.0);

                    // 1. Encabezado principal + botón minimizar
                    ui.horizontal(|ui| {
                        let (dot_rect, _) =
                            ui.allocate_exact_size(egui::vec2(8.0, 8.0), Sense::hover());
                        ui.painter()
                            .circle_filled(dot_rect.center(), 4.0, header_dot_color);

                        let header_title = match slides.get(self.active_slide) {
                            Some(ProviderSlide::Quota(_)) => "MODELOS Y CUOTA",
                            Some(ProviderSlide::Tokens(_)) => "CONSUMO LOCAL HOY",
                            Some(ProviderSlide::History(_)) => "HISTORIAL · 7 DÍAS Y MES",
                            None => "MODELOS Y CUOTA",
                        };

                        ui.label(
                            RichText::new(header_title)
                                .size(12.5)
                                .strong()
                                .color(COLOR_MUTED),
                        );

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let close_btn = ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("×")
                                            .size(14.5)
                                            .strong()
                                            .color(COLOR_TEXT_SECONDARY),
                                    )
                                    .fill(COLOR_BTN_BG)
                                    .corner_radius(CornerRadius::same(5))
                                    .min_size(egui::vec2(24.0, 21.0)),
                                )
                                .on_hover_text("Cerrar jm-tokendesk");

                            if close_btn.clicked() {
                                self.quit_app(ctx);
                            }

                            let min_btn = ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("−")
                                            .size(14.0)
                                            .strong()
                                            .color(COLOR_TEXT_SECONDARY),
                                    )
                                    .fill(COLOR_BTN_BG)
                                    .corner_radius(CornerRadius::same(5))
                                    .min_size(egui::vec2(24.0, 21.0)),
                                )
                                .on_hover_text("Minimizar a cápsula flotante");

                            if min_btn.clicked() {
                                self.minimized = true;
                                ctx.request_repaint();
                            }

                            ui.add_space(4.0);

                            match &snapshot.status {
                                FetchStatus::Loading => {
                                    ui.label(
                                        RichText::new("Cargando...")
                                            .size(11.5)
                                            .color(COLOR_QUOTA_WARN),
                                    );
                                }
                                FetchStatus::Paused => {
                                    ui.label(
                                        RichText::new("Pausado").size(11.5).color(COLOR_MUTED),
                                    );
                                }
                                FetchStatus::Error { short, detail } => {
                                    let lbl = ui.label(
                                        RichText::new(short)
                                            .size(11.5)
                                            .strong()
                                            .color(COLOR_QUOTA_LOW),
                                    );
                                    lbl.on_hover_text(detail);
                                }
                                FetchStatus::Ok => {
                                    if let Some(ts) = snapshot.last_updated {
                                        let resp = ui.label(
                                            RichText::new(ts.format("%H:%M").to_string())
                                                .size(11.5)
                                                .color(COLOR_MUTED),
                                        );
                                        if let Some(warn) = &self.config_warning {
                                            resp.on_hover_text(warn);
                                        }
                                    }
                                }
                            }
                        });
                    });

                    ui.add_space(9.0);

                    // 2. Contenido del slide activo
                    match slides.get(self.active_slide) {
                        Some(ProviderSlide::Quota(group)) => {
                            let group_lbl = ui.label(
                                RichText::new(group.display_name())
                                    .size(13.5)
                                    .strong()
                                    .color(COLOR_TEXT_PRIMARY),
                            );
                            if !group.description.is_empty() {
                                group_lbl.on_hover_text(group.display_description());
                            }

                            ui.add_space(6.0);

                            for (b_idx, bucket) in group.buckets.iter().enumerate() {
                                let frac = bucket.remaining_fraction.clamp(0.0, 1.0);
                                let bar_color = Self::quota_color(frac);
                                let pct_str = format!("{:.2}%", frac * 100.0);

                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(bucket.display_name())
                                            .size(12.5)
                                            .color(COLOR_TEXT_SECONDARY),
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.label(
                                                RichText::new(pct_str)
                                                    .size(13.0)
                                                    .strong()
                                                    .color(bar_color),
                                            );
                                        },
                                    );
                                });

                                let bar_width = ui.available_width();
                                let (bar_rect, _) = ui.allocate_exact_size(
                                    egui::vec2(bar_width, 8.0),
                                    Sense::hover(),
                                );
                                ui.painter().rect_filled(
                                    bar_rect,
                                    CornerRadius::same(4),
                                    COLOR_TRACK,
                                );
                                if frac > 0.0 {
                                    let fill_rect = egui::Rect::from_min_size(
                                        bar_rect.min,
                                        egui::vec2(bar_rect.width() * frac, bar_rect.height()),
                                    );
                                    ui.painter().rect_filled(
                                        fill_rect,
                                        CornerRadius::same(4),
                                        bar_color,
                                    );
                                }

                                ui.label(
                                    RichText::new(bucket.refresh_label(now_utc))
                                        .size(11.5)
                                        .color(bar_color),
                                );

                                if b_idx + 1 < group.buckets.len() {
                                    ui.add_space(7.0);
                                }
                            }
                        }
                        Some(ProviderSlide::Tokens(summary)) => {
                            let ratio = summary.total_tokens() as f32
                                / snapshot.daily_token_limit.max(1) as f32;
                            let tok_color = Self::token_alert_color(
                                ratio,
                                snapshot.warning_threshold,
                                snapshot.critical_threshold,
                            );

                            ui.label(
                                RichText::new(summary.name.to_uppercase())
                                    .size(13.5)
                                    .strong()
                                    .color(COLOR_TEXT_PRIMARY),
                            );

                            ui.add_space(5.0);

                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(format_with_commas(summary.total_tokens()))
                                        .size(26.0)
                                        .strong()
                                        .color(tok_color),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::BOTTOM),
                                    |ui| {
                                        ui.label(
                                            RichText::new(format!(
                                                "${:.2}",
                                                summary.estimated_cost_usd
                                            ))
                                            .size(16.0)
                                            .strong()
                                            .color(COLOR_TEXT_PRIMARY),
                                        );
                                    },
                                );
                            });

                            ui.add_space(5.0);

                            let bar_width = ui.available_width();
                            let (bar_rect, _) = ui.allocate_exact_size(
                                egui::vec2(bar_width, 7.0),
                                Sense::hover(),
                            );
                            ui.painter()
                                .rect_filled(bar_rect, CornerRadius::same(3), COLOR_TRACK);
                            let fill = ratio.clamp(0.0, 1.0);
                            if fill > 0.0 {
                                let fill_rect = egui::Rect::from_min_size(
                                    bar_rect.min,
                                    egui::vec2(bar_rect.width() * fill, bar_rect.height()),
                                );
                                ui.painter().rect_filled(
                                    fill_rect,
                                    CornerRadius::same(3),
                                    tok_color,
                                );
                            }

                            ui.add_space(5.0);

                            ui.horizontal(|ui| {
                                let breakdown = format!(
                                    "Entrada {} · Salida {}",
                                    format_with_commas(summary.input_tokens),
                                    format_with_commas(summary.output_tokens)
                                );
                                ui.label(RichText::new(breakdown).size(11.5).color(COLOR_MUTED));

                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        let pct = (ratio * 100.0).round() as u64;
                                        ui.label(
                                            RichText::new(format!("{pct}%"))
                                                .size(11.5)
                                                .strong()
                                                .color(tok_color),
                                        );
                                    },
                                );
                            });

                            if !summary.models.is_empty() {
                                ui.add_space(6.0);
                                for item in summary.models.iter().take(MAX_MODELS_SHOWN) {
                                    let row_resp = ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(truncate_label(&item.model, 24))
                                                .size(11.5)
                                                .color(COLOR_TEXT_SECONDARY),
                                        );
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                ui.label(
                                                    RichText::new(format!(
                                                        "${:.2}",
                                                        item.estimated_cost_usd
                                                    ))
                                                    .size(11.0)
                                                    .color(COLOR_MUTED),
                                                );
                                                ui.label(
                                                    RichText::new(format_compact(
                                                        item.total_tokens(),
                                                    ))
                                                    .size(11.5)
                                                    .strong()
                                                    .color(tok_color),
                                                );
                                            },
                                        );
                                    });
                                    row_resp.response.on_hover_text(format!(
                                        "{}\nEntrada: {} · Salida: {}",
                                        item.model,
                                        format_with_commas(item.input_tokens),
                                        format_with_commas(item.output_tokens),
                                    ));
                                }
                            } else {
                                ui.add_space(5.0);
                                ui.label(
                                    RichText::new("Sin consumo registrado hoy")
                                        .size(11.0)
                                        .color(COLOR_SUBTLE),
                                );
                            }
                        }
                        Some(ProviderSlide::History(hist)) => {
                            ui.columns(2, |cols| {
                                cols[0].label(
                                    RichText::new("ÚLTIMOS 7 DÍAS")
                                        .size(10.5)
                                        .strong()
                                        .color(COLOR_MUTED),
                                );
                                cols[0].label(
                                    RichText::new(format!("${:.2}", hist.week_cost_usd))
                                        .size(20.0)
                                        .strong()
                                        .color(COLOR_TEXT_PRIMARY),
                                );
                                cols[0].label(
                                    RichText::new(format!("{} tokens", format_compact(hist.week_tokens)))
                                        .size(11.0)
                                        .color(COLOR_QUOTA_OK),
                                );

                                cols[1].label(
                                    RichText::new("ESTE MES")
                                        .size(10.5)
                                        .strong()
                                        .color(COLOR_MUTED),
                                );
                                cols[1].label(
                                    RichText::new(format!("${:.2}", hist.month_cost_usd))
                                        .size(20.0)
                                        .strong()
                                        .color(COLOR_TEXT_PRIMARY),
                                );
                                cols[1].label(
                                    RichText::new(format!("{} tokens", format_compact(hist.month_tokens)))
                                        .size(11.0)
                                        .color(COLOR_MUTED),
                                );
                            });

                            ui.add_space(10.0);

                            // Mini gráfica de barras de los últimos 7 días
                            let max_tokens = hist
                                .last_7_days
                                .iter()
                                .map(|d| d.total_tokens)
                                .max()
                                .unwrap_or(0)
                                .max(1);

                            let chart_h = 56.0_f32;
                            let avail_w = ui.available_width();
                            let count = hist.last_7_days.len().max(1) as f32;
                            let gap = 6.0_f32;
                            let bar_w = ((avail_w - gap * (count - 1.0)) / count).max(12.0);

                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = gap;
                                for day in &hist.last_7_days {
                                    let (col_rect, col_resp) = ui.allocate_exact_size(
                                        egui::vec2(bar_w, chart_h + 16.0),
                                        Sense::hover(),
                                    );
                                    let track_rect = egui::Rect::from_min_size(
                                        col_rect.min,
                                        egui::vec2(bar_w, chart_h),
                                    );
                                    ui.painter().rect_filled(
                                        track_rect,
                                        CornerRadius::same(4),
                                        COLOR_TRACK,
                                    );

                                    if day.total_tokens > 0 {
                                        let frac =
                                            (day.total_tokens as f32 / max_tokens as f32).clamp(0.08, 1.0);
                                        let h = chart_h * frac;
                                        let fill_rect = egui::Rect::from_min_size(
                                            egui::pos2(track_rect.min.x, track_rect.max.y - h),
                                            egui::vec2(bar_w, h),
                                        );
                                        let fill_color = if day.is_today {
                                            COLOR_QUOTA_OK
                                        } else {
                                            Color32::from_rgb(76, 148, 86)
                                        };
                                        ui.painter().rect_filled(
                                            fill_rect,
                                            CornerRadius::same(4),
                                            fill_color,
                                        );
                                    }

                                    let day_color = if day.is_today {
                                        COLOR_TEXT_PRIMARY
                                    } else {
                                        COLOR_SUBTLE
                                    };
                                    ui.painter().text(
                                        egui::pos2(col_rect.center().x, track_rect.max.y + 9.0),
                                        egui::Align2::CENTER_CENTER,
                                        &day.short_day,
                                        egui::FontId::proportional(10.5),
                                        day_color,
                                    );

                                    col_resp.on_hover_text(format!(
                                        "{}\n{} tokens · ${:.2}",
                                        day.date,
                                        format_with_commas(day.total_tokens),
                                        day.cost_usd
                                    ));
                                }
                            });

                            // Desglose por proveedor (7d + tooltip mensual)
                            if !hist.by_provider.is_empty() {
                                ui.add_space(7.0);
                                for p in hist.by_provider.iter().take(4) {
                                    let row = ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(truncate_label(&p.provider, 16))
                                                .size(11.0)
                                                .color(COLOR_TEXT_SECONDARY),
                                        );
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                ui.label(
                                                    RichText::new(format!("${:.2}", p.week_cost_usd))
                                                        .size(11.0)
                                                        .color(COLOR_MUTED),
                                                );
                                                ui.label(
                                                    RichText::new(format_compact(p.week_tokens))
                                                        .size(11.0)
                                                        .strong()
                                                        .color(COLOR_QUOTA_OK),
                                                );
                                            },
                                        );
                                    });
                                    row.response.on_hover_text(format!(
                                        "{}\n7 días: {} tokens (${:.2})\nMes: {} tokens (${:.2})",
                                        p.provider,
                                        format_with_commas(p.week_tokens),
                                        p.week_cost_usd,
                                        format_with_commas(p.month_tokens),
                                        p.month_cost_usd,
                                    ));
                                }
                            }

                            ui.add_space(6.0);
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("Exportar historial (CSV)")
                                            .size(11.0)
                                            .color(COLOR_TEXT_SECONDARY),
                                    )
                                    .fill(COLOR_BTN_BG)
                                    .corner_radius(CornerRadius::same(5))
                                    .min_size(egui::vec2(ui.available_width(), 22.0)),
                                )
                                .clicked()
                            {
                                self.trigger_export_csv();
                            }
                        }
                        None => {
                            let placeholder = match &snapshot.status {
                                FetchStatus::Error { detail, .. } => detail.as_str(),
                                _ => "Consultando proveedores...",
                            };
                            ui.label(RichText::new(placeholder).size(12.5).color(COLOR_MUTED));
                        }
                    }

                    // 3. Barra de navegación del carrusel (si hay más de 1 proveedor)
                    if total_slides > 1 {
                        ui.add_space(9.0);
                        let (sep_rect, _) = ui.allocate_exact_size(
                            egui::vec2(ui.available_width(), 1.0),
                            Sense::hover(),
                        );
                        ui.painter().rect_filled(sep_rect, 0.0, COLOR_DIVIDER);
                        ui.add_space(6.0);

                        ui.horizontal(|ui| {
                            let prev_btn = ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("‹")
                                            .size(15.0)
                                            .strong()
                                            .color(COLOR_TEXT_SECONDARY),
                                    )
                                    .fill(COLOR_BTN_BG)
                                    .corner_radius(CornerRadius::same(5))
                                    .min_size(egui::vec2(26.0, 22.0)),
                                )
                                .on_hover_text("Proveedor anterior");

                            if prev_btn.clicked() {
                                self.active_slide =
                                    (self.active_slide + total_slides - 1) % total_slides;
                                ctx.request_repaint();
                            }

                            // Indicadores de puntos centrados y clicables
                            let dots_width = (total_slides as f32 * 13.0).max(20.0);
                            let avail = ui.available_width() - 30.0;
                            let pad = ((avail - dots_width) / 2.0).max(0.0);
                            ui.add_space(pad);

                            for idx in 0..total_slides {
                                let is_active = idx == self.active_slide;
                                let (dot_rect, dot_resp) = ui.allocate_exact_size(
                                    egui::vec2(11.0, 18.0),
                                    Sense::click(),
                                );
                                let color = if is_active {
                                    COLOR_TEXT_PRIMARY
                                } else {
                                    COLOR_DOT_INACTIVE
                                };
                                let radius = if is_active { 4.0 } else { 2.8 };
                                ui.painter().circle_filled(dot_rect.center(), radius, color);
                                if dot_resp.clicked() {
                                    self.active_slide = idx;
                                    ctx.request_repaint();
                                }
                            }

                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    let next_btn = ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("›")
                                                    .size(15.0)
                                                    .strong()
                                                    .color(COLOR_TEXT_SECONDARY),
                                            )
                                            .fill(COLOR_BTN_BG)
                                            .corner_radius(CornerRadius::same(5))
                                            .min_size(egui::vec2(26.0, 22.0)),
                                        )
                                        .on_hover_text("Siguiente proveedor");

                                    if next_btn.clicked() {
                                        self.active_slide = (self.active_slide + 1) % total_slides;
                                        ctx.request_repaint();
                                    }
                                },
                            );
                        });
                    }

                    // 4. Aviso discreto si existe una versión nueva en GitHub Releases
                    if let Some(update) = self.available_update.clone() {
                        ui.add_space(7.0);
                        let btn = ui.add(
                            egui::Button::new(
                                RichText::new(format!("↑ Nueva versión v{} disponible", update.version))
                                    .size(11.0)
                                    .strong()
                                    .color(COLOR_QUOTA_OK),
                            )
                            .fill(Color32::from_rgb(24, 38, 30))
                            .corner_radius(CornerRadius::same(6))
                            .min_size(egui::vec2(ui.available_width(), 22.0)),
                        );
                        if btn.clicked() {
                            open_url_in_browser(&update.html_url);
                        }
                    }
                });

                // Ajusta la altura real de la ventana exactamente al contenido renderizado
                // incluyendo el `outer_margin` (2 px arriba + 2 px abajo) para borde uniforme.
                if !self.minimized {
                    let measured_h = (frame_resp.response.rect.height().ceil() + 4.0).max(96.0);
                    self.sync_window_size(ctx, egui::vec2(WIDGET_WIDTH, measured_h));
                }

                if interact.drag_started_by(PointerButton::Primary) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }

                self.attach_context_menu(ctx, &interact, snapshot);
            });
    }

    fn attach_context_menu(
        &mut self,
        ctx: &egui::Context,
        interact: &egui::Response,
        snapshot: &WidgetState,
    ) {
        interact.context_menu(|ui| {
            ui.set_min_width(164.0);

            let min_label = if self.minimized {
                "Expandir"
            } else {
                "Minimizar"
            };
            if ui.button(min_label).clicked() {
                self.minimized = !self.minimized;
                ctx.request_repaint();
                ui.close_menu();
            }

            if ui.button("Actualizar ahora").clicked() {
                let _ = self.cmd_tx.send(WorkerCommand::RefreshNow);
                ui.close_menu();
            }

            let pause_label = if snapshot.paused {
                "Reanudar"
            } else {
                "Pausar"
            };
            if ui.button(pause_label).clicked() {
                let _ = self.cmd_tx.send(WorkerCommand::SetPaused(!snapshot.paused));
                ui.close_menu();
            }

            if ui
                .checkbox(&mut self.always_on_top, "Siempre visible")
                .clicked()
            {
                let level = if self.always_on_top {
                    egui::WindowLevel::AlwaysOnTop
                } else {
                    egui::WindowLevel::Normal
                };
                ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(level));
                self.maybe_persist_state(ctx, true);
                ui.close_menu();
            }

            ui.menu_button("Opacidad", |ui| {
                for (label, value) in [
                    ("100%", 1.0_f32),
                    ("90%", 0.90_f32),
                    ("75%", 0.75_f32),
                    ("60%", 0.60_f32),
                ] {
                    let selected = (self.opacity - value).abs() < 0.03;
                    let text = if selected {
                        format!("• {label}")
                    } else {
                        format!("   {label}")
                    };
                    if ui.button(text).clicked() {
                        self.opacity = value;
                        self.bg_alpha = (value * 255.0).round() as u8;
                        self.maybe_persist_state(ctx, true);
                        ctx.request_repaint();
                        ui.close_menu();
                    }
                }
            });

            if ui.button("Ocultar en bandeja").clicked() {
                self.set_visible(ctx, false);
                ui.close_menu();
            }

            ui.separator();

            if ui.button("Configuración…").clicked() {
                self.open_settings(ctx);
                ui.close_menu();
            }

            if ui.button("Exportar historial (CSV)").clicked() {
                self.trigger_export_csv();
                ui.close_menu();
            }

            if ui.button("Abrir config.toml").clicked() {
                if let Err(err) = open_config_in_editor() {
                    self.config_warning = Some(err);
                }
                ui.close_menu();
            }

            if ui.button("Recargar configuración").clicked() {
                self.reload_config(ctx);
                ui.close_menu();
            }

            if let Some(update) = self.available_update.clone() {
                ui.separator();
                if ui
                    .button(format!("Descargar v{}", update.version))
                    .clicked()
                {
                    open_url_in_browser(&update.html_url);
                    ui.close_menu();
                }
            }

            ui.separator();

            if ui.button("Salir").clicked() {
                self.maybe_persist_state(ctx, true);
                self.tray.shutdown();
                let _ = self.cmd_tx.send(WorkerCommand::Stop);
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                ui.close_menu();
            }
        });
    }

    /// Vista compacta de configuración dentro de la misma tarjeta flotante.
    fn render_settings_card(
        &mut self,
        ctx: &egui::Context,
        panel_bg: Color32,
        border_stroke: Stroke,
    ) {
        let mut action_save = false;
        let mut action_cancel = false;

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| {
                let interact = ui.interact(
                    ui.max_rect(),
                    ui.id().with("settings_surface"),
                    Sense::drag(),
                );

                let card_frame = egui::Frame::NONE
                    .fill(panel_bg)
                    .stroke(border_stroke)
                    .corner_radius(CornerRadius::same(14))
                    .outer_margin(Margin::same(2))
                    .inner_margin(Margin::symmetric(14, 12));

                let frame_resp = card_frame.show(ui, |ui| {
                    ui.set_width(WIDGET_WIDTH - 32.0);

                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("CONFIGURACIÓN")
                                .size(12.5)
                                .strong()
                                .color(COLOR_MUTED),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("×")
                                            .size(14.0)
                                            .strong()
                                            .color(COLOR_TEXT_SECONDARY),
                                    )
                                    .fill(COLOR_BTN_BG)
                                    .corner_radius(CornerRadius::same(5))
                                    .min_size(egui::vec2(24.0, 21.0)),
                                )
                                .clicked()
                            {
                                action_cancel = true;
                            }
                        });
                    });

                    ui.add_space(8.0);

                    if let Some(draft) = self.settings_draft.as_mut() {
                        ui.label(RichText::new("Proveedores").size(11.5).strong().color(COLOR_TEXT_PRIMARY));
                        ui.horizontal_wrapped(|ui| {
                            ui.checkbox(&mut draft.use_local_cli, "Local CLI");
                            ui.checkbox(&mut draft.use_openai, "OpenAI");
                            ui.checkbox(&mut draft.use_anthropic, "Anthropic");
                            ui.checkbox(&mut draft.use_mock, "Mock");
                        });
                        ui.checkbox(&mut draft.agy_quota_enabled, "Cuota oficial agy");

                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Límite diario:").size(11.5).color(COLOR_MUTED));
                            ui.add(
                                egui::TextEdit::singleline(&mut draft.daily_limit_text)
                                    .desired_width(96.0),
                            );
                            ui.label(RichText::new("Seg:").size(11.5).color(COLOR_MUTED));
                            ui.add(
                                egui::TextEdit::singleline(&mut draft.refresh_secs_text)
                                    .desired_width(44.0),
                            );
                        });

                        ui.add_space(6.0);
                        ui.label(RichText::new("OpenAI Admin Key (opcional)").size(11.0).color(COLOR_MUTED));
                        ui.add(
                            egui::TextEdit::singleline(&mut draft.openai_key)
                                .password(true)
                                .desired_width(ui.available_width()),
                        );

                        ui.add_space(4.0);
                        ui.label(RichText::new("Anthropic Admin Key (opcional)").size(11.0).color(COLOR_MUTED));
                        ui.add(
                            egui::TextEdit::singleline(&mut draft.anthropic_key)
                                .password(true)
                                .desired_width(ui.available_width()),
                        );

                        if let Some(err) = &draft.error {
                            ui.add_space(5.0);
                            ui.label(RichText::new(err).size(11.0).color(COLOR_QUOTA_LOW));
                        }

                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("Guardar y aplicar")
                                            .size(12.0)
                                            .strong()
                                            .color(Color32::from_rgb(15, 23, 20)),
                                    )
                                    .fill(COLOR_QUOTA_OK)
                                    .corner_radius(CornerRadius::same(6)),
                                )
                                .clicked()
                            {
                                action_save = true;
                            }

                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("Cancelar")
                                            .size(12.0)
                                            .color(COLOR_TEXT_SECONDARY),
                                    )
                                    .fill(COLOR_BTN_BG)
                                    .corner_radius(CornerRadius::same(6)),
                                )
                                .clicked()
                            {
                                action_cancel = true;
                            }
                        });
                    }
                });

                let measured_h = (frame_resp.response.rect.height().ceil() + 4.0).max(260.0);
                self.sync_window_size(ctx, egui::vec2(WIDGET_WIDTH, measured_h));

                if interact.drag_started_by(PointerButton::Primary) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
            });

        if action_save {
            if let Some(mut draft) = self.settings_draft.take() {
                let mut next_cfg = self.current_config.clone();
                match draft.apply_to_config(&mut next_cfg).and_then(|_| {
                    next_cfg.save_to_active_path().map(|_| ())
                }) {
                    Ok(()) => {
                        let _ = self.cmd_tx.send(WorkerCommand::Stop);
                        self.apply_loaded_config(next_cfg, None, ctx);
                    }
                    Err(err) => {
                        draft.error = Some(err);
                        self.settings_draft = Some(draft);
                    }
                }
            }
        } else if action_cancel {
            self.settings_draft = None;
            ctx.request_repaint();
        }
    }
}

fn truncate_label(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        text.to_string()
    } else {
        let mut s: String = text.chars().take(max_chars.saturating_sub(1)).collect();
        s.push('…');
        s
    }
}

fn configure_visuals(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = Color32::from_rgb(20, 24, 33);
    visuals.panel_fill = Color32::TRANSPARENT;
    visuals.window_stroke =
        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 30));
    visuals.window_corner_radius = CornerRadius::same(8);
    ctx.set_visuals(visuals);
}
