// Oculta la consola negra de Windows en compilaciones `--release`,
// manteniéndola visible en modo debug para depuración rápida.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app_state;
mod config;
mod history;
mod models;
mod providers;
mod tray;
mod ui;
mod updater;
mod worker;

use app_state::{PersistedState, SingleInstanceGuard};
use config::AppConfig;
use eframe::egui;
use std::sync::Arc;
use ui::{TokenWidgetApp, BASE_HEIGHT, WIDGET_WIDTH};

const ICON_32_RGBA: &[u8] = include_bytes!("../assets/icon-32.rgba");

fn main() -> eframe::Result<()> {
    let Some(_instance_guard) = SingleInstanceGuard::acquire() else {
        return Ok(());
    };

    let (cfg, config_warning) = AppConfig::load();
    let persisted = PersistedState::load();
    let always_on_top = persisted.always_on_top.unwrap_or(cfg.ui.always_on_top);

    let icon = egui::IconData {
        rgba: ICON_32_RGBA.to_vec(),
        width: 32,
        height: 32,
    };

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("jm-tokendesk")
        .with_icon(Arc::new(icon))
        .with_decorations(false)
        .with_transparent(true)
        .with_inner_size([WIDGET_WIDTH, BASE_HEIGHT])
        .with_resizable(false)
        .with_taskbar(cfg.ui.show_in_taskbar);

    if let (Some(x), Some(y)) = (persisted.pos_x, persisted.pos_y) {
        viewport = viewport.with_position([x, y]);
    }

    if always_on_top {
        viewport = viewport.with_always_on_top();
    }

    let options = eframe::NativeOptions {
        viewport,
        multisampling: 0,
        depth_buffer: 0,
        stencil_buffer: 0,
        persist_window: false,
        ..Default::default()
    };

    eframe::run_native(
        "jm-tokendesk",
        options,
        Box::new(move |cc| {
            Ok(Box::new(TokenWidgetApp::new(
                cc,
                cfg,
                config_warning,
                persisted,
            )))
        }),
    )
}
