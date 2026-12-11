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
| `ADMIN_ROLE_ID` | anyone | Restrict management commands to this role plus the server owner. |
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
/schedule create channel:#presentations title:"Physics" class_day:Friday start_date:2026-12-04 timezone:Europe/Berlin
/schedule import schedule_id:1 file:<attachment>
/schedule show schedule_id:1
/schedule list
/schedule remove schedule_id:1
/schedule restore schedule_id:1
/schedule holiday add schedule_id:1 date:2027-02-01 end_date:2027-02-05 reason:"jarní prázdniny"
/schedule holiday list schedule_id:1
/schedule holiday remove schedule_id:1 date:2027-02-01

/item add schedule_id:1 who:"Alice & Bob" theme:"Rust ownership"
/item remove item_id:3
/item restore item_id:3
/item skip item_id:2 move_to_end:true
/item reschedule item_id:2 date:2026-12-18

/config log_channel channel:#bot-log

/test ping item_id:2
/test dm item_id:2
```

`start_date` must fall on the selected class day. `timezone` is an IANA name
(default `UTC`) used for Discord timestamps and reminder times. The posted
schedule has **Done / Advance**, **Skip**, **Previous week**, and **Next week**
buttons; stale clicks are rejected safely. The week buttons shift every upcoming
presentation one week earlier or later, which is useful for unexpected days off.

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
