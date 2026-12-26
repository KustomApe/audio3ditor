set positional-arguments

[private]
default:
    @just --list

# Run the app from source
run *args:
    cargo run --release -- "$@"

# Formatting, Clippy and tests, as CI runs them
check:
    cargo fmt --all --check
    cargo clippy --workspace --all-targets --locked -- -D warnings
    cargo test --workspace --locked

# Pack plugins/ into dist/plugins with an index.json for the download site (scripts/pack-plugins.nu)
pack-plugins base_url="":
    ./scripts/pack-plugins.nu --base-url "$1"

# Render every drum kit in plugins/ to one-shot WAV samples in dist/samples (scripts/render-kits.nu)
render-kits:
    ./scripts/render-kits.nu

# List the licences of the crates in the app in target/ThirdPartyLicenses.html (scripts/licenses.nu)
licenses:
    ./scripts/licenses.nu

# Build target/bundle/Audio3ditor.app (scripts/bundle.nu)
bundle:
    ./scripts/bundle.nu

# Sign ad hoc and write the ZIP, DMG and update.json to dist (scripts/package-app.nu)
package:
    ./scripts/package-app.nu

# Sign with a Developer ID, notarise and package (needs the NOTARY_* variables)
package-release identity:
    ./scripts/package-app.nu --identity "$1" --notarize

# Write the cask for release `tag` of `repo` into the Homebrew tap (scripts/homebrew-tap.nu)
homebrew-tap repo tag:
    ./scripts/homebrew-tap.nu "$1" "$2"

# Print the cask for the build in dist
cask-preview:
    ./scripts/homebrew-tap.nu --local dist/update.json

# Copy the bundle into /Applications
install: bundle
    rm -rf /Applications/Audio3ditor.app
    ditto target/bundle/Audio3ditor.app /Applications/Audio3ditor.app
