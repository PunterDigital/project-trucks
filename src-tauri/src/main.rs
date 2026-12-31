// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // Started by the app itself to copy the game plugin with administrator rights: no window.
    if let Some(code) = projecttrucks_lib::elevation::helper_main(std::env::args_os()) {
        std::process::exit(code);
    }
    projecttrucks_lib::run()
}
