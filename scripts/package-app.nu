#!/usr/bin/env nu
# Signs Audio3ditor.app and writes the release files to dist/:
#   Audio3ditor-macos-arm64.zip   what the Homebrew cask installs
#   Audio3ditor-macos-arm64.dmg   for downloading by hand
#   update.json                   version and the ZIP's SHA-256, read by scripts/homebrew-tap.nu
#
#   ./scripts/package-app.nu                                   ad-hoc signature, for local testing
#   ./scripts/package-app.nu --identity "Developer ID Application: …" --notarize
#
# Notarising needs NOTARY_KEY_PATH (an App Store Connect API key .p8), NOTARY_KEY_ID and NOTARY_ISSUER.

const ROOT = path self ..
const APP_NAME = "Audio3ditor"
const ASSET = "Audio3ditor-macos-arm64"

def cargo-version []: nothing -> string {
    open Cargo.toml | get workspace.package.version
}

def notarize [file: string] {
    for var in [NOTARY_KEY_PATH NOTARY_KEY_ID NOTARY_ISSUER] {
        if $var not-in $env { error make {msg: $"($var) is required to notarise"} }
    }
    ^xcrun notarytool submit $file --key $env.NOTARY_KEY_PATH --key-id $env.NOTARY_KEY_ID --issuer $env.NOTARY_ISSUER --wait
}

def main [
    --identity: string = "-"   # codesign identity; "-" signs ad hoc
    --notarize                 # Notarise and staple the app and the DMG
    --skip-build               # Package target/bundle/Audio3ditor.app as it is
    --repo: string = "KustomApe/audio3ditor"
] {
    cd $ROOT
    let version = open VERSION | str trim
    if $version != (cargo-version) {
        error make {msg: $"VERSION is ($version) but Cargo.toml says (cargo-version); keep them equal"}
    }
    if $notarize and $identity == "-" {
        error make {msg: "notarising needs a Developer ID identity"}
    }
    if not $skip_build { ^./scripts/bundle.nu }
    let app = $"target/bundle/($APP_NAME).app"
    let sign = if $identity == "-" { [] } else { [--options runtime --timestamp] }
    ^codesign --force --sign $identity ...$sign --entitlements packaging/Entitlements.plist $app
    ^codesign --verify --strict --verbose=2 $app

    rm -rf dist
    mkdir dist
    let zip = $"dist/($ASSET).zip"
    if $notarize {
        ^ditto -c -k --keepParent $app $zip
        notarize $zip
        ^xcrun stapler staple $app
        rm $zip
    }
    ^ditto -c -k --keepParent $app $zip

    let staging = mktemp --directory
    ^ditto $app ($staging | path join $"($APP_NAME).app")
    ^ln -s /Applications ($staging | path join Applications)
    let dmg = $"dist/($ASSET).dmg"
    ^hdiutil create -volname $APP_NAME -srcfolder $staging -ov -format UDZO $dmg
    rm -rf $staging
    if $identity != "-" {
        ^codesign --force --sign $identity --timestamp $dmg
    }
    if $notarize {
        notarize $dmg
        ^xcrun stapler staple $dmg
    }

    let sha256 = open --raw $zip | hash sha256
    {
        version: $version
        sha256: $sha256
        url: $"https://github.com/($repo)/releases/download/v($version)/($ASSET).zip"
        notarized: $notarize
    } | to json | save --force dist/update.json
    print $"Packaged ($APP_NAME) ($version) into dist/ \(sha256 ($sha256)\)"
}
