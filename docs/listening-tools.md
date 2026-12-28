# Listening tools

[Diagnose a playback problem](diagnostics.md) in **Settings → Developer**. Recording starts off.

Open **Settings** in the player that is producing sound. Start with a familiar
recording at a low volume. Changes affect playback on this player. The source
files, saved audio, tags and shared queue stay intact.

In the library player, [private listening history](history.md) is a separate
opt-in under **Settings → History**. It works with audio processing off.

## Explore a control

Hover over a control or move to it with Tab to read its help. Switches describe
both On and Off. Move the pointer onto the help box to keep reading. Press
Escape to dismiss a visible tip, then Escape again to close Settings.

On touch screens, choose **Help** at the top of Settings. The guide starts
with your current tab, followed by the common player controls. Use **Done**
to return. Reading the guide leaves the sound and undo history unchanged.

## Start with a comparison

The [Mac app](macos.md) and the browser player include the controls. For a
standalone copy, run `make portable` from the project root and transfer just
`.local/MPX Portable.html`. The file includes the processor, styles and controls.
Open it in a browser that runs local JavaScript. Select **Choose files** or,
where supported, **Open folder**. Pick a recording and open **Settings**.
The [portable guide](portable.md) covers offline storage and mobile file pickers.

On first use, leave **A** at its default, with **Processing** off. Select **B**,
choose **Warm** from the top menu and press **Play** in the footer. Switch
between **A** and **B** during the same passage. Listen for the bass and the
edge of the vocal. Adjust **Preamp** by ear if one version sounds louder.
Check the footer for **FLAC** or **Media** with **Processing** in B and
**Bypass** in A. See [playback paths](#playback-paths-and-limits) if you
see a different status.

Use Tab to reach controls, Enter to open Settings, Space to toggle a checkbox
and arrow keys to move a focused slider. **×** closes the dialog and
returns focus to Settings. Closing keeps your edits. Most sound adjustments
turn Processing on immediately. Built-in presets replace the entire selected
slot and enable Processing. Save any settings you want to keep first.

## Compare the same passage

Open **Compare** while a track is playing here. Set A and B to different
profiles first, for example the original and Warm. Select **Measure 3 seconds**
during a steady passage. MPX measures the same short input through both profiles
in memory. For level changes alone it measures the passage once and applies
each gain mathematically. With effects it records a separate unprocessed
stereo pair in memory and checks the input sample by sample. If the browser
skips samples, MPX discards the comparison and asks you to measure again.

Review which one measured louder. Choose **Match** to reduce just
that slot after its effects. Switch A and B on the same recording and listen
for changes in tone, image and dynamics. Lower your volume before clearing a
large trim, editing a profile or reloading the player. These actions end the
temporary match. Preset files stay unchanged.

The method uses ungated K-weighted energy based on
[ITU-R BS.1770](https://www.itu.int/rec/R-REC-BS.1770-5-202311-I/en).
It estimates a difference for this excerpt. Silence, unsupported rates,
interrupted captures and differences over 24 dB cannot qualify. Effect state
starts fresh for each comparison. Timing and the passage can influence the
estimate. This measurement does not report an integrated loudness for the
recording. The source buffers remain on this device. No audio is saved.
See [iZotope’s gain matching example](https://izotope.com/community/blog/master-faster-tips-learned-from-years-using-ozone)
for why level differences can affect listening judgments.

Use **Devices** for [optional system playback controls](media-controls.md).
Use **Icon** to [choose how the MPX icon looks](icon.md#six-icons).

## 36 ways to use the controls

### Compare and recover settings

1. **Hear the original.** Clear **Processing** to bypass the whole chain while keeping its settings. Switch it back on to audition the same adjustments.
2. **Keep a reference.** In **Presets**, choose **Copy A to B** before experimenting in B. Copying replaces the other slot. Each slot remembers its own bypass state.
3. **Reverse a listening decision.** Use **Undo** and **Redo** for edits, slot changes and preset operations. A continuous slider drag counts as one change. The window keeps up to 40 undo steps.
4. **Start over in one slot.** **Reset** restores the selected slot to its bypassed defaults. The other slot and named presets survive. The **Flat** preset loads neutral settings with Processing on.

### Shape the overall tone in Equalizer

Both slots start with a 0 dB preamp, Auto headroom on, all bands at 0 dB
and an empty filter list.

5. **Sketch a broad curve.** The initial ten faders each set a group of nearby bands to one value. The 31.5 Hz group covers 20 through 40 Hz. Moving a group replaces any finer adjustments inside it.
6. **Correct one frequency region.** Choose **31 bands** and scroll horizontally if needed. Each third-octave fader from 20 Hz to 20 kHz moves independently in 0.1 dB steps over ±12 dB.
7. **Remove one adjustment.** Double-click a fader to zero its band or group. Switch to the fine view first to preserve neighboring bands.
8. **Isolate the graphic EQ.** **Flatten EQ** zeros all 31 gains. The preamp, parametric filters, stereo controls and effects retain their settings.
9. **Match levels for comparison.** Use the slider or number field to trim **Preamp** from −24 to +12 dB. Entering a value gives repeatable comparisons across slots.
10. **Allow for overlapping boosts.** Leave **Auto headroom** on to subtract the estimated maximum combined EQ boost from the preamp. A +4 dB peak with a −2 dB preamp gives about −6 dB effective preamp. Later stages can still raise peaks.
11. **Try a warmer balance.** **Warm** adds 1.5 dB through 160 Hz and cuts 1 dB from 5 kHz upward. Use the fine view to back off a boomy note.

### Correct a specific problem in Filters

Use **Add filter** for up to 12 entries. Each starts as an enabled 1 kHz bell
at 0 dB with Q of 1. Frequency spans 10–22,000 Hz and Q spans 0.1–18.
Bells and shelves accept ±18 dB. Higher Q narrows a bell or notch and can
add resonance near a shelf or pass filter cutoff.

12. **Bring a voice forward.** Try **Vocal focus**. Its two bells cut 1.5 dB at 260 Hz and add 2 dB at 2.5 kHz. Toggle each filter to hear its contribution.
13. **Fill out a thin recording.** **Deep bass** starts with a +3.5 dB low shelf at 95 Hz. Adjust the shelf frequency to change how far into the bass the lift extends.
14. **Adjust brightness.** **Air** starts with a +2.5 dB high shelf at 8.5 kHz. Use a negative shelf gain to soften a bright recording.
15. **Reduce rumble.** Choose **High pass** and raise the cutoff gradually. Check that the lowest musical notes still have weight.
16. **Locate high-frequency noise.** Lower a **Low pass** cutoff temporarily to hear where hiss or harshness recedes.
17. **Target a steady hum.** Set **Notch** to the measured frequency, such as 50 or 60 Hz. Raise Q to spare nearby notes.
18. **Audit a correction.** Clear the checkbox beside a filter to bypass it without losing its values. Use **Remove** when you have finished comparing.

### Inspect a stereo recording

For channel checks, start with **Balance** centered, **Stereo width** at 100%
and **Crossfeed** at 0%. These are the defaults in **Flat**.

19. **Check mono compatibility.** Choose **Mono sum**. Each ear gets the average of left and right. Listen for sounds that become unusually quiet.
20. **Check channel orientation.** Choose **Swap left and right** to reverse the image. A sound that follows the swap is in the recording or upstream signal.
21. **Examine a single channel.** **Left only** and **Right only** send the chosen channel to both ears. Compare the two to locate a one-sided fault.
22. **Hear the differences.** **Side signal** plays half the channel difference with opposite polarity at the two outputs. Identical centered material cancels. A mono source can sound silent here.
23. **Test the width of a mix.** In **Stereo** or swap mode, sweep **Stereo width** from 0% for mono through 100% for the original width to 200% for extra separation. Check the result in mono.
24. **Center an uneven image.** **Balance** attenuates one output. At −100% the right output is silent. At +100% the left is silent.
25. **Soften hard panning on headphones.** The **Headphones** preset starts at 28% crossfeed. The opposite channel passes through a 700 Hz low-pass filter. At 100% the deepest bass blends almost equally into both ears.

### Control peaks and add movement

26. **Listen at night.** **Late night** combines compression and soft clipping. It starts at a −26 dB threshold, a ratio of 3 to 1, 8 ms attack and 240 ms release.
27. **Tame loud passages.** In **Dynamics**, enable **Compressor** and lower the threshold until the louder sections settle. Use less compression if the performance loses contrast. Compression can add latency.
28. **Preserve the onset of a note.** Lengthen attack to let more of the initial hit through. Adjust release until the level recovers naturally between hits.
29. **Round sharp peaks.** **Soft clip** shapes loud samples at the end of the chain. It can add audible distortion and provides no true-peak guarantee.
30. **Thicken a sustained sound.** Under **Effects**, raise **Chorus** mix a little. Its short delay moves around 16 ms. Adjust **Rate** for slower or faster movement.
31. **Hear a single reflection.** Raise **Echo** mix and change **Delay** from a short doubling effect to a distinct repeat. There is one delayed tap. Set either effect's mix to zero to bypass it.

**Reset** turns off the compressor and soft clip and sets both mixes to zero.
Enable **Compressor** to reveal its controls. Its knee is fixed at 6 dB.

| Control | Starting value | Range |
| --- | --- | --- |
| Threshold | −18 dB | −60 to 0 dB |
| Ratio | 3 to 1 | 1 to 1 up to 20 to 1 |
| Attack | 15 ms | 0–200 ms |
| Release | 180 ms | 10–1,000 ms |
| Chorus mix and rate | 0% and 0.6 Hz | 0–50% and 0.1–5 Hz |
| Echo mix and delay | 0% and 160 ms | 0–50% and 10–600 ms |

### Read the graph and meters

32. **Preview a correction while bypassed.** The line shows the combined graphic and parametric EQ with effective preamp. It excludes stereo processing, dynamics and effects. The caption shows effective preamp and flags estimated peaks over +0.1 dB. The estimate checks narrow resonances between plotted points.
33. **Locate energy during playback.** The bars behind the curve show the live left output spectrum. Center **Balance**, set **Crossfeed** to zero and choose **Right only** to inspect the other channel through the same display.
34. **Compare loud hits.** **Peak** holds the largest sampled magnitude observed across either channel. Click the meter readout to clear the hold before replaying a passage.
35. **Compare sustained levels.** **RMS** summarizes both channels over the current short measurement window. Use the same passage and playback volume for each comparison.
36. **Check cancellation risk.** Correlation **r** approaches +1 for closely matching channels and −1 for opposite polarity. A dash appears when either measured channel has no energy. Confirm what you hear with **Mono sum**.

**Boost capped** means that with Auto headroom off, the player has reduced
the effective preamp to keep the estimated combined EQ peak at +12 dB. Lower
the preamp or trim overlapping boosts. **Above range** counts active filters
and adjusted bands at or above half the current sample rate. The player skips
those corrections at this rate and keeps them in the profile.

The meter runs only while Settings is open and a supported audio path is
available. It samples 2,048-frame windows and can miss brief peaks. A held
peak at or above 0 dBFS highlights the readout. Lower **Preamp** and replay
the passage. Speaker volume, DAC output, true peaks and integrated LUFS
require separate measurement.

## Keep and exchange profiles

Under **Presets**, enter a unique name and select **Save preset**. Recall a
name from the top menu or the saved list. **Remove** deletes that named
snapshot. The player keeps up to 16 names, both slots and the selected slot in
local browser storage. The history lasts for the current window. If storage
fails, export a copy before closing. Portable audio storage is separate.

Edit in one window at a time. If the player detects that another window has
changed the stored settings, it stops saving your edits. Export each slot you
want to keep before reloading. Compare the exported settings with the newly
loaded ones in a spare slot.

**Export text** selects version 1 JSON for the current slot. Copy the text to
keep it. To transfer settings, select the destination slot, paste into
**Preset text**, choose **Review import**, inspect the summary and then choose
**Apply to A** or **Apply to B**. Review leaves playback unchanged. Check the
estimated EQ peak, any gain reduction and any skipped corrections at the
current rate. Applying replaces the whole slot. Editing the text requires a
fresh review.

For a small Equalizer APO example, try this in a spare slot at low volume.

```text
Preamp: -3 dB
Filter 1: ON PK Fc 2500 Hz Gain -2 dB Q 1.2
Filter 2: OFF HS Fc 8500 Hz Gain 1 dB
```

The result has one active bell and one disabled shelf. APO imports enable
processing and turn off Auto headroom. An omitted preamp defaults to 0 dB.
The reader accepts one optional preamp, comments beginning with `#` and up to
12 filter lines including disabled entries.

| Filter codes | Fields after frequency |
| --- | --- |
| `PK`, `PEQ` | Gain and Q |
| `LS`, `LSC`, `HS`, `HSC` | Gain and optional Q |
| `HP`, `LP` | Optional Q |
| `HPQ`, `LPQ`, `NO`, `NOTCH` | Q |

Optional Q defaults to about 0.707. Unsupported directives such as includes,
channel selection and graphic EQ lists cause rejection. The input limit is
65,536 UTF-16 code units. MPX JSON requires a complete profile with 31 band
values, finite numbers in range and no extra or duplicate fields.

## Playback paths and limits

Follow the footer when a control seems to have no effect.

| Footer | What reaches the processor |
| --- | --- |
| **FLAC** | The [continuous decoder](gapless.md) shares one processing chain across compatible joins. It accepts known-length 16-bit or 24-bit mono or stereo FLAC from 8 to 192 kHz when the browser supports that rate. Adjacent tracks need the same rate and channel count. |
| **Media** | The browser can connect its media element to Web Audio. Playback of MP3, AAC, WAV, Opus and other formats depends on the browser, container and operating system. |
| **This player · 48 kHz preview** | The graph uses a reference rate until a playback path supplies its own. Start playback with Processing enabled and check the footer again. |
| **System playback · bypass** or **Processing unavailable · bypass** | The native Mac player leaves system media playback outside Web Audio. A failed processor setup can also lead to bypass. Try a compatible FLAC and check the footer again. |

A browser can suspend its audio engine. If the engine cannot resume,
MPX pauses playback. Press **Play** to retry. Applying an imported preset
may be the first time the player learns the actual sample rate. If the rate
changed since the preview, select **Review import** again before applying.

The processing order is EQ and preamp → stereo → compressor → chorus → echo
→ soft clip. The player smooths live adjustments and briefly crossfades
replacement stages. On the Media path, seeking during playback clears the
old effect tails.

Choose the physical output in the operating system.
The displayed rate belongs to the audio context. Hardware may resample it.
Exclusive device access, automatic device profiles, ReplayGain scanning and
VST or other external plug-in hosting are outside this panel.

## Verify the behavior

The [Settings code](../web/sound.js) defines the controls and meters.
The [profile reader](../web/profiles.js) defines the defaults, limits and
import rules. The [audio processor](../web/dsp.js) defines the signal path
and calculates the response curve.

Use a spare browser profile for these manual checks so both slots are free.

- **Persistence** — Open Settings on a paused track. Copy A to B, select
  **Warm** in B, save it under a new name and reload. Check that B returns,
  A retains its old settings and **Reset** in B leaves the saved name available.
- **Import safety** — Review the example above. Change its Q to 19 and check
  that Apply becomes unavailable. Review again and expect an error on line 2.
  The selected slot should still have its original values.
- **Offline playback** — Open the portable HTML offline. Play a compatible
  stereo FLAC and choose **Mono sum**. With both channels audible, expect
  correlation near +1. Clear the peak hold and check that it updates again.
  Repeat with a browser-decoded file. Record the footer path and rate each time.

With the [local test prerequisites](ci.md) and existing synthetic fixtures,
use these checks from the project root.

| Check | Coverage |
| --- | --- |
| `node tests/profiles.cjs` | Defaults, validation boundaries, malformed imports, JSON round trips, APO parsing, storage failures and conflicts between windows |
| `node tests/sound-check.cjs` | Chromium and WebKit. Offline renders check routing, response, transitions and effects at supported rates among 44.1, 48 and 192 kHz. The Settings tests block audio startup and check keyboard focus, reload, slot isolation, the queue and narrow layouts down to 320 pixels. |
| `make portable` followed by `node tests/portable.cjs` | Standalone player integration, local selection, playback and saved collection behavior |

Record skipped rates separately. Listening on the intended device and
capturing its output are separate hardware checks.

## Public precedents and evidence

### Documented features

- The foobar2000 [Graphic Equalizer](https://www.foobar2000.org/components/view/foo_dsp_xgeq) documents 31 third-octave bands and 0.1 dB steps. [MathAudio Headphone EQ](https://www.foobar2000.org/components/view/foo_headphone_eq) pairs numerical filter import with crossfeed.
- foobar2000's [Utility DSP Array](https://www.foobar2000.org/components/view/foo_dsp_utility), [Effect DSP](https://www.foobar2000.org/components/view/foo_dsp_effect) and [PCM/DSD PeakMeter](https://www.foobar2000.org/components/view/foo_pcm_dsd_peakmeter) illustrate balance, chorus, echo and peak hold.
- FabFilter documents [filter shapes](https://www.fabfilter.com/help/pro-q/using/bandcontrols), [precise entry](https://www.fabfilter.com/help/pro-q/using/knobs) and [A/B copying and undo](https://www.fabfilter.com/help/pro-q/using/undoredo). [Ableton Live's effects manual](https://www.ableton.com/en/manual/live-audio-effect-reference/) explains channel monitoring, width and compression.
- [Voxengo SPAN](https://www.voxengo.com/product/span/) brings spectrum, RMS and stereo correlation together for mix checks.
- The [Equalizer APO configuration reference](https://sourceforge.net/p/equalizerapo/wiki/Configuration%20reference/) describes the wider text format. The table above defines the subset accepted here.

### Listener accounts and download counts

Search excerpts from two Hydrogenaudio discussions give individual examples. A listener
[revised a headphone preset](https://hydrogenaudio.org/index.php/topic%2C70358.0.html)
after hearing excess energy around 50 Hz. A musician described
[saving frequently used DSP settings](https://hydrogenaudio.org/index.php/topic%2C84544.msg1020023.html)
for quick recall. These anecdotes illustrate why repeatable adjustments matter.

SourceForge listings checked in December 2026 showed weekly downloads of
[114,629 for Equalizer APO](https://sourceforge.net/projects/equalizerapo/),
[48,946 for Peace](https://sourceforge.net/projects/peace-equalizer-apo-extension/)
and [15 across the Bauer foobar2000 plug-in folders](https://sourceforge.net/projects/bs2b/files/plugins/Foobar2000%20plugin/).
The Bauer listing came from an older index capture. These figures can span
different weeks and distribution channels. They cannot establish unique users,
MPX usage or a preference ranking for individual controls. The five foobar2000
component pages above supplied feature descriptions without comparable totals.
Voxengo reported [236,994 SPAN downloads over the past year](https://www.voxengo.com/product/span/)
on its product page, a separate reporting period.
