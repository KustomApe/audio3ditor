# Plugins

Instrument plugins give an instrument track a drum kit or a guitar tone in place of the built-in synth. You download a plugin as a `.a3dplugin` file and install it with **Plugins ▸ Install Plugin…**, by dropping it on the window, or by passing it on the command line (`audio3ditor kit.a3dplugin`).

A plugin is data, not code. Its manifest picks one of the engine modules built into Audio3ditor and sets that engine's parameters. A drum kit may also include its own samples. Because nothing in a package runs, installing a plugin from the web is as safe as opening an audio file.

| Engine   | Module                | What it plays                                                                                   |
| -------- | --------------------- | ----------------------------------------------------------------------------------------------- |
| `drums`  | `crates/dsp/src/drums.rs`  | One sound per MIDI note: synthesized drum-machine or acoustic drums and cymbals, or WAV samples |
| `guitar` | `crates/dsp/src/guitar.rs` | A plucked string (pick position, sustain, damping, palm mute) through an amp (drive, mid, cabinet)     |

A track keeps a full copy of the plugin's settings, which you can edit in the Editor tab. Projects therefore keep playing synthesized plugins on machines that don't have the plugin installed. Only samples are loaded from the installed plugin. If a plugin is missing, its sample pads stay silent and the status bar names the plugin.

## Package

A package is a ZIP archive with the extension `.a3dplugin`. It holds `plugin.json` and the files the manifest names, either at the top of the archive or inside one folder:

```
808-kit.a3dplugin
├── plugin.json
└── samples/
    └── snare.wav
```

Installing a package unpacks it into `~/Library/Application Support/Audio3ditor/Plugins/<id>/`, replacing any installed version of the same plugin. You can override this folder with the `AUDIO3DITOR_PLUGINS` environment variable. The installer refuses a package if:

- it has no valid manifest
- its manifest uses a newer format than the app reads
- a path in it escapes the plugin folder, or it contains a link
- a sample the manifest names is missing
- it unpacks to more than 1 GB or more than 4096 files

## Manifest

```json
{
  "format": 1,
  "id": "com.example.808-kit",
  "name": "808 Kit",
  "version": "1.0.0",
  "author": "Example",
  "description": "Shown in the plugin manager.",
  "engine": { "type": "drums", "...": "..." }
}
```

`id` names the install folder. It may contain only lowercase letters, digits, `.`, `-` and `_`. Use reverse DNS so that ids from different authors don't collide. `format` is 1.

### Drums

```json
"engine": {
  "type": "drums",
  "gain_db": -3.0,
  "pads": [
    { "note": 36, "name": "Kick", "sound": { "type": "kick", "start_hz": 170, "end_hz": 52, "sweep": 0.035, "decay": 0.45, "click": 0.35, "drive": 1.6 } },
    { "note": 38, "name": "Snare", "sound": { "type": "sample", "file": "samples/snare.wav" } },
    { "note": 42, "name": "Closed Hat", "gain_db": -6, "pan": 0.2, "choke": 1, "sound": { "type": "metal", "tone_hz": 330, "decay": 0.06 } },
    { "note": 46, "name": "Open Hat", "gain_db": -7, "pan": 0.2, "choke": 1, "sound": { "type": "metal", "tone_hz": 330, "decay": 0.45 } }
  ]
}
```

Each pad plays on one MIDI `note`. Use the General MIDI drum map (36 kick, 38 snare, 42/46 hats, …) so that imported MIDI drum parts play correctly. Pads are one-shots: a hit plays to its end whatever the note's length. Each pad also takes these optional fields:

- `gain_db`: the pad's level
- `pan`: from -1 (left) to 1 (right)
- `choke`: pads that share a non-zero group cut each other off, as when a closed hat stops an open one

The kit also takes an optional `room`, from 0 to 1: how much of a small room's reverb to add, as when an acoustic kit is miked in a room.

The `kick`, `snare`, `tom`, `clap` and `metal` sounds imitate drum machines. The `drum` and `cymbal` sounds imitate an acoustic kit: harder hits sound brighter, not only louder, and no two hits are exactly alike.

| `type`   | Fields                                                                                  |
| -------- | --------------------------------------------------------------------------------------- |
| `kick`   | `start_hz`, `end_hz` (pitch sweep), `sweep` (s), `decay` (s to −60 dB), `click` (0–1), `drive` (≥1) |
| `snare`  | `tone_hz`, `tone_decay`, `noise_decay`, `snappy` (wire level, 0–1)                      |
| `tom`    | `hz`, `decay`                                                                           |
| `clap`   | `decay`                                                                                 |
| `metal`  | `tone_hz`, `decay`: six detuned square waves, as in analog hi-hats and cymbals          |
| `drum`   | `hz` (head pitch), `decay`, and optional `bend` (pitch drop on a hard hit, as a fraction of `hz`), `overtones` (0–1), `attack` (stick or beater click, 0–1), `wires` (snare wires, 0–1), `wire_decay`, `click_hz` (where the click is centred; 3000–5000 for a metal kick's click pad) and `drive` (saturation: 1 is clean, 2–4 is fat and compressed). One model serves for kicks, snares and toms |
| `cymbal` | `hz` (lowest partial), `decay`, and optional `bell` (0–1) and `trash` (0–1, the harsh, quickly fading roar of a china or a stack). Use a short decay for hi-hats and a long one for crashes and rides |
| `sample` | `file`: a path inside the plugin, with `/` separators. WAV, AIFF, FLAC, MP3, Ogg or M4A |

### Guitar

```json
"engine": {
  "type": "guitar",
  "pick_position": 0.15,
  "sustain": 4.0,
  "damping": 0.35,
  "mute": 0.0,
  "release": 0.1,
  "drive": 1.0,
  "cabinet_hz": 7500,
  "mid_db": -2.0,
  "gain_db": -10.0
}
```

| Field           | Meaning                                                                   |
| --------------- | ------------------------------------------------------------------------- |
| `pick_position` | 0.05 (at the bridge, bright) to 0.5 (mid-string, round)                    |
| `sustain`       | Seconds a low string rings before it falls 60 dB; higher notes ring for less time |
| `damping`       | 0–1, how much faster the upper harmonics die away                         |
| `mute`          | 0–1, palm muting: shorter, duller notes                                   |
| `release`       | Seconds a note takes to stop after its key is released                    |
| `drive`         | Amp gain: 1 is clean; 5–10 is crunch; 30 or more is high gain             |
| `mid_db`        | Amp mid boost or cut at 800 Hz                                            |
| `cabinet_hz`    | Cabinet low-pass cutoff                                                   |
| `gain_db`       | Output level                                                              |

Fields you leave out take the values of the Clean Guitar plugin.

### Bundled kits

| Folder              | Sound                                                                                   |
| ------------------- | --------------------------------------------------------------------------------------- |
| `analog-kit`        | Analog drum machine                                                                     |
| `trap-kit`          | 808 trap                                                                                |
| `rock-kit`          | An acoustic band kit in a small room                                                    |
| `punk-kit`          | Punk rock: a loose, bright kit with a high, ringing snare and washy hats                |
| `loud-rock-kit`     | Loud rock: a big, compressed arena kit with a punchy kick and long crashes              |
| `metal-kit`         | Metal: tight, dry and clicky, for fast double bass and blast beats, with a trashy china |
| `screamo-kit`       | Screamo: a raw, ringing kit in a lively room with big, washy cymbals                     |
| `post-hardcore-kit` | Post-hardcore: a deep kick with a clicky beater, a fat low snare and a china stack       |

The acoustic kits cover the General MIDI drum map from 35 (Kick 2) to 57 (Crash 2).

### Samples for other DAWs

```sh
just render-kits
```

This renders every drum kit in `plugins/` to `dist/samples/<kit>/`: one 24-bit, 48 kHz WAV file per pad at a soft, medium and hard hit (`38 Snare (hard).wav`), room included, at the level each hit plays at. Load them into any sampler. To render one kit, run `cargo run --release -p audio3ditor-core --example render_kit -- <plugin folder> <output folder>`.

## Publishing on the download site

The first-party plugins live in `plugins/<name>/`, one folder per plugin, each holding its `plugin.json` and any samples. The tests check that every folder there is a valid plugin.

```sh
just pack-plugins https://example.com/plugins
```

This command checks each folder and packs it into `dist/plugins/<id>-<version>.a3dplugin`. It also writes `dist/plugins/index.json`, the catalogue for the site:

```json
{
  "format": 1,
  "plugins": [
    {
      "id": "com.ask35.audio3ditor.analog-kit",
      "name": "Analog Beat Kit",
      "version": "1.0.0",
      "author": "Audio3ditor",
      "description": "…",
      "engine": "drums",
      "file": "com.ask35.audio3ditor.analog-kit-1.0.0.a3dplugin",
      "url": "https://example.com/plugins/com.ask35.audio3ditor.analog-kit-1.0.0.a3dplugin",
      "size": 720,
      "sha256": "…"
    }
  ]
}
```

Upload the packages and `index.json` together. The site can build its plugin list from the index, and the app's **Plugins ▸ Browse Plugins…** reads it to list, install and update plugins.

### The in-app browser

The Browse tab of the Plugins window loads the catalogue from the address in its Catalogue field, which the app remembers. A build can come with a default: set `AUDIO3DITOR_PLUGIN_INDEX` to the catalogue's URL when building (`AUDIO3DITOR_PLUGIN_INDEX=https://example.com/plugins/index.json just bundle`). The same variable at run time overrides the saved address.

- `url` may be absolute or relative to `index.json`. The pack script writes relative URLs when run without a base URL, so the packages and the index can move together.
- A download must have exactly `size` bytes and the `sha256` of the catalogue, or it is thrown away before anything is installed. The package's `id` must also match the entry.
- A plugin whose catalogue `version` is newer than the installed one shows an Update button. Versions compare part by part, numerically where both parts are numbers (`1.10` is newer than `1.9`).
- Downloads use HTTPS with the system's trusted certificates. The catalogue may also be a `file://` URL or a local path, to try a site's files before uploading them: `just pack-plugins` then point the field at `dist/plugins/index.json`.
- A catalogue with a `format` newer than 1 is refused with a message to update Audio3ditor. To pack one folder by hand, run `cargo run -p audio3ditor-core --example pack_plugin -- <folder> <package>`.

Serve packages as `application/zip` or `application/octet-stream`. Browsers keep the `.a3dplugin` extension.

## Adding an engine

A new kind of instrument needs a new engine, and a new engine is a code change in Audio3ditor:

1. Add a variant to `PluginEngine` in `crates/types/src/instrument.rs`.
2. Add its voice to a new module in `crates/dsp` and dispatch to it in `render_notes`, `tail_secs` and `instrument_post` in `crates/dsp/src/lib.rs`. Keep the voice a function of the time since note-on, like the existing engines, so that playback can start anywhere.
3. Check its settings in `plugins::validate` in core.
4. Give it a panel in `crates/ui/src/plugins.rs`.
