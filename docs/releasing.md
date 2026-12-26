# Releasing

1. Bump `VERSION` and `[workspace.package] version` in `Cargo.toml` together, run `cargo check` to update `Cargo.lock`, and merge to `master`.
2. Push a tag `v<VERSION>` (for example `git tag v0.1.0 && git push origin v0.1.0`).
3. `.github/workflows/release.yml` checks the tag against `VERSION`, packages the app with `scripts/package-app.nu` (which includes the list of third-party licences from `scripts/licenses.nu`; see [Development](development.md#third-party-licences)), creates the GitHub release with the ZIP, DMG and `update.json`, and then, when enabled, updates the Homebrew tap.

## Signing and notarisation

Without these secrets the release is signed ad hoc, and Gatekeeper refuses to open it until the quarantine flag is removed (`xattr -dr com.apple.quarantine /Applications/Audio3ditor.app`). For a build that opens normally, add these repository secrets:

| Secret                      | Value                                                                              |
| --------------------------- | ---------------------------------------------------------------------------------- |
| `DEVELOPER_ID_P12`          | Base64 of a `.p12` with the Developer ID Application certificate and its key       |
| `DEVELOPER_ID_P12_PASSWORD` | Its password                                                                        |
| `DEVELOPER_ID_IDENTITY`     | The identity name, e.g. `Developer ID Application: Name (TEAMID)`                  |
| `NOTARY_KEY`                | The contents of an App Store Connect API key (`.p8`)                               |
| `NOTARY_KEY_ID`             | That key's ID                                                                       |
| `NOTARY_ISSUER`             | Its issuer ID                                                                       |

The job imports the certificate into a temporary keychain and always deletes it at the end.

To try a signed build locally: `just package-release "Developer ID Application: …"` with `NOTARY_KEY_PATH`, `NOTARY_KEY_ID` and `NOTARY_ISSUER` set.

## Homebrew

`packaging/homebrew/Casks/audio3ditor.rb` is the cask template for the [`KustomApe/homebrew-tap`](https://github.com/KustomApe/homebrew-tap) repository; edit it here, not in the tap. It leaves out `version` and `sha256`, which `scripts/homebrew-tap.nu` fills in from the release's `update.json` before committing `Casks/audio3ditor.rb` to the tap. The script leaves the tap alone when the tag is no longer the latest release, so re-running an old job never brings back an older cask. `just cask-preview` prints the cask for the build in `dist/`.

To enable it:

1. Create the public repository `KustomApe/homebrew-tap` (Homebrew finds it as `KustomApe/tap`).
2. Create a fine-grained token with **Contents: read and write** on that repository only, and store it as the secret `HOMEBREW_TAP_TOKEN` in this repository.
3. Set the repository variable `HOMEBREW_TAP` to `true`.

Users then install with `brew install --cask KustomApe/tap/audio3ditor` and update with `brew upgrade --cask audio3ditor`. The release assets must be downloadable without credentials, so this repository must be public.
