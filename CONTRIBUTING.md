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
any of those change. Use [#62](https://github.com/snaraj/mpx/issues/62)
only for the collection performance workstream.
[Issue #67](https://github.com/snaraj/mpx/issues/67) tracks this guide.

Use GitHub's native fields on the issue and PR. If Project access is unavailable,
link to #61 and record pending membership there until verified.

| Field | Selection |
| --- | --- |
| Assignee | The person responsible for the next step |
| Project | MPX · Product and delivery |
| Milestone | Use the target milestone. [Alpha · End-to-end qualification](https://github.com/snaraj/mpx/milestone/5) (#5) applies only to this alpha. |
| Type labels | `enhancement`, `bug` or `documentation` for changes. Use `roadmap` for umbrellas. Use `qualification` alone or alongside a change type. |
| Area label | Choose an existing area such as `area: collection` |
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
  After retargeting a stacked PR, recheck its base and verify the closing link
  in GitHub. For example, PR #57 into `main` uses `Closes #63` and references #62.
- Re-read the latest body before editing. Keep existing changes, review links
  and original test evidence. Append corrections and reruns under the exact
  full SHA tested. Earlier results belong to that revision.
- Follow [local checks](docs/ci.md). Report the build, platform, commands,
  results, skips and limitations. State the failure mode, detection signal
  and rollback. For example, finding half an album after an interrupted import
  signals a partial publication. Explain how to restore the prior catalog.
- Record post-merge, device and release checks separately. Link the proof or
  name the pending check and its owner. A synthetic import can pass while
  recovery on a live share still needs testing. Remove current-work labels
  on closure and keep the outcome, milestone and evidence available.
- Share only redacted, reproducible evidence. Omit credentials, hostnames,
  local paths, personal media, catalog data and raw logs.
- Before Ready and again before guarded merge, verify independent approval
  of the exact head SHA, passing required checks and resolved review threads.
  Recheck all three after a new commit.
