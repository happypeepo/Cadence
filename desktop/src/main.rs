// No console window on Windows in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() -> Result<(), cpui::Error> {
    cadence_desktop_lib::run()
}
