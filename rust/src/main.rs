#![cfg_attr(not(feature = "cli"), windows_subsystem = "windows")]

mod admin;
mod cli;
mod client;
mod config;
mod crypto;
mod netcheck;
mod ui;
mod ws;

fn main() {
    if std::env::args().any(|a| a == "--cli") {
        cli::run();
        return;
    }
    ui::run();
}
