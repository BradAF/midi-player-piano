# From a change to a release

The steps, in order, for checking a change, merging it and releasing it. Each step says what
it catches. For the signing keys and how releases are built, see [RELEASING.md](RELEASING.md).

## 1. Check it on your Mac

In Terminal, in the project folder. These are the checks GitHub runs (`.github/workflows/ci.yml`),
so if they pass here, the pull request should pass too:

```sh
cargo fmt --all --check                               # formatting (cargo fmt fixes it)
cargo clippy --workspace --all-targets -- -D warnings # lints: likely mistakes and clumsy code
cargo test --workspace                                # every test
cargo deny check                                      # dependencies: licences and security advisories
```

- **`cargo deny`** needs installing once: `cargo install cargo-deny --locked`.
- **Timing tests:** a few tests time the player. On your Mac they allow a few milliseconds;
  on GitHub (which sets `CI`) more, because its shared machines wake threads late. A test
  that only fails on GitHub, by a few milliseconds, is the machine; one that loses, repeats or
  reorders notes is a bug.

## 2. Try the app

```sh
cargo run -p mpp-gui                                  # the app straight away, nothing installed
```

Or the installer, as people will get it:

```sh
cd crates/mpp-gui && cargo tauri build --bundles dmg  # builds the .dmg and opens it
```

Drag the app to Applications (quit the running copy first). The .dmg is in
`target/release/bundle/dmg/`. `cargo tauri` needs installing once:
`cargo install tauri-cli --version "^2" --locked`.

**What to try**, for whatever the change touched, and these each time:
- a song plays to the keyboard, and to the built-in synth;
- play/pause, next and previous, in the window and with the media keys;
- switching mode mid-song carries on from the same beat;
- the keyboard switched off and on again is picked up.

## 3. Branch, pull request, merge

```sh
git switch -c short-description-of-the-change
git add -A
git commit -m "What changed and why"
git push -u origin HEAD
```

GitHub prints a link to open a pull request; open it. CI runs on it (macOS, Windows, Linux,
the oldest supported Rust, dependencies). When it's green, **Merge**, then locally:

```sh
git switch main && git pull
git branch -d short-description-of-the-change
```

## 4. Release

1. **The version.** Set it in `Cargo.toml` (`[workspace.package] version`) and
   `crates/mpp-gui/tauri.conf.json` (`version`), the same in both, and merge that like any
   change. (The first release is 0.1.0, already set.)
2. **The signing keys,** once (and again each year for the certificate): run Legacy MIDI's
   `scripts/set-signing-secrets.sh` ([RELEASING.md](RELEASING.md#the-secrets)).
3. **Optionally, a trial build first:** Actions → Release → Run workflow (branch `main`). It
   builds and signs everything and keeps the files with the run, without a release. Check the
   macOS jobs' logs for "Signing with identity" and the notarization result.
4. **Tag it:**
   ```sh
   git switch main && git pull
   git tag v0.1.0
   git push origin v0.1.0
   ```
5. **Publish it.** The workflow makes a **draft** release. Under Releases, open it, check the
   files are all there (install the .dmg if you can), write the notes, and **Publish**. Until
   then nobody sees it, and the app's update check ignores it.

## 5. Test the update check

The app offers an update only when the published release is newer than itself, so the
release just published won't announce itself. Either:

- **A build that's older** (quickest): set the version to `0.0.9` in `Cargo.toml` and
  `crates/mpp-gui/tauri.conf.json`, build the installer (step 2), install it, and click
  **Check for updates** in About. It should offer the published release and open its page.
  Then put the version back: `git checkout -- Cargo.toml Cargo.lock crates/mpp-gui/tauri.conf.json`.
- **Or the next release:** keep the release installed, and when the next one is published, it
  should offer it.

## When GitHub's checks fail without a change of yours

**"Dependencies (licences, advisories)"** checks the dependencies against
[RustSec](https://rustsec.org), a database of security problems found in Rust libraries, which
gains new entries every week. A library that was fine yesterday can have an advisory today, and
`deny.toml` treats any unfixed security advisory as a failure, so the check turns red on the
next push even though nothing changed here. That's the point: it says a library needs
updating. Usually:

```sh
cargo update -p <the library it names>   # the advisory says which version fixes it
cargo deny check && cargo test --workspace
```

and commit `Cargo.lock`. If no fixed version exists yet and the problem can't reach this app,
the advisory can be accepted in `deny.toml`'s `ignore` list, with the reason and the date (as
the two `quick-xml` ones are). Dependabot's Monday pull request often brings the fix as well.

**A timing test failing on macOS or Windows by a few milliseconds:** see step 1.
