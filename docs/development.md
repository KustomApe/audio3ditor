# Development

Building needs an Apple silicon Mac, Rust (the toolchain in `rust-toolchain.toml`), and for bundling [Nushell](https://www.nushell.sh), `rsvg-convert` (`brew install nushell librsvg`) and [cargo-about](https://github.com/EmbarkStudios/cargo-about) (`cargo install --locked cargo-about@0.9.3 --features cli`). [`just`](https://github.com/casey/just) runs the recipes in the `justfile`; each recipe is a plain command you can also run by hand.

```sh
cargo run --release           # or: just run [project.a3d]
just check                    # cargo fmt --check, clippy -D warnings, tests
just bundle                   # target/bundle/Audio3ditor.app
just licenses                 # target/ThirdPartyLicenses.html, which the bundle includes
just package                  # ad-hoc signed ZIP, DMG and update.json in dist/
just install                  # copy the bundle to /Applications
```

## Architecture

| Location       | What belongs here                                                                                     | Workspace dependencies |
| -------------- | ----------------------------------------------------------------------------------------------------- | ---------------------- |
| `crates/types` | The project model: tracks, clips, notes, synth, plugin and effect settings, sources                  | None                   |
| `crates/dsp`   | The mixing engine shared by playback and export: clip playback, synth, drum and guitar voices, effects, sends and buses, peak and loudness meters | types                  |
| `crates/core`  | Editing operations, undo history (`Session`), audio/MIDI import, MIDI export, WAV/AIFF export and stems with peak or loudness normalisation, mixing and mastering presets, project files, plugin install and the download catalogue, demo song | types, dsp             |
| `crates/audio` | CoreAudio output and input through cpal, MIDI input through midir: the realtime callback, transport, recording and monitoring | types, dsp             |
| `crates/ui`    | The egui window: transport, timeline, piano roll, clip editor, mixer, dialogs                         | all of the above       |
| `src/`         | The binary: command-line handling and `audio3ditor_ui::run`                                           | ui                     |

Timeline positions are in beats so clips stay on the grid when the tempo changes; audio offsets, lengths and fades are in seconds. Sources are immutable and shared through `Arc`, so cloning a project is cheap: undo keeps whole snapshots, and the UI publishes a snapshot to the audio thread every frame through `ArcSwap`, keeping the last few alive so the audio thread never frees one.

Edits change `Session::project` directly. At the end of each frame, when no pointer button is held and no text field has focus, the UI calls `Session::commit`, which records whatever changed as one undo step, so a whole drag or knob turn undoes at once.

The synth is stateless per sample (each voice is a function of the time since its note began), so playback can start anywhere and export renders exactly what playback plays. Filters, delays and reverbs keep their state per track in the engine and are reset when playback starts.

Instrument plugins are data packages that drive the engine modules in dsp; see [Plugins](plugins.md).

Put pure logic in types, dsp or core with unit tests; keep egui out of them, and keep cpal and midir in audio.

## Packaging

`scripts/bundle.nu` builds `--target aarch64-apple-darwin`, stamps `VERSION` and the commit count into `packaging/Info.plist`, and renders `packaging/icon.svg` into an `.icns`. `scripts/package-app.nu` signs the bundle (ad hoc by default, or with `--identity`, adding the hardened runtime and `packaging/Entitlements.plist`, which allows microphone input), optionally notarises and staples it, and writes `dist/Audio3ditor-macos-arm64.zip`, `.dmg` and `update.json`. `VERSION` and the workspace version in `Cargo.toml` must match; the script checks.

## Third-party licences

The app bundle carries `ThirdPartyLicenses.html`, which lists the licence of every crate built into the app with its text; **Help ▸ Third-Party Licenses…** opens it. `scripts/licenses.nu` makes it with cargo-about from `about.toml` and the template `packaging/licenses.hbs`, and `scripts/bundle.nu` runs it, so CI and releases always ship a current list. When a new dependency's licence isn't in `accepted` in `about.toml`, the listing fails: check that the app can ship under that licence (MIT itself, and no copyleft beyond MPL-2.0's per-file terms) before adding it.
