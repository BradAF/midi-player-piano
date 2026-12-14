# Contributing

Bug reports, ideas and pull requests are welcome. For a bug, say what you ran, what you
expected and what happened; `mpp info song.mid` and `mpp ports` output help, and so does the
file if you can share it.

## Building and checking a change

With [Rust](https://rustup.rs) 1.96 or later (on Linux, also `sudo apt install libasound2-dev`
and Tauri's [prerequisites](https://tauri.app/start/prerequisites/) for the app):

```sh
cargo run -- play song.mid                            # the `mpp` command, without installing
cargo run -p mpp-gui                                  # the app, without installing
```

Before opening a pull request, run what CI runs:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check                                      # once: cargo install cargo-deny --locked
```

`cargo test` includes an end-to-end test through virtual MIDI ports (macOS, Linux). A few tests
time the player: they allow a few milliseconds on your computer and more on CI (`CI` set),
whose shared machines can wake threads late.

## CI

- **Every pull request and push to `main`:** tests, lints and builds on macOS, Windows and Linux.
- **Minimum Rust:** a build with Rust 1.96, the oldest `rust-version` allows (a release about
  six months old; raise both together).
- **Dependencies:** `cargo-deny` checks licences and security advisories against
  [RustSec](https://rustsec.org). A new advisory can fail this check with no change here; the
  fix is usually `cargo update -p <the library it names>`. Accepted advisories are listed, with
  reasons, in `deny.toml`.
- **Updates:** Dependabot proposes dependency updates every Monday.
- **Releases:** see [docs/RELEASING.md](docs/RELEASING.md).

## Project layout

| Path | Contents |
|---|---|
| `crates/mpp-core` | The library: playback, playlists, performance modes and arrangements, recording, MusicXML, sheet-music recognition, MIDI file writing, the built-in synth. No user interface. |
| `crates/mpp-cli` | The `mpp` command |
| `crates/mpp-gui` | The app (`mpp-app`): Tauri, with the window in `ui/` (plain HTML and JavaScript, no build step) |
| `examples/` | A sample score and playlist |
| `docs/` | The [user guide](docs/GUIDE.md), [FAQ](docs/FAQ.md), [what "Changes made" means](docs/CHANGES-MADE.md) and [releasing](docs/RELEASING.md) |

## Licence of contributions

Contributions are accepted under the project's licence, the GNU General Public License,
version 3 or later (see [LICENSE](LICENSE)).
