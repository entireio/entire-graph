# Trust and security

This page states what Entire Graph reads, writes, executes, and sends over the
network, scoped precisely enough to be checked. Statements match the 0.4.0
release target and the implementation under `internal/`.

## Network

The built-in analyzer is local-only. During analysis it does not fetch remote
code, download grammars or models, call hosted APIs, resolve embeddings, or
send telemetry. Tree-sitter grammars are compiled into the binary. The
benchmark harness's clone phase and `entire plugin install graph` are the
networked operations, and both are explicit: one is a development tool, the
other is installation.

The [risk-gate GitHub Action](risk-gate-action.md) (`action.yml`) also uses the
network, outside the analyzer: on a CI runner it downloads a release archive
from this repository's GitHub releases, verifies it against `checksums.txt`,
and creates or updates one pull-request comment through the GitHub API, with
the token the workflow passes. It sends that token only over https (or http to
a loopback host, for its tests). The analysis it runs stays local.

## What it reads

- Repository content: the working tree (default for interactive queries) or
  committed objects via `git` (for `--head`, bulk streams, and `diff`/
  `commit`).
- Bounded local Git history, for co-change relations (`FILE_CHANGES_WITH`) and
  change analysis. History never leaves the machine.
- Structural Git metadata needed by those subprocesses. Before Git starts, the
  provider walks the resolved administrative/common directories and recursive
  alternate object stores from held handles, with fixed entry and
  resolver-relative-path bounds, and rejects mount points, off-volume redirects,
  and special files.
  Git's own fsmonitor daemon socket is permitted because every provider Git
  subprocess explicitly disables `core.fsmonitor`. Before those subprocesses
  start, inherited global and system Git configuration is disabled. Protected
  command-scope `safe.directory` entries authorize only the selected command
  directory and its ancestors (the exact repository-discovery candidates),
  never the unrestricted `*` value, so explicitly selected shared checkouts
  remain usable without trusting unrelated repositories. The bounded
  repository-metadata preflight rejects active repository-local
  `[include]` and `[includeIf]` sections, including in an enabled
  `config.worktree`, except a single plain `[include]` in the repository
  config that names a regular file beside it by bare filename; that file is
  opened with the same rooted checks and its contents are checked in Git's
  order. Repository-local configuration remains available for
  structural settings Git needs; active `core.worktree` paths are checked by
  the same rooted preflight. Active partial-clone/promisor configuration is
  admitted only when the Git that runs in the repository is proven to honour
  `GIT_NO_LAZY_FETCH`: Git 2.45.1 or newer, or, on an older release line,
  2.39.4+, 2.40.2+, 2.41.1+, 2.42.2+, 2.43.4+ or 2.44.1+ (git/git@7b70e9efb18c). Every
  provider Git subprocess sets `GIT_NO_LAZY_FETCH=1`, and those releases check
  it before starting any lazy fetch, so a missing promised object is a local
  read failure (reported as an unreadable file, or as a command error) and the
  promisor remote is never contacted; `GIT_ALLOW_PROTOCOL=` stays as a second,
  independent transport deny-list. Any other Git -- including 2.45.0, whose
  rename-detection prefetch ignores `GIT_NO_LAZY_FETCH` -- can inspect a local
  or UNC promisor URL before enforcing the transport deny-list, so partial
  clones are refused before Git starts. An unknown version is refused too. The
  version is probed by running `git version` in the repository directory, so a
  version manager that picks Git per directory is asked about the Git the
  provider will run there. At command scope the
  provider sets
  `core.fsmonitor=false`, `log.showSignature=false`, `log.mailmap=false`,
  `submodule.recurse=false`, and empty values for `core.excludesFile` and
  `core.attributesFile`; `diff.orderFile` is pinned to the platform null device.
  Configuration-derived external ignore, attribute, mailmap, and diff-order
  files are therefore not read or honored, and grep does not enter nested
  submodule worktrees. Machine-readable grep calls explicitly disable configured
  line numbers, columns, color, and full-name rewriting. Working-tree snapshot
  caching stays disabled instead of asking Git's conversion-aware status
  machinery to run repository-configured clean or process filters. Remaining
  configuration-derived structural limitations, including relocated ref storage,
  are recorded in `docs/parking-lot.md`. Adjacent setup helpers reuse a
  repository-bound validation receipt only within the current operation;
  validation results are not cached globally or persisted.
- Before Git recursively enumerates untracked worktree content, a bounded
  held-root preflight walks the complete directory tree without resolving a
  nested case-insensitive `.git` marker. A nested marker selects the bounded
  filesystem fallback only after the preflight finishes checking every other
  directory. Unreadable local subtrees retain the fallback's warned omission,
  while the preflight continues across every other reachable directory. A
  traversable redirect, mount boundary, cancellation, or traversal ceiling fails
  closed, with one exception on Linux: a directory that is itself a mount point,
  such as a sandbox's read-only bind mount inside the checkout, is never opened.
  The preflight then declines Git enumeration, the bounded filesystem fallback
  prunes that directory unread and discloses it as `W_WALK_MOUNT_SKIPPED`, reads
  of any path at or below it are refused, every read opens its file refusing
  any symlink or mount crossing on the way (so a directory replaced by a link
  after the listing cannot lead into the mount), neither the
  repository-ignore accounting walk nor the `.git` pointer sweep over pruned
  trees enters it, working-tree `git grep` is not used for that run, and
  Git-structured directories elsewhere in the tree are excluded as if a `.git`
  pointer inside the mount had named them. The skip is granted only on a fresh
  read of the mount table. A mount met below a directory already admitted, an
  unreadable mount table, a renamed repository root, and mount boundaries on
  other platforms still
  fail closed. Every earlier Git failure also passes through this safety gate
  before the filesystem fallback begins. Under Go's legacy Windows reparse-mode
  compatibility, mount points surface as symlinks instead; both filesystem
  fallbacks apply their no-follow rule before considering a directory entry.
  This prevents an untracked gitfile from making Git resolve a UNC or off-volume
  target before the post-listing Git-directory excluder can observe it.
- `unused` also lists the regular files Git tracks (and, for the working tree,
  the untracked files it does not ignore) and searches their text for the names
  of definitions, up to 16 MiB per file and 1 GiB outside the index. This
  includes files that `.graphignore` and caller ignore files keep out of the
  index. The metadata and worktree gates above run before Git lists anything.
  When they refuse, only indexed files are searched and
  `W_UNUSED_SCAN_INCOMPLETE` says so. Credential stores are left out by the
  built-in list, and so are Git directories and paths through a symbolic link.
  For a match outside the index, the answer says that the name occurs in such a
  file, without naming the file or quoting it. The warning can name files that
  were not searched.
- `stats` applies the same worktree safety gate before sampling on-disk file
  sizes. Transcript-derived top-hit paths are confined beneath the selected
  repository and measured with a final-component no-follow lookup; an unsafe
  worktree contributes no filesystem-size estimate.
- Repository-controlled Git ignore policy, including nested `.gitignore` files,
  `.git/info/exclude`, and per-worktree excludes, plus `.graphignore` and any
  `--ignore-file`/`--include-file` the caller passes.
  Caller-supplied ignore inputs are bounded to 1 MiB per file and 64 KiB per rule
  line. One listing retains at most 16,384 parsed external rules and observes at
  most 512 nested `.gitignore` and `.graphignore` files combined. A limit refusal is reported instead of
  truncating the policy and silently changing the indexed corpus, and so is a
  `.git` this process cannot read while resolving `info/exclude`: absence of a
  git directory degrades to "no exclude list", but a failure to READ one that is
  there is refused rather than dropping the repository's own exclusions. Nested
  worktree ignore files are confined to the repository and are not followed
  through a symlink that escapes it. When Git cannot enumerate a worktree, the
  bounded filesystem fallback applies the ignore files it can observe and emits
  `W_GIT_WORKTREE_FALLBACK`; Git-only policy may be unavailable, so the warning
  explicitly reports that excluded files can be present. Configuration-derived
  `core.excludesFile` is outside the effective policy in both the Git and
  fallback paths. The fallback's ignored-tree `.git`-pointer sweep stays beneath
  a held repository root and refuses redirects or mount points (including
  same-filesystem bind mounts on Linux); a refused directory is disclosed as
  `W_GITDIR_SWEEP_UNREADABLE_DIRECTORY`.
- Inherited repository-selection, attribute-source, and pathspec-control
  variables, every `GIT_TRACE*` output target, and Git for Windows'
  `GIT_REDIRECT_*` standard-stream targets are removed from production Git
  subprocesses. `GIT_TEXTDOMAINDIR` is removed too because Git probes it during
  startup. Those inherited values therefore cannot open an arbitrary path or
  socket (including a Windows UNC target) or replace explicit machine-command
  path semantics. When `GIT_CEILING_DIRECTORIES` is present during implicit
  discovery, the CLI applies usable absolute entries in-process. Entries before
  Git's first empty-list marker are canonicalized with a same-volume guarded
  walk; subsequent entries stay lexical as Git specifies. The CLI never gives
  Git the raw list, whose canonicalization could itself probe an off-volume or
  UNC path. If a pre-marker entry cannot be resolved without such a probe,
  implicit discovery fails closed. All selected-repository subprocesses
  discard it.
- `entire graph stats` reads Claude Code transcripts from
  `~/.claude/projects/<path-slug>/*.jsonl` or, when configured,
  `$CLAUDE_CONFIG_DIR/projects/<path-slug>/*.jsonl`. It also checks local
  rollout headers under `$CODEX_HOME/sessions/` (default `~/.codex/sessions/`)
  to find Codex sessions for the selected checkout and reads Cursor JSONL
  under `~/.cursor/projects/<path-slug>/agent-transcripts/` for that checkout.
  Cursor discovery skips symbolic links. Transcript commands are
  inspected as data and never executed. Use `--sessions-dir` or
  `--transcript` to override discovery. The command leaves transcripts
  unchanged. Pass `--no-cache` to disable local summary caching.
  `entire graph statusline` reads the current session's transcript and
  its subagents' transcripts for the same estimates.

### Credential-store path exclusions

A built-in exclude list keeps credential stores out of the provider's
working-tree and committed-tree source corpora. Within those corpora, unless a
caller deliberately re-admits one, a denied path is not parsed as source,
indexed, written to graph/search caches, returned in graph or search results, or
quoted in search context blocks.

This is a corpus and output boundary, not a promise that no local process reads
the underlying file or Git blob. Git-backed search acceleration can scan
tracked or committed blobs before credential-store path rules are applied to
its matches; denied matches are discarded before Entire Graph's content reader,
source parser, caches or responses. The `diff`, `analyze`, `commit` and
`checkpoint` families analyze requested Git ranges rather than the graph/search
corpus, so they can read credential-store paths and report content-derived
metadata about them. Those built-in operations remain local under the provider's
no-egress contract.

The list covers `.env` and its `.env.<environment>` variants, `.envrc`,
`.npmrc`, `.netrc`/`_netrc`, `.pgpass`, `.htpasswd`, `.pypirc`, `.dockercfg`,
`.boto`, `.git-credentials`, Docker's `.docker/config.json`, Kubernetes'
`.kube/config`, Terraform's `credentials.tfrc.json`, Google Cloud's
`application_default_credentials.json`, SSH private keys (`id_rsa`, `id_dsa`,
`id_ecdsa`, `id_ed25519`),
`credentials`/`credentials.{json,yml,yaml,ini,toml}`,
`secrets.{json,yml,yaml,ini,toml}`, key material and encrypted stores by suffix
(`.pem`, `.key`, `.pfx`, `.p12`, `.pkcs12`, `.jks`, `.keystore`, `.truststore`,
`.ppk`, `.kdbx`, `.asc`, `.gpg`), and files ending in `.yaml`, `.yml`, `.json`,
`.ini`, `.toml`, `.cfg`, `.conf`, `.properties`, `.txt` or `.enc` under a
directory segment named `secrets/` or `credentials/` at any depth. Matching is
case-insensitive. The Git, Docker, Kubernetes, Terraform, and Google Cloud
entries match at any depth and are file-only, so a same-named directory and its
descendants remain searchable.

Outside those file-only entries, matching retains Git-style path semantics. A
basename or suffix pattern can therefore match a directory segment; when it
does, that directory's descendants are excluded. For example, `*.key` also
excludes `pkg/client.key/**`. This behavior is intentional.

Classification is based on PATHS, not content: Entire Graph does not inspect a
file's bytes to decide whether an otherwise-unrecognized path contains a
secret. A credential store whose path gives no signal — `deploy/prod-values.yaml`
holding an inline API key — is not excluded. Its values are still redacted where
they would be shown, as the next section describes. Public halves (`.crt`, `.cer`,
`.pub`) are deliberately not excluded, and source code under
`internal/secrets/` or `pkg/credentials/` stays fully searchable.

The list is loaded after the repository's own exclude files, so a negation
inside the repository under analysis cannot switch it off, and before the
caller's `--ignore-file`/`--include-file`, so `--include-file` remains the way
to deliberately re-admit a path (a checked-in `.env.example` used as
configuration documentation, for example).

Because of that position the list only ever adds exclusions: it contains no
negation, so it cannot re-admit anything the repository itself excluded. The
bare `credentials` entry — the AWS CLI shape, `.aws/credentials` — is matched as
a FILENAME only for that reason: a directory named `credentials/` is neither
excluded by it nor re-admitted when the repository's own `.gitignore` or
`.graphignore` excludes it.

Both persistent caches (`index`/`query` snapshots and the streamed record
caches) key on a digest of the effective built-in rules, so a cache entry warmed
by a build with a different policy is not reachable — an entry written before
these rules existed misses instead of re-emitting the paths it named.

## What it writes

- When pending `DATA_FLOWS` evidence exceeds a 4 MiB accounting budget,
  the relation scan uses a private `entire-graph-flows-*` directory under
  the system temporary directory. Its SQLite database holds pending relation
  records, including identifiers, source paths and evidence details. Graph
  closes and removes it on success, failure or cancellation. A forced process
  termination can leave the directory behind. A spill failure aborts the scan.
- Derivative caches, under `--cache-dir`, else `ENTIRE_PLUGIN_DATA_DIR`, else
  (for most query commands) the per-user cache directory. Cache entries are
  compressed snapshots rebuilt from repository state; deleting them costs a
  rebuild, nothing else. Each complete committed-tree snapshot entry also gets
  a small uncompressed `<key>.counts.json` beside it, holding only its symbol
  and relation counts; it is written through the same confined directory walk
  as the entry, and `entire graph statusline` reads it through `os.Root`,
  bounded at 4 KiB, to show the graph's size.
- Complete committed search entries can also have a private `<key>.text`
  file. It contains path names, substring filters and independently
  compressed copies of eligible committed text. This includes lexical
  inputs without a semantic parser. The file is created with mode `0600`.
  Graph masks credential values before storing a text body or its
  substring filter. The index uses asterisks so neither a hidden value
  nor the word `redacted` in a display marker adds search matches.
  The rest of the file remains searchable. Committed queries apply the
  same masking when reading from Git. Graph stores neither a body nor
  a filter for binary files. Bodies larger than 4 MiB are omitted too.
  Such candidates can require the original reader. The same ignore rules,
  cache key and pruning policy apply.
  Treat the cache as sensitive as the checkout. The redactor is heuristic.
  Deleting this file leaves a usable graph and restores source scanning.

  Queries never modify repository source files. The
  cache directory you name is the trust boundary: it is resolved as given (a
  relative path against the checkout top level) and may itself be a symlink. A
  cache directory inside the work tree is listed in the clone-local
  `.git/info/exclude`, the only file outside the cache that caching writes. Everything below it is named by Entire Graph — a
  family, a version, and a SHA-256 digest. Writes open each family and version
  component, compare the held directory with the name's filesystem identity,
  and refuse symlinks, Windows junction and mount-point reparse entries, and
  identity swaps even when the redirect would remain inside the opened root.
  This intentionally drops the older behavior where an in-root family or
  version alias could work; allowing it would let a repository steer derivative
  bytes into `.git` whenever the cache root is a checkout. To relocate the
  cache, name the backing directory as the root or make the root itself a
  symlink. Reads remain confined by `os.Root`; query writes fall back cold on a
  refusal, while `index` reports it. Deletions (the stale staging sweep on the
  write path and `entire graph cache prune`) go through the same confined
  opens, never follow a link, remove only files whose names Entire Graph
  generates in its own families and version directories, and skip or refuse a cache inside a checkout
  whose Git metadata the provider refuses. This boundary covers repository-controlled
  entries and substitutions observable while a component is opened, not a
  concurrently running process with permission to rename an already-opened
  directory. `os.Root` intentionally keeps using that directory object after a
  move; portable Go cannot pin its lexical ancestry, and a process with that
  namespace authority can already move existing cache artifacts.
- `entire graph stats` can cache compressed per-file summaries under
  `<cache>/stats/` when the input contains at least eight transcript files
  or totals at least 1 MiB. Summaries can include repository roots and file
  paths named in lookup results. Use `--cache-dir` to choose the cache root
  or `--no-cache` to skip both reads and writes of cached summaries.
- `entire graph statusline` keeps transcript-derived state in its cache, under
  `<cache>/statusline/`: the session's figures, the per-session stats memo, and
  the resume checkpoints (`resume-*.json`), which hold tool-use and message IDs
  and the file paths that results named and reads touched. Files unused for a
  week are swept. The statusline directory and nested memo directories use
  the same redirect and identity checks as snapshot cache writes; reads,
  atomic writes and cleanup operate through held directory handles. A refused
  cache leaves the status line rendering without persistence.
- The [named Codex installer](agents.md#codex) confines writes and removals
  to `AGENTS.md`, `.entire/agent-guide.md` and the guide's directory. It
  rejects linked targets. The ownership comment in the live block carries
  no paths or user text. A checksum detects accidental edits to the comment.
  Removing a guide also requires matching both the generated content and
  the recorded digest after normalizing CRLF to LF. Directory removal is
  non-recursive. `setup detect` checks `PATH` without executing any host.
- Standard `setup` writes through three primary repository paths, disclosed in
  [agent activation](agents.md): `.entire/agent-guide.md` and managed blocks
  in `AGENTS.md` and `CLAUDE.md`. It also merges one Claude Code hook entry
  (skipped with `--no-claude-hook`) and, only when the user chooses it at the
  prompt or with `--statusline`, a `statusLine` into the per-user
  `.claude/settings.local.json` (the main checkout's, in a linked worktree,
  as Claude Code reads it, unless the main checkout is the home folder, when it
  is the worktree's own); that path is never followed through a symlink
  or hard link. When that file exists and no repository ignore rule matches it,
  `setup` appends one anchored line for it to the repository-local
  `.git/info/exclude`, and only after the same Git metadata preflight other Git
  subprocesses pass. When the Entire CLI started `setup`, it runs the
  registered hook command `entire graph hook claude-subagent-start` once
  through `PATH`, bounded to 10 seconds, to report a hook that answers nothing. To decide whether a status line is already set, it only reads
  `.claude/settings.local.json` and `.claude/settings.json` (under the same
  symlink, hard-link and regular-file refusals) and the user's
  `settings.json` (`$CLAUDE_CONFIG_DIR/settings.json` when that is set, else
  `~/.claude/settings.json`), in that order, stopping at the first one that
  defines a `statusLine`. It does this whether or not a terminal is attached,
  and also with `--statusline` (which additionally validates
  `settings.local.json` before writing); only `--no-statusline` reads none of
  them. Existing legacy Graph/Brain guide paths are also checked and rewritten
  as redirects under the same protections. See
  [coordination](agent-coordination.md) for detection and migration.
  A repository-committed symlink at one of
  those paths may redirect the write to another file, which is what makes the
  alias support in the activation guide work; the redirection is confined to
  the project root, and additionally refused when it lands in a git directory —
  recognised by structure, so an administrative directory not named `.git` is
  covered too — or on an existing file that is not an agent-instruction file, so
  a hostile checkout cannot aim a managed block at `.git/config`, a hook, a
  `Makefile`, `.envrc`, or a CI workflow.
  A hard link is the one route none of that covers: `ln .git/config CLAUDE.md`
  gives git's config a second name that resolves to `CLAUDE.md`, spells no
  `.git` component and stats as an ordinary regular file. An inode's other names
  cannot be read back from it, so a managed target is refused unless every name
  it has is `AGENTS.md` or `CLAUDE.md`. Those two instruction files may share
  one inode; the generated `.entire/agent-guide.md` guide must remain distinct.
  This also refuses a hard link to a harmless file, including one outside the
  project. A symlink remains the preferred instruction-file alias.
- `index --report <path>` writes a Markdown graph report to the path you give
  it, and `snapshot`/`symbols`/`edges` `--output <path>` write their record
  stream to one. Both take a path anywhere on the machine, and both apply the
  same rule to it: a destination that lands inside a checkout the invocation
  implicates was chosen by the repository, not by you, so a committed symlink
  on that path -- at any depth -- is refused rather than followed, and the
  write goes through `os.Root`, which cannot be made to leave the repository
  root. The writer creates missing directories and stages regular files
  in the checked parent directory. For an existing named pipe or character
  device, `--output` verifies the open handle against the checked destination
  before streaming. Outside every such checkout the writer follows
  caller-owned links, including symlinked parent directories such as `/tmp`
  on macOS. The [report overwrite rule](operations.md) still applies there.

No other command family writes into the repository unless a caller-provided
command does so.

## What it executes

- Graph queries (`query`, `def`, `explain`, `neighbors`, `impact`) and
  streams run `git` subprocesses and parse files. They do not execute
  repository code.
- `query` **suggests** a `VERIFY:` command derived from repository contents
  (test names, build files). It does not run it. Anything that later runs
  that command is executing text influenced by repository contents. Read the
  command first in repositories you do not trust.
- No command executes repository code or a caller-supplied command. The only
  subprocess this binary starts is `git`.

### Credential values in records and quoted source

Files that are indexed can still hold credentials, so values are redacted where
the graph would show them. One rule applies to symbol records and to quoted
source alike: any string literal, or run of adjacent or `+`-joined literals, is
replaced when it is the value, at any nesting depth, of a binding, keyword
argument, object or dictionary key, two-element pair (`("secret", …)`) or
default whose name is credential-shaped, or when its joined text has a
credential's shape (below), including a `NAME=value` or `name: value` line
inside it. The deciding name may also be the key a read uses for the literal
it falls back to (`os.environ.get("DB_PASSWORD", …)`, `getenv`, `config.get`,
`ENV.fetch`, `process.env.DB_PASSWORD || …`, `??`, `or`), or the label of an
HCL `variable` or `output` block for its `default` or `value`. The key read is
a name and stays readable only for calls whose first argument is a name by
their API: `getenv`, `get_env`, `get_secret`, `read_secret` and `env` in any
case (`os.Getenv`, `GetSecret`), `get`, `getOrDefault`, `getProperty` and
the typed getters (`get_str`, `getString`, `get_int`, `getBool`, …) as methods
(`os.environ.get`, `config.get`, `cfg.get_str`), and
`ENV.fetch`. Any other method `fetch` (`settings.fetch("DB_PASSWORD", …)`)
still names its fallback by its key, but the key is a value under a
credential name. Any other call under a credential name, a bare `fetch("…")`
included, has its literals replaced. Only the literals that are values are
replaced, so `token=os.environ["TOKEN"]` or an empty `password=""` keep their
text. A run is joined across blanks, `+`, grouping parentheses that hold
only literals (`"…" + ("…")`, `("…" + "…") + "…"`) and comments of any length; a
comment that holds a credential is masked on its own, and a run of more than
4,096 literals is replaced whole. A
two-element `(user, password)` tuple or list bound to `auth`, `basic_auth` or
`http_auth` (`auth=("admin", …)`, `'auth' => [...]`) has its second element
replaced, as does the second argument of a basic-auth constructor or setter
(`HTTPBasicAuth("admin", …)`, `HTTPDigestAuth`, `SetBasicAuth`); `auth=None`
and arguments that are variables stay as written.
Decorator arguments in a class, method or function signature follow the same
rule.

Both engines read the [same credential vocabulary](../internal/redact/credential-names.json).
It covers English, Spanish, French, German, Portuguese, Italian, Russian,
Chinese, Japanese and Korean. A credential word can appear at the start,
middle or end of a name, as in `token_über`, `dbMotDePasseProd` or
`user_비밀번호`. Matching uses Unicode NFKC normalization, ignores case and
recognizes separators, camel case and acronyms. This also covers decomposed
accents and compatibility forms. The matcher normalizes only its copy of the name.
In Han, kana and Hangul compounds, a noun can have a prefix or suffix
without a separator, as in `数据库密码`, `新しいパスワード` and `사용자비밀번호`.
Longer metadata phrases such as `数据库密码长度` keep their values readable.
The English suffix rules still cover names such as `dbpassword` and
`clientsecret` even without a word boundary.

A comment between a name and its assignment or default does not break
the binding. In a JavaScript or TypeScript destructuring default, the
property name and the local name both count. For example, in
`{contraseña: local = …, token_type: kind = …}`, the first default is
masked and the second stays readable unless its value has a credential shape.
For a default object or array, the member key or position identifies which
value is bound. All aliases of a property count, regardless of order.
If a computed key could select several values, masking covers each
possible credential binding. A known key still distinguishes siblings.
An array hole consumes its position before a rest binding starts.
Parentheses, type assertions and fallback branches preserve these
bindings. A condition selecting a default stays readable. A credential
rest binding protects the remaining values after named keys or positions
are taken. If a spread has unknown length, any value that could reach a
credential position is masked. If a call returns the destructured value,
a credential binding protects its string arguments.

Names such as `token_type`, `password_length`, `secret_rotation_days`,
`secret_santa_list`, `token_endpoint`, `password_reset_url`, `secret_name`,
`secret_arn`, `password_file` and `api_key_header` describe metadata.
`secret_key_env` names the environment variable that holds a secret key.
A qualifier such as `version` or `path` applies only to the preceding
credential word. The table also covers compounds such as `암호화`
(encryption) and `令牌桶` (token bucket). Listed settings stay
readable unless the value itself has a credential's
shape or the name includes another credential word. Unlisted metadata
can still be masked when it contains a credential word. Bare `auth`, `tokens`
and `keys` also stay readable. Qualified plurals such as `auth_tokens` still
count as credentials. Both engines also
check the [same name cases](../internal/redact/testdata/credential-name-cases.json)
and [binding cases](../internal/redact/testdata/secret-cases.json).

The Rust engine uses parsed defaults for signatures. Both engines also
display source snippets and windows that may lack a surrounding syntax
tree. The Go host checks these separately, and checks displayed signatures
in explicit Go rollback mode. This display pass cannot change symbol
identities or relations.

A possible JavaScript or TypeScript destructuring assignment triggers a
local syntax check in a window of at most 256 KiB. For Vue and Svelte
components the host uses the script bodies and their language attributes.
It combines overlapping masks once, keeping offsets in the original text.
When the window cuts off a binding, the host can mask the rest of that
initializer conservatively.

For a multiline header with a line comment the scanner needs the original
line breaks to see the binding. It uses the parsed header range before
whitespace folding, then applies the masked display after matching. The
rollback parser, resolution and symbol identity use the original signature.
The two paths share name and value rules but can differ on syntax that the
source scanner cannot recognize.

- **Symbol records.** A Python, JavaScript, TypeScript, Kotlin or PHP default argument that
  holds a string, and a top-level HCL setting (`.tf`, `.tfvars`, `.hcl`), show
  `<redacted>` in the `signature` in place of the value when it is bound to a
  credential name, when an HCL object key inside it is credential-shaped or
  computed (`(local.name) = …`, `"${var.name}" = …`), or when the value has a
  credential's shape whatever its name: a URL whose user information carries a
  password (also one holding an unencoded `/`), a scheme-less DSN such as
  `user:pass@tcp(host)/db`, a PEM private key header, or a token in a known
  provider format. An HCL block's signature is its header. IDs, body hashes and
  fingerprints are computed from the source as written, so redaction re-keys
  nothing and change detection still sees an edited value.
- **Quoted source.** `query` (all formats), `def`, `neighbors` and
  `impact` apply the same rules to the source they quote: a string literal bound
  to a credential-shaped name or computed key, or credential-shaped by content,
  is replaced by `<redacted>` (or, when shorter than the marker, by as many `*`),
  so quoted text never grows and a byte budget still holds. A `query` result
  whose body was rewritten loses the `complete-symbol` signal.

Multi-line literals count too: triple-quoted strings, backtick strings and
heredocs (`<<EOT … EOT`) are masked line by line, keeping every line break, and
a PEM private key block is masked from its BEGIN line to its END line. A
credential-shaped token outside any literal (a bare `KEY=value`, or a quoted
window that starts mid-string) has its value masked.

Outside string literals, a bare `NAME=value` (`.env`, shell) or `name: value`
leading its line (YAML, properties) is masked when the name is credential-shaped
and the value reads as a credential: token characters with at least one letter
and one digit, so a type annotation such as `password: str` stays readable.
`query` redacts each quoted window with its whole file in view, so a window
inside a long multi-line literal is masked as the literal is.

Because of these rewrites, quoted source is not always the file's own bytes.
`def`, `neighbors` and `impact` then add a `W_QUOTED_SOURCE_REWRITTEN` warning
naming each file whose rewritten lines the answer actually shows (`warnings`
in JSON, a `- warning` line in text); read that file before using a quoted
line as an edit anchor.

The vocabulary is finite. Names in other languages, unlisted synonyms and
words joined without a recognized boundary can be missed. Graph does not
infer credentials from entropy alone. A value assembled at run time or bound
to an unrecognized name with no recognizable value shape can remain visible.
The new cache revision prevents reuse of old entries. It does not scrub
previously exported snapshots or remove old files from disk.

Snapshot, symbols and edges streams name no checkout path: their header's
`repo_root` is `.` (see [snapshot-format.md](snapshot-format.md)).

### Prompt-steering characters in quoted source

Quoted source is meant for an agent's context, so the same commands neutralise
two kinds of content that change how text is read rather than what it says.
Bidirectional control characters (U+202A–U+202E, U+2066–U+2069, U+200E, U+200F,
U+061C), which reorder a drawn line, become U+FFFD (`??` for the two-byte
U+061C). Chat-template control tokens — `<|name|>`, its full-width form, and
`<start_of_turn>`/`<end_of_turn>` — keep their text but trade their angle
brackets for square ones (`[|im_start|]`), so no template delimiter survives.
Both rewrites keep the text's length. Symbol `signature` fields get the same
neutralisation wherever they are shown (records, `def`, `neighbors`, `impact`,
`query`); IDs are computed from the signature as written.

## Payload integrity (`text` and `agent` formats)

The `text` and `agent` payloads are a line-anchored record stream: every record
— a ranked hit, a passage header, the `VERIFY:` command, a declaration card
entry — begins at column 0, and the source quoted between records is lifted
verbatim out of tracked files. A file whose own content holds a column-0 line
shaped like a record is therefore, once quoted into a snippet, hard to tell
apart from output this tool authored. `VERIFY:` is the sharp edge: it is the
one line the agent guide tells an agent to run.

What the tool does about it: every repository-derived body these two formats
print is scanned, and any line that would be read as one of the tool's own
record heads is indented by one space, which takes it out of record position
while leaving its content byte-for-byte intact. A payload that indented
anything says so, on its own first line, beginning `UNTRUSTED FILE CONTENT:`.

What that does **not** give you:

- It is not authentication. A forged record becomes detectable, not
  impossible; nothing stops a reader that ignores indentation from acting on an
  indented line.
- The grammar is a closed set covering the records the `query` renderers emit.
  `def`, `impact`, `neighbors` and `callsite` print source through their own
  paths and are not covered.
- `--presearch` echoes a caller-supplied file verbatim and is not inspected.

**`json` and `ndjson` are structurally immune** and are the right choice for
any consumer that parses output: a snippet is a quoted string value with its
newlines escaped, so repository content cannot become a record there whatever
it holds.

## Determinism and heuristics

The same repository view and options produce the same graph. There is no
hidden per-user state influencing results; learned or durable memory belongs
to [Entire Brain](brain-and-graph-boundaries.md), not this provider.

Within that determinism, static relations are heuristic. Call, route, event,
test, and data-flow edges carry `resolution` and `confidence` fields instead
of a completeness promise; dynamic dispatch, reflection, and generated code
can produce missing or unresolved edges. Inventory-only languages get file and
symbol structure with no semantic relations. `capabilities --json` reports
which tier a language is in. Files the parser cannot process emit
machine-readable partial failures rather than disappearing silently.

## Repository-controlled exclusions are disclosed

`.graphignore`, `.gitignore` and `.git/info/exclude` live in the repository, so
whoever can commit to it decides part of what the graph sees. One committed
`.graphignore` line naming a tracked source file removes that file from every
answer. `.gitignore` and `.git/info/exclude` never hide a tracked file, as in
Git: they keep untracked files out of the working-tree view only.

`query` therefore reports what those rules removed rather than presenting the
surviving corpus as the whole of it. When repository-controlled rules exclude
files Git itself lists, the response carries `repo_ignored` (the count, the ignore
files responsible, and up to ten of the excluded paths),
`stats.files_excluded_by_repo_ignore_rules`, and a `W_REPO_IGNORED_SOURCE`
warning; the text and agent payloads print the count and name the paths. A
repository that excludes nothing adds nothing.

Exclusions **you** asked for with `--ignore-file` are not reported: they are your
own instruction, and reporting them back would bury the case that is not.

The count is exact except in two cases, and both say so. When enumerating an
excluded directory tree hits something it cannot read, `repo_ignored` carries
`count_incomplete` with the paths responsible and the response carries an
`E_REPO_IGNORE_UNREADABLE` partial failure. When the excluded tree is larger than
the accounting enumerates — the walk is bounded so that a committed rule over a
huge tree cannot hand back the cost the prune saved, on every search — the report
carries `count_incomplete` and an `E_REPO_IGNORE_COUNT_INCOMPLETE` partial
failure. Either way the number is known to be a lower bound rather than quietly
understated.

This is disclosure, not prevention. It tells you that files were removed and
which ones; it does not tell you whether one of them was the answer to your
query, and deciding that still means reading the file. Commands other than
`query` do not yet carry the disclosure.

## Command-family tree semantics

Interactive queries read the working tree by default and the committed tree
with `--head`. Bulk streams and ref-based analysis default to committed state
(`--worktree` opts the streams into the working tree). A result is therefore
always attributable to one requested repository view; the cache keying that
preserves this is described in the [operations cache guide](operations.md#cache).

## Local invocation records

[Invocation logging](operations.md#invocation-logging) is off by default.
When enabled by the user, the CLI sends arguments, input, output, diagnostics
and available caller session identifiers to a local writer over a Unix
domain socket or Windows named pipe. It opens no network listener. The
writer creates private JSONL files under the plugin data directory outside
the cache families. They may contain sensitive material even when Graph's
source indexing exclusions apply. Neither `--no-cache` nor cache pruning
disables or clears this log. Only enable it for a trusted local user profile
and private local storage.
