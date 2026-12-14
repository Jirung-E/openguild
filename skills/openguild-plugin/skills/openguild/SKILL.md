---
name: openguild
description: Manage project tasks with openguild (guild/quest/campaign tracker) — create and track quests, comments, campaigns, tags, and docs from the CLI. Use whenever the user asks to track work, file a bug/task, check project status, or run any `openguild` command — a `.guild` folder in the directory is a strong signal, but do NOT require one; also use when the user wants to set up / init a new guild in a project that has no `.guild` yet. Also use for quest/campaign comments or discussions, private memos, tags, due dates/deadlines, quest or campaign history, backups/restore/snapshots, quest templates, project rules or conventions docs (`rule`/`rules`), reference docs or notes library (`library`), work log or activity history (`worklog`), or any request to check/change quest status (open, in progress, testing, done).
---

# openguild usage

openguild is a local-first CLI/GUI project tracker. A **guild** is one project
(a directory with a `.guild` folder and a `<name>.guild` marker file). A **quest** is a single task/issue
inside a guild, with an auto-incremented ID like `DEV-001` or `BUG-003`.

## Setup

```bash
cd /path/to/project
openguild init [--name "My Project"]   # creates the .guild folder and marker file
openguild quest list                   # auto-discovers .guild from cwd
```

Remote mode (HTTP to a hosted server) is also supported:
```bash
openguild --remote https://host/path quest list
```

Global flags: `--guild <PATH>` (explicit guild path), `--json` (machine
output), `--compact` (single-line JSON, requires `--json`).

**Locating a guild by name.** If the current directory has no `.guild` and
the user refers to a guild by name (e.g. "check my `foo` guild"), run
`openguild guild list` — the guilds recently opened in the desktop app on this
machine, name and path (CLI use does not add to it) — and pass the name straight
to `--guild`: `openguild --guild foo quest list`. Confirm with the user on a
partial or ambiguous match. If the list is empty or lacks the guild, ask for the path.

## Before you start (do this first, every time)

1. **Check project rules before doing any real work**: run
   `openguild rule list` and read anything relevant (`openguild rule show
   <name>`) *before* writing code, filing a quest, or making a decision on
   this project. Rules encode this project's own conventions — they can
   override generic assumptions you'd otherwise make.
2. **Check the library BEFORE reading the code** (and before web search or
   asking): run `openguild library list` first, and `openguild library show
   <book-id>` on anything relevant, *before* diving into the source for a
   design/architecture/structure question. The library holds design
   invariants, decision records, and gotchas that the code alone does not
   show — skipping it and going straight to the code leads to violating
   decisions that only live in the library. Order: `library list` → read the
   relevant book → *then* the code. Only fall back to web search, general
   knowledge, or asking the user if the guild's rules/library don't answer it.

## What's worth recording (judgment calls)

Not every observation needs a quest/comment/rule/library entry — use these
per-type triggers, and skip everything else (don't spam the guild):

- **Quest**: file one when you find an actual bug/task that isn't already
  tracked and is a distinct scope from what you're doing right now. Don't
  file a quest for every minor observation along the way.
- **Comment**: add one on an existing quest when there's a "why"/blocker/
  decision the description doesn't capture and a future reader would need.
  Don't restate what's already in the description.
- **Rule**: propose one when the user corrects your approach, or states a
  policy/convention meant to apply going forward — not a one-off decision.
  Don't turn a single call into a permanent rule.
- **Library**: save research/design notes that can't be re-derived from the
  code. But even when something *could* technically be re-derived by reading
  the code, write it down anyway if the codebase is large/complex enough that
  re-deriving it would cost real time later (a module map, a non-obvious
  data-flow, a gotcha that took real digging to find) — it pays for itself by
  making the next problem faster to spot and saving the re-discovery work.
  For small/simple code, skip it — reading the code is faster than reading a
  library entry. This is also where large/binary material belongs — planning
  docs, spec PDFs, design mockups, zipped assets — via `library attach`
  rather than pasting into a quest description or the markdown body.

## Quest lifecycle (follow this order)

> **Keep the board honest — move the quest before and after you work.**
> The status is how the human tracks progress, so it must reflect reality:
> - **Before touching any code/files**, move the quest to **In Progress**.
>   Not after finishing, not "later" — first, then work. This is the step
>   agents skip most often, especially when doing several quests in a row:
>   do it again for *each* quest.
> - **When the implementation is done**, move it to **Testing**. Leave `done`
>   to the human unless automated tests fully cover it (see step 3).
>
>
> **Returned** (`returned`) means the human checked it and sent it back. Read
> the newest comments for why, move it to In Progress, and fix it — it is the
> same quest, not a new one. Check `openguild quest list --status returned`
> when you start a session.
>
> **Exception — the guild renamed or removed these statuses.** Statuses are
> per-guild configurable. Run `openguild status list` if unsure: if there is
> no In Progress / Testing equivalent, this rule does not apply — use the
> guild's own nearest stage, or leave the status alone rather than inventing
> one. Never create or rename statuses just to satisfy this rule.

1. **Create**: `openguild quest new --type <PREFIX> --title "..." [--description-file <PATH>] [--urgency 1-4] [--parent <slug>]`

   **Wire up relations right away.** A `[[…]]` in the body is a reader's link —
   it does *not* appear in the board's dependency graph, the tree, or
   `--has-prereq` filters. If the new quest depends on an existing one, add the
   prerequisite in the same breath:

   ```bash
   openguild quest new ... --prereq <slug>[,<slug>]   # B needs A finished first
   openguild quest new ... --parent <slug>            # B is a piece of A
   openguild quest prereq add <slug> <prereq-slug>    # adding one later
   ```

   An unknown slug in `--prereq` fails the whole create, so you never end up with
   a half-wired quest.
   - Use `--description-file <UTF8-PATH>` for any non-ASCII body text — piping
     text through stdin/shell quoting can mangle encoding.
2. **Start work**: `openguild quest start <slug>` (→ In Progress) — *before*
   the first edit, not after.
3. **Finished**:
   - If fully covered by automated tests you already ran: `openguild quest done <slug>`.
   - If it needs a human to look at it (UI, UX, anything not automatable):
     add a "## Test plan" section to the description first, then
     `openguild quest move <slug> testing`. Never move to `done` yourself in
     that case — that's reserved for the human reviewing the result.
4. Status can also be set directly with `openguild quest move <slug> <STATUS>`
   (accepts `Open`/`open`/`In Progress`/`in_progress`/`in-progress`, etc. —
   case/spacing-insensitive). The old `quest status <slug> <STATUS>` form is
   deprecated; use `move`.

## Attachments — open them before you start

`quest show` only counts attachments (`attachments : 2`). `quest show --full`,
`campaign show` and `library show` list them:

```
  attachments (2):
    - spec.pdf  (attachments/spec-19401d58.pdf)
    - mockup.png  (attachments/mockup-2177.png)
```

**That line means the author gave you material the body does not repeat** — a
spec, a mockup, a log, a data sample. Read the relevant ones before you start,
the same way you follow a `[[…]]`. Files live at `.guild/<path from the list>`,
so read them directly (`Read` / `cat`); `openguild quest attach list <slug>`,
`campaign attach list`, and `library attach list` show the same list on its own.

Skip only what is clearly irrelevant to the task — and say which ones you
skipped rather than ignoring them silently. A binary you cannot read (a .sketch,
a .zip) is worth telling the user about instead of guessing at its contents.

## Highlights — what the user marked

In the app/web reading view the user can highlight text — a quest's body,
comments and memo, a campaign, a rule, a library doc. **A highlight is the user
saying "this part matters"**: read them with the text before you work on it.

```bash
openguild quest highlight list <slug>      # part (body / memo / comment #N) + the highlighted text
openguild campaign highlight list <campaign-slug>
openguild rule highlight list <name>
openguild library highlight list <book-id>
```

`(no highlights)` means none.

**Never highlight on your own initiative.** Add one only when the user asks
you to ("칠해줘", "highlight this") — not to mark what you think matters, not to
show what you changed. Unasked-for highlights clutter the user's reading view.
Remove only the ones the user asks you to remove.

```bash
openguild quest highlight add <slug> "text as shown on screen" [--part body|memo|comment:N] [--nth N]
openguild quest highlight remove <slug> <highlight-id>
```

The text must be what the reading view shows — no markdown (`**`, `[..](..)`,
backticks), and `[[dev-1]]` reads as `DEV-1`. Spaces and line breaks are
matched loosely. It must sit inside one paragraph; if it appears more than once
the command says how many times — pick one with `--nth`. A highlight that
overlaps or touches an existing one is merged with it into one.

## Cross-links `[[…]]` — follow them, don't skip them

Guild documents reference each other with double-bracket tokens. When you read
a quest body, comment, rule, or library doc and hit one of these, it is a
**pointer to another document in this same guild** — the author put it there
because that document matters here. **Fetch it** before acting, unless you
already know its content or it is clearly irrelevant to the current task.
Do not treat it as plain text, and do not guess what it says from the ID alone.

Resolve by prefix (`kind:` is optional; without it, infer from the ID shape):

| Token | Meaning | Read it with |
|---|---|---|
| `[[DEV-001]]`, `[[BUG-003]]`, `[[quest:DEV-001]]` | quest | `openguild quest show DEV-001` |
| `[[C-001]]`, `[[campaign:C-001]]` | campaign | `openguild campaign show C-001` |
| `[[DEV-001#3]]`, `[[C-001#3]]` | comment #3 of that quest / campaign | `openguild quest comment list DEV-001` |
| `[[#3]]` | comment #3 of **the document it is written in** (quests and campaigns only) | same, with this document's ID |
| `[[BOOK-012]]`, `[[library:BOOK-012]]` | library doc | `openguild library show BOOK-012` |
| `[[some-rule]]`, `[[rules:some-rule]]` | project rule | `openguild rule show some-rule` |

Accepted prefixes: `quest`/`q`, `campaign`/`c`, `rule`/`rules`/`r`,
`book`/`library`/`lib`. Rule slugs may contain spaces (`[[coding style]]`).
A token pointing at something that doesn't exist is shown in red in the GUI —
if you meant to reference a real document, check the ID; if you are recording
a to-be-created item, that's fine.

**When writing**, link instead of duplicating: reference `[[BOOK-012]]` rather
than pasting its content into a quest description, and cross-link related
quests so the next reader (human or agent) can follow the trail.

**The other direction** — which documents link *to* this one (body or comments):

```bash
openguild quest backlinks DEV-001      # also: campaign / rule / library backlinks <id>
```

Check it before changing or closing a document others depend on.

## Everyday commands

```bash
openguild quest list [--status open,in_progress] [--type DEV,BUG] [--urgency 1-2]
                      [--search "keyword"] [-q 'status:open -tag:wip due:overdue']
                      [--sort urgency,id --reverse]
                      [--table]                 # aligned table for humans
                      [--json]                  # machine-readable
# campaign list / library list take -q too — same syntax, their own keys (reference/campaign.md, library.md)
openguild comments -q 'author:claude discussion:unresolved'   # every comment in the guild (reference/comments.md)
openguild search <words...> [--in body,comment,attachment,memo] [--limit N] [--json]
                                                 # every kind at once (quest/campaign/library/rule) — body, comments,
                                                 # attachment names; says where it matched + an excerpt. Tokens are ANDed and
                                                 # ignore spaces and case (`알림함` finds `알림 함`);
                                                 # a `/regex/` token is a case-insensitive regex. Memos only with --in memo.
openguild quest show <slug>                      # summary: id/title/status/urgency + relations
openguild quest show <slug> --full               # everything (body, relations, tags, due)
openguild quest show <slug> --field title status parent   # only these (1 field = bare value)
openguild quest update <slug> [--title ...] [--description-file <PATH>] [--urgency N] [--base-version N]
                                                 # --base-version: from `show --field version`; refuses (non-zero) if changed since
openguild quest retype <slug> <PREFIX>          # change type → the quest gets a NEW id (prints old → new)
openguild quest delete <slug> --yes             # soft delete, restorable
openguild quest restore <slug>

# Agent policy: always attribute comment add. Reaction syntax requires author;
# memo has no author field.
openguild quest comment add <slug> --author <name> --file <PATH>   # non-ASCII body → file
openguild quest comment list <slug>              # read ONE quest's comments (campaign: campaign comment list)
openguild quest comment react <slug> <id> <emoji> --author <name>
openguild quest memo set <slug> --file <PATH>   # private note, no author field
openguild quest highlight list <slug>           # what the user highlighted (campaign/rule/library too); add only when asked
openguild quest tag add <slug> <tag...>
# Tags work the same on library docs and rules (list/add/remove/set).
openguild library tag add <book-id> <tag...>
openguild rule tag add <name> <tag...>

openguild campaign new --title "..." [--start YYYY-MM-DD] [--end YYYY-MM-DD]
openguild campaign link <campaign-slug> <quest-slug>
openguild campaign checklist add <campaign-slug> "text"

openguild comments --unresolved                  # guild-wide search only — when you don't know which quest
openguild backup new                             # manual snapshot
```

## Pitfalls

| Pitfall | Fix |
|---|---|
| Omitting `--author` from `comment add` | The CLI permits an empty author, but agent policy requires attribution. Always pass your consistent author name |
| Omitting `--author` from `comment react` | Reaction toggling is per author, so this option is required by the CLI |
| Passing `--author` to `memo set` | Memos have no author field; omit the unsupported option |
| Piping non-ASCII text as a shell argument or via stdin can get mangled by console encoding | Always write the text to a UTF-8 file first and pass `--description-file` / `--file` |
| A `--description`/body value that starts with `-` gets misread as a flag | Use `--description-file <PATH>` (or `--description=...` with an equals sign) |
| Editing `.guild/**` frontmatter (status/urgency/parent/etc.) by hand | Always use the CLI — the frontmatter is derived state, not a plain file |
| Reading/grepping `.guild/**` files directly to inspect data (library docs, comments, quests) | Use the CLI for reads too — `library list`/`library show <book-id>`, `quest comment list <slug>`, `quest show <slug>`. Raw files bypass sidecars/cache, so you miss reactions, discussion state, and ordering the user actually sees |
| Using `comments` (guild-wide search) to read one quest's or campaign's comments | Use `quest comment list <slug>` / `campaign comment list <slug>`. `comments` is only for searching across the whole guild when you don't know which quest — it caps at 20 results and mixes in other quests |
| Passing a title positionally (`library new "제목"`) → `unexpected argument` | Things that get an auto-assigned number (`quest new`, `campaign new`, `library new`) take the title as `--title "..."`. Only commands where the name you type **is** the ID take it positionally: `rule new <slug>`, `template new <name>`, `library folder new <path>`, `type add <PREFIX>`, `status add <name_en>`, `tag add <slug>` |
| Forgetting `--yes` on delete | `quest delete`/`campaign delete` refuse to run without it (dry-run works without) |
| Forgetting `--force` / `--yes` on a delete that asks | `rule delete` and `comment remove` need `--force`, `library delete` needs `--yes`. Without them they ask (y/N); with no terminal there is no answer, so they **stop with an error (exit 1) and delete nothing**. Pass the flag |
| Finding "what changed since <date>" with `--updated-after` alone | A comment does **not** change a quest's or campaign's `updated_at` (comments are a separate file). Check both — quests: `quest list --updated-after D` **and** `quest list --commented-after D`, merged (see reference/quest.md "What changed since a date"). Campaigns: `campaign list -q 'updated:>=D'` **and** `comments -q 'campaign:* created:>=D'` |
| Moving straight to `done` for changes only a human can verify | Move to `testing` with a "## Test plan" section instead, and let the human promote it to `done` |

## Full reference

Each topic below is its own file under `reference/` in this skill's
directory — load only the one you need:

- [reference/setup.md](reference/setup.md) — init, local vs. remote mode, env vars/flags
- [reference/quest.md](reference/quest.md) — quest CRUD, status transitions, relations, due dates, history, workflow examples
- [reference/campaign.md](reference/campaign.md) — campaigns, checklists, linking quests
- [reference/comments.md](reference/comments.md) — quest/campaign comments, memos, reactions, discussion threads, highlights
- [reference/templates.md](reference/templates.md) — quest templates
- [reference/rules.md](reference/rules.md) — project rules/convention docs
- [reference/library.md](reference/library.md) — reference notes library, folders, and file attachments (large/binary material)
- [reference/worklog.md](reference/worklog.md) — activity history and daily notes
- [reference/meta-and-maintenance.md](reference/meta-and-maintenance.md) — type/status/tag catalogs, reindex, drift checks, journal
- [reference/plugins.md](reference/plugins.md) — event hooks: plugin.toml handler lines, scope, consent, rhai scripts, `plugin check` / `plugin test`, `openguild plugin`, `openguild event list` / `event fire custom.<name>` (entering the guild, custom events)
- [reference/backup-and-safety.md](reference/backup-and-safety.md) — backup/restore, delete safety, never-hand-edit rule, error handling, JSON output

Any command also documents itself via `--help`.
