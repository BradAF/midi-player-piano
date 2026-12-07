# Releasing

The `Release` workflow (`.github/workflows/release.yml`) builds everything for macOS, Windows
and Linux and puts it in one **draft** GitHub release:

| System | The app | The `mpp` command | Signed with |
|---|---|---|---|
| macOS (Apple silicon and Intel in one) | `.dmg` | `mpp-macos.zip` | Developer ID certificate, then notarized by Apple |
| Windows | `.msi`, setup `.exe` | `mpp-windows-x64.zip` | A code-signing certificate |
| Linux | `.deb`, `.rpm`, `.AppImage` | `mpp-linux-x64.tar.gz` | Not signed (the usual for these) |

**Also in each release:**
- **Checksums:** `SHA256SUMS.txt` lists a checksum for every file, so downloads can be checked
  with `sha256sum -c SHA256SUMS.txt` (macOS: `shasum -a 256 -c`).
- **Inside each `mpp` archive:** the program, the README and the licence.
- **Linux builds:** made on Ubuntu 22.04, so they also run on older distributions.

## Making a release

1. Set the version in `Cargo.toml` (`[workspace.package] version`) and
   `crates/mpp-gui/tauri.conf.json` (`version`).
2. Tag and push: `git tag v0.2.0 && git push origin v0.2.0`.
3. When the workflow finishes, open the draft release, check the files (install one on each
   system if you can), write the notes, and publish.

**Where the app looks for updates:** `DEFAULT_URL` in `crates/mpp-core/src/updates.rs`, GitHub's
"latest release" for this repository. It skips drafts and pre-releases, so people are only
told about published versions. `[updates] url` in the settings file overrides it.

**Actions → Release → Run workflow** builds everything without a release. The files are kept
with the run, under Artifacts. Running the workflow again for the same tag reuses its draft
and replaces the files.

## Keeping the keys safe

- **Where they live:** the keys are only in the repository's **`release` environment**
  (Settings → Environments → New environment → `release`). They're never in the code.
- **Who can start it:** the workflow runs only for a pushed `v*` tag or when started by hand.
  It never runs for pull requests, so code from a fork can't reach the keys. `CI` (which does
  run pull requests) uses no secrets.
- **Who can let it run:** in the environment's settings:
  - add **Required reviewers** (the maintainers), so each run waits for one of them to approve;
  - under **Deployment branches and tags**, allow only tags matching `v*`.
- **Pinned actions:** the third-party actions in the workflow are pinned to exact commits,
  because the job can see the keys. To update one, change the commit and its `# v…` comment
  together.
- **Without keys:** the workflow still builds, unsigned, with a warning. Unsigned apps work but
  show a warning when first opened: on macOS, right-click → Open; on Windows, More info → Run
  anyway.

## The secrets

The same keys sign the app and the `mpp` command.

### macOS

**What you need:** an Apple Developer Program membership.

Steps:
1. In Xcode or at developer.apple.com, create a **Developer ID Application** certificate.
2. Export it from Keychain Access as a `.p12` file, with a password.
3. Turn the file into one line of base64 text: `base64 -i cert.p12 | pbcopy`.

| Secret | What it is |
|---|---|
| `APPLE_CERTIFICATE` | The `.p12` as base64 (step 3) |
| `APPLE_CERTIFICATE_PASSWORD` | The `.p12`'s password |
| `APPLE_SIGNING_IDENTITY` | The certificate's name, e.g. `Developer ID Application: Your Name (TEAMID)` |
| `APPLE_ID` | The Apple ID email that notarizes |
| `APPLE_PASSWORD` | An **app-specific password** for that Apple ID (appleid.apple.com → Sign-In and Security) |
| `APPLE_TEAM_ID` | The 10-character team ID |

**With these:**
- **The app:** Tauri signs it, sends it to Apple to notarize and staples the ticket.
- **`mpp`:** the workflow signs it the same way (hardened runtime, timestamped) and has it
  notarized. A bare program can't carry the ticket, so macOS checks the notarization online
  the first time it runs.

Notarized programs open without the warning.

### Windows

**What you need:** a code-signing certificate as a `.pfx` file, from a certificate authority.
An OV certificate works; an EV certificate avoids SmartScreen's "unrecognised app" warning from
the start.

Turn the file into base64 text: `[Convert]::ToBase64String([IO.File]::ReadAllBytes("cert.pfx"))`.

| Secret | What it is |
|---|---|
| `WINDOWS_CERTIFICATE` | The `.pfx` as base64 |
| `WINDOWS_CERTIFICATE_PASSWORD` | Its password |

**What the workflow does with it:**
1. Imports the certificate into the build machine's store, for this run only.
2. Has Tauri sign the installers with it, timestamped (`tauri.conf.json`: `bundle.windows`).

**Certificates kept in hardware or cloud services** can't be exported as a `.pfx`; this includes
most EV certificates and Azure Trusted Signing. For those:
1. Set `bundle.windows.signCommand` in `tauri.conf.json` to the service's signing tool.
2. Put the tool's credentials in the same `release` environment.

## Building installers locally

```sh
cargo install tauri-cli --version "^2" --locked
cd crates/mpp-gui
cargo tauri build                 # this system's installers, in target/release/bundle/
```

On macOS, `cargo tauri build --target universal-apple-darwin` makes one app for both kinds of Mac.
It needs both targets installed first: `rustup target add aarch64-apple-darwin x86_64-apple-darwin`.
Local builds are unsigned unless the `APPLE_*` variables above are set in the shell.

## Dependency updates

**Dependabot** (`.github/dependabot.yml`) checks every Monday:
- **What it proposes:** one pull request for all compatible Rust updates (patch and minor),
  one per major update, and one for the GitHub Actions the workflows use (including the
  pinned commits here).
- **Testing:** CI tests them like any pull request, including the build with the minimum Rust
  (1.96).

**Dependabot merge** (`.github/workflows/dependabot-merge.yml`) merges patch and minor updates
by itself once CI passes. Major updates wait for a person. For this to work, in the
repository's settings:
1. General → **Allow auto-merge**.
2. Branches → protect `main` and **require the CI checks** ("Test (…)", "Minimum Rust (1.96)",
   "Dependencies (licences, advisories)") to pass.

Without the protection, GitHub's auto-merge has nothing to wait for and would merge at once,
before CI has run, so the workflow checks first and leaves the update for a person (a notice on
its run says so).

**`dtolnay/rust-toolchain` is ignored by Dependabot:** its tags are Rust versions (`@stable`,
`@1.96` for the minimum-Rust job), not versions of the action, so Dependabot would "update"
`@1.96` to the newest Rust and quietly change what the minimum-Rust check tests.

**An update needing a newer Rust** fails the minimum-Rust check and stays open. The policy is a
minimum about six months old: raise `rust-version` in `Cargo.toml` and the CI job together.
