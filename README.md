> [!NOTE]
> This project was written entirely by AI.


# presentation-reminder

A small Discord bot that tracks a recurring class presentation queue in SQLite.

## Setup

1. Create an application at <https://discord.com/developers/applications>, add a bot, and copy its token.
2. Invite the bot with the `bot` and `applications.commands` scopes. Grant `View Channels`, `Send Messages`, `Embed Links`, `Read Message History`, and `Manage Messages`.
3. Create the environment file:

```sh
cp .env.example .env
```

Set `DISCORD_TOKEN` in `.env`. Other variables are optional:

| Variable | Default | Purpose |
| --- | --- | --- |
| `DATABASE_PATH` | `./data/presentations.db` | SQLite file; created automatically. |
| `GUILD_ID` | global | Register slash commands instantly to one server. |
| `ADMIN_USER_IDS` | anyone | Comma-separated Discord user IDs allowed to manage schedules, plus the server owner. |
| `DEFAULT_LOG_CHANNEL_ID` | disabled | Fallback channel for audit embeds. |

## Build

```sh
cargo build --release
```

Run the binary:

```sh
./target/release/presentation-reminder
```

For development, use `cargo run`. No privileged Discord intents are required.

## Use

```
/schedule create channel:#presentations title:"Physics" class_day:Friday start_date:2026-12-04 start_time:08:00 timezone:Europe/Prague
/schedule import schedule_id:1 file:<attachment>
/schedule show schedule_id:1
/schedule list
/schedule remove schedule_id:1
/schedule restore schedule_id:1
/schedule holiday add schedule_id:1 date:2027-02-01 end_date:2027-02-05 reason:"jarní prázdniny"
/schedule holiday list schedule_id:1
/schedule holiday remove schedule_id:1 date:2027-02-01

/item list schedule_id:1
/item add schedule_id:1 who:"Alice & Bob" theme:"Rust ownership"
/item remove item_id:3
/item restore item_id:3
/item skip item_id:2 move_to_end:true
/item reschedule item_id:2 date:2026-12-18

/config log_channel channel:#bot-log

/test ping item_id:2
/test dm item_id:2
```

Use `/item list schedule_id:1` to look up the item IDs required by the other
`/item` and `/test` commands.

`start_date` must fall on the selected class day. `start_time` is the class
start in 24-hour `HH:MM` form (default `08:00`) and is used for the schedule
timestamps and countdowns. `timezone` is an IANA name (default `UTC`) used for
those times and reminders. The posted schedule has **Done / Advance**, **Next
presented**, **Skip**, **Undo last**, **Previous week**, and **Next week**
buttons; stale clicks are rejected safely. **Next presented** is for an absent
presenter: the next presenter is marked done in the current slot and the absent
presenter moves into their slot, so the rest of the queue keeps its dates.
**Undo last** restores the most recently completed presentation to the queue,
which also undoes **Next presented**. **Skip** permanently removes the current
presentation from the queue without messaging or reminding the presenters, so
later presenters move up. To postpone someone to the end instead, use
`/item skip move_to_end:true`. The week buttons shift every upcoming
presentation one week earlier or later, which is useful for unexpected days
off. When `ADMIN_USER_IDS` is set, only those users (and the server owner) can
use management buttons; everyone else gets an ephemeral permission error. The
reminder mute button remains available to presenters.

On startup the bot recalculates dates for all active schedules and refreshes
their Discord embeds, so holiday and class-time changes also repair existing
schedules automatically.

Dates automatically skip Czech public holidays and the nationwide school
holidays (summer, Christmas, autumn, mid-year, and Easter). Regional spring
holidays and headmaster days differ per school, so add them with
`/schedule holiday add`; the bot then moves the presentations after those dates
automatically.

CSV import is semicolon-delimited with a header. The optional `discord_ids`
column accepts comma-separated user IDs:

```csv
who;theme;discord_ids
Alice & Bob;Rust ownership;123456789012345678,234567890123456789
Carol;Async runtimes;345678901234567890
```

For each pending presentation the bot sends a channel ping and a DM at 07:30 in
the schedule timezone 1 week, 3 days, 1 day before, and on the class day. Each
DM has a **Mute this presentation** button that stops reminders for that
presenter and presentation. Use `/test ping` and `/test dm` to verify delivery
without waiting for a reminder window.

## Licence

[MIT](./LICENCE)
