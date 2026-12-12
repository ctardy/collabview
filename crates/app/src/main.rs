//! Binaire `collabview-app` : voir [`collabview_app::run`].

// Pas de console sous Windows dans le binaire publié.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![forbid(unsafe_code)]

fn main() -> std::process::ExitCode {
    collabview_app::run()
}
