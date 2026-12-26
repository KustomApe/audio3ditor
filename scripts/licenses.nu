#!/usr/bin/env nu
# Lists the licence of every crate built into the app, with its text, in an HTML page that
# scripts/bundle.nu puts in Audio3ditor.app. Fails when a crate's licence is missing from
# `accepted` in about.toml. Needs cargo-about (`cargo install --locked cargo-about@0.9.3 --features cli`).
#   ./scripts/licenses.nu [--out target/ThirdPartyLicenses.html]

const ROOT = path self ..

def main [
    --out: string = "target/ThirdPartyLicenses.html"   # Where the page goes, relative to the repository
] {
    cd $ROOT
    if (which cargo-about | is-empty) {
        error make {msg: "cargo-about is missing: cargo install --locked cargo-about@0.9.3 --features cli"}
    }
    # Every target's crates must be at hand for cargo-about's metadata, even though only the app's
    # target is listed; then the listing reads licence files without going online.
    ^cargo fetch --locked
    mkdir ($out | path dirname)
    ^cargo about generate --locked --offline --fail packaging/licenses.hbs --output-file $out
    print $"Wrote ($out)"
}
