# User guide

English · [日本語](./guide.md)

## The window

- **Top**: the menus, transport (to start, play, stop, record), position (bar.beat.sixteenth and min:sec), BPM, time signature, loop, metronome, snap, zoom, master volume and meter.
- **Middle**: the timeline. Track headers on the left (name, M = mute, S = solo, R = record arm, I = input monitoring, volume, meter) and the ruler on top.
- **Bottom**: the Mixer and Editor tabs (switch with Tab).

**Language**: the app is in English or Japanese, following macOS's language settings. Switch it in **View ▸ Language**; the choice is remembered. Effect and synth parameter names (Attack, Mix and so on) are in English in both.

**Tempo and metronome**: tap the Tap button next to BPM, or the T key, in time with the music, and the tempo follows the gaps between the last eight taps (pause for two seconds to start over). Right-click the Click button to set the metronome's volume and sound (Click, Woodblock or Beep), whether the first beat of each bar is accented, whether it plays only while recording, and the count-in before recording. The settings are saved with the project.

**Tempo changes**: right-click the ruler and choose **Add Tempo Change Here** to change the tempo from there on. Each tempo shows as a flag such as "♩120" in the ruler: drag a flag to move the change, or right-click it to set its tempo or delete it (**Delete Tempo Change**). The first flag is the song's starting tempo. The BPM field and tap tempo set the tempo in force at the playhead. MIDI notes and the metronome keep to the beat, and so does a tremolo synced to the tempo. Audio clips keep their length in seconds, so one that crosses a tempo change covers a different number of beats. Insert Bars and Delete Loop Range move tempo changes along with everything else, and MIDI files keep them when imported or exported.

**Time signature changes**: right-click the ruler to set how many beats each bar has (3 for 3/4) from that bar on. A bar where the time signature changes shows it above its number in the ruler, and **Delete Time Signature Change** in the same menu takes the change away. Beats/bar in the transport sets the time signature in force at the playhead. The grid, bar numbers, position readout, bar snapping, the metronome's accent and Insert Bars all follow the bars' lengths. Beats are quarter notes, so a MIDI file in 6/8 is read as bars of three beats. The piano roll and the step sequencer draw bar lines in the time signature of the bar the clip starts in.

## Timeline

| Action | Result |
| --- | --- |
| Click a clip / Shift- or ⌘-click | Select it / add it to or remove it from the selection |
| Drag a clip | Move it, with the rest of the selection, also to another track (audio clips only to audio tracks, MIDI clips only to instrument tracks) |
| Drag a clip's left or right edge | Trim |
| Hold ⌥ while dragging | Ignore the grid and snapping |
| Click an empty spot | Move the playhead and clear the selection |
| Drag over empty space | Select the clips it touches (Shift or ⌘ adds to the selection) |
| Double-click an empty spot on an instrument track | Create a one-bar MIDI clip |
| Double-click a clip | Open it in the Editor |
| Right-click | Split, duplicate, normalize, reverse, delete (every selected clip) |
| ⌥-drag the right edge of an audio clip | Time-stretch (keeping the pitch) |
| Drag a clip's top-right corner | Loop its content |
| Right-click a track name | Move it up or down, duplicate, export, change its color (from the palette or any color), reset its height, delete |
| Drag the bottom edge of a track header | Change that track's height (⌥ for every track; double-click to reset) |
| Click or drag the ruler | Move the playhead |
| Shift-drag the ruler | Set the loop region |
| Right-click the ruler | Add a marker; on a marker, rename it, loop to the next marker or delete it |
| Click / drag a marker | Move the playhead to it / move the marker |
| Scroll / ⌘-scroll (pinch) | Scroll / zoom |

Drop files on the window to import them: audio files, `.mid` files and `.a3d` projects.

**Snapping**: when you move a clip or trim its edge, it snaps to another clip's edge, a marker, an end of the loop region or the playhead within 8 pixels on screen, and a blue line shows where. With nothing that near, it snaps to the grid. **View ▸ Snap to Clip Edges** turns snapping to edges off, and holding ⌥ turns off both. **Edit ▸ Loop Selection** (⌘L) sets the loop region to the span of the selected clips.

**Fades and crossfades**: set an audio clip's fade in and fade out in the Editor tab, and their shape with Curve. Linear suits joining a sound to itself, such as a split clip overlapped a little; Equal power joins different sounds at a steady loudness; S-curve starts and ends gently. Where audio clips on the same track overlap, the overlap becomes a crossfade, so the join doesn't click: the earlier clip fades out as the later one fades in. The crossfade lasts as long as the overlap and takes each clip's Curve. A clip lying wholly inside another plays on top of it without a crossfade.

**Gain envelope**: in an audio clip's Editor tab, change the level of just part of the clip over its waveform. Click to add a point there, at that height (+12 dB at the top down to −48 dB at the bottom); drag a point to move it; double- or right-click it to remove it. Points join in straight lines in dB, and the level before the first point and after the last stays at theirs. Points belong to the sound of the source, so they stay with it when the clip is trimmed, split, stretched or looped, and swap sides when it is reversed. The timeline draws the envelope over the clip too. Use it to tame a breath or a plosive.

**Looping clips**: drag a clip's top-right corner (the small triangle at the right end of its name bar) to repeat its content up to there. It snaps to the grid (⌥ to drag freely) and works for MIDI and audio clips alike. Seams show as thin lines, the clip's name gains the count, such as "⟲3", and the last time through may stop partway. Drag the right edge of a looping clip to change how far it repeats; drag it inside the first time through and it stops looping and trims as usual. Edits to its content (notes, waveform and fades) apply every time through. Splitting a looping clip first turns each time through into a clip of its own, and so does **Unroll Loop** in its right-click menu.

**Time-stretch and pitch**: ⌥-drag the right edge of an audio clip to stretch it longer or shorter without changing its pitch (it snaps to the grid). In the Editor tab, **Stretch** sets how much (0.25 to 4 times), and **Pitch** shifts it up or down (±24 semitones and cents) without changing its speed. **Follow tempo** stretches the clip from the tempo its source was played at to the song's, so a loop stays on the bars when the tempo changes; the source tempo is detected from the attacks in its sound, or with no steady beat guessed from the clip's length as 1, 2, 4 or 8 bars and so on, and you can correct it in the box beside. The stretch comes from the tempo where the clip starts. A stretched or shifted clip shows it next to its name on the timeline, such as "×1.50", "♩100" or "+2.00 st". Reset puts it back. **Detect Tempo** finds the tempo the clip was played at and its first beat from its attacks, makes it follow the song's tempo, and moves it so the first beat falls on the nearest bar line. **Set Song Tempo** gives the song (the tempo in effect where the clip starts) the tempo it found instead, so the clip plays at its own speed, and lines it up the same way. It suits material with a clear beat, such as drum loops. Choose how each clip is stretched beside Stretch. **Rhythmic** (the default) works in the time domain (WSOLA): the source plays in short grains, each moved to where its waves line up with the one before. Drums and voices keep their sharp attacks, but chords and pads stretched a long way smear and waver. **Tonal** is a phase vocoder with phase locking: it carries each frequency's phase on from frame to frame, so a chord or pad stretched to twice its length keeps its pitch and level steady (attacks soften a little). Either way, a clip played from the same place sounds the same in playback and in an export.

**Folder tracks**: make a folder with **Track ▸ New Folder**, or **Move to New Folder** in a track name's right-click menu, and add other tracks with **Move to Folder**. Tracks in a folder sit a step in from it; fold them away with the folder's ▼, and the folder's lane shows where their clips are as thin bars. A folder mixes its tracks as a bus would: their sound goes through the folder's effects, volume and pan to the master. Muting the folder mutes its tracks and soloing it solos them; a track soloed on its own still plays through its folder. Moving, duplicating or deleting a folder takes its tracks with it. A track in a folder moves up and down only within it, and **Remove from Folder** puts it just below the folder. **Ungroup Folder** removes the folder and leaves its tracks where they are.

**Bounce and freeze**: **Bounce in Place**, in a track name's right-click menu or the Track menu, renders the track with the export engine and puts the audio on a new audio track right below it. The instrument and effects are in the sound, and the new track takes over the volume, pan and sends, so it sounds just like the original, which is muted. **Bounce in Place** in a clip's right-click menu renders only the selected clips and takes them off their track. **Freeze** plays a render of the track instead of its instrument and effects, to save processing. A frozen track's clips, effects and instrument can't be edited (its volume, pan and sends can); **Unfreeze** brings them back. Reverb and delay tails are kept until they die away, up to 10 seconds. Each is one step for ⌘Z.

**Inserting and deleting bars**: **Edit ▸ Time ▸ Insert** adds the chosen number of bars at the start of the playhead's bar on every track, moving later clips along (a clip across that point is split there). **Delete Loop Range** removes the loop range from every track and closes the gap, cutting clips at its edges. Markers and the loop region move with both (markers inside a deleted range are removed). A frozen track's render moves too when it lies after the edit; an edit that cuts through it unfreezes the track. ⌘Z undoes them.

**Undo history**: **View ▸ Undo History** opens a window listing every step so far, such as "Move Clips" or "Edit Notes". Click one to undo or redo straight to just after it. Undone steps are dimmed, and a new edit from there drops them. The last 200 steps are kept.

## Piano roll

Select a MIDI clip and open the Editor tab. Click an empty spot to add a note, drag a note to move it, drag its right edge to change its length, and right-click or double-click it to delete it.

Drag from an empty spot to select notes with a rectangle, Shift-click to add a note to the selection or take it out, and press ⌘A to select every note. Dragging one of the selected notes moves or resizes them all; ↑ and ↓ move them a semitone (⇧↑↓ an octave), and ⌘← and ⌘→ a grid step (⇧⌘←→ a bar). Delete removes them, ⌘C and ⌘V copy them and paste them under the pointer (at the playhead when the pointer is outside the piano roll), and ⌘D duplicates them after themselves. Once you click the piano roll, these keys and the Edit menu work on notes; clicking the timeline makes them work on clips again.

In the **Velocity** lane below, drag a note's bar up or down to change its velocity. Dragging a selected note's bar changes every selected note by as much. The Velocity field in the toolbar shows the selected notes' velocity, or the velocity of new notes when none is selected. The panel on the right adjusts the track's synth: drag a knob up or down, hold Shift for fine steps, and double-click to reset it.

The synth has two oscillators (the second with its own wave, octave and Mix), noise, a low-pass, high-pass or band-pass filter, a filter envelope (Env sets how many octaves it moves the cutoff) and an LFO that moves the pitch, the cutoff or the level, starting again with each note. The **Presets** menu loads the presets that come with the app, and **Save Preset…** and **Load Preset…** keep settings in `.a3dsynth` files. Every newer setting starts off, so older projects sound as they did.

**Quantize** snaps notes to the snap grid. Raise **Swing** next to it above 50% to delay the second of every two grid steps (67% gives a triplet feel). Quantize, the transpose buttons and the **Tools** menu act on the selected notes, or on every note of the clip when none is selected:

**Scale**: pick the clip's key in the toolbar (a root and Major, Natural minor, Dorian, a pentatonic, Blues and so on). Rows of notes outside the scale are shaded, the root's rows tinted, and the keys of the scale marked. With **Snap to scale** on, a new note lands on the nearest note of the scale, and dragging notes up or down, ↑↓ and ±1 move them a step of the scale at a time, so they stay in the key (±12 and ⇧↑↓ still move an octave). The scale is saved with the clip.

- **Humanize**: moves timing (± milliseconds) and velocity (±) a little, at random
- **Set / Scale Velocity**: one velocity for all, or every velocity multiplied
- **Velocity Ramp**: velocities change in a straight line from the first note to the last, for a crescendo or diminuendo
- **Legato**: each note lasts until the next one starts (a chord's notes together)
- **Fixed Length**: every note as long as the New notes length

## Plugins

Drum kits and guitar tones come as plugins. **Plugins ▸ Browse Plugins…** lists the plugins on the download site: Install downloads and installs one, and Update (or Update All) brings installed plugins up to the site's newest version. Set where the list comes from by entering the address of the site's `index.json` in the Catalogue field; the app remembers it. Each download is checked against the size and SHA-256 the site lists before it is installed, so a damaged or replaced file never gets in. A `.a3dplugin` file downloaded in a browser installs with **Plugins ▸ Install Plugin…** or by dropping it on the window. The Plugins menu adds a new track that plays an installed plugin. To use a plugin on an existing instrument track, choose it under Instrument in the Editor tab.

- **Drums**: each note plays a pad (kick, snare, hi-hat and so on). A drum clip opens in the Editor tab as a step sequencer: a grid with a row per pad and a column per step, for building beats. Click a step to turn it on or off; drag to turn on every step the pointer passes (or off, when the drag starts on a lit step); drag a lit step up or down to change its velocity. The toolbar sets the number of steps (the clip's length), the step size (1/8, 1/16 or 1/32), the swing and new steps' velocity; changing the swing moves the clip's notes to their swung steps. The grid shows the clip's own notes, so **Piano Roll** shows the same notes on a keyboard named after the pads, and **Steps** goes back to the grid. The panel on the right sets each pad's level and pan.
- **Guitar**: knobs set the pick position, sustain and palm muting, and the amp's drive, mid and cabinet.

A track saves its own copy of the settings, so a song still plays after you remove a plugin, except for pads that use samples. Reset goes back to the plugin's own settings. [Plugins](./plugins.md) describes the plugin format.

## Mixing and mastering

**Automation**: tick Volume or Pan under **Automation** in a track name's right-click menu to open a lane under the track. Click the lane to add a point (it snaps to the grid; hold ⌥ not to), drag a point to move it, and ⌥-click or right-click it to delete it. Points are joined by straight lines; before the first point the lane holds the first value, and after the last it holds the last. While a lane has points, the track's fader and pan in the mixer and the track header show the automation's value now and can't be moved by hand (the mixer marks the dB reading with "A"). **Clear … Automation** in the menu of an empty spot of the lane deletes every point, so the fader sets the level again. The × beside a lane only closes it; its points stay. Playback and export compute it the same way, sample by sample, and Insert Bars and Delete Loop Range move the points along with the clips.

**Effect automation**: a track's effect settings, such as a filter's cutoff, a delay's or reverb's mix or a compressor's threshold, can be automated too: open their lanes from the effect's submenu under **Automation**. Frequency lanes are scaled in octaves, and move by octaves between points. The mixer marks an automated effect with "A" beside its name, and turning the knob of an automated setting does nothing. The settings are updated every 32 samples and sound the same in export as in playback, whatever the buffer size. Moving an effect with ↑ and ↓ takes its lanes with it, and removing it removes them. Bounce in place renders the effects' automation into the audio, so the new track keeps only its Volume and Pan lanes.

**Bus and master automation**: the buses' and the master's strips in the mixer have an **Automation** menu too, for their volume, pan (the master has none) and effect settings. Their lanes sit below the last track on the timeline, named like "Echo · Pan" or "Master · Volume", and work like a track's. The master's automation doesn't change the metronome's level. A mastering preset replaces the master's effects and deletes the old effects' lanes. Stem and track exports leave the master's automation out. The parametric EQ's bands can't be automated yet.

**Buses (sends and returns)**: add a Reverb, Delay or empty bus with "＋ Bus" in the mixer. With a track selected, it also gets a send to the new bus. Set how much each track sends with the knobs under "Sends"; "Pre" makes a send pre-fader, so the track's volume and pan don't change it. A bus has its own effects, volume, pan and mute, and stays audible while tracks are soloed, so a soloed track keeps its reverb. The bus's × deletes it along with every send to it.

**Mastering effects**: "＋ Effect" has three more effects, for any track, bus or the master:

- **Multiband**: splits the signal at two crossovers into low, mid and high bands and compresses each with its own threshold.
- **Stereo Width**: mid/side width (0% is mono, 100% leaves the image alone, 200% doubles the side signal).
- **Limiter**: a brickwall limiter with 5 ms look-ahead. Gain drives the signal into a ceiling it never exceeds; the look-ahead delays the sound by 5 ms.

**Sidechain**: pick another track in a Compressor's or Multiband's **Sidechain** menu, and it compresses when that track is loud instead of when its own input is. Put one on a bass or pad and pick the kick's track, and they duck under every kick (a Multiband listens to the same band of the kick in each of its bands). The sidechain hears the track after its effects and before its fader, so a muted track (a ghost kick nobody hears) or a turned-down one still works. A track can't listen to itself or to a track that listens to it, as that would make a loop. Deleting the track a compressor listens to sets it back to its own input.

**Gate and modulation**: "＋ Effect" also has these four:

- **Gate**: below Thresh, turns the sound down by Range. Attack sets how fast it opens, Hold how long it stays open after the sound drops away, and Release how fast it closes.
- **Chorus / Flanger**: a swaying delay that thickens the sound (Chorus) or sweeps a comb filter (Flanger). Rate is how fast it sways, Depth how far, and Feedback how much comes back round (negative flips its phase). The right side sways a quarter cycle behind the left, to spread the sound.
- **Filter**: low-pass, high-pass or band-pass. Cutoff sets the frequency and Reso the peak around it (its Q).
- **Tremolo / Auto-pan**: moves the level (Tremolo) or the position (Auto-pan) up and down. The shape is Sine, Triangle or Square. With Sync to tempo on, a cycle lasts a note length from 1/16 to 2 bars; with it off, Rate sets it in Hz.

Chorus / Flanger and Tremolo take their sway from the playhead, so starting playback part-way in, or exporting, sounds the same.

**Parametric EQ**: an EQ of up to 8 bands, each a Bell, Low shelf, High shelf, High-pass or Low-pass. Its panel draws the frequency response as a curve. Drag a band's point to change its frequency and gain, scroll over the point to change its Q, and double-click empty space to add a bell there. Each band's row has its on/off switch, shape, Freq, Gain and Q knobs and × to remove it; "＋ Band" adds one.

**Spectrum analyser**: **View ▸ Spectrum Analyzer** shows the master's frequency spectrum (an FFT over about 85 ms). With a track selected, the track's own sound (after its volume and pan) is drawn over it in the track's colour.

**Guitar amp**: the **Amp** effect in "＋ Effect" puts a guitar, recorded or from the Guitar plugin, through a valve amp and speaker cabinet: noise gate → input filter → valve preamp stages (4× oversampled) → tone stack → a power amp whose supply sags → cabinet and microphone.

- **Model**: Clean (one stage), Crunch (two), Lead (three) or High Gain (four). More stages distort more and keep the low end tighter.
- **Cabinet**: 1×12 open back, 2×12 or 4×12 closed back, or no cabinet for a direct signal.
- **Knobs**: Gain, Bass, Mid, Treble, Presence, Mic (bright at the cone's centre, darker at its edge), Gate (Off disables it) and Level.

**Mastering presets**: the master's "Mastering" menu replaces the master effects with a chain: Streaming (EQ, Multiband, Width and Limiter for about −14 LUFS), Loud (heavier, for club tracks) or Gentle (light compression and a safety limiter). ⌘Z undoes it.

**Loudness meter**: the master shows loudness as EBU R128 / ITU-R BS.1770 define it: Momentary (400 ms), Short-term (3 s), Integrated (gated, since playback started) and Peak (the highest sample since playback started, red above −1 dB). It resets each time playback starts.

## Exporting

Open the Export window from the File menu, or from the right-click menu of a track name or a clip. It can write four things:

- **Mixdown**: everything you hear, through the master bus, in one file.
- **Stems**: one file per audible track, written to a folder you choose and named `Song - 01 Track.wav`. Every stem starts at zero and has the same length, so they line up when dropped into another DAW. Master effects and volume are left out. Files with the same names are overwritten.
- **Track**: the selected track as it sounds when soloed.
- **Clip**: only the selected clip, over its own length.

Files are WAV, AIFF or FLAC, at 16 or 24-bit or 32-bit float (FLAC at 16 or 24-bit only: it is lossless, so it sounds exactly like the same export as WAV, only smaller). MP3 is there too, at 128, 192, 256 or 320 kbps and up to 48 kHz. It drops detail to make files small, so keep a WAV or FLAC of your master as well. **Normalize** measures the export first, then sets its level. **Peak** scales it so its loudest peak reaches the level you set, in dBFS. **Loudness** brings its integrated loudness (EBU R128) to a LUFS target: a preset (Streaming −14, Apple Music −16, broadcast −23, Club −9) or any value. Loudness never lifts the peak over the peak ceiling; when that stops it short, the status bar says so (add a Limiter to the master to go louder). Stems are normalised by peak only, and all get the same gain, so the balance between tracks stays as mixed. After an export, the status bar shows the file's loudness and peak. **Dither** adds a faint noise before rounding to 16 or 24 bits, so quiet fades don't distort. The metronome is never exported.

**MIDI**: **File ▸ Export MIDI…** writes every instrument track that has notes to one `.mid` file (SMF format 1). **Export Track as MIDI…** in a track name's right-click menu writes only that track, and **Export Clip as MIDI…** in a MIDI clip's right-click menu writes only that clip, starting at beat 0. The tempo and time signature, with their changes, and the track names are included. Notes after a clip's end are left out and notes that run past it are cut there, as in playback. Tracks playing a drum kit use the General MIDI drum channel (channel 10).

## Recording

Press R on an audio track to arm it (for MIDI on an instrument track, see "MIDI keyboard" below), start recording with ⏺ or the R key, and stop with Space. With no armed track, Audio3ditor records into the selected audio track, or into a new track if none is selected. The first time, macOS asks for permission to use the microphone.

**Input channels and recording several tracks**: the button such as "1+2" in an audio track's header (right of I) and in the mixer chooses the input channels the track takes: a stereo pair (1+2, 3+4 …) or one channel (1, 2, 3 …). It is 1+2 unless you change it, and 1 on a device with a single input channel. Arm several audio tracks and record, and each records its own channels at the same time, such as vocals on 1 and guitar on 2. Monitoring plays each track's own channels too, and the input meter right of ⏺ shows the level of the channels the armed tracks take.

While a track is armed the input device is open, and a meter right of ⏺ shows its level. Press **I** in the track header or the mixer to monitor the input: you hear the microphone or guitar through the track's effects, volume, pan and sends, even when stopped, and the track's meter shows it. Monitoring needs the input and the output at the same sample rate. Listen on headphones rather than speakers, or it feeds back.

A recording goes where the song was when you played it. Audio3ditor lines it up from the output's and the input's timestamps, so the delay of the buffers is made up for. If it still sounds late against the click, set **Recording offset** in Audio Settings to move recordings that many milliseconds earlier.

- **Count-in**: right-click the Click button and set Count-in to 1 or 2 bars to hear that many bars of clicks before recording starts, in the tempo and time signature where it starts. While it counts, "Count-in" shows under the position.
- **Punch in and out**: turn on **Punch** in the transport to record only inside the loop range (Shift-drag in the ruler). With the playhead before the range, playback starts there so you can play along into it.
- **Loop recording**: record with Loop on to go round the loop range and record a take on each pass. Every take goes in a take lane under the track, and the track plays the last. Drag across a take lane to play that take there instead (snapping to the grid, or freely with ⌥), or click it to play the whole take; the lanes light up where each take plays. The seams crossfade over 10 ms. What plays on the track is ordinary clips, which you can move and trim as usual. **Flatten**, in the take lanes' header, keeps those clips and removes the take lanes. Time inserted or deleted before the takes moves them with it; time inserted or deleted across them flattens the track's takes.

**MIDI keyboard**: a MIDI keyboard plays the armed (R) instrument track, or else the selected instrument track, through its synth, drum kit or guitar, straight away and even when stopped. Arm an instrument track (or select one with no audio track armed) and press ⏺ to record MIDI: the notes you play become a MIDI clip from the start of the bar of the first to the bar line after the last. Notes go where the song was when you heard it, and the count-in and punch in and out work as for audio. Recording MIDI with Loop on gathers every pass into one clip. Edit the recording in the piano roll afterwards.

**Pitch bend, modulation and the sustain pedal**: the keyboard's pitch bend, modulation wheel (CC 1) and sustain pedal (CC 64) play as you play, and a MIDI recording keeps them in the clip. Keys let go while the pedal is down sound on until it comes up. The pitch bend goes up to 2 semitones either way, and modulation deepens the synth's LFO: up to half a semitone of vibrato with the LFO on pitch, 50% with it on volume, an octave with it on the cutoff. The synth and the guitar respond; the drum kit ignores the pedal and the bend. The button at the left of the lane under the piano roll switches it between velocity, pitch bend, modulation and the sustain pedal. In a controller lane, click to add a point (snapped to the grid, ⌥ to place it freely), drag one to move it, and double- or right-click it to remove it; each value holds until the next point. MIDI files import and export them too.

## Audio settings

File ▸ Audio Settings… (⌘,) picks the output device for playback, the input device for recording, the MIDI input (all of them unless you choose one), the sample rate and the buffer size. Press **Refresh Devices** after plugging in a MIDI keyboard. Smaller buffers respond sooner but need more of the CPU: raise the size if playback crackles. The settings are kept for the next launch. When the chosen device is missing, or is unplugged while playing, Audio3ditor switches to the system's default device.

## Keyboard shortcuts

| Key | Action |
| --- | --- |
| Space | Play / stop |
| R | Record |
| Return | Go to start |
| ← → | Move the playhead by one grid step |
| S | Split at the playhead |
| L / K | Loop / metronome |
| T | Tap tempo (tap twice or more and the tempo follows) |
| M | Add a marker at the playhead |
| ⌥← / ⌥→ | Previous / next marker |
| ⌘← / ⌘→ | Move the selected clips earlier / later by the grid |
| ⇧⌘← / ⇧⌘→ | Move the selected clips earlier / later by a bar |
| ⌘↑ / ⌘↓ | Move the selected clips to the track above / below |
| ⌘L | Set the loop region to the selected clips |
| ⌫ | Delete the selected clips (or notes) |
| ⌘A / Esc | Select all clips / clear the selection |
| ⌘Z / ⇧⌘Z | Undo / redo |
| ⌘C / ⌘V / ⌘D | Copy / paste at the playhead, keeping the spacing / duplicate after the selection |
| ⌘T / ⇧⌘T | Add an audio / instrument track |
| ⌘N / ⌘O / ⌘S / ⇧⌘S | New / open / save / save as |
| ⌘I / ⌘E / ⇧⌘E | Import audio / export the mixdown / export stems |
| ⌘, | Audio settings |
| Tab | Mixer / Editor |

## Project files

`Name.a3d` is a folder. `project.json` holds the tracks and clips, and `audio/<id>.wav` (32-bit float) holds the source audio. Sources never change once written, so saving writes only the new ones.

**File ▸ Open Recent** lists up to 10 projects you opened or saved lately. One that can't be found is greyed out. **Clear Menu** empties the list.

**Autosave and recovery**: while a project has unsaved changes, it is written every 2 minutes to `~/Library/Application Support/Audio3ditor/Autosave/` (only new source audio is written each time). Saving, or closing it without saving, removes that copy. If the app crashes or is forced to quit and leaves an autosave behind, the next launch asks "Recover unsaved changes?". **Recover** opens the last autosave (still unsaved, so save it to keep it) and **Discard** throws it away.

## Licences

Audio3ditor is under the MIT licence. **Help ▸ Third-Party Licenses…** opens, in your browser, the list of the open-source libraries built into it and their licences.

## Updates

On launch, at most once a day, Audio3ditor reads the latest GitHub release's `update.json` to see whether a newer version is out. If one is, the status bar says so and **Help ▸ Download Audio3ditor …** opens the release page (with Homebrew, run `brew upgrade --cask audio3ditor`). **Help ▸ Check for Updates…** checks at any time, and clearing **Check for Updates Automatically** stops the check on launch. The check is a plain HTTP request whose User-Agent gives the app's name and version; nothing is downloaded or replaced automatically.
