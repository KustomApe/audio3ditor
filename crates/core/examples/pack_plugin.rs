//! Checks a plugin folder and writes its `.a3dplugin` package:
//! `cargo run -p audio3ditor-core --example pack_plugin -- <folder> <package>`.

use std::path::PathBuf;

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args_os().skip(1).map(PathBuf::from);
    let (Some(dir), Some(out)) = (args.next(), args.next()) else {
        anyhow::bail!("usage: pack_plugin <plugin folder> <package.a3dplugin>");
    };
    let manifest = audio3ditor_core::plugins::pack(&dir, &out)?;
    println!("{} {} -> {}", manifest.id, manifest.version, out.display());
    Ok(())
}
