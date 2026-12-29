# When Play is silent

MPX starts with diagnostics off. Open **Settings → Developer** in the
desktop or Portable player and choose **Enable diagnostics**. A small dot
on Settings marks the recording. Close Settings and repeat the action.
You can also use Play at the bottom of Settings.

1. Return to **Developer**. The latest play shows its newest events first.
   Choose **All operations** to see whether the collection was loading too.
   Search by stage or choose **Failures only**. Times are relative to capture.
2. Choose **Stop** to freeze the recording. Events still expire five minutes
   after capture. Capture stops automatically after 15 minutes.
3. Choose the attempt, then **Preview report**. This snapshots the selected
   operation or window, including events hidden by search or failure filters.
   Review the complete text. **Show summary** switches to a readable account.
4. **Copy** shares the reviewed text through the clipboard. If the browser
   blocks copying, use its Copy command on the selection. In a browser that
   supports downloads, **Save JSON Lines** saves the structured version as
   `mpx-incident.jsonl`. In the native Mac window copy the JSON Lines
   into a new plain-text file instead.
5. **Clear** discards the buffer and preview. Active recording continues for
   the remaining session time. **Turn off and erase** ends recording and clears
   this window. Reloading or quitting also loses the report, including crashes.

Share the reviewed snapshot with a support person or a tool you choose.
Clipboard sync, external tools and downloaded files can retain their own
copies. No background reader, account or upload is involved. The local
[history](history.md) setting is independent.

## Interpret a report

Each UTF-8 line contains a version, source, sequence, relative milliseconds,
report-local operation number and a fixed event name. Operation zero marks
the report boundaries. The last line counts omitted events across the capture.
A missing footer or a loss count means the report may be incomplete. The
player holds at most 1,024 rows, reserving up to 64 for the first failure and
the preceding events. The screen lists the newest 50 matches. Preview includes
the entire selected set.

The list and summary distinguish two reasons for missing events. Events
**expire** after five minutes. If the buffer fills sooner, new events
**overwrite** older ones. The counts cover the whole recording session,
even when you preview one attempt.
An event retained with the first failure counts only once, when its last
copy disappears.

In the JSON Lines footer, `lost` is the total of `expired` and `overwritten`.
For example, 960 expired and 1 overwritten means only one event was displaced
by a full buffer. `critical_lost` counts failures within the total. A report
with no loss omits the breakdown. Older reports with loss and no `expired`
field combined both causes in `overwritten`.

| Observation | What to check |
| --- | --- |
| A command was sent without a reply | Check the connection and server. Client time includes both network and server delay. |
| Audio bytes arrived but the decoder failed | Check the input format and try another known-good file. |
| The scheduler waited for more audio | Check delivery timing. A simultaneous refresh alone cannot establish the cause. |
| An output block was submitted | Check the output route. Submission alone cannot establish audibility. |
| System playback took over | The browser may hide decoding and device details. Treat missing stages as unknown. |

A decoder may need several reads before it can produce a block. The first
eight startup reads have individual markers. **Further startup reads
omitted** means later read durations are unknown. Time from the first bytes
to the first PCM block includes any additional input waits.

The report excludes filenames, personal metadata, audio, endpoints, grants,
wall-clock dates and original error text. Relative timings still reveal
activity, so prefer one attempt. Search text stays in the view. Nothing
from the report is sent to the server or used to reconstruct playback.

## Share live with a local reader on Mac

Use this when a trusted tool needs to follow a new attempt as it happens.
For a single reviewed report, use **Preview report** instead. A live reader
gets each new operation in this window, including concurrent library work.
It can retain or forward the events. Use an offline reader you control and
check its data policy first.

1. Launch the native Mac executable with a pipe to the program you choose.
   This example uses a local line reader to display exactly what it gets.
   Adjust the path if you installed the app elsewhere.

   ```sh
   MPX_DIAGNOSTICS_PIPE=1 /Applications/MPX.app/Contents/MacOS/MPX | cat
   ```

2. Open **Settings → Developer → Enable diagnostics**. Choose **Share live**
   and confirm **Share live** in the Mac prompt. A ring around the recording
   dot marks sharing. Starting a recording alone sends nothing.
3. Close Settings and reproduce the problem. Return to **Developer** to
   see the time remaining or choose **End sharing**. Local recording can
   continue. **Clear**, **Stop**, disabling recording, hiding the document,
   switching sources or leaving the player also end sharing. Ending cannot
   recall events already sent.
4. Sharing lasts at most five minutes and ends with the recording if that
   happens first. The reader must be connected at launch. Relaunch for
   another grant, including after cancelling the Mac prompt. Files, terminal
   output without a pipe and the older `MPX_DESKTOP_EVENTS=1` mode cannot
   start a live session. Portable keeps the manual snapshot workflow.

A local AI adapter can launch the same executable with standard output
connected to an anonymous pipe and read UTF-8 JSON Lines. It needs no access
to the library or the screen. The pipe has no command input. A session
opens with `live.begin`. Only operations started after consent appear.
For example, the following three synthetic rows show a rejected attempt.

```jsonl
{"v":1,"src":"client","seq":0,"ms":0,"op":0,"event":"live.begin"}
{"v":1,"src":"client","seq":1,"ms":110,"op":1,"event":"play.requested"}
{"v":1,"src":"client","seq":2,"ms":113,"op":1,"event":"output.failed"}
```

Use `op` only within this stream. Times are milliseconds since consent.
Read through `live.end`, without waiting for the app to quit. A sequence gap,
`live.incomplete`, a missing end or a timeout means evidence may be missing.
Revocation is immediate. If you end sharing with events still waiting,
the reader gets an incomplete report. Allow at most five minutes even
if the app is asleep. Silence is inconclusive.
The recorder sends no heartbeat. It checks for new events twice a second.
It ends sharing on overflow, including more than 32 new rows in one tick,
more than 4,096 event rows overall or a failed nonblocking write. A reader
that exits is detected at the next write. These limits protect playback.

If the player exits between checks, the reader can keep earlier lines but
may miss the final failure or even the entire attempt. A missing end marker
alone cannot tell you why sharing stopped.

## Catalog startup

A catalog publication notice on standard error is best effort. On Unix
the writer checks readiness without waiting and can skip a full pipe.
On Windows the notice is limited to a terminal. A missing notice alone
cannot tell you whether startup failed. Check a real media read separately.
