# Use the built-in operator

OVRCR's Operator is one persistent conversation per OVRCR instance, run by the
installed [pi](https://github.com/earendil-works/pi) coding agent through its RPC
protocol. Pi 0.87.1 is the tested version, not a requirement; Pi versions that
fill omitted optional tool arguments with null are accepted. There is one
conversation, not one per project or workspace: the workspace or session you
capture is sent with each message, so the same conversation can work on
different targets without losing its history.

Opening history or cancelling an unsent Quick message starts no worker. Submit
starts it lazily. With no watched work, it exits after the turn; active watches
or queued reports keep it warm for follow-up chat and wakeups on the same run.
It retires after the final wakeup releases that lease. Normal `ovrcr shutdown`
refuses while a turn or watch lease is active; `shutdown --kill` stops the owned
process groups.

## Connect your own pi profile

Operator uses a dedicated pi profile inside the instance directory, separate from
your personal pi account. Start it with:

```sh
ovrcr operator setup
```

That command needs an interactive terminal and rejects `--json`. It explains the
native pi commands and starts pi in the dedicated profile, where you can:

- `/login` — sign in with a subscription account, or refresh it
- `/model` — choose this profile's default model
- `/logout` — remove the account from this profile

Leave that session when you are done. OVRCR records the profile's current default
model; it never copies your personal pi profile, its credentials or its settings.

To configure API-key providers (such as Claude via Anthropic, Gemini via Google,
OpenAI, or DeepSeek) without running an interactive Pi session, use
`ovrcr operator auth`:

```sh
ovrcr operator auth set claude --from-env
ovrcr operator auth set gemini --command "op read op://Personal/Gemini/api-key"
ovrcr operator auth status
ovrcr operator auth remove claude
```

- `ovrcr operator auth set <provider>` accepts canonical provider names or
  aliases (`anthropic`/`claude`, `google`/`gemini`, `openai`/`gpt`,
  `openai-codex`/`codex`, `deepseek`) and reads the key from `--from-env [VAR]`
  (defaulting to the provider's standard variable such as `ANTHROPIC_API_KEY`,
  `GEMINI_API_KEY`, `OPENAI_API_KEY`, `DEEPSEEK_API_KEY`), `--command CMD`
  (stored as a `!<command>` entry in Pi's `auth.json`), an interactive masked
  terminal prompt, or piped stdin. Pass `--force` to replace an existing entry.
- `ovrcr operator auth status [--json]` lists configured providers and their
  credential kinds (`api_key`, `command`, `oauth`, or `other`).
- `ovrcr operator auth remove <provider>` removes that provider's stored entry
  while keeping other providers intact.

Credentials are stored atomically in `<instance>/operator-pi/auth.json` (mode
`0600`) and are never printed in CLI text, `--json` output, IPC payloads, or TUI
state.

List the models the dedicated profile can currently discover:

```sh
ovrcr operator models
ovrcr operator models --json
```

Text output is `provider/id<TAB>name`; JSON is
`{"models":[{"provider":"...","id":"...","name":"..."}]}`. An empty list prints no
invented defaults and points back to `ovrcr operator setup`. Discovery proves a
model is visible in the profile, not that the account may run it.

The model pi uses for a turn is either the profile's current default or the
`operator.model` setting; there is no per-conversation model form.

Choose reasoning with `ovrcr settings set operator.thinking_level low`, or press
`Ctrl-t` in the full Operator pane (also available by clicking its **Reasoning**
header control). The list offers `default (Pi's choice)` and the levels Pi reports
for the current model, ticks the level in use, and names unsupported levels.
Use Up/Down and Enter to save; Esc closes the list. Before the first turn only
`default` is offered because no model capabilities have been reported yet.

The setting accepts `default`, `off`, `minimal`, `low`, `medium`, `high`, `xhigh`
or `max`; its default is `default`, which leaves Pi's model-specific choice alone.
The header shows Pi's actual level. If Pi substitutes a level, it also shows the
stored request, for example `Reasoning high (set: xhigh)`. A change during a turn
shows `Reasoning high → low next turn` and applies from the next accepted turn.
The setting is shared by full chat and Quick message and survives model changes.

## One conversation in the Dashboard

The sidebar shows attention first when needed, then a two-row **Operator**
section before the project tree and quota. Click anywhere in the section or
press `o` in Browse to open the conversation with the composer focused. The title
bar has no Operator controls.

Before the conversation has been opened, the section says **Off** when the Pi
executable is available and **Not set up** when it is missing. If Pi is missing
when opening begins, the singleton remains **Not set up**, including when its
journal already has replies. A queued Open with Pi available shows **Idle** until
the first response.
Known Pi setup errors after opening also show **Not set up**. The tinted card
shows **Working** with elapsed time, **Reply ready · 1 unread**, or **Idle** with
the last reply time. It never repeats reply text as a session title and shows no
keyboard-shortcut copy. The last reply
and turn start times come from the Server's retained turn records; older turns
without recorded times remain untimed. Drawing the section never reviews a reply
or starts a worker. The `operator.sidebar` setting controls it and is on by
default.

Short sidebars drop section gaps, compact and then hide quota and Operator to
preserve room for the tree. The section hides with the sidebar; `o` still works.

**Quick message** is available in Commands and on `Ctrl-o` from Dashboard views.
In Terminal mode `Ctrl-o` goes to the program (Oh My Pi expands tool output, Claude
Code opens its transcript), so press `Ctrl-g` then `Ctrl-o` for Quick message.

Quick message captures the current workspace/session target each time it opens an
editable draft. Type a message and press Enter to send it once. If the conversation
has never been opened, the first Send also creates the durable conversation; a
cancelled unsent draft creates nothing. `Shift-Enter` adds a newline; paste only
edits. Empty messages cannot send. The dialog starts at seven rows, grows with
wrapped input and errors up to sixteen rows, and stays at most eighty columns
wide. Outside clicks remain modal.

Opening Quick message or the full view captures the current selection for the next
message while keeping the draft text; the target caption shows what Send will
carry, so check it before sending a retained draft. A Quick overlay that is
already opening or submitting keeps the context frozen by that explicit Send, and
a message that was sent keeps the target recorded in its journal entry.

Esc discards an unsent Quick draft only while it is unseeded and error-free: that
is, before the conversation exists, where a cancelled draft creates nothing and
restores the underlying view. Once the conversation exists, both entry points edit
the same draft, so Esc only hides the overlay and the draft stays. Esc after
sending dismisses the form while sending continues; its late receipt cannot switch
your view. `Ctrl-o` reopens the same draft or retained error. If the conversation
is busy, or its previous worker's stop is unconfirmed, Send keeps the draft and
explains why. It never queues the message, steers the running turn, starts another
conversation or resubmits later by itself. Below 60×16, resize guidance preserves
the form and the draft.

## Composer and journal

Type your request and press Enter. The operator runs pi's native `read`, `bash`,
`edit` and `write` tools against the target you captured; it does not ask for a
separate approval for each command. Durable tool calls and results appear in the
journal before the model continues, so a crash cannot lose an accepted step.
Existing OVRCR CLI guards still apply.

The Operator's system prompt includes OVRCR's own CLI guide before the first
message in both the full composer and Quick message. That guide is compiled into
OVRCR, keeps the inherited instance, socket and captured target, and is available
without a checkout. The bundled `ovrcr-status`, `ovrcr-workspaces`,
`ovrcr-coordinator`, `ovrcr-session-care` and `ovrcr-cleanup` skills,
including supporting references, are materialized in the private Operator
profile and advertised to Pi by their exact `--skill` paths. Pi reads the relevant
instructions on demand. Automatic discovery stays off, so personal, Project and
leftover unregistered skills are not loaded. Required asset failures prevent
prompting. A warm worker keeps its bundle through follow-up turns and compaction;
updated instructions are adopted at a later cold start without stopping live work. The CLI guide remains only
in system prompt text; it never appears in your conversation, tool results or
journal. Every ordinary model request, including one after Pi compacts context
automatically, receives the guide.

## Ask for an overview

Ask “What needs attention across OVRCR?” in full Operator or Quick message.
Status defaults to all registered Projects in the current instance, not just the
captured Workspace. Ask for a particular Project, Workspace or session to narrow
it. Each report states its scope and distinguishes observed activity from
unavailable reporting. Live Workspace capacity counts running and paused Agents
and Terminals against fifty slots; Operator has a separate slot.

Status starts with inventory metadata. It reads session content only when the
requested inspection needs it, preserves Unread and Input requests, and does not
acknowledge ownership, create or control resources, or start periodic checks.

## Prepare a Project Workspace

Ask “Inspect Project example without creating anything” or “Create feature/auth
in example from main and open a managed Pi Agent.” The bundled
`ovrcr-workspaces` procedure inspects current registrations and checkouts first,
reuses suitable Workspaces and sessions, and registers a repository only when
requested. A new branch needs your explicit base. Ambiguous branch labels and
detached checkouts prompt for an exact path rather than choosing a checkout.

Registration keeps Root's current branch. Root remains protected from removal
and delegated feature edits; new Root launches are refused off the repository's
default branch. Provisioning preserves your `automatic_local_terminals` setting:
any automatic `local` shell is distinct from an explicitly requested launch.

The result identifies the Project, Workspace id/path/branch and session id/run,
and distinguishes reuse, creation, verified readiness and blockers. An Agent's
label, process creation or successful input write does not prove readiness.
Operator inspects its actual composer and provider observations, surfaces
unexpected setup/trust/approval questions without answering, and sends tasks
only when requested. Partial effects are reconciled before any retry; resources
stay available afterward.

## Diagnose, control or recover a session

Ask “Why does session 12 appear stuck?” in full Operator or Quick message.
`ovrcr-session-care` resolves the current Project, Workspace and session run,
then distinguishes ongoing work, an Input request, a response ready for review,
idle, exit/interruption and unavailable reporting. It reads only relevant content:
Claude Code/Codex transcripts or Pi/Oh My Pi terminal observations. Missing or
truncated content remains a gap, not proof of completion.

Diagnosis reports what is known, unknown and the next supported action. It
leaves processes, Unread, Input requests and ownership acknowledgements unchanged.
Uncertain prior-process ownership requires human verification. Diagnosis alone
is read-only; suggested actions are not performed.

Explicit requests such as “Pause session 12”, “Stop session 12”, or “Resume the
retained conversation for session 12” use the verified session/run and Server
admission fences. Process resume and Conversation resume are different actions.
A precise close request stops owned processes and archives the record without a
redundant generic confirmation; it does not delete history or remove a Workspace.
Terminal reopen starts a fresh shell. Agent recovery uses only its certified
retained reference, never a picker, new conversation or replayed prompt. Failed
recovery preserves the record and evidence; awaiting native attachment remains
visible rather than being called successful recovery. Changed runs and uncertain
ownership are refused, not automatically acknowledged or retried on replacements.

## Preview and approve cleanup

Ask “What old sessions and unused Workspaces could I clean up?” or send
`/skill:ovrcr-cleanup` in full Operator or Quick message. General Cleanup proposals
cover all registered Projects by default; name a Project, Workspace or session
to narrow the scope. The default review filter is 24 hours since Last activity
(Agent-state change or user input), with request-local overrides. Missing times
stay unknown, and age is not proof of completion.

The proposal names exact resources and session runs, observations, ages, effects
and blockers. It separates stopped-record archive from separately approved
Workspace removal. Live sessions stay unchanged. Busy, paused,
Unread, WaitingInput, watched, task-owned and uncertain work stays protected;
Operator conversations are excluded. Dirty or occupied checkouts, Root, active
tasks and provider-history dependencies block Workspace removal. Unmerged or
unpublished work and unverifiable history locations remain visible.

Preview changes nothing and waits for approval. Approve selected listed stopped
records to archive just those exact runs. The Server refuses reopened/live,
ownership-uncertain, watched, task-owned or attention-protected targets at action
admission; an unrelated watch does not block an eligible record. Archived records
retain their context and provider history. Reports separate verified completion,
changed/skipped, refused and uncertain effects; lost replies are reconciled against
inventory, never blindly retried with a new run.

Separately approve listed clean, unused non-Root Workspaces to remove just those
checkouts. Every associated session must already be archived through its own
approval. The proposal binds repository, Workspace id/path/Git generation,
branch/HEAD and archived runs; changed state refuses at Server admission. Dirty
files refuse even with automatic WIP saving on: cleanup never saves, pushes or
forces removal. Branches and archived original context stay. Git/registry partial
failures preserve recovery records and report actual state rather than rollback.

To reclaim a live Agent, first make a separate explicit session-care stop request.
After it stops, request cleanup and separately approve archival of the eligible
record. Archive approval cannot stop processes, acknowledge ownership, delete
records or remove checkout files. No periodic check is started.

## Coordinate Workspace sessions

Use Operator's CLI directly for a quick inspection or one small step. For
parallel coding tasks, Operator uses separate Git worktree Workspaces on
dedicated branches and protects the Root workspace. A shared Workspace is for
read-only research or work on the same branch only when you ask for it.

Operator provisions or reuses ordinary visible Retained Agent sessions. Before
it pastes each task with `terminal send`, it records the session run, numeric
Reporter activity revision, and opaque unread-turn identity. It asks each Agent
for an `OVRCR_WORKER_DONE` trailer with summary, files and checks, or an
`OVRCR_WORKER_BLOCKED` trailer with reason and need, then registers the sessions
with `watch_sessions`. It returns a Task / Workspace / Session table and finishes
the turn without waiting, so you can keep using the composer while the work runs.

When watched sessions settle, Operator wakes and reads the relevant replies:
Claude Code and Codex use their transcripts, while Pi and Oh My Pi use terminal
output. When a transcript entry reaches the 16 KiB cap, Operator falls back to the
terminal tail. Operator checks repository status, diff size and reported check
exit codes before calling coding work ready for review. If an Agent needs a
human decision or is waiting for input, Operator asks you and marks one unread
reply when hidden. Finished sessions stay open in the Dashboard for review.
`watch_sessions` list and remove control monitoring; removing a watch does not
stop its session.

Watching uses deterministic CLI polling and no background model calls. Settled
reports queue during an active Operator turn and batch into an idle wakeup headed
**Operator**. An unseen wakeup marks one unread in the sidebar without a desktop
Alert. Wakeups preserve unsent drafts; submitting while one is running keeps the
draft and reports that Operator is busy.

`Shift-Enter` inserts a newline; paste edits the draft without submitting. Both
message inputs support these editing commands:

| Keys | Action |
| --- | --- |
| Ctrl+A / Ctrl+E | Start / end of the current logical line |
| Ctrl+B / Ctrl+F | Previous / next grapheme |
| Ctrl+H / Ctrl+D | Delete previous / next grapheme; empty Ctrl+D does nothing |
| Ctrl+U / Ctrl+K | Delete the line prefix / suffix, retaining newlines |
| Ctrl+W | Delete preceding whitespace and the preceding word within the line |
| Alt+B / Alt+F | Previous / next whitespace-delimited word boundary within the line |
| Ctrl+C | Clear the draft, including whitespace; a separate press in an empty full composer stops the current turn |

Word commands treat punctuation as part of a word and never cross a newline.
Home/End move to the start or end of the whole draft; Up/Down move between logical
lines. Empty Quick message Ctrl+C does nothing and never stops the conversation.
Native alphabetic Control keys with Alt or Shift remain modifiers, so mixed chords
such as Ctrl+Alt+C or Ctrl+Shift+U do not clear, stop or edit either message input.
The native GUI ignores held Ctrl+C repeats; legacy external terminals may report
each held byte as a fresh press. The full composer's key menu and palette list the
editing actions; `Ctrl+X` is the explicit Stop shortcut.

Send is offered only for a nonempty draft when the conversation can accept it.
Running, sending and unconfirmed-worker-stop states keep the draft.

A single activity row follows the newest entry in the feed.
It shows `Sending` while submission acceptance is pending, then `Responding` while
the turn is running, including quiet periods. `Waiting for <tool> result` (or a
count) means a recorded call has no matching result in the current turn's
caught-up history; it does not certify that an operation is still executing.
While pi replaces old context automatically or runs `/compact`, it says
`Compacting context…`; while `/tree` generates a branch summary, it says
`Summarizing branch…`. Paging history falls back to
`Responding`. These labels scroll away with older history and return when you
scroll to the tail. Stopping has its own label, and `Stop unconfirmed` is static
until stop proof arrives.

The conversation is drawn as a feed with one entry per request, or per wake-up
from a watched session. A coloured bar and a glyph give each entry's state:
`●` running, `✓` done, `✕` failed, `■` interrupted and `◆` a wake-up.

An open entry shows, in order:

- your request, in full;
- `→ project / workspace` when the captured target differs from the previous
  request's; Enter on it lists the captured cwd, the workspace id, the session
  and run, and the agent's fixed working directory;
- one row per command, named by what it ran. `cd` prefixes, `echo` banners
  between chained commands, `2>&1` and `"$OVRCR_EXECUTABLE" --json` are left
  out. A command that changes something is marked `+` (creates), `−` (removes)
  or `›` (any other change); a lookup is dimmed. A command that is not
  recognised is shown in the ordinary text colour and is never dimmed. The row
  ends with `running`, `exit N`, `failed`, `timed out` or `no result` when the
  command did not simply succeed;
- the reply, rendered as Markdown and wrapped at word boundaries;
- a failure message or the interruption notice.

Enter or a click on a command shows the whole shell command after `$` (another
tool's arguments as they were sent) and then its output; truncation at 64 KiB and empty output are stated. A request with more
than eight commands folds each run of two or more finished lookups into
`▸ N lookups`, which opens the same way. A failed or unfinished lookup is never
folded.

Thinking is not kept on screen. While a request runs, the last line of its
latest thinking is shown in italics under its commands; it disappears when a
reply or command follows and when the request ends.

The newest entry, a running entry and a reply you have not seen are open. Every
other entry is one row: the request, then its outcome on the right (the failure,
`interrupted`, or counts such as `1 change · 8 commands`). Enter or a click on an
entry's request opens or collapses it, and that choice then holds through
completion and reopening. Collapsed neighbours sit together, and a feed shorter
than the pane sits against the composer.

`PageUp` and `PageDown` scroll the feed, as does the wheel; a scrolled view keeps
its row while a reply streams. Assistant replies render GitHub-flavored Markdown:
headings, emphasis, links, lists, quotes, code blocks and tables are drawn with
the active theme instead of showing their source markers. Requests, commands and
tool output stay plain text. Control characters in model or tool text are escaped
before rendering.

`Ctrl-g` or `Esc` leaves Operator for the terminal panes in Browse, keeping the
draft; `o` returns to the same conversation, history and draft. Completed replies
stay Unread until the loaded tail is actually drawn.

`Tab` cycles the feed and the composer. With the feed focused, Up/Down select
an entry, its captured target, a fold or a command; Home and End reach the first
and last, and Enter toggles the selection. `Ctrl-l` shows or hides the
ordinary Projects sidebar; it never opens a conversation list. At widths below 100
columns the conversation uses the full width by default. Below 60×16, resize
guidance preserves drafts and active work.

The header reads `Operator · pi · provider/id` once a model has been selected, and
`Operator · pi` before that; it never guesses an identifier from settings or a
catalog. The row above the composer shows the target the next message will carry:
the workspace/session selection captured when the composer opened, not an older
message's target. The agent's working directory is fixed for the life of the
conversation and is shown separately in a request's expanded target, so it
never silently follows the Dashboard selection.

## Slash commands, model, compaction and checkpoints

Typing a single-segment `/command` at the very start of the full Operator
composer opens a live slash-command menu above the input rule (`Up`/`Down`
select, `Tab` autocomplete, `Enter` run, `Esc` dismiss menu only while keeping
the draft). Both the full composer and Quick message (`Ctrl-o`) support nine
built-in slash commands (`/copy`, `/thinking`, `/provider`, `/model`, `/new`,
`/session`, `/compact`, `/tree`, `/skills`), plus explicit `/skill:<name> [request]` submission.
Multi-segment Unix paths such as `/etc/hosts` or drafts
with leading whitespace (` /copy`) submit as normal user prompts, whereas an
unknown single-segment `/command` is rejected locally with the draft preserved.
In Quick message, `/copy`, `/thinking <level>`, direct `/provider <name>`
switches (when a remembered or sole model exists), `/model default`, exact or
unambiguous `/model <query>` matches and `/new` complete directly; `/session`,
`/compact`, `/tree`, bare `/thinking`, bare `/provider`, ambiguous `/provider` or
`/model <query>` searches and `/skills` transition into the full Operator view.

`/skills [request]` opens the shipped catalog without starting model work. Type
to search names and purposes, use Up/Down to select, then Enter or click a row
to prepare `/skill:<name> [request]` in the shared draft. Send is a separate
step. To keep an existing request, insert `/skills ` at its beginning (Home,
then type or paste the prefix). Esc or a click outside the picker cancels without
changing the draft. Quick-to-full browsing keeps the draft's captured target;
searching and choosing do not recapture the selected Workspace. Below 60×16,
resize to continue; the draft and picker stay intact.

Send `/skill:ovrcr-status [request]` or `/skill:ovrcr-coordinator [request]`
from either composer to select that shipped procedure. OVRCR supplies its full
instructions and reference location before model work, after the captured target
and before your distinct request. With no request, the procedure follows its
normal flow and asks for missing required information. Selection grants no extra
tools or permission to act.

Unknown or incompatible selections fail visibly instead of becoming ordinary
messages. Local refusal keeps the draft; a worker startup failure keeps the
accepted request and error in the journal for an explicit retry. Busy and
stop-unconfirmed states keep named drafts just like ordinary drafts. The selected
identity stays in history across reconnect; worker instructions refresh only at
a later cold start. Native Pi commands such as `/reload` are not forwarded.

- `/copy` copies the latest visible assistant reply on the active branch as raw
  Markdown (OSC 52 clipboard, capped at 64 KiB) without starting a worker, or
  reports locally when no assistant reply exists yet.
- `/thinking` opens the reasoning picker (matching `Ctrl-t`), and
  `/thinking <level>` saves `default`, `off`, `minimal`, `low`, `medium`,
  `high`, `xhigh` or `max` immediately.

Change the provider or model with `/provider`, `/model` or `Ctrl-p` in
Operator, `/provider` or `/model` in Quick message (`Ctrl-o`), in Settings, or
in the instance's `dashboard.toml`:

```toml
[operator]
model = "provider/model"

[operator.provider_models]
anthropic = "claude-sonnet-4-6"
google = "gemini-2.5-pro"
```

In the Operator composer or Quick message:

- `/provider` opens a searchable provider picker listing configured providers
  first (with model counts and remembered model), followed by unconfigured
  first-class providers (`anthropic`, `google`, `openai`, `deepseek`) with
  `ovrcr operator auth set <provider>` guidance. `Enter` switches immediately to
  the provider's remembered model in `[operator.provider_models]` (or sole
  model), or opens `/model` filtered to `{provider}/`; `→` or `Tab` drills
  directly into `{provider}/` models.
- `/provider <name>` accepts canonical names or aliases (`claude` → `anthropic`,
  `gemini` → `google`, `gpt` → `openai`, `codex` → `openai-codex`, `deepseek`)
  and switches directly (including from Quick message) when a valid remembered
  or sole model exists, shows `ovrcr operator auth set <provider>` for an
  unconfigured first-class provider, or opens the filtered picker.
- `/model` (or `Ctrl-p` from Operator composer or transcript focus) queries the
  dedicated `operator-pi` profile catalog and opens a provider-grouped,
  searchable picker with `Harness default` first, followed by discovered
  `provider/id` models sorted active provider first, marking the active
  `operator.model` setting;
- `/model default` resets `operator.model` to `Harness default` immediately;
- `/model <query>` uses multi-token and provider-alias matching; it switches
  `operator.model` immediately (and remembers the choice under
  `operator.provider_models.<provider>`) on an exact `provider/id`,
  alias-expanded `provider/id`, unique exact `id`, or unique multi-token match,
  and otherwise opens the picker pre-filtered by `<query>` (transitioning from
  Quick message into full Operator when needed).

The value is one exact `provider/model` identifier; the model id may contain
further slashes. Leave it unset to use the dedicated Pi profile's default captured
when the worker starts. Selecting any explicit `provider/model` through `/model`,
`/provider`, or `Ctrl-p` also saves `[operator.provider_models]` for quick
one-step provider switching. An explicit value is captured with the accepted message,
including warm turns, so a later settings edit cannot change a turn that is
already running. Model
availability is checked against the profile's own catalog; there is no fallback to
another model. A missing model is fixed with `ovrcr operator auth set <provider>`
or `ovrcr operator setup`, not by editing an identifier you guessed.

pi compacts the conversation automatically when its context fills. To compact
context on demand before hitting model limits, run `/compact` or
`/compact <instructions>` in the full composer or Quick message once at least
one turn has completed in the current session epoch and no turn is running:
Operator shows `Compacting context…`, sends pi's native `compact` RPC (with
optional custom instructions), records a concise compaction receipt with the
pre-compaction token count and summary without overwriting `/copy`'s last
assistant reply, promotes the compacted checkpoint on completion, and preserves
any active `watch_sessions` warm-worker lease. Pressing **Stop** (`Ctrl-x`)
during `/compact` aborts compaction and rolls back cleanly to the pre-compaction
checkpoint. When you want to start fresh explicitly, run `/new` in the full
composer or Quick message once no turn is running and no `watch_sessions`
warm-worker lease is active: `/new`
advances the conversation's session epoch, clears the visible feed and active
checkpoint so the next turn starts cold with empty model context, and preserves
prior-epoch journal rows in SQLite. Run `/session` to open a read-only modal
(`Esc`, `Enter` or `q` closes) showing conversation/session/run identities, the
current session epoch, native pi session id, active and configured model and
reasoning, active-branch and epoch turn/message/tool counts, token usage,
cumulative cost and context-window occupancy without starting a worker or
spending tokens. Run `/tree` to inspect the current epoch's conversation tree
with active-branch markers (`●`), branch connectors (`├─`, `└─`, `│`), live
multi-token search, and filter modes (`default`, `no-tools`, `user-only`, `all`
via `Tab` or `Ctrl-f`) without spawning `pi`: read-only inspection works even
while a turn is running, whereas switching branches requires Operator to be idle
and unleased. Selecting a user entry rewinds the active branch to right before
that prompt and restores the unwrapped prompt text and captured
workspace/session context into the composer; selecting an assistant, compaction
or branch-summary entry positions the active leaf there with an empty composer
while preserving sibling branches in SQLite and `session.jsonl`. Whenever a
selected target switches away from a branch whose active leaf has entries past
the common ancestor with the target branch point, `/tree` opens **Summarize
branch?** with three choices:

- **No summary** — switches or rewinds immediately without spawning `pi` or
  spending tokens;
- **Summarize** — runs a managed `Summarizing branch…` turn through pi's branch
  summarizer, records a `[branch summary]` checkpoint and feed receipt on the
  target branch (restoring the unwrapped user prompt and captured context into
  the composer when a user entry was targeted), and keeps that summary in
  context for subsequent turns on the branch;
- **Summarize with custom prompt** — opens an inline custom-instructions input
  before running the branch summary (`Esc` returns to **Summarize branch?**, and
  `Esc` there returns to `/tree` with your selected node, filter and search
  intact).

Pressing **Stop** (`Ctrl-x`) during branch summarization cancels the summary and
preserves the pre-switch active branch and checkpoint. After each
successful
turn, OVRCR keeps that turn's completed pi session as the context checkpoint for
the next turn. A failed, interrupted or uncertain turn keeps its partial journal
and attempt files as evidence but never becomes the checkpoint: the next explicit
message resumes from the last completed turn. This rolls back model context only.
It never replays a prompt and never rolls back files, commands or terminal input
that already ran.

## Stop or recover a turn

Use the **Stop** control, `Ctrl-x`, or `Ctrl-c` in an empty full composer to stop
the current turn. Stop affects that exact turn's model work; an OVRCR operation
already accepted may finish. Visible partial text and command outcomes remain in
history. While watches or queued reports keep the worker leased, Stop rolls model
context back to the last completed checkpoint in the same worker, preserving
watches and delegated sessions. It starts with empty context if no checkpoint
exists. File changes and already accepted operations remain. If the worker cannot
finish rollback within five seconds, the Server terminates its owned process
group. Generic `terminal kill` and `terminal close` refuse Operator scope, and
there is no archive, unarchive or delete route for Operator conversations.

Wait until Stop settles and the composer is ready before sending again. A leased
worker can remain live; an unleased worker retires. **Finishing / stop
unconfirmed** is not confirmation. If an old turn is uncertain after a crash,
inspect it with `ovrcr --json terminal list`; its `scope` identifies the
conversation. Only after you independently confirm its worker and background
processes have stopped, acknowledge the retained session:

```sh
ovrcr terminal acknowledge-stopped SESSION_ID
```

Acknowledgement marks an unfinished turn Interrupted and unlocks the next message.
Interrupted or uncertain commands are never automatically replayed.

The Operator worker has a dedicated live slot outside the fifty live Workspace
session slots. It can run while all fifty Workspace sessions are active; a
fifty-first Workspace session is still refused. Generic `terminal send`,
`terminal keystroke`, `pause` and `resume` commands refuse Operator conversations.
Use the Operator composer to submit a turn and its native Stop control to stop it.

## Existing data

Legacy Operator conversations, their journals, credentials and recovery evidence
stay on disk untouched. The Dashboard hides legacy Operator rows, and the Archived
palette does not offer them, so there is no way to reopen or archive them from the
UI. Their records still appear in terminal diagnostics for inspection and
`acknowledge-stopped` still works for them.

See the [runtime and authentication reference](development/operator.md) for the
worker, pi transport and checkpoint contracts.
