//! Audio3ditor: an audio editor and DAW for macOS.

use std::path::PathBuf;

fn main() -> eframe::Result {
    let mut args = std::env::args_os().skip(1);
    if let Some(arg) = args.next() {
        if arg == "--version" || arg == "-V" {
            println!("{} {}", audio3ditor_ui::NAME, env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        // Finder passes `-psn_…` to apps it launches on older macOS versions.
        if !arg.to_string_lossy().starts_with("-psn") {
            return audio3ditor_ui::run(Some(PathBuf::from(arg)));
        }
    }
    audio3ditor_ui::run(None)
}
