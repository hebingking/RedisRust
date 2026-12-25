// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--match-worker")) {
        std::process::exit(redisrust_lib::run_match_worker());
    }
    redisrust_lib::run()
}
