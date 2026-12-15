# Technical Design: Weekly Presentation Reminder Bot

## 1. Overview

A small Discord bot that owns the class presentation queue. It posts schedule
messages into one or more channels, tracks each message and its entries in
SQLite, highlights who is up next, advances the queue through Discord buttons,
supports CSV import, pings presenters with scheduled channel reminders and DMs,
and records every transition in a log channel.

### Goals

- Multiple independent schedule messages, including several in the same channel.
- Durable state: messages, entries, dates, and lifecycle flags survive restarts.
- Edits stay in sync: every mutation re-renders the tracked Discord message.
- Simple operations: one primary "Done / Advance" button per schedule message.
- Scheduled reminders: channel pings and DMs at 07:30 local time on the class
  day and 1 week, 3 days, and 1 day before.
- Presenter control: each reminder DM has a per-presentation mute button.
- Minimal moving parts: one process, one SQLite file, no external services.
- Soft deletes: entries and whole schedules can be removed and restored.

### Non-goals

- Per-user permissions, OAuth, dashboards, or a web UI.
- Recurring arbitrary cron schedules (only "one presentation per class day").
- Multiple time zones per schedule, localization, or multi-guild admin tooling.
- Per-user reminder preferences beyond muting one presentation.
- Rich pagination of very long queues. A schedule is expected to hold tens of
  entries, not thousands.

### Assumptions

- One guild (server) is the primary use case; schema stays guild-aware anyway.
- A `who` field is free text so `"Alice & Bob"` is a single queue entry.
- One queue entry consumes exactly one class session/date.
- The bot is the only writer to its database, but button clicks may race.

---

## 2. Crate Stack & Runtime

| Concern | Choice | Reason |
| --- | --- | --- |
| Discord framework | `poise` (on `serenity` 0.12) | Slash commands, subcommands, attachments, and component handlers with far less boilerplate than raw `serenity`. |
| Async runtime | `tokio` (via poise) | Provided transitively; no separate setup needed. |
| Database | `rusqlite` with `bundled` | No system SQLite dependency, synchronous and boring, perfect for low write volume. |
| DB pooling/locking | `r2d2` + `r2d2_sqlite` | Small pool; avoids holding one mutex across `.await`. |
| CSV | `csv` | Handles quoting, delimiters, BOM, CRLF. |
| Dates | `chrono` + `chrono-tz` | Weekday math and time-zone-aware rendering. |
| Errors | `anyhow` (commands) + `thiserror` (domain) | Pragmatic error context. |
| Logging | `tracing` + `tracing-subscriber` | Structured operator logs. |
| Config | `dotenvy` | `.env` for token, DB path, guild ID. |

Swap `rusqlite` for `sqlx` (SQLite, runtime queries) only if the team already
standardizes on async DB access. Do not add a DI framework, ORM, or message bus.

Recommended `Cargo.toml` core:

```toml
poise = "0.7"
serenity = "0.12"
rusqlite = { version = "0.43", features = ["bundled"] }
r2d2 = "0.8"
r2d2_sqlite = { version = "0.38", features = ["bundled"] }
csv = "1.3"
chrono = "0.4"
chrono-tz = "0.10"
anyhow = "1"
thiserror = "2"
tracing = "0.1"
tracing-subscriber = { version = "0.3", features = ["env-filter"] }
dotenvy = "0.15"
```

---

## 3. Database Schema & Persistence

SQLite file, WAL mode, foreign keys enabled on every connection. Migrations are
plain `.sql` files applied in order and recorded in `schema_migrations`.

### 3.1 Schema

```sql
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;

CREATE TABLE schema_migrations (
    version     INTEGER PRIMARY KEY,
    applied_at  TEXT NOT NULL
);

-- One row per posted schedule message.
CREATE TABLE schedule_messages (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    guild_id        INTEGER NOT NULL,          -- Discord snowflake
    channel_id      INTEGER NOT NULL,          -- where the message lives
    message_id      INTEGER,                   -- NULL until first post
    title           TEXT NOT NULL,
    class_weekday   INTEGER NOT NULL,          -- ISO: 1=Mon .. 7=Sun
    timezone        TEXT NOT NULL DEFAULT 'UTC',
    class_time      TEXT NOT NULL DEFAULT '08:00', -- local HH:MM
    start_date      TEXT NOT NULL,             -- ISO date of first session
    log_channel_id  INTEGER,                   -- optional per-schedule override
    status          TEXT NOT NULL DEFAULT 'active'
                    CHECK (status IN ('active', 'archived')),
    created_at      TEXT NOT NULL,
    updated_at      TEXT NOT NULL,
    archived_at     TEXT,
    UNIQUE (channel_id, message_id)
);

-- One row per presenter slot (one per class session).
CREATE TABLE presentation_items (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    schedule_id     INTEGER NOT NULL REFERENCES schedule_messages(id),
    position        INTEGER NOT NULL,          -- 0-based queue order
    who             TEXT NOT NULL,             -- free text: "Alice & Bob"
    theme           TEXT NOT NULL DEFAULT '',
    scheduled_date  TEXT,                      -- ISO date, derived from position
    status          TEXT NOT NULL DEFAULT 'pending'
                    CHECK (status IN ('pending', 'done', 'skipped', 'archived')),
    source          TEXT NOT NULL DEFAULT 'manual'
                    CHECK (source IN ('manual', 'csv')),
    created_at      TEXT NOT NULL,
    updated_at      TEXT NOT NULL,
    done_at         TEXT,
    archived_at     TEXT
);

CREATE INDEX idx_items_schedule ON presentation_items (schedule_id, status, position);

-- Durable audit trail; the Discord log channel is a projection of this.
CREATE TABLE transition_log (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    schedule_id  INTEGER NOT NULL,
    item_id      INTEGER,
    action       TEXT NOT NULL,   -- advanced, skipped, rescheduled, imported,
                                  -- item_removed, item_restored,
                                  -- schedule_removed, schedule_restored
    detail       TEXT,            -- short human-readable or JSON summary
    actor_id     INTEGER,         -- Discord user who triggered it (if any)
    created_at   TEXT NOT NULL
);

CREATE INDEX idx_log_schedule ON transition_log (schedule_id, created_at);

-- Presenter Discord IDs attached to a presentation slot.
CREATE TABLE presentation_mentions (
    item_id     INTEGER NOT NULL REFERENCES presentation_items(id),
    user_id     INTEGER NOT NULL,              -- Discord snowflake
    muted       INTEGER NOT NULL DEFAULT 0,    -- per item + user
    created_at  TEXT NOT NULL,
    updated_at  TEXT NOT NULL,
    PRIMARY KEY (item_id, user_id)
);

CREATE INDEX idx_mentions_user ON presentation_mentions (user_id);

-- Prevents duplicate reminders after a restart or overlapping tick.
CREATE TABLE reminder_deliveries (
    item_id     INTEGER NOT NULL REFERENCES presentation_items(id),
    kind        TEXT NOT NULL,                 -- week | three_days | day | same_day
    sent_at     TEXT NOT NULL,
    PRIMARY KEY (item_id, kind)
);
```

### 3.2 Status model

`status` columns are the soft-delete mechanism; rows are never hard-deleted by
normal commands.

- `schedule_messages.status`: `active` | `archived`.
- `presentation_items.status`: `pending` | `done` | `skipped` | `archived`.

`archived` means "removed from the visible schedule". `skipped` means "still
part of the queue but this session was missed"; it is resolved either by moving
the item to the end (back to `pending` with a new position) or by leaving it
resolved. Only `pending` items receive upcoming dates and are candidates for
"next".

### 3.3 Persistence rules

- Discord snowflakes (`guild_id`, `channel_id`, `message_id`, `actor_id`) are
  stored as `i64`; current snowflakes fit comfortably.
- Timestamps are UTC ISO-8601 strings (`2026-12-07T18:00:00Z`). The schedule's
  `timezone` and `class_time` are applied when rendering dates and when
  calculating reminder payloads.
- Money-shots: the message and its entries are written in a single transaction,
  then the Discord message is edited. If the edit fails, the DB still reflects
  the intended state and the next render retries.
- `message_id` is `NULL` until the initial post succeeds. Losing the message
  (manual deletion) is detected on edit failure and surfaced as an error; a
  management command can re-post.

### 3.4 Connection handling

`r2d2_sqlite` pool stored in poise's shared `Data`. Every command/component
handler takes a pooled connection, opens a transaction, does its work, commits,
and drops the connection before any `.await`. This keeps DB access synchronous
and avoids holding a connection across an await point.

---

## 4. Rendering & Message Sync

`render_schedule` is pure: it takes `&Schedule` and `&[Item]` and returns the
embed data plus button IDs. It never touches Discord or the database.

Template (Discord markdown in the embed description):

```text
**Up next**
**Alice & Bob** · <t:1767600000:d> · <t:1767600000:t> · <t:1767600000:R>
*Rust ownership*

**After that**
**Carol** · <t:1768219200:d> · <t:1768219200:R>
*Async runtimes*

**Schedule**
• <t:1767600000:d> · <t:1767600000:t> · **Alice & Bob** · *Rust ownership*
• <t:1768219200:d> · **Carol** · *Async runtimes*
[done] <t:1767009600:d> · **Dave** · *Heat*
~~[skipped] <t:1766404800:d> · **Eve** · *Optics*~~

*2 upcoming · 1 done · 1 skipped*
```

Rules:

- Title: `"{title} — {Weekday} presentations"`, clamped to 256 characters.
- The top section is always present. With no pending item it renders
  `**Up next**` followed by `*No presenters are scheduled.*`.
- `Up next` is the first pending item; `After that` is the second. Show `who`
  bold, the session date as `<t:UNIX:d>`, the start time as `<t:UNIX:t>`, the
  relative time as `<t:UNIX:R>`, then the theme italic on its own line (omit the
  line when the theme is empty). Schedule rows also include date and time.
- Schedule list order: pending first, then done, then skipped; each group keeps
  `position` order. `archived` items are omitted. Done rows are prefixed
  `[done]`; skipped rows are struck through and prefixed `[skipped]`.
- `who` and `theme` are escaped for Discord markdown (`\*`, `\_`, ...) but
  otherwise rendered verbatim, so `"Alice & Bob"` stays one entry.
- Timestamps: convert each `NaiveDate` and `schedule.class_time` to an instant in
  `schedule.timezone` using `chrono_tz::Tz`, then format `<t:UNIX:d>`,
  `<t:UNIX:t>`, or `<t:UNIX:R>`. The configured class start keeps the displayed
  time and the relative countdown accurate. Discord always renders timestamps
  in the viewer's own timezone.
- Caps: at most 20 list rows; `who` and `theme` are clamped to 160 characters;
  the description is capped at 3999 characters. When rows remain, append
  `+N more`. Append the summary counts whenever the list is non-empty.
- Buttons: `advance:<schedule_id>:<item_id>`,
  `nextdone:<schedule_id>:<item_id>`, `skip:<schedule_id>:<item_id>`, and
  `undo:<schedule_id>:<item_id>`, where `item_id` is the current pending item
  for the first three and the most recently completed item for `undo`. `nextdone`
  is shown only when a second pending item exists; `undo` is shown whenever a
  completed item exists. A second row contains `shift:<schedule_id>:1` (Next
  week) and `shift:<schedule_id>:-1` (Previous week); they shift every upcoming
  presentation by one week. Stale clicks are rejected by the domain layer.

After any mutation: `render -> channel.edit_message(message_id)`. If editing
fails, re-post and store the new `message_id`.

---

## 5. Command & Button Flows

### 5.1 Command surface

Group commands under `/schedule`, `/item`, `/config`, and `/test`.

| Command | Purpose |
| --- | --- |
| `/schedule create channel title class_day start_date [start_time] [timezone] [csv]` | Create a schedule, optionally import presenters and Discord IDs, then post. |
| `/schedule import schedule_id file` | Append CSV rows to an existing schedule and re-render. |
| `/schedule show schedule_id` | Render a preview / force a refresh. |
| `/schedule list [channel]` | List tracked schedules with IDs and status. |
| `/schedule remove schedule_id` | Soft-delete and delete/revoke the Discord message. |
| `/schedule restore schedule_id` | Restore and re-post the message. |
| `/schedule holiday add schedule_id date [end_date] [reason]` | Mark custom no-school days (for example regional spring holidays). |
| `/schedule holiday remove schedule_id date` | Remove a custom no-school day. |
| `/schedule holiday list schedule_id` | List custom no-school days. |
| `/item list schedule_id` | List all entries with IDs, dates, and statuses (ephemeral). |
| `/item add schedule_id who theme` | Append one manual entry. |
| `/item remove item_id` | Soft-delete one entry. |
| `/item restore item_id` | Restore one entry to its original position. |
| `/item skip item_id [move_to_end]` | Skip a session; set `move_to_end` to defer to the queue end. |
| `/item reschedule item_id date` | Move an entry to an explicit class date. |
| `/config log_channel channel` | Set the guild-wide audit log channel. |
| `/test ping item_id` | Send the channel reminder ping immediately (admin only). |
| `/test dm item_id` | Send reminder DMs immediately (admin only). |

`class_day` is a Discord choice parameter, so clients render it as a dropdown
(Monday through Sunday). Management commands and schedule buttons are gated by
the optional comma-separated `ADMIN_USER_IDS` from config (plus the guild
owner). An empty list allows everyone. Reminder mute buttons stay available to
the attached presenters. This is intentionally the only permission model; no
per-command ACLs.

### 5.2 Create flow

1. Validate `start_date` falls on `class_weekday`; if not, return an ephemeral
   error with the next valid date.
2. Validate `start_time` is `HH:MM` in 24-hour form (default `08:00`).
3. Validate `timezone` is an IANA name (default `UTC`).
4. Insert `schedule_messages` (status `active`).
5. If a CSV attachment is present, parse it (Section 9) and insert items and
   presenter IDs in order; otherwise insert nothing.
6. Assign dates via `recompute_dates` (Section 7).
7. Post the rendered message to `channel`, store `message_id`.
8. Write `transition_log` rows for creation/import and emit log embeds.

### 5.3 Advance flow ("Done / Advance" button)

```
click custom_id = advance:<schedule_id>:<item_id>
  ├─ parse ids; load schedule + current pending item
  ├─ if schedule archived/missing       -> ephemeral "schedule inactive"
  ├─ if item_id != current pending id   -> ephemeral "queue already moved"
  ├─ BEGIN
  │    UPDATE presentation_items
  │       SET status='done', done_at=now
  │     WHERE id=? AND status='pending'        -- compare-and-set
  │    if affected == 0 -> ROLLBACK, ephemeral "already advanced"
  │    recompute_dates(schedule_id)            -- next item gets next class date
  │    INSERT transition_log(action='advanced', item_id, actor_id)
  │   COMMIT
  ├─ render and edit the schedule message
  ├─ post "advanced" embed to log channel
  └─ respond ephemerally "Advanced to <next who>"
```

The compare-and-set on `status='pending'` makes double-clicks and two users
clicking simultaneously safe: exactly one update wins. The stale-button check
additionally protects after a restart when `item_id` no longer matches.

Management buttons require an allowed admin; everyone else gets an ephemeral
permission error and nothing executes. There are no confirmations or modals. A
"Next presented" button uses `nextdone:<schedule_id>:<item_id>` for
the case where the current presenter is absent and the next presenter covers
the slot. It marks the next pending item done on the current item's date, resets
`week_offset`, and recomputes dates so the current item moves into the next
presenter's old date while everyone after them keeps their dates. A "Skip"
button uses `skip:<schedule_id>:<item_id>` and marks the current item `skipped`
without moving it to the end, so the queue does not rotate. Skipped items are
not pinged or reminded again. `/item skip` defaults to the same permanent skip;
pass `move_to_end:true` to defer someone instead. An "Undo last" button uses
`undo:<schedule_id>:<item_id>`, restores the most recently completed item to
`pending`, clears `done_at`, and recomputes dates. It reverses both **Done /
Advance** and **Next presented** while preserving later dates.

Reminder DMs carry one `mute:<item_id>` button. Clicking it toggles
`presentation_mentions.muted` for the clicking user and that item only. The
handler verifies the user is attached to the item, updates the button label, and
future channel pings and DMs omit that user.

### 5.4 Command response convention

- Mutations are acknowledged ephemerally with a one-line result.
- Validation failures are ephemeral and never mutate the DB.
- The public schedule message is edited in place; it is never reposted by the
  advance button.

---

## 6. Remove / Restore Behavior

### 6.1 Removing an entry

`/item remove <item_id>`:

1. Load the item; require status `pending`, `done`, or `skipped`.
2. Set `status='archived'`, `archived_at=now`. Keep `position` unchanged.
3. Recompute dates for remaining `pending` items (removing an upcoming slot pulls
   later presenters forward by one class session).
4. Re-render the schedule message; log `item_removed`.

### 6.2 Restoring an entry

`/item restore <item_id>`:

1. Require status `archived`.
2. Restore to `pending` with its saved `position`; `archived_at=NULL`.
3. Because positions may now collide (another item was appended), renumber the
   schedule's items deterministically: archived item regains its original slot
   and later items shift by one.
4. Recompute dates, re-render, log `item_restored`.

Restoring an item whose date has already passed is allowed; it simply becomes
the next pending session and dates flow forward.

### 6.3 Removing a whole schedule message

`/schedule remove <schedule_id>`:

1. Set `status='archived'`, `archived_at=now` on the schedule.
2. Attempt to delete the Discord message if it exists; keep `message_id` for
   reference/diagnostics, or null it after a successful delete. Deleting the
   message is preferred so users cannot click stale buttons.
3. Items keep their own statuses untouched; the schedule being archived hides
   them from all queries.
4. Log `schedule_removed`.

### 6.4 Restoring a schedule message

`/schedule restore <schedule_id>`:

1. Require `status='archived'`; set back to `active`.
2. Recompute dates, then **post a fresh** message to the stored channel (the old
   one was deleted on removal) and store the new `message_id`.
3. If the channel no longer exists or the bot lacks permission, keep the schedule
   `active` in the DB, report the failure, and let the operator retry.
4. Log `schedule_restored`.

Rationale: soft deletion keeps history and makes mistakes recoverable; hard
deletion is reserved for manual DB maintenance.

---

## 7. Date & Reschedule Logic

Dates are **derived from queue position**, not the source of truth. This keeps
skips, removals, and restores from creating date collisions.

### 7.1 Definitions

- `class_weekday`: ISO weekday of the recurring class (`1=Mon .. 7=Sun`).
- `start_date`: ISO date of the first session; must match `class_weekday`.
- `week_offset`: manual whole-week shift adjusted by the Prev/Next buttons.
- Anchor: the date from which pending dates are laid out.
  - If any item is `done`, anchor = `done_at` date's next class occurrence.
  - Otherwise anchor = `start_date`.
  - Then add `week_offset` weeks.
- Each `pending` item in `position` order receives the next school session,
  skipping Czech public holidays, nationwide school holidays, and any custom
  no-school dates stored for the schedule. Regional spring holidays are custom
  dates because their week depends on the school's district.

### 7.2 `recompute_dates(schedule_id)`

```text
load schedule, its items ordered by position, and its custom holidays
base = start_date + week_offset weeks
if exists last done item with scheduled_date:
    base = next_occurrence(last_done_date) + week_offset weeks
cursor = first school session on or after base
for item in items where status = 'pending' (position order):
    item.scheduled_date = cursor
    cursor = next school session after cursor
persist changed dates in one transaction
```

After an `advance`, `week_offset` is reset to 0 because the done item's date
already contains the shift.

On startup, `recompute_all_active` runs this for every active schedule so
holiday and class-time rule changes also repair existing dates. Startup then
calls `sync_all_active`, refreshing every active schedule embed in place. Each
sync failure is logged and does not block the bot from starting.

Only `pending` items get future dates. `done` items retain their historical
date. `skipped` items keep the date they were skipped from, for the audit trail.
Dates are recomputed after every structural change: create, import, advance,
skip, reschedule, remove, restore.

### 7.3 Skip semantics

`/item skip <item_id> [move_to_end]` handles an absent presenter:

- Mark the item `skipped`, `updated_at=now`.
- If `move_to_end=false` (the default and the schedule message button): leave it
  `skipped` (resolved, not retried automatically). The queue does not rotate and
  the presenter is not reminded again. The operator can later call
  `/item skip <item_id> move_to_end:true` to put them back at the end.
- If `move_to_end=true`: set the item back to `pending` with
  `position = MAX(position) + 1`, so the presenter returns at the back of the
  queue. Dates for everyone else move up by one session.
- Recompute dates, re-render, log `skipped` with the target date and disposition.

### 7.4 Explicit reschedule

`/item reschedule <item_id> <date>`:

1. Validate `date` is a `class_weekday` occurrence, not in the past.
2. Determine the item currently occupying that date (if any).
3. Reorder positions so the rescheduled item lands exactly there:
   - moving later: shift the displaced items earlier by one position;
   - moving earlier: shift intervening items later by one position.
4. Recompute dates and re-render. This makes "swap to another date" deterministic
   instead of introducing duplicate dates.
5. Log `rescheduled` with `from_date` and `to_date`.

### 7.5 Edge cases

- Empty queue: render an "No presenters scheduled" state; the advance button is
  disabled or absent.
- `start_date` in the past at creation: allowed; dates still lay out from it, and
  the operator can advance/skip past sessions.
- Weekday mismatch: rejected at validation with the next valid date.
- Month/year boundaries and DST: use `NaiveDate` for layout (`+7 days` is exact)
  and only convert to zoned timestamps for display.

---

## 8. Logging

Two layers, deliberately thin:

1. **Durable audit row** in `transition_log` for every mutation. This survives
   Discord outages and enables "what happened" queries.
2. **Discord log embed** posted to the configured log channel. If no log channel
   is configured, skip the embed and emit a `tracing::warn!`; the audit row still
   exists.

Resolution order for the log channel: per-schedule `log_channel_id`, then the
guild config (`/config log_channel`), then environment `DEFAULT_LOG_CHANNEL_ID`.
Store guild config in a tiny table if `/config` is implemented:

```sql
CREATE TABLE guild_config (
    guild_id        INTEGER PRIMARY KEY,
    log_channel_id  INTEGER,
    updated_at      TEXT NOT NULL
);
```

Log embed fields: action, schedule title + ID, item `who`/`theme`, affected date
(old → new where relevant), actor mention, and a timestamp. Keep one embed per
transition; do not batch. Logging failures must never roll back the underlying
state change — log the error and continue.

---

## 9. CSV Import

Format: semicolon-delimited with a header row.

```csv
who;theme;discord_ids
Alice & Bob;Rust ownership;123456789012345678,234567890123456789
Carol;Async runtimes;345678901234567890
```

`discord_ids` is optional and comma-separated; `<@123>` and `<@!123>` forms are
also accepted. The first two columns may appear in any order as long as the
headers are present.

Parsing:

```rust
let mut rdr = csv::ReaderBuilder::new()
    .delimiter(b';')
    .has_headers(true)
    .flexible(true)
    .from_reader(bytes);
for row in rdr.records() {
    let row = row?;
    let who = row.get(0).unwrap_or("").trim();
    let theme = row.get(1).unwrap_or("").trim();
    if who.is_empty() { /* skip or reject with row number */ }
}
```

Rules:

- Accept attachments up to a modest cap (for example 1 MiB / 500 rows).
- Strip a UTF-8 BOM and tolerate CRLF; trim whitespace on both fields.
- Reject the whole import if `who` or `theme` headers are missing, to avoid
  silently importing garbage. Skip empty rows, reporting their line numbers.
- Reject an invalid Discord ID with the row number; duplicate IDs are ignored.
- Import is atomic: insert all items and mentions in one transaction, then
  recompute dates and re-render once.
- `/schedule create ... csv:<attachment>` creates and imports; `/schedule import
  schedule_id file:<attachment>` appends to an existing schedule.
- Source is recorded as `csv` for traceability.

---

## 10. Reminders & Presenter Mentions

A background task starts with the framework, checks every 60 seconds, and sends
reminders for pending items on active schedules:

| Reminder | Target |
| --- | --- |
| 1 week before | `scheduled_date - 7 days` at 07:30 in `schedule.timezone` |
| 3 days before | `scheduled_date - 3 days` at 07:30 |
| 1 day before | `scheduled_date - 1 day` at 07:30 |
| Class day | `scheduled_date` at 07:30 |

Rules:

- A reminder is due when `now >= target` and `now < target + 24h`, so a restart
  shortly after 07:30 still delivers it. Reminder text uses the schedule's
  `class_time` for the displayed session time and countdown.
- `reminder_deliveries` is checked before sending and written after, preventing
  duplicates across ticks and restarts.
- Dates are recalculated when the queue changes; if an item's date changes, its
  delivery rows are cleared so the new date gets fresh reminders.
- The channel ping mentions only unmuted presenter IDs and is sent to
  `schedule.channel_id`; at most 20 IDs are mentioned per message.
- Each unmuted presenter also receives a DM with the date, theme, and a
  `mute:<item_id>` button. DM failures are logged and do not block other DMs.
- Muting is per `(item, user)` and affects both the channel mention and future
  DMs. The button state is toggled in place on the reminder message.
- `/test ping` and `/test dm` use the same delivery helpers, so operators can
  verify permissions and DMs immediately.

---

## 11. Configuration

Environment (`.env`, never committed):

```dotenv
DISCORD_TOKEN=...
DATABASE_PATH=./data/presentations.db
GUILD_ID=123456789012345678       # optional: fast guild-scoped command sync
ADMIN_USER_IDS=...                # optional comma-separated management gate
DEFAULT_LOG_CHANNEL_ID=...        # optional fallback audit channel
RUST_LOG=info
```

- Token is read from env only; never logged.
- Run migrations at startup before connecting the gateway.
- Register commands globally, or to `GUILD_ID` during development for instant
  updates.
- `DATABASE_PATH` directory is created if missing.

---

## 12. Project Layout

```text
presentation-reminder/
├── Cargo.toml
├── .env.example
├── DESIGN.md
├── migrations/
│   └── 0001_init.sql
└── src/
    ├── main.rs            # env, tracing, pool, migrations, poise setup
    ├── config.rs          # env parsing
    ├── db/
    │   ├── mod.rs         # pool type, setup, migrations runner
    │   ├── models.rs      # Schedule, Item, Status enums, TransitionLog
    │   └── queries.rs     # CRUD + transaction helpers
    ├── domain/
    │   ├── dates.rs       # weekday math, recompute_dates, next_occurrence
    │   ├── schedule.rs    # create/advance/skip/reschedule/remove/restore
    │   └── csv_import.rs  # parsing + validation
    ├── discord/
    │   ├── mod.rs         # poise framework impl, Data
    │   ├── commands.rs    # /schedule, /item, /config handlers
    │   ├── components.rs  # advance/skip/mute handlers
    │   ├── reminders.rs   # 07:30 ticker, channel pings, DMs, test helpers
    │   ├── render.rs      # ScheduleView -> embed + action row
    │   └── audit.rs       # transition_log + Discord log embeds
    └── error.rs           # domain errors -> user-facing strings
```

Layer boundaries:

- `db` knows SQL only; it returns models.
- `domain` owns invariants and transactions; it never touches Discord types.
- `discord` maps inputs to domain calls and renders results.
- `render` is pure and unit-testable without a gateway connection.

---

## 13. Error Handling & Edge Cases

- **Stale button**: `custom_id` item no longer current → ephemeral "queue already
  moved"; no DB write.
- **Double advance**: compare-and-set `UPDATE ... WHERE status='pending'`; zero
  rows affected → ephemeral no-op.
- **Missing message**: edit returns `UnknownMessage` → surface error; allow
  `/schedule show` to re-post explicitly.
- **Archive/restore of a missing channel/message**: state remains consistent in
  DB; report a retryable error.
- **Long queues**: cap rendered entries; full data remains in DB.
- **CSV errors**: report row number and line; import transaction rolls back.
- **Past dates**: allowed; dates are recomputed from the anchor on next change.
- **DB busy**: WAL + short transactions; retry transient `SQLITE_BUSY` once.
- **Restart**: IDs and `message_id` are sufficient to resume; startup refreshes
  every active schedule embed in place. If an edit fails, the sync path reposts
  and stores the new `message_id`.

---

## 14. Testing Strategy

- **Unit tests (`domain/dates.rs`)**: weekday validation, `recompute_dates`
  across done/pending/skipped mixes, skip-to-end, explicit reschedule ordering,
  month/year rollover.
- **Unit tests (`domain/csv_import.rs`)**: BOM, CRLF, quoted `who`, empty rows,
  missing header, oversized input.
- **Repository tests**: in-memory SQLite, migrations, soft-delete visibility,
  compare-and-set advance, restore renumbering, mention insertion, mute toggles.
- **Reminder tests**: offset/07:30 calculation, timezone conversion, duplicate
  delivery guard.
- **Render tests**: snapshot of embed text and button `custom_id` for
  current/next/done/skipped states.
- **Manual/integration**: one test guild, click paths for advance, skip, remove,
  restore, CSV import, log delivery.

---

## 15. Explicitly Out of Scope

- Reactions-based voting or attendance tracking.
- Webhooks, external calendars, or multi-guild administration.
- Hard-delete cleanup tooling (can be a manual SQL task).
- Editing entries in place through modals; remove + re-add is sufficient.
