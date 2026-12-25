# System media controls

In the hosted or portable player, open **Settings** and choose **Devices**. Turn on
**System playback controls** to share track information and enable
controls. Start playback in MPX first.
Supported browsers can then expose Play, Pause, Previous, Next and seeking
to a phone lock screen, headset, keyboard or a paired car display.
Which controls appear depends on the browser, operating system and device.

## Privacy

The option starts off. Turning it on shares the playing title, artist,
album, playback state, duration, position and playback rate with the
system through the browser’s Media Session API. This includes offline
copies and their edited titles. Anyone who can see a connected display
may see these details. MPX supplies no artwork, media URLs, library
identifiers or playlist names through this API.

The preference applies to this browser profile and site, including other
tabs on the same origin. If the preference cannot be read, sharing stays
off. Turning it off clears MPX’s metadata, position and action handlers
without pausing the music. Browsers can still provide their own basic
controls or page information. A paired device may retain previous details.

## Playback and handoff

Controls follow the recording playing on this device. Browsing an album
does not change them. A tab controlling another player cannot take over
through a headset button. After handoff the old player releases its session.
Offline controls use the local player, including offline playlist order.
Relative seeks use the device’s requested interval or ten seconds.

The browser may suspend playback, throttle updates in the background,
or require a tap in MPX to resume. If the session ends, the page closes
or the streaming lease expires, return to MPX to start again.

This is browser integration. MPX does not install a CarPlay or Android Auto
app, provide a dashboard library browser, or establish a connection to a
vehicle. Set up playback and privacy preferences while parked.
