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

1. On a branch, run `scripts/set-version.sh`. It shows the current version, asks for the new
   one (or takes it as an argument: `scripts/set-version.sh 1.2.0`), and sets it everywhere
   it's written:
   - `Cargo.toml` (`[workspace.package] version`)
   - the `mpp-core` dependency in `crates/mpp-cli/Cargo.toml` and `crates/mpp-gui/Cargo.toml`
   - `crates/mpp-gui/tauri.conf.json` (`version`)
   - `Cargo.lock`, through `cargo update --workspace`

   Commit the five files and merge them.
2. Tag `main` and push the tag: `git tag v1.2.0 && git push origin v1.2.0`. The workflow
   stops if the tag doesn't match the version in `Cargo.toml`, `tauri.conf.json` and
   `Cargo.lock`.
3. When the workflow finishes, open the draft under **Releases** (it already holds every
   file), check it, write the notes and publish it: **Edit → Publish release**. Don't make a
   new release from the tag on the website: it would be a second, empty one. The app's update
   check sees only published releases.

## Latest build

After every change to `main` passes CI, the same workflow builds everything again, signed, and
replaces the **Latest build** pre-release with it: a development build to try before tagging.
It's versioned toward the next release (for example `0.1.2-dev.15`, 15 being the workflow
run), so the app shows which build it is, and the update check calls the next release newer.
The update check never offers a pre-release.

A commit with a version tag isn't built twice: a latest build of it stops at the start, and a
release cancels a latest build of the same commit that's already running. Tagging soon after
merging therefore doesn't compete for Macs.

## When a job gets no runner

GitHub's hosted Macs are sometimes all busy, and a job fails without starting: "The job was
not acquired by Runner". The **Retry release** workflow then runs the failed jobs again, up to
three attempts in all, and the third uses an Intel Mac, which comes from a separate pool and builds
the same app. A job that ran and failed, such as a build error, isn't retried. After three
attempts, **Re-run failed jobs** on the run starts more by hand, still on an Intel Mac.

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
