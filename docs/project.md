# MPX project brief

I want one private music app for a collection I own. I want to open a folder and listen immediately, then connect a library or another device without changing how I browse or play. This is my product vision. I count a capability as delivered only when its acceptance checks have evidence for the named build and platform.

## What I want to hear and see

Preserve my originals, editions, duplicate copies and multi-disc order. Make a large library fast to browse by sleeve, song, artist or tag. Show local credits, notes, artwork and timed or plain lyrics. Tell me what is missing. Let me review imports and edits before publication.

Prioritize uninterrupted, faithful playback. Keep processing off by default. Give me optional EQ, level-matched comparisons, accessible controls and a clear description of the output path. Let me keep verified albums and playlists offline, with exact versions, order and repeats intact.

## One app, four independent roles

I want to combine roles on one device or run them separately with only the permissions each needs.

| Role | Responsibility |
| --- | --- |
| Server | Index and serve an authorized library without needing an audio device or graphical login. |
| Client | Play a local, saved or streamed recording through the chosen output. |
| Session | Keep the queue, current occurrence, position, play state and output ownership independent of any open screen. |
| Controller | Browse and direct a selected session. Opening a controller must never start playback or steal output. |

Give agents a documented CLI for discovery, search, queue inspection and playback control. Use explicit session targets, stable machine-readable results, meaningful exit codes and revision checks. Default to read-only access. Require specific authorization for changes.

## How I want changes delivered

Let each user opt into a private update channel, including alpha and nightly, independently. Show the proposed version, compatibility and rollback path. Verify provenance and artifact hashes before installation. Keep the last working version when verification fails.

Make merge-driven GitOps configurable. One private writer reconciles the approved signed revision and immutable image. A merge alone grants no deployment authority. Keep admission, ownership, policy, health and recovery checks in force.

## Evidence I require

- **Library and sound.** Measure indexing and search at scale. Interrupt an import and reconnect it. Verify original hashes, offline restart and edit isolation. Compare decoded samples and joins against independent references. Record physical output tests separately.
- **Continuity.** On a real phone and desktop, transfer playing and paused sessions both ways. Test duplicate entries, stale commands, disconnection and recovery without double playback.
- **Delivery.** Extend the [private release workflow](release.md) to account for every installable, including desktop packages, portable HTML, Android, CLI, server image and application and storage charts. Record platform, source, checksums, signature status, clean install, upgrade and rollback. Mark unavailable or untested targets explicitly. Prove two users can choose different channels and reject a tampered update.
- **Operations.** Demonstrate one writer, drift repair, failed rollout recovery and rollback. [Restore](recovery.md) media and catalog into empty storage, verify both and play a restored recording. Keep private evidence of the running digest and health.
- **First use.** Publish a five-minute guide with captioned images captured from the actual build using approved demo media. Have a new listener follow it from installation through first play, queue control and offline replay. Check keyboard and screen reader access. Exercise the same session with the agent CLI.

## Exclusions

I want no public library endpoint, unsolicited lookups, telemetry, paid infrastructure, bundled credentials, private inventory or personal media in releases or examples. Avoid new runtime dependencies. Never infer device fidelity, installation success or live recovery from a build or simulation alone.
