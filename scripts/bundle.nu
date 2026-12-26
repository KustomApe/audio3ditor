#!/usr/bin/env nu
# Builds the release binary and wraps it in Audio3ditor.app.
#   ./scripts/bundle.nu [--out target/bundle] [--build 1]

const ROOT = path self ..

def main [
    --out: string = "target/bundle"   # Where Audio3ditor.app goes, relative to the repository
    --build: string = ""              # CFBundleVersion; defaults to the commit count
    --skip-cargo                      # Use the binary already in target/aarch64-apple-darwin/release
] {
    cd $ROOT
    let version = open VERSION | str trim
    let build = if $build != "" { $build } else {
        let count = do { ^git rev-list --count HEAD } | complete
        if $count.exit_code == 0 { $count.stdout | str trim } else { "1" }
    }
    if not $skip_cargo {
        ^cargo build --release --locked --target aarch64-apple-darwin
    }
    ^./scripts/licenses.nu --out target/ThirdPartyLicenses.html
    let app = $out | path join Audio3ditor.app
    rm -rf $app
    mkdir ($app | path join Contents/MacOS) ($app | path join Contents/Resources)
    cp target/aarch64-apple-darwin/release/audio3ditor ($app | path join Contents/MacOS/audio3ditor)
    open --raw packaging/Info.plist
    | str replace --all "@version@" $version
    | str replace --all "@build@" $build
    | save --force ($app | path join Contents/Info.plist)
    make-icns ($app | path join Contents/Resources/audio3ditor.icns)
    cp target/ThirdPartyLicenses.html ($app | path join Contents/Resources/ThirdPartyLicenses.html)
    print $"Built ($app) \(($version), build ($build)\)"
}

# Renders packaging/icon.svg into an .icns with rsvg-convert and iconutil.
def make-icns [dest: string] {
    let iconset = mktemp --directory --suffix .iconset
    for size in [16 32 128 256 512] {
        ^rsvg-convert -w $size -h $size packaging/icon.svg -o ($iconset | path join $"icon_($size)x($size).png")
        let double = $size * 2
        ^rsvg-convert -w $double -h $double packaging/icon.svg -o ($iconset | path join $"icon_($size)x($size)@2x.png")
    }
    ^iconutil --convert icns --output $dest $iconset
    rm -rf $iconset
}
