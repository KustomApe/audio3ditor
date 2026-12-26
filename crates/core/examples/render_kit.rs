//! Renders every pad of a drum kit plugin folder to one-shot WAV files, at a soft, medium and hard
//! hit, for use in other samplers:
//! `cargo run --release -p audio3ditor-core --example render_kit -- <plugin folder> <output folder>`.

use std::path::PathBuf;

use anyhow::Context;
use audio3ditor_core::export::{ExportOptions, FileType, SampleFormat, export_kit_samples};
use audio3ditor_core::plugins;

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args_os().skip(1).map(PathBuf::from);
    let (Some(dir), Some(out)) = (args.next(), args.next()) else {
        anyhow::bail!("usage: render_kit <plugin folder> <output folder>");
    };
    let installed = plugins::read_installed(&dir)?;
    let kit = plugins::instantiate(&installed)?;
    std::fs::create_dir_all(&out).with_context(|| format!("creating {}", out.display()))?;
    let options = ExportOptions {
        sample_rate: 48000,
        file_type: FileType::Wav,
        format: SampleFormat::Int24,
        start: 0.0,
        end: 0.0,
        tail: 0.0,
        normalize: None,
        dither: true,
        mp3_kbps: 192,
    };
    let files = export_kit_samples(&kit, &out, &options, |_| {})?;
    println!("{}: {} files -> {}", kit.name, files.len(), out.display());
    Ok(())
}
