# Releasing

The `Release` workflow (`.github/workflows/release.yml`) builds everything for macOS, Windows
and Linux and puts it in one **draft** GitHub release, for a maintainer to check and publish:

| System | The app | The `mpp` command |
|---|---|---|
| macOS (Apple silicon and Intel in one) | `.dmg` | `mpp-macos.zip` |
| Windows | `.msi`, setup `.exe` | `mpp-windows-x64.zip` |
| Linux | `.deb`, `.rpm`, `.AppImage` | `mpp-linux-x64.tar.gz` |

With `SHA256SUMS.txt`, a checksum for every file.

## Making a release

1. Set the version in `Cargo.toml` (`[workspace.package] version`) and
   `crates/mpp-gui/tauri.conf.json` (`version`), and merge that.
2. Tag `main` and push the tag: `git tag v1.2.0 && git push origin v1.2.0`. The workflow
   stops if the tag doesn't match both versions from step 1.
3. When the workflow finishes, check the draft release, write the notes and publish it. The
   app's update check sees only published releases.

**Actions → Release → Run workflow** builds everything without a release, keeping the files
with the run.

## Signing

macOS builds are signed with a Developer ID certificate and notarized by Apple; Windows builds
with a code-signing certificate. The keys are secrets in the repository's `release`
environment, which only version tags and `main` can use; pull requests never reach them.
Without them the workflow still builds, unsigned.

| Secret | What it is |
|---|---|
| `DEVELOPER_ID_CERTIFICATE_P12`, `DEVELOPER_ID_CERTIFICATE_PASSWORD` | The Developer ID Application certificate (`.p12`, as base64) and its password |
| `APPLE_TEAM_ID` | The Apple team that signs |
| `ASC_KEY_P8`, `ASC_KEY_ID`, `ASC_ISSUER_ID` | An App Store Connect API key, for notarizing |
| `WINDOWS_CERTIFICATE`, `WINDOWS_CERTIFICATE_PASSWORD` | Optional: a Windows code-signing certificate (`.pfx`, as base64) |

## Building installers locally

```sh
cargo install tauri-cli --version "^2" --locked
cd crates/mpp-gui && cargo tauri build      # this system's installers, in target/release/bundle/
```

Local builds are unsigned unless Tauri is given a signing identity and notarization key in the
environment (`APPLE_SIGNING_IDENTITY`; `APPLE_API_KEY`, `APPLE_API_ISSUER`,
`APPLE_API_KEY_PATH`).
