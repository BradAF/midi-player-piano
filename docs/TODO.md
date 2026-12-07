# To do

## The app

Done (see the README's "The app"):
- the playlist, modes, outputs and channel view;
- saving as MIDI;
- the Piano, Orchestra and Levels pictures (Levels measured with the built-in synth);
- strength, takes and rules;
- the mix (level, pan, reverb, chorus) per channel, dragging players in the Orchestra, kept
  performances, and Even loudness;
- sheet music to MIDI and songs to sheet music;
- a test of the app's commands through Tauri's mock runtime;
- a release workflow.

Next:
- **The update address:** once the repository is public, set `updates::DEFAULT_URL` (see
  RELEASING). Until then "Check for updates" needs `[updates] url` in the settings file.
- **The first signed release:** add the certificates as secrets ([RELEASING.md](RELEASING.md)),
  push a tag, and install the results on each system.
- **Sheet music from any song in the list,** not only the one playing.
- **A score preview** before saving sheet music (see DESIGN).

## Built-in synthesizer: what's left

The synth itself is done (`synth.rs`, `soundfonts.rs`, `mpp soundfont`, `.wav` output). Left:
- **Per-device config:** today the built-in synth simply skips the keyboard's `[substitute]`,
  `[solo]` and `[effects]`. Sections such as `[substitute.synth]` and `[substitute.DGX]`
  would let each device have its own, with the plain sections as fallbacks. `mpp config`
  would then show which apply to which connected device.
- **Brightness per instrument:** the synth mixes everything, so brightness (CC 74) is one
  filter on the whole mix. Rendering each channel separately would allow one per channel.
- **Lo-fi through the synth:** vinyl crackle, which General MIDI sounds can't do.
- **Exact loudness:** `--normalize` and the synth's make-up gain for performances could measure
  the rendered audio instead of estimating from the notes. The estimate was 0.8–1.9 dB high on
  three of seven songs, and one passed the 6 dB cap.
- **More SoundFonts to download:** only MuseScore General (MIT) is offered. GeneralUser GS's
  author asks that his files not be linked to directly, and others' licences vary.
- **Not supported by the synth:** brightness (CC 74) per instrument (see above); a font's own
  modulators for it are applied.

## Performance rules

**Consider more defaults after listening.** `skyline` and `weight` became `--pianist`
defaults on 2026-12-02. Candidates for `--live`: `lead-mix`, `drive` and `stage` (added
2026-12-05, after ReBoot sounded flat in Live: a quiet bell part led over the guitar tune,
and the rhythm section lost its drive), `weight` (headroom and broadening) and the KTH rules.

**To do it:**
- update the `defaults_are_frozen` fingerprints;
- update the `default_on` flags;
- say so in the release notes.

## Arrangements

`--epic` (an orchestral, film-score version: brass on the melody, choir and strings on the
chords, timpani and taiko) was discussed and deliberately left out for now.

## Song memory transfer

Copy songs to and from the keyboard's flash memory (songs 036–134 on a DGX-205), replacing
Yamaha's Windows-only, discontinued Musicsoft Downloader.

**Plan:**
1. Capture its USB traffic: under Wine on macOS, or on an x64 Windows PC with Wireshark and
   USBPcap.
2. Decode the transfers using throwaway files in both directions.
3. Implement reading (listing and downloading songs) first.
4. Implement writing only after a full backup and many verified round trips.
