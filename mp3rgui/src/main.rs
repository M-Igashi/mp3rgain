#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[macro_use]
extern crate tr;

mod app;
mod fonts;
mod i18n;
mod panic_hook;
mod startup;
mod ui;
mod worker;

use app::Mp3rgainApp;

/// eframe's app id: it names the settings directory, which `panic.log` shares.
const APP_NAME: &str = "mp3rgain";

fn main() {
    panic_hook::install();

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1100.0, 700.0])
            .with_min_inner_size([700.0, 500.0])
            .with_drag_and_drop(true),
        renderer: startup::renderer(),
        #[cfg(target_os = "linux")]
        event_loop_builder: startup::x11::event_loop_hook(),
        ..Default::default()
    };

    if let Err(e) = eframe::run_native(
        APP_NAME,
        options,
        Box::new(|cc| {
            #[cfg(target_os = "linux")]
            startup::x11::started();
            Ok(Box::new(Mp3rgainApp::new(cc)))
        }),
    ) {
        #[cfg(target_os = "linux")]
        startup::x11::retry_on_wayland();
        let msg = startup::startup_error_message(startup::classify(&e), &e.to_string());
        eprintln!("{msg}");
        rfd::MessageDialog::new()
            .set_title("mp3rgain Error")
            .set_description(&msg)
            .set_level(rfd::MessageLevel::Error)
            .show();
    }
}
