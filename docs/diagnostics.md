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
