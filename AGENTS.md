# Audio3ditor

- Build and test with `cargo` (or `just check`); CI runs `cargo fmt --check`, `clippy -D warnings` and the tests.
- Write shell logic in Nushell (`scripts/*.nu`). Keep the bundle ID `com.ask35.audio3ditor`.
- Put the project model in types, signal processing in dsp, editing and file I/O in core, cpal in audio, egui in ui. See [Architecture](docs/development.md#architecture).
- Edits change `Session::project` directly; undo steps come from `Session::commit`, so don't add manual checkpoints.
- Keep `VERSION` and the workspace version in `Cargo.toml` equal.
- Follow Conventional Commits. Stage explicit paths.
- Publishing, tagging and changes to repository settings require the owner's explicit authorisation. See [Releasing](docs/releasing.md).
