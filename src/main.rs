#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod analyzer;
mod app;
mod audio;
mod config;
mod converter;
mod discord_rpc;
mod dnd;
mod downloader;
mod glass;
mod inline_rename;
mod liquid_glass_gl;
mod metadata_lookup;
mod modals;
mod rename;
mod sf_fonts;
mod sf_svg;
mod smtc;
mod tags;
mod theme;
mod tray;
mod visualizers;
mod waveform;

use app::OpenSoundApp;
use eframe::egui;
use std::io::Write;

fn install_crash_panic_hook() {
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let dir = config::app_data_dir();
        let _ = std::fs::create_dir_all(&dir);
        let log_path = dir.join("crash.log");
        let ts = chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f");
        let thread_name = std::thread::current()
            .name()
            .unwrap_or("unnamed")
            .to_string();
        let loc = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "<unknown>".to_string());
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "<non-string panic payload>".to_string()
        };
        let bt = std::backtrace::Backtrace::force_capture();
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
        {
            let _ = writeln!(
                f,
                "=== OpenSound Panic [{ts}] thread='{thread_name}' at {loc} ===\n{payload}\nBacktrace:\n{bt}\n"
            );
        }
        prev_hook(info);
    }));
}

fn main() -> eframe::Result<()> {
    install_crash_panic_hook();

    let initial_path = std::env::args().nth(1).map(std::path::PathBuf::from);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("OpenSound")
            .with_decorations(false)
            // Solid opaque swapchain per OpenExplorer STYLE.md (zero Wallpaper Engine flicker,
            // crisp Win11 DWMWCP_ROUND corners, and single-pass GPU GLSL Liquid Glass).
            .with_transparent(false)
            .with_drag_and_drop(true)
            .with_visible(false)
            .with_inner_size([1240.0, 780.0])
            .with_min_inner_size([420.0, 360.0]),
        vsync: true,
        ..Default::default()
    };

    eframe::run_native(
        "OpenSound",
        options,
        Box::new(move |cc| Ok(Box::new(OpenSoundApp::new(cc, initial_path)))),
    )
}
