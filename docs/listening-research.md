# MPX listening research

23 December 2026 · Primary sources for the first library, playback and offline workflow

**The first thing to prove is that the listener gets the copy they chose.** A collector should be able to recognize a particular pressing by its sleeve, start it on one device, change speakers, go offline and still know which recording is playing. A listener who usually presses Shuffle should get the same continuity without having to learn about pressings.

## How to read the evidence

This is a targeted desk review. It pairs first-person accounts with product manuals, developer notes and cataloguing rules. It also draws on a published collector study and an archive. Reports identify real tasks and potential failures. They cannot establish prevalence, current defects or causes. Documentation describes intended behavior. Release notes date changes. The proposed MPX behaviors and checks below are design judgments.

No applications, private collections, devices or participants were examined. No tests or benchmarks were run. The web index exposed excerpts of the MusicBee notes and forum discussion, but the full pages did not open. JRiver's detailed wiki was unavailable, so the JRiver evidence uses its own product documentation and a device maker's configuration guide.

## 1. Recognize the collection before pressing Play

**Listener accounts.** In [a discussion about moving from streaming to ownership](https://www.reddit.com/r/musichoarder/comments/1y0zpx8/finally_making_the_switch_to_owning_my_own_music/), the poster wants to keep shuffling nearly 2,000 liked songs and finds rebuilding a library daunting. A respondent scans individual records so the wear on their own copy survives on screen. One values an existing listening habit, the other a particular object. Both have something to lose during import.

**Physical collecting and art.** Three sources answer different questions.

- **Why handle records?** Fernandez and Beverland's [ethnography of vinyl collecting](https://www.emerald.com/ejm/article-abstract/53/6/1152/101702/As-the-record-spins-materialising-connections?redirectedFrom=fulltext) draws on 26 interviews and observation at collecting and store events. The published abstract connects physical handling with attachment to music, objects and other people. The sample spans three English-speaking countries. It cannot tell us whether a simulated shelf will delight digital listeners.
- **What does a sleeve tell us?** The [V&A's cast recording archive](https://www.vam.ac.uk/blog/museum-life/original-cast-recordings-in-the-theatre-and-performance-archives) shows how the original London *Rocky Horror Show* sleeve carries the visual language of the production. Art can identify a particular performance as well as a title.
- **Which picture distinguishes the release?** [Discogs' image rules, §13.1](https://support.discogs.com/hc/en-us/articles/360005006874-Database-Guidelines-13-Images) require a match to the release and favor identifying label art when the sleeve is generic. Booklets can carry further evidence. These are cataloguing rules, not a survey of taste.

**MPX proposal.** Keep the owner's selected scan pinned to the copy. Keep front, back, disc and booklet images distinct. Show the source of each image in the inspector. [Navidrome's artwork lookup](https://www.navidrome.org/docs/usage/library/artwork/) illustrates why precedence matters when folder images, embedded art and remote matches disagree. Preserve originals and generate thumbnails separately. Leave a missing cover identifiable by text.

**Proposed study.** Compare a cover-led shelf and a compact browser with the same collection, search and playback actions. Counterbalance which appears first. Ask listeners to find a familiar pressing among near-identical covers, then let them browse or stop. Record wrong editions, time to first play, voluntary revisits and what prompted recognition. Ask what felt personally theirs. Longer browsing alone could mean confusion. Keep a direct route to shuffle in both views.

## 2. Distinguish an album, a release and a copy

**Conflicting reports.** [Navidrome issue #2220](https://github.com/navidrome/navidrome/issues/2220) describes different albums by one artist collapsing under the same title. The collector wanted to keep the original titles. [Issue #4926](https://github.com/navidrome/navidrome/issues/4926) describes the inverse, including an example where tracks from one set carried inconsistent release dates across formats. In [discussion #5119](https://github.com/navidrome/navidrome/discussions/5119), two transfers of the same vinyl release merit separate choices even with the same release identifier.

**Catalogue and product rules.** MusicBrainz distinguishes a [release group](https://musicbrainz.org/doc/Release_Group) from [an individual issue with ordered media and tracks](https://musicbrainz.org/doc/Release). [Roon's grouping guide](https://help.roonlabs.com/portal/en/kb/articles/editing-and-grooming-your-collection) explains why a bonus track can defeat automatic matching and how listeners can group versions manually. [Navidrome's persistent ID documentation](https://www.navidrome.org/docs/usage/configuration/persistent-ids/) records a consequential change in 0.65.0. The default album fallback dropped release date, while libraries scanned with the former default retain that rule on upgrade. Two installations on the same version can therefore group files differently.

**MPX proposal.** Give each imported copy a stable internal identity. Keep the release, disc and track position, recording reference, transfer or mastering notes and file location separately. Use tags and external identifiers as evidence for grouping. Preserve raw values and the reason for each inferred match. Grouping should change presentation without deleting a copy, retitling an album or redirecting a playlist. Offer a reversible split or merge when evidence conflicts.

**Proposed import checks**

| Controlled example | Required outcome after import and a second scan |
| --- | --- |
| Same artist and title, two confirmed issue IDs, different artwork | Both remain selectable with their own art. A playlist pinned to one still plays that issue. |
| Two-disc compilation, mixed formats, different original song years, one confirmed release | One album retains disc order and the original years. Missing dates stay unknown. |
| Two transfers of one pressing, same release ID and different audio | One release offers both transfers. Choosing one survives restart. |
| Conflicting tags without reliable identifiers | The interface exposes uncertainty and the conflicting fields. A manual correction survives rescanning. |

## 3. Make the scope of every edit visible

**Opposing needs.** A [Navidrome user asks for protection from any tag, cover or play-count writes](https://github.com/navidrome/navidrome/discussions/3802). A [Roon user wants the corrected tags in the file](https://community.roonlabs.com/t/how-to-modify-the-tag-of-music-files-with-roon/178964) so the work travels. In a separate [Roon discussion about source preference](https://community.roonlabs.com/t/how-do-i-play-my-own-files-not-tidal-all-the-time/315436), one person wants their own rip while another would prefer an available higher-resolution alternative. Resolution alone cannot identify the desired version.

**Product rules.** [Roon stores metadata edits in its database](https://help.roonlabs.com/portal/en/kb/articles/faq-will-roon-alter-my-audio-files-or-tags-in-any-way-when-i-import-them). [Apple Music on Mac](https://support.apple.com/guide/music/change-song-and-cd-information-mus2561f46f8/mac) documents that editing information can rename the file with automatic organization enabled. Apple's [removal guide](https://support.apple.com/en-us/102344) distinguishes freeing space on one device from deleting a library entry across synced devices.

**MPX proposal.** Start with a read-only source. Make the destination explicit before saving an edit. Use separate actions for a catalogue correction, a device-only override and writing tags to a selected writable copy. A file write needs a preview of affected copies, unsupported fields and any path changes. A higher sample rate should never silently replace a pinned transfer.

**Proposed check.** Record paths, whole-file digests, original tag values and artwork digests for isolated fixtures. Edit the phone copy offline while another client changes the catalogue title. Reconnect twice. Both values must survive at their intended scopes. Verify the source and sibling copy byte for byte. Reopen an explicitly retagged working copy in an independent reader and compare decoded samples, custom fields and images. Removing the download must leave the server entry and playlist intact.

## 4. Keep the library usable when storage disappears

**Report and subsequent documentation.** In [Navidrome discussion #3310](https://github.com/navidrome/navidrome/discussions/3310) a listener reported emptied playlists and ratings after scanning with a missing mount. The maintainer explained why checking for an empty directory could fail if even one unrelated file remained. The later [Missing Files guide](https://www.navidrome.org/docs/usage/library/missing-files/) describes retaining missing records to preserve references. The [matching guide](https://www.navidrome.org/docs/usage/configuration/persistent-ids/) also warns about moving and retagging in one scan.

**MPX proposal and check.** Distinguish an unavailable source, an incomplete scan and an item confirmed absent. Start with a rated track in two playlists, then simulate a disconnected volume, a directory containing one unrelated file and an interrupted scan. Restore the source and scan twice. Require the same copy references, positions, ratings and counts, with no duplicates. For a simultaneous move and retag with two plausible matches, retain the unresolved reference for review.

## 5. Preserve the listener's place across devices

**Product rules.** [Spotify Connect](https://support.spotify.com/us/article/spotify-connect/) separates the controller from the device producing sound. The [transfer API](https://developer.spotify.com/business/documentation/web-api/reference/transfer-a-users-playback) warns that ordering with other player calls is not guaranteed. [JRiver Media Network](https://www.jriver.com/thenet.html) describes independent zones playing different selections concurrently. [foobar2000's playback FAQ](https://www.foobar2000.org/FAQ) distinguishes a shuffled sequence from random selection and describes shuffling albums while keeping their tracks in order.

**Listener reports.** In [Spotify's queue transfer discussion](https://community.spotify.com/forum/en/discussion/5599199/queue-changes-after-switching-devices-with-spotify-connect), people describe repeated tracks and a queue reverting to an earlier point. The API warning suggests a test case. It does not establish the cause of those reports.

**MPX proposal.** Opening a remote should attach to the current player. Moving playback should be a separate explicit action. Transfer the exact order already chosen by shuffle, queue entry IDs, chosen copy, current position, pause state and pending additions together. Preserve intentional repeated entries. Identify which output a volume or skip command will affect.

**Proposed check.** Queue A, B, A and C, pause on the second A and transfer. Delay an old controller's update, retry the transfer and submit one addition twice with the same request ID. Require the second A to remain paused, C to remain next, the addition to appear once and the other zone to stay untouched. Repeat while playing and with the target unavailable. A failed transfer should leave the original player in control. Record transfer gap, overlap, position error and time until both displays agree.

## 6. Make an offline promise the listener can verify

**Report versus release.** In [a June 2024 Plexamp thread](https://forums.plex.tv/t/plexamp-offline-functionality-broken/879294), search failed after disconnection and a previously found track reportedly tried to stream despite a download. The developer described a narrower offline model then. The [Plexamp 4.50.3 release notes](https://forums.plex.tv/t/plexamp-v4-50-3-ready-or-not/942338/1) in September 2026 describe local search, local queues, complete-album browsing and automatic retention of recently played music. The historical complaint is a useful regression scenario.

**MPX proposal.** Distinguish a deliberate download from evictable cache. Show playable track counts, completeness, stored quality and space used on this device. Resolve availability again at Play, including from an old search result. Keep device-only edits through a refresh.

**Proposed check.** Pin an album, interrupt its last track and disconnect. Show the incomplete count. Open an earlier result, seek, restart offline, search and queue a complete track. Confirm playback from local bytes with no server dependency. Apply cache pressure and verify pinned tracks survive. Reconnect, resume the partial transfer, verify integrity and replay the synchronization event. Require one complete album with the same local edits and no duplicated history.

## 7. Let friends contribute without taking over

**Product rules and listener request.** [Spotify Jam](https://support.spotify.com/uk/article/jam/) documents link invitations and host controls over playback and volume. A listener describes [a mistaken selection replacing the shared queue](https://community.spotify.com/forum/en/discussion/7073840/additional-jam-controls) and requests narrower guest controls. [YouTube Music's uploads guide](https://support.google.com/youtubemusic/answer/9716522?hl=en) illustrates a separate boundary. A shared playlist may contain an uploaded track that recipients cannot play.

**MPX proposal and check.** Start a session by explicit invitation. Give a guest the ability to append a permitted selection. Check that replacing the queue, changing volume, browsing private files and downloading the host's collection remain unavailable without separate grants. Repeat after revocation with a previously opened link. An unplayable entry should explain its status without exposing private paths. A shared image or song card grants no playback rights.

## 8. Explain the sound and keep advanced controls discoverable

**Listener trade-off.** In [a Roon playback discussion](https://community.roonlabs.com/t/how-do-you-set-up-roon-to-get-bit-perfect-playback/134769), a listener asking for bit-perfect playback also wanted to avoid volume jumps on shuffle. Those are distinct goals. Applied gain changes samples even when the source format is lossless.

**Product and hardware documentation.** [Roon's Signal Path](https://help.roonlabs.com/portal/en/kb/articles/signal-path) distinguishes processing it can describe from what happens beyond the hardware handoff. [foobar2000's change log](https://www.foobar2000.org/changelog-old) documents toolbar access to output, ReplayGain and DSP presets. [JRiver's audio controls](https://jriver.com/audio.html) include channel conversion and Audio Path inspection. [Naim's DAC-V1 setup guide, p. 3](https://media.focal-naim.com/naim/file_manager_files/produits/old-products/dac-v1/setup-and-configurations-instructions/naim-dac-v1-jriver-configuration-0.pdf#page=3) documents a concrete compromise between larger buffers and slower control response for that setup.

**Customization friction.** [MusicBee's 3.0.6132 release notes](https://www.getmusicbee.com/help/release-note/) describe quick layout changes and panel arrangement. In [a virtual-tag discussion](https://getmusicbee.com/forum/index.php?topic=44013.0), a listener could preview a color rule but had to select the new display field separately in the destination panel.

**MPX proposal.** Show the output and active processing in one concise line. Expand it to reveal source, delivered format, decoder, effective gain, sample-rate conversion, channel mapping and the last verified boundary. Preview a layout change in the panel it affects. Make reverting the layout independent of playback settings.

**Proposed checks**

- Use a known PCM reference encoded as FLAC. Compare delivered bytes for direct streaming, then compare independently decoded samples at matched rate, depth and channel order with the player's pre-output capture. [Xiph's FLAC test mode](https://www.xiph.org/flac/documentation_tools_flac.html) provides an additional stream integrity check. None of these checks verifies the DAC output.
- Apply known nonzero gain and verify both the sample change and the displayed reason. Vary buffering under the same network impairment and report dropouts alongside pause and seek latency. Separate software acknowledgement from measured audible response.
- Ask a novice to play an album and a collector to show its edition and active processing. Switch layouts during playback. Verify unchanged queue, output and DSP, then restore the prior view. Record missed controls and unintended changes.

## Evidence to retain for the first milestone

Use one reproducible fixture manifest across import, playback, handoff and offline recovery. Include expected release relationships, ordered queue entries, original artwork and audio checksums, plus the actions that change each copy. Keep the expected results independent of the scanner's own output.

For each run record the build, device or simulator, library size, storage and network conditions, cold or warm state, repetitions and failures. Report median and p95 latency with sample counts, peak memory, CPU and bytes transferred. Distinguish first visible results from usable search, first decoded samples from audible output, and generated catalogue scale from real audio ingestion. Publish only synthetic fixtures and non-identifying measurements. Leave unmeasured boundaries explicitly open.

## Metadata workflows in foobar2000

A [collector separating vinyl transfers](https://www.reddit.com/r/foobar2000/comments/neyapm) wanted a way to choose the medium before browsing artists. That is a useful test for MPX. Select those copies, add a custom field named Medium with value Vinyl, then choose Medium, Album artist and Album as the three columns. Preserve the album title and artist spelling.

The [Album List documentation](https://wiki.hydrogenaudio.org/index.php?title=Foobar2000%3APreferences%3AAlbum_List) describes independent branches for multiple values. [Facets documentation](https://wiki.hydrogenaudio.org/index.php?title=Foobar2000%3APreferences%3AFacets) and a [community implementation](https://www.reddit.com/r/foobar2000/comments/1y1pqcq/facet_browser_a_facetsstyle_library_browser_for/) illustrate configurable fields, counts and split values. MPX tests that a recording with two genres is discoverable under either genre and counted once under each. Saved views store criteria so new matches can appear on a later scan.

These examples establish recurring use cases. They do not measure listener preference or prove feature parity. MPX currently has no foobar2000 expression interpreter or file-renaming scripts. [Organizer guide](organizing.md)
