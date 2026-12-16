# User guide

English · [日本語](./guide.md)

## The window

- **Top**: the menus, transport (to start, play, stop, record), position (bar.beat.sixteenth and min:sec), BPM, time signature, loop, metronome, snap, zoom, master volume and meter.
- **Middle**: the timeline. Track headers on the left (name, M = mute, S = solo, R = record arm, volume, meter) and the ruler on top.
- **Bottom**: the Mixer and Editor tabs (switch with Tab).

## Timeline

| Action | Result |
| --- | --- |
| Drag a clip | Move it, also to another track (audio clips only to audio tracks, MIDI clips only to instrument tracks) |
| Drag a clip's left or right edge | Trim |
| Hold ⌥ while dragging | Ignore the grid |
| Click an empty spot | Move the playhead |
| Double-click an empty spot on an instrument track | Create a one-bar MIDI clip |
| Double-click a clip | Open it in the Editor |
| Right-click | Split, duplicate, normalize, reverse, delete |
| Click or drag the ruler | Move the playhead |
| Shift-drag the ruler | Set the loop region |
| Scroll / ⌘-scroll (pinch) | Scroll / zoom |

Drop files on the window to import them: audio files, `.mid` files and `.a3d` projects.

## Piano roll

Select a MIDI clip and open the Editor tab. Click an empty spot to add a note (drag to set its length), drag a note to move it, drag its right edge to change its length, and right-click or double-click it to delete it. Delete also removes the selected notes, and the Velocity field changes their velocity. The panel on the right adjusts the track's synth: drag a knob up or down, hold Shift for fine steps, and double-click to reset it.

## Plugins

Drum kits and guitar tones come as plugins. Download a `.a3dplugin` file from the website, then choose **Plugins ▸ Install Plugin…** or drop the file on the window to install it. The Plugins menu adds a new track that plays an installed plugin. To use a plugin on an existing instrument track, choose it under Instrument in the Editor tab.

- **Drums**: each note plays a pad (kick, snare, hi-hat and so on), and the piano roll's keys show the pad names. The panel on the right sets each pad's level and pan.
- **Guitar**: knobs set the pick position, sustain and palm muting, and the amp's drive, mid and cabinet.

A track saves its own copy of the settings, so a song still plays after you remove a plugin, except for pads that use samples. Reset goes back to the plugin's own settings. [Plugins](./plugins.md) describes the plugin format.

## Exporting

Open the Export window from the File menu, or from the right-click menu of a track name or a clip. It can write four things:

- **Mixdown**: everything you hear, through the master bus, in one file.
- **Stems**: one file per audible track, written to a folder you choose and named `Song - 01 Track.wav`. Every stem starts at zero and has the same length, so they line up when dropped into another DAW. Master effects and volume are left out. Files with the same names are overwritten.
- **Track**: the selected track as it sounds when soloed.
- **Clip**: only the selected clip, over its own length.

Files are WAV or AIFF, at 16 or 24-bit or 32-bit float. **Normalize** scales the export so its loudest peak reaches the level you set, in dBFS. Stems all get the same gain, so the balance between tracks stays as mixed. **Dither** adds a faint noise before rounding to 16 or 24 bits, so quiet fades don't distort. The metronome is never exported.

## Recording

Press R on an audio track to arm it, start recording with ⏺ or the R key, and stop with Space. With no armed track, Audio3ditor records into the selected audio track, or into a new track if none is selected. The first time, macOS asks for permission to use the microphone.

## Keyboard shortcuts

| Key | Action |
| --- | --- |
| Space | Play / stop |
| R | Record |
| Return | Go to start |
| ← → | Move the playhead by one grid step |
| S | Split at the playhead |
| L / K | Loop / metronome |
| ⌫ | Delete the selected clip (or notes) |
| ⌘Z / ⇧⌘Z | Undo / redo |
| ⌘C / ⌘V / ⌘D | Copy / paste at the playhead / duplicate |
| ⌘T / ⇧⌘T | Add an audio / instrument track |
| ⌘N / ⌘O / ⌘S / ⇧⌘S | New / open / save / save as |
| ⌘I / ⌘E / ⇧⌘E | Import audio / export the mixdown / export stems |
| Tab | Mixer / Editor |

## Project files

`Name.a3d` is a folder. `project.json` holds the tracks and clips, and `audio/<id>.wav` (32-bit float) holds the source audio. Sources never change once written, so saving writes only the new ones.
