# MPX ownership and commercial rights

U.S. research note · 23 December 2026 · No license selected or granted.

**Goal.** Let listeners inspect, modify and self-host MPX while reserving commercial use for separate permission. Keep the prototype private while defining that boundary. A restriction on business use rules out calling the public version open source under the [OSI definition, §§1 and 6](https://opensource.org/osd). Use *source-available*.

## What publication would change

Copyright covers original program expression. Others can independently implement the same idea or method. For AI-assisted work, record human design expressed in code, selection and revisions. Prompts alone do not establish authorship of generated output. See the U.S. Copyright Office on [software](https://www.copyright.gov/register/tx-programs.html) and [AI outputs](https://www.copyright.gov/newsnet/2025/1060.html).

Even without a project license, [GitHub Terms D.3–D.6](https://docs.github.com/en/site-policy/github-terms/github-terms-of-service#d-user-generated-content) allow viewing and forking public repositories on GitHub. Making a repository private later [leaves existing forks and copies intact](https://docs.github.com/en/repositories/managing-your-repositorys-settings-and-features/customizing-your-repository/licensing-a-repository).

| Example to evaluate | Consequence for MPX |
| --- | --- |
| [PolyForm Noncommercial 1.0.0](https://github.com/polyformproject/polyform-licenses/blob/1.0.0/PolyForm-Noncommercial-1.0.0.md?plain=1) | Permits private listening and certain institutional uses. Its separate distribution grant allows copies subject to notices. Review paid redistribution explicitly. |
| [Business Source License 1.1](https://mariadb.com/bsl11/) | Home production use needs an appropriate additional grant. Each version converts to open-source terms by the earlier of its change date or four years after first public distribution. Commercial control would expire for that version. |

## Rights needed from contributors

GitHub D.6 generally applies posted repository terms to contributions unless a separate agreement supersedes them. A [DCO sign-off](https://developercertificate.org/) certifies submission rights under the indicated open-source terms. It provides no separate authority to relicense a patch commercially.

Before accepting patches, identify each rights holder and secure permission to offer the code under both personal and commercial terms. The [Apache individual CLA, §§2–4](https://www.apache.org/licenses/icla.pdf) illustrates explicit sublicensing, patent and employer provisions. If considering ownership transfer instead, review the [signed writing requirement in 17 USC §204](https://www.copyright.gov/title17/92chap2.html).

## Prototype boundaries

- **Python and SQLite.** If bundling Python, retain [PSF and applicable third-party notices](https://docs.python.org/3/license.html) and summarize changes to Python. The [standard library wrapper](https://docs.python.org/3/library/sqlite3.html) uses a separate [public-domain SQLite core](https://www.sqlite.org/copyright.html). Check extensions individually.
- **Optional FFmpeg and ffprobe.** Keep executables user-installed. Before bundling or linking, check the exact build for [LGPL or GPL obligations, including source availability](https://ffmpeg.org/legal.html). Builds using [`--enable-nonfree`](https://ffmpeg.org/doxygen/trunk/md_LICENSE.html) cannot be redistributed.
- **Optional Playwright.** Keep [Apache-2.0 test tooling](https://raw.githubusercontent.com/microsoft/playwright/main/LICENSE) and [browser binaries](https://playwright.dev/docs/browsers) out of releases. Review each separately if packaging changes.
- **Audio.** Owning a copy [does not convey copyright (§202)](https://www.copyright.gov/title17/92chap2.html#202). Clear [composition and recording rights separately](https://www.copyright.gov/circs/circ56a.pdf). Use original test tones and original artwork with documented provenance. Exclude personal media, lyrics and covers from releases.

## Before release

**Reversible steps.** Inventory authorship, dependency versions, build flags and notices against a local package. Keep outside feedback to issue descriptions pending contributor terms.

**Questions for counsel.** Should paid hosting, device resale, internal business use and paid support each require permission? Which contributor grant preserves future commercial licensing? What rights would remote group playback and public artwork previews require in each market?
