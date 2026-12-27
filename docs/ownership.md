# MPX usage and contribution rights

No project license has been selected or granted. Check the applicable
permissions before using, modifying or distributing the software.
See [GitHub’s licensing guide](https://docs.github.com/en/repositories/managing-your-repositorys-settings-and-features/customizing-your-repository/licensing-a-repository).

## Rights needed from contributors

Use issue descriptions for feedback while contributor terms are pending.
Before accepting a patch, identify the rights holders and confirm permission
for both personal and commercial distribution. Record authorship, dependency
versions, build flags and notices for each package.

## Packaging and media

- **Python and SQLite.** If bundling Python, retain [PSF and applicable third-party notices](https://docs.python.org/3/license.html) and summarize changes to Python. The [standard library wrapper](https://docs.python.org/3/library/sqlite3.html) uses a separate [public-domain SQLite core](https://www.sqlite.org/copyright.html). Check extensions individually.
- **Optional FFmpeg and ffprobe.** Keep executables user-installed. Before bundling or linking, check the exact build for [LGPL or GPL obligations, including source availability](https://ffmpeg.org/legal.html). Builds using [`--enable-nonfree`](https://ffmpeg.org/doxygen/trunk/md_LICENSE.html) cannot be redistributed.
- **Optional Playwright.** Keep [Apache-2.0 test tooling](https://raw.githubusercontent.com/microsoft/playwright/main/LICENSE) and [browser binaries](https://playwright.dev/docs/browsers) out of releases. Review each separately if packaging changes.
- **Audio.** Owning a copy [does not convey copyright (§202)](https://www.copyright.gov/title17/92chap2.html#202). Clear [composition and recording rights separately](https://www.copyright.gov/circs/circ56a.pdf). Use original test tones and original artwork with documented provenance. Exclude personal media, lyrics and covers from releases.
- **The icon.** Original artwork made for MPX. Its [origin and tools](icon.md#where-he-comes-from) are on its own page.
