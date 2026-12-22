---
name: stats
description: >
  Report how this repo's coding-agent sessions used Entire Graph and what
  happened after each lookup. Use when the user asks about graph usage, token
  savings, or the modeled balance, or invokes /entire-graph:stats. Local only.
---

# Entire Graph stats

Run this report for a user who asks about usage. Keep it out of routine coding
tasks. Summarize the observed behavior first and explain the assumptions
behind any estimate.

## Run the report

```sh
entire graph stats --repo .                       # headline, last 30 days
entire graph stats --repo . --since 7d --verbose  # breakdown and assumptions
entire graph stats --repo . --since all --format json
entire graph stats --repo . --transcript "$session_path"
```

The report reads existing Claude Code transcripts under
`~/.claude/projects/<repo-path-slug>/` or `$CLAUDE_CONFIG_DIR/projects/`.
It also finds Codex rollouts for this checkout under `$CODEX_HOME/sessions/`
(default `~/.codex/sessions/`). It makes no network or model calls. Local summary caching can be disabled
with `--no-cache` or relocated with `--cache-dir`.

Use `--sessions-dir <path>` to override discovery or `--transcript <path>`
to narrow the report to one session. Claude includes subagent transcripts.
Codex subagents count as separate sessions. These
flags are mutually exclusive. If there are no sessions, give the scope and
window checked. Use `--since all` to distinguish an empty time window from
missing transcripts when appropriate.

## Report observed follow-up

1. Give the scope, time window, and number of observed Graph locate results.
   The report classifies `query`, `search`, `neighbors`, and `impact` results.
   With no locate results, say so and omit rates.
2. Report re-query, read of a named file, no follow-up, censored, error, and
   ineligible rates. The headline combines the last two. All classes share
   one denominator. In JSON use the six top-level `graph_locate_*` class
   counts, excluding read subcategories, call counts, and bytes.
3. For usage detail, use `--verbose` or JSON to break down Graph calls by
   verb and exploration calls by kind (Read, Grep, Glob, shell searches
   and reads). Label transcript-reported token usage as session totals.

Report incomplete calls and ambiguous batch output separately when present.
These commands count toward use, but their bytes stay outside the model.
Polls and waits add no lookup. A batch consumes one window slot.

The window covers the next five tool calls issued in the same transcript
after delivery. Another lookup or search counts as a re-query if it comes
before a qualifying read. A read of a named file can overlap the delivered
lines, cover a different region, have unknown span, or be shared across
results. Path suffix matching can confuse files with the same name or miss
extensionless files. Subagent calls stay in their own transcripts.

An error or a result naming no file located nothing. A transcript ending
before five calls with no qualifying follow-up is censored. Only a complete
window with no qualifying event counts as no follow-up. Neither outcome
establishes that Graph avoided an exploration call.

## Explain the signed modeled balance

Use `modeled_balance_est_tokens` and preserve its sign. If
`sessions_with_savings_comparison` is zero, report the comparison as
**unavailable**. An available zero can reflect gains and losses cancelling.

Include the number of sessions with both result types, their locate results
(`comparable_graph_locate_results`), and the number credited
(`modeled_balance_credited_results`). The model assumes each no-follow-up
result in those sessions replaced one exploration result of that session's
average size. It subtracts the bytes of **all** locate results in those
sessions and estimates one token per four bytes. A negative balance means
the returned Graph bytes exceeded the assumed replacement bytes.

The transcripts cannot establish causal or billed savings. The separate
legacy 1:1 model in `--verbose` assumes every locate result replaced one
exploration result. Avoid using the legacy `estimated_savings_*`, positive-only
percentages, or graph-first fields as evidence of savings or adoption.

## Claude Code status line

The opt-in `entire graph statusline` command shows the current session and
its subagents. When HEAD is indexed it includes node and edge counts.
Gross coverage (`gross_covered_est_tokens`) compares each successful
lookup's output size with the combined size of the distinct existing files
it names, counting only positive differences. This says nothing about how
much of each file the agent would have read. Net uses the signed modeled
balance above when a comparison is available.

`entire graph setup` can offer to install the status line interactively.
`--statusline` opts in explicitly and `--no-statusline` skips installation.
Reporting usage requires no configuration changes.
