#!/usr/bin/env nu
# Renders every drum kit in plugins/ to one-shot WAV files in dist/samples/<kit>/, one per pad at a
# soft, medium and hard hit, for use in other DAWs and samplers.

def main [] {
    let root = $env.FILE_PWD | path dirname
    let out = $root | path join dist samples
    cargo build --quiet --release --locked -p audio3ditor-core --example render_kit
    let kits = ls ($root | path join plugins) | where type == dir | where {|dir|
        (open ($dir.name | path join plugin.json)).engine.type == "drums"
    }
    for dir in $kits {
        let target = $out | path join ($dir.name | path basename)
        rm -rf $target
        cargo run --quiet --release --locked -p audio3ditor-core --example render_kit -- $dir.name $target
    }
    print $"Rendered ($kits | length) kits to ($out)"
}
