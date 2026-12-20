//! AI Downloader: the parts shared by the window, the command line and the MCP server.
pub mod apps;
pub mod autostart;
pub mod engine;
pub mod mcp;
pub mod sources;
pub mod store;
pub mod updates;

pub fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("start runtime")
}

/// Sizes in decimal units, as websites show them.
pub fn human_size(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= 1e11 {
        format!("{:.0} GB", b / 1e9)
    } else if b >= 1e9 {
        format!("{:.1} GB", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.0} MB", b / 1e6)
    } else {
        format!("{} KB", if bytes == 0 { 0 } else { (bytes / 1000).max(1) })
    }
}

pub fn human_time(seconds: f64) -> String {
    let m = (seconds / 60.0).round() as u64;
    if m >= 1440 {
        format!("{} d {} h", m / 1440, m % 1440 / 60)
    } else if m >= 60 {
        format!("{} h {} min", m / 60, m % 60)
    } else {
        format!("{} min", m.max(1))
    }
}
