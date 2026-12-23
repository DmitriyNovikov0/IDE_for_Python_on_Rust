// A Windows console-subsystem binary opens a cmd window beside the GUI.
// `debug_assertions` is set for `cargo build` and cleared for `--release`,
// so the debug exe keeps a console and the release exe is a GUI app.
#![cfg_attr(all(not(debug_assertions), windows), windows_subsystem = "windows")]

mod analysis;
mod app;
mod db;
mod debug;
mod editor;
mod format;
mod fs;
mod fuzzy;
mod git;
mod highlight;
mod kernel;
mod languages;
mod lsp;
mod module;
mod notebook;
mod plugin;
mod pty;
mod runconfig;
mod session;
mod settings;
mod text;
mod tools;

/// Wakes the window from another thread. Worker threads call it after they
/// produce something to draw, so the window can sleep while nothing changes.
pub type Waker = std::sync::Arc<dyn Fn() + Send + Sync>;

/// The window and taskbar icon; `assets/icon.ico` is the same picture for
/// the desktop shortcut.
const ICON: &[u8] = include_bytes!("../assets/icon-256.png");

/// The window title with no project open; with one it is «project — …».
pub const TITLE: &str = "Rust-IDE Python";

/// The icon for the IDE's windows: the main one and the plots window.
pub fn window_icon() -> Option<egui::IconData> {
    eframe::icon_data::from_png_bytes(ICON).ok()
}

fn main() -> eframe::Result<()> {
    settings::adopt_shared_settings();
    let initial = std::env::args_os().nth(1).map(std::path::PathBuf::from);
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1200.0, 760.0])
        .with_title(TITLE);
    if let Some(icon) = window_icon() {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        "rust-ide-python",
        options,
        Box::new(move |cc| {
            cc.egui_ctx.set_theme(egui::Theme::Dark);
            let mut visuals = egui::Visuals::dark();
            visuals.window_fill = egui::Color32::from_rgb(24, 24, 28);
            visuals.panel_fill = egui::Color32::from_rgb(28, 28, 32);
            visuals.extreme_bg_color = egui::Color32::from_rgb(18, 18, 20);
            cc.egui_ctx.set_visuals(visuals);
            // Ctrl+− / Ctrl+= fold code, as in PhpStorm; egui would zoom.
            cc.egui_ctx
                .options_mut(|options| options.zoom_with_keyboard = false);
            Ok(Box::new(app::IdeApp::new(&cc.egui_ctx, initial)))
        }),
    )
}
