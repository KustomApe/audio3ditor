<div align="center">
    <img src="./packaging/icon.svg" alt="Audio3ditor icon" width="112" height="112">
    <h1>Audio3ditor</h1>
    <p><strong>An audio editor and music production app (DAW) for macOS, written in Rust.</strong></p>
    <p>
        <a href="https://github.com/KustomApe/audio3ditor/releases/latest">Download</a> ·
        <a href="./docs/guide.en.md">User guide</a> ·
        <a href="./docs/development.md">Development</a> ·
        <a href="./docs/releasing.md">Releasing</a>
    </p>
    <p>English · <a href="./README.md">日本語</a></p>
</div>

## Features

- **Multitrack editing**: any number of audio and instrument (MIDI) tracks, grouped into folders that fold away and mix their tracks as a bus. Move clips, including between tracks; trim either edge; loop, split, duplicate, copy and paste. Snap to a grid from one bar to 1/32.
- **Audio editing**: import WAV, AIFF, MP3, FLAC, Ogg, M4A (AAC or ALAC) and CAF. Waveform display, gain, fade in and out with a choice of curves, a gain envelope, automatic crossfades where clips overlap, normalize and reverse, time-stretching and pitch-shifting (WSOLA for rhythm, a phase vocoder for chords), following the tempo, and detecting a clip's tempo to line it up with the bars.
- **Music production**: a piano roll that shows and keeps to a scale, for drawing, selecting several notes, moving, resizing, copying and pasting, a velocity lane, quantizing (with swing), transposing, humanizing and legato, and velocity tools, and a step sequencer for drum tracks. A built-in polyphonic synth with two oscillators (sine, triangle, saw and square) and noise, detune, ADSR, a resonant low-pass, high-pass or band-pass filter with its own envelope, an LFO, and presets. MIDI file import and export. Playing and recording from a MIDI keyboard, with its pitch bend, modulation wheel and sustain pedal, which a lane of the piano roll edits.
- **Plugins**: add drum kits (beats) and guitar tones as modules. Browse, install and update them from the download site inside the app (each download checked against its SHA-256), and play an instrument track with them. See [Plugins](./docs/plugins.md).
- **Mixing**: volume, pan, mute, solo and peak meters. Automation of volume, pan and effect settings on tracks, buses and the master. Insert effects on tracks, buses and the master: EQ, compressor, delay, reverb, distortion, multiband compressor, stereo width, limiter, gate, chorus/flanger, filter, tremolo/auto-pan and an 8-band parametric EQ. A spectrum analyser. Sidechain compression, for ducking a bass under the kick. Send/return buses with pre- or post-fader sends. Bounce tracks or clips in place, and freeze tracks.
- **Mastering**: mastering presets (Streaming, Loud, Gentle), an EBU R128 loudness meter (momentary, short-term, integrated, peak), and normalisation to a target LUFS on export.
- **Recording**: from a microphone or audio interface into armed (R) audio tracks, each from its own input channels and several at once, with a count-in, punch in and out, a take for each pass of the loop, comped from take lanes by dragging across the best of each, latency compensation, input monitoring through the track's effects and an input level meter, and a choice of input and output devices, sample rate and buffer size.
- **Transport**: play and stop, loop region, markers, metronome (volume, sound, accent, recording only), tempo with tap tempo, and tempo and time signature changes during the song, playhead follow.
- **Export**: WAV, AIFF or FLAC at 16 or 24-bit or 32-bit float, 44.1, 48 or 96 kHz, or MP3 at 128 to 320 kbps. Export the mixdown, one stem per track, or just the selected track or clip, over the whole song or the loop region, with the reverb tail. Peak or loudness (LUFS) normalisation and dither are optional.
- **Projects**: saved as a `.a3d` folder (`project.json` plus `audio/`). Undo and redo work per gesture, with an undo history to jump through. Unsaved changes are autosaved and offered back after a crash, and File ▸ Open Recent lists recent projects.
- **English and Japanese**: the app follows macOS's language, and View ▸ Language switches it.

A demo song opens at launch, so you can press Space to play it straight away.

## Install

```sh
brew install --cask KustomApe/tap/audio3ditor
```

You need a Mac with Apple silicon running macOS 13 Ventura or later. You can also install from the DMG or ZIP on the [latest release](https://github.com/KustomApe/audio3ditor/releases/latest).

> Gatekeeper blocks builds that aren't signed with a Developer ID and notarized, saying the app can't be opened. If that happens, run `xattr -dr com.apple.quarantine /Applications/Audio3ditor.app`. Releases are signed and notarized once the signing secrets are set for the release workflow (see [Releasing](./docs/releasing.md)).

## From source

```sh
cargo run --release            # run
just check                     # fmt, clippy and tests
just bundle                    # build target/bundle/Audio3ditor.app
just package                   # ZIP, DMG and update.json in dist/
```

The layout follows [audio4nalyzer](https://github.com/KustomApe/audio4nalyzer): one crate per layer in `crates/`, Info.plist, the icon and the Homebrew cask in `packaging/`, and Nushell scripts in `scripts/`. See [Development](./docs/development.md) for details.

[MIT License](./LICENSE)
