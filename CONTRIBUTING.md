# Contributing to the MPX server

Start with an issue describing one observable outcome. For a bug, include a
minimal synthetic reproduction, the expected result and what happened. For a
feature, state who benefits, the scope, non-goals and a check that would prove
it works. See the [server role](docs/project.md#one-app-four-independent-roles)
and [contribution rights](docs/ownership.md#rights-needed-from-contributors)
before proposing code.

For example, an interrupted import should leave the catalog unchanged until
publication. Retry the same synthetic input twice and check that two readers
see one complete recording with the original digest. Track testing on a real
share separately if the reproduction used local pipes.

## Track the work

The [server roadmap #61](https://github.com/snaraj/mpx/issues/61) is the
source of truth. Keep a link to each scoped issue there with its assignee,
current status, blockers, next check and evidence link. Update the entry when
any of those change. Link web work to the
[web parent #62](https://github.com/snaraj/mpx/issues/62).
[Issue #67](https://github.com/snaraj/mpx/issues/67) tracks this guide.

Use GitHub's native fields on the issue and PR. Ask a maintainer to set fields
you cannot edit. Project access is pending. Track work in #61 until the
Project is confirmed, then link the same items.

| Field | Selection |
| --- | --- |
| Assignee | The person responsible for the next step |
| Project | MPX · Product and delivery (pending) |
| Milestone | [Alpha · End-to-end qualification](https://github.com/snaraj/mpx/milestone/5) (#5) |
| Type label | One of `enhancement`, `bug`, `documentation`, `qualification` |
| Area label | `area: <area>`, for example `area: server` |
| Priority label | `priority: P0`, `priority: P1` or `priority: P2` |
| Status label | `status: planned`, `status: active`, `status: review`, `status: blocked` or `status: verify` |

Keep one current priority and status. Link dependencies with **Blocked by**
and **Blocking**. Link the umbrella for context and keep its remaining
acceptance checks visible. Move work awaiting qualification to `status: verify`
and record what still needs testing.

## Prepare a pull request

- Reserve the first body line for a campaign when supplied. Preserve it when
  editing. Keep the scope, non-goals, alternatives, reasons for the choice and
  what would make you revisit it.
- Only a PR targeting `main` that completes a scoped issue uses one
  `Closes #<number>` line. Use `Refs #<number>` for partial work, other bases,
  dependencies and umbrellas. Never auto-close an umbrella from a PR or commit.
  For example, PR #57 into `main` uses `Closes #63` and references #62.
  Both #61 and #62 stay open.
- Re-read the latest body before editing. Keep existing changes, review links
  and original test evidence. Append corrections and reruns under the exact
  full SHA tested. Earlier results belong to that revision.
- Follow [local checks](docs/ci.md). Report the build, platform, commands,
  results, skips, limitations and rollback. For a catalog change, state how to
  restore compatible data. Separate synthetic results from live verification.
- Share only redacted, reproducible evidence. Omit credentials, hostnames,
  local paths, personal media, catalog data and raw logs.
