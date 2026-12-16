#!/usr/bin/env nu
# Packs every plugin in plugins/ into dist/plugins/<id>-<version>.a3dplugin and writes
# dist/plugins/index.json, the catalogue for the download site. `--base-url` is where the packages
# will be served from.

def main [--base-url: string = ""] {
    let root = $env.FILE_PWD | path dirname
    let out = $root | path join dist plugins
    mkdir $out
    let entries = ls ($root | path join plugins) | where type == dir | each {|dir|
        let manifest = open ($dir.name | path join plugin.json)
        let file = $"($manifest.id)-($manifest.version).a3dplugin"
        let package = $out | path join $file
        rm -f $package
        cargo run --quiet --locked -p audio3ditor-core --example pack_plugin -- $dir.name $package
        {
            id: $manifest.id
            name: $manifest.name
            version: $manifest.version
            author: ($manifest.author? | default "")
            description: ($manifest.description? | default "")
            engine: $manifest.engine.type
            file: $file
            url: (if $base_url == "" { $file } else { $"($base_url | str trim --right --char '/')/($file)" })
            size: (ls $package | get 0.size | into int)
            sha256: (open --raw $package | hash sha256)
        }
    }
    { format: 1, plugins: $entries } | to json --indent 2 | save --force ($out | path join index.json)
    print $"Wrote ($entries | length) plugins and index.json to ($out)"
}
