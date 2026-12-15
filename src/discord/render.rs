use chrono::{LocalResult, NaiveDate, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;

use crate::db::models::{Item, ItemStatus, Schedule, ScheduleStatus};
use crate::domain::dates::weekday_name;

const COLOR_ACTIVE: u32 = 0x5865F2;
const COLOR_EMPTY: u32 = 0x95A5A6;
const COLOR_ARCHIVED: u32 = 0xED4245;

const MAX_VISIBLE_ITEMS: usize = 20;
const MAX_DESCRIPTION_LEN: usize = 3999;
const MAX_TITLE_LEN: usize = 256;
const MAX_NAME_LEN: usize = 160;
const MAX_THEME_LEN: usize = 160;
const LIST_BUDGET: usize = MAX_DESCRIPTION_LEN - 48;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedSchedule {
    pub title: String,
    pub description: String,
    pub color: u32,
    pub advance_custom_id: Option<String>,
    pub advance_label: String,
    pub skip_custom_id: Option<String>,
    pub next_presented_custom_id: Option<String>,
    pub undo_custom_id: Option<String>,
    pub next_week_custom_id: Option<String>,
    pub prev_week_custom_id: Option<String>,
}

/// Render a schedule and its items into a Discord-agnostic view.
pub fn render_schedule(schedule: &Schedule, items: &[Item]) -> RenderedSchedule {
    let tz = schedule.timezone.parse::<Tz>().unwrap_or(Tz::UTC);

    let mut visible: Vec<&Item> = items
        .iter()
        .filter(|item| item.status != ItemStatus::Archived)
        .collect();
    visible.sort_by_key(|item| (item.position, item.id));

    let pending: Vec<&Item> = visible
        .iter()
        .copied()
        .filter(|item| item.status == ItemStatus::Pending)
        .collect();
    let done: Vec<&Item> = visible
        .iter()
        .copied()
        .filter(|item| item.status == ItemStatus::Done)
        .collect();
    let skipped: Vec<&Item> = visible
        .iter()
        .copied()
        .filter(|item| item.status == ItemStatus::Skipped)
        .collect();

    let current = pending.first().copied();
    let next = pending.get(1).copied();

    let color = if schedule.status == ScheduleStatus::Archived {
        COLOR_ARCHIVED
    } else if current.is_some() {
        COLOR_ACTIVE
    } else {
        COLOR_EMPTY
    };

    let advance_custom_id = current.map(|item| format!("advance:{}:{}", schedule.id, item.id));
    let skip_custom_id = current.map(|item| format!("skip:{}:{}", schedule.id, item.id));
    let next_presented_custom_id = if pending.len() > 1 {
        current.map(|item| format!("nextdone:{}:{}", schedule.id, item.id))
    } else {
        None
    };
    let undo_custom_id = done
        .iter()
        .copied()
        .max_by(|left, right| {
            left.done_at
                .cmp(&right.done_at)
                .then(left.id.cmp(&right.id))
        })
        .map(|item| format!("undo:{}:{}", schedule.id, item.id));
    let next_week_custom_id = current.map(|_| format!("shift:{}:1", schedule.id));
    let prev_week_custom_id = current.map(|_| format!("shift:{}:-1", schedule.id));

    let mut lines: Vec<String> = Vec::new();
    if schedule.status == ScheduleStatus::Archived {
        lines.push("*This schedule is archived.*".to_string());
        lines.push(String::new());
    }

    lines.push("**Up next**".to_string());
    match current {
        Some(item) => {
            lines.push(highlight_line(item, tz, schedule.class_time));
            if let Some(theme) = theme_line(item) {
                lines.push(theme);
            }
        }
        None => lines.push("*No presenters are scheduled.*".to_string()),
    }

    if let Some(item) = next {
        lines.push(String::new());
        lines.push("**After that**".to_string());
        lines.push(highlight_line(item, tz, schedule.class_time));
        if let Some(theme) = theme_line(item) {
            lines.push(theme);
        }
    }

    let mut description = lines.join("\n");

    if !visible.is_empty() {
        description.push_str("\n\n**Schedule**");

        let total = pending.len() + done.len() + skipped.len();
        let mut shown = 0;
        for item in pending
            .iter()
            .chain(done.iter())
            .chain(skipped.iter())
            .take(MAX_VISIBLE_ITEMS)
        {
            let line = schedule_line(item, tz, schedule.class_time);
            let extra = 1 + line.chars().count();
            if description.chars().count() + extra > LIST_BUDGET {
                break;
            }
            description.push('\n');
            description.push_str(&line);
            shown += 1;
        }

        if shown < total {
            description.push_str(&format!("\n+{} more", total - shown));
        }

        description.push_str(&format!(
            "\n\n*{} upcoming · {} done · {} skipped*",
            pending.len(),
            done.len(),
            skipped.len()
        ));
    }

    RenderedSchedule {
        title: truncate_chars(
            format!(
                "{} — {} presentations",
                schedule.title,
                weekday_name(schedule.class_weekday)
            ),
            MAX_TITLE_LEN,
        ),
        description: truncate_chars(description, MAX_DESCRIPTION_LEN),
        color,
        advance_custom_id,
        advance_label: "Done / Advance".to_string(),
        skip_custom_id,
        next_presented_custom_id,
        undo_custom_id,
        next_week_custom_id,
        prev_week_custom_id,
    }
}

fn highlight_line(item: &Item, tz: Tz, time: NaiveTime) -> String {
    let who = format!("**{}**", display_who(item));
    match item.scheduled_date {
        Some(date) => format!(
            "{who} · {} · {} · {}",
            date_ts(date, time, tz),
            time_ts(date, time, tz),
            relative_ts(date, time, tz)
        ),
        None => format!("{who} · *date TBD*"),
    }
}

fn theme_line(item: &Item) -> Option<String> {
    if item.theme.trim().is_empty() {
        None
    } else {
        Some(format!("*{}*", display_theme(item)))
    }
}

fn schedule_line(item: &Item, tz: Tz, time: NaiveTime) -> String {
    let date = item
        .scheduled_date
        .map(|date| format!("{} · {}", date_ts(date, time, tz), time_ts(date, time, tz)))
        .unwrap_or_else(|| "TBD".to_string());
    let who = format!("**{}**", display_who(item));
    let theme = if item.theme.trim().is_empty() {
        String::new()
    } else {
        format!(" · *{}*", display_theme(item))
    };
    let body = format!("{date} · {who}{theme}");

    match item.status {
        ItemStatus::Done => format!("[done] {body}"),
        ItemStatus::Skipped => format!("~~[skipped] {body}~~"),
        ItemStatus::Pending => format!("• {body}"),
        ItemStatus::Archived => body,
    }
}

fn display_who(item: &Item) -> String {
    truncate_chars(escape_markdown(&item.who), MAX_NAME_LEN)
}

fn display_theme(item: &Item) -> String {
    truncate_chars(escape_markdown(item.theme.trim()), MAX_THEME_LEN)
}

pub(crate) fn escape_markdown(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        if matches!(ch, '\\' | '*' | '_' | '~' | '`' | '|') {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped
}

fn unix_at(date: NaiveDate, time: NaiveTime, tz: Tz) -> i64 {
    let naive = date.and_time(time);
    match tz.from_local_datetime(&naive) {
        LocalResult::Single(dt) => dt.timestamp(),
        LocalResult::Ambiguous(earliest, _) => earliest.timestamp(),
        LocalResult::None => Utc.from_utc_datetime(&naive).timestamp(),
    }
}

pub(crate) fn date_ts(date: NaiveDate, time: NaiveTime, tz: Tz) -> String {
    format!("<t:{}:d>", unix_at(date, time, tz))
}

pub(crate) fn time_ts(date: NaiveDate, time: NaiveTime, tz: Tz) -> String {
    format!("<t:{}:t>", unix_at(date, time, tz))
}

pub(crate) fn relative_ts(date: NaiveDate, time: NaiveTime, tz: Tz) -> String {
    format!("<t:{}:R>", unix_at(date, time, tz))
}

pub(crate) fn truncate_chars(text: String, max: usize) -> String {
    if text.chars().count() <= max {
        return text;
    }
    let keep = max.saturating_sub(3);
    let mut truncated: String = text.chars().take(keep).collect();
    truncated.push_str("...");
    truncated
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::models::ItemSource;
    use chrono::{NaiveDate, Utc};

    fn date(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).unwrap()
    }

    fn ts(date: NaiveDate, style: char) -> String {
        let unix = date.and_hms_opt(12, 0, 0).unwrap().and_utc().timestamp();
        format!("<t:{unix}:{style}>")
    }

    fn schedule(status: ScheduleStatus) -> Schedule {
        let now = Utc::now();
        Schedule {
            id: 7,
            guild_id: 1,
            channel_id: 2,
            message_id: None,
            title: "Physics".to_string(),
            class_weekday: 1,
            timezone: "UTC".to_string(),
            class_time: NaiveTime::from_hms_opt(12, 0, 0).unwrap(),
            start_date: date(2026, 1, 5),
            week_offset: 0,
            log_channel_id: None,
            status,
            created_at: now,
            updated_at: now,
            archived_at: None,
        }
    }

    fn item(
        id: i64,
        position: i64,
        who: &str,
        theme: &str,
        scheduled_date: Option<NaiveDate>,
        status: ItemStatus,
    ) -> Item {
        let now = Utc::now();
        Item {
            id,
            schedule_id: 7,
            position,
            who: who.to_string(),
            theme: theme.to_string(),
            scheduled_date,
            status,
            source: ItemSource::Manual,
            created_at: now,
            updated_at: now,
            done_at: None,
            archived_at: None,
        }
    }

    #[test]
    fn empty_queue_renders_empty_state() {
        let rendered = render_schedule(&schedule(ScheduleStatus::Active), &[]);

        assert!(rendered.description.contains("**Up next**"));
        assert!(
            rendered
                .description
                .contains("*No presenters are scheduled.*")
        );
        assert!(!rendered.description.contains("**Schedule**"));
        assert_eq!(rendered.color, COLOR_EMPTY);
        assert_eq!(rendered.advance_custom_id, None);
        assert_eq!(rendered.skip_custom_id, None);
        assert_eq!(rendered.next_presented_custom_id, None);
        assert_eq!(rendered.undo_custom_id, None);
        assert_eq!(rendered.next_week_custom_id, None);
        assert_eq!(rendered.prev_week_custom_id, None);
        assert_eq!(rendered.advance_label, "Done / Advance");
    }

    #[test]
    fn one_pending_current_is_up_next() {
        let d = date(2026, 1, 5);
        let items = [item(11, 0, "Alice", "Waves", Some(d), ItemStatus::Pending)];

        let rendered = render_schedule(&schedule(ScheduleStatus::Active), &items);
        let description = &rendered.description;

        assert!(description.contains("**Up next**"));
        assert!(description.contains(&format!(
            "**Alice** · {} · {} · {}",
            ts(d, 'd'),
            ts(d, 't'),
            ts(d, 'R')
        )));
        assert!(description.contains("*Waves*"));
        assert!(description.contains("**Schedule**"));
        assert!(description.contains(&format!(
            "• {} · {} · **Alice** · *Waves*",
            ts(d, 'd'),
            ts(d, 't')
        )));
        assert!(!description.contains("**After that**"));
        assert_eq!(rendered.color, COLOR_ACTIVE);
        assert_eq!(rendered.advance_custom_id.as_deref(), Some("advance:7:11"));
        assert_eq!(rendered.skip_custom_id.as_deref(), Some("skip:7:11"));
        assert_eq!(rendered.next_presented_custom_id, None);
        assert_eq!(rendered.undo_custom_id, None);
        assert_eq!(rendered.next_week_custom_id.as_deref(), Some("shift:7:1"));
        assert_eq!(rendered.prev_week_custom_id.as_deref(), Some("shift:7:-1"));
    }

    #[test]
    fn current_and_next_are_reported() {
        let first = date(2026, 1, 5);
        let second = date(2026, 1, 12);
        let items = [
            item(11, 0, "Alice", "Waves", Some(first), ItemStatus::Pending),
            item(12, 1, "Bob", "Optics", Some(second), ItemStatus::Pending),
        ];

        let rendered = render_schedule(&schedule(ScheduleStatus::Active), &items);
        let description = &rendered.description;

        assert!(description.contains("**Up next**"));
        assert!(description.contains(&format!(
            "**Alice** · {} · {} · {}",
            ts(first, 'd'),
            ts(first, 't'),
            ts(first, 'R')
        )));
        assert!(description.contains("**After that**"));
        assert!(description.contains(&format!(
            "**Bob** · {} · {} · {}",
            ts(second, 'd'),
            ts(second, 't'),
            ts(second, 'R')
        )));
        assert_eq!(rendered.advance_custom_id.as_deref(), Some("advance:7:11"));
        assert_eq!(
            rendered.next_presented_custom_id.as_deref(),
            Some("nextdone:7:11")
        );
        assert_eq!(rendered.undo_custom_id, None);
    }

    #[test]
    fn done_and_skipped_markers_render_after_pending() {
        let done_date = date(2026, 1, 5);
        let skipped_date = date(2026, 1, 12);
        let pending_date = date(2026, 1, 19);
        let items = [
            item(10, 0, "Alice", "Waves", Some(done_date), ItemStatus::Done),
            item(
                11,
                1,
                "Bob",
                "Optics",
                Some(skipped_date),
                ItemStatus::Skipped,
            ),
            item(
                12,
                2,
                "Carol",
                "Heat",
                Some(pending_date),
                ItemStatus::Pending,
            ),
        ];

        let rendered = render_schedule(&schedule(ScheduleStatus::Active), &items);
        let description = &rendered.description;

        assert!(description.contains(&format!(
            "**Up next**\n**Carol** · {} · {} · {}",
            ts(pending_date, 'd'),
            ts(pending_date, 't'),
            ts(pending_date, 'R')
        )));
        assert!(description.contains(&format!(
            "[done] {} · {} · **Alice** · *Waves*",
            ts(done_date, 'd'),
            ts(done_date, 't')
        )));
        assert!(description.contains(&format!(
            "~~[skipped] {} · {} · **Bob** · *Optics*~~",
            ts(skipped_date, 'd'),
            ts(skipped_date, 't')
        )));

        let carol = description.find("**Carol**").unwrap();
        let alice = description.find("[done]").unwrap();
        let bob = description.find("~~[skipped]").unwrap();
        assert!(carol < alice && alice < bob);
        assert_eq!(rendered.undo_custom_id.as_deref(), Some("undo:7:10"));
    }

    #[test]
    fn archived_items_are_hidden_and_ignored() {
        let ghost_date = date(2026, 1, 5);
        let alice_date = date(2026, 1, 12);
        let items = [
            item(
                10,
                0,
                "Ghost",
                "Void",
                Some(ghost_date),
                ItemStatus::Archived,
            ),
            item(
                11,
                1,
                "Alice",
                "Waves",
                Some(alice_date),
                ItemStatus::Pending,
            ),
        ];

        let rendered = render_schedule(&schedule(ScheduleStatus::Active), &items);

        assert!(!rendered.description.contains("Ghost"));
        assert!(rendered.description.contains(&format!(
            "**Alice** · {} · {} · {}",
            ts(alice_date, 'd'),
            ts(alice_date, 't'),
            ts(alice_date, 'R')
        )));
        assert_eq!(rendered.advance_custom_id.as_deref(), Some("advance:7:11"));
    }

    #[test]
    fn empty_theme_is_omitted() {
        let d = date(2026, 1, 5);
        let items = [item(11, 0, "Alice", "", Some(d), ItemStatus::Pending)];

        let rendered = render_schedule(&schedule(ScheduleStatus::Active), &items);
        let description = &rendered.description;

        assert!(description.contains(&format!(
            "**Alice** · {} · {} · {}",
            ts(d, 'd'),
            ts(d, 't'),
            ts(d, 'R')
        )));
        assert!(description.contains(&format!("• {} · {} · **Alice**", ts(d, 'd'), ts(d, 't'))));
        assert!(!description.contains("**Alice** · *"));
    }

    #[test]
    fn long_queues_are_capped_with_remainder() {
        let items: Vec<Item> = (0..30)
            .map(|i| {
                item(
                    i + 1,
                    i,
                    &format!("Person{}", i + 1),
                    "Topic",
                    Some(date(2026, 1, 5) + chrono::Duration::days(7 * i)),
                    ItemStatus::Pending,
                )
            })
            .collect();

        let rendered = render_schedule(&schedule(ScheduleStatus::Active), &items);

        assert!(rendered.description.contains("Person20"));
        assert!(!rendered.description.contains("Person21"));
        assert!(rendered.description.contains("+10 more"));
    }

    #[test]
    fn archived_schedule_uses_archived_color() {
        let items = [item(
            11,
            0,
            "Alice",
            "Waves",
            Some(date(2026, 1, 5)),
            ItemStatus::Pending,
        )];

        let rendered = render_schedule(&schedule(ScheduleStatus::Archived), &items);

        assert_eq!(rendered.color, COLOR_ARCHIVED);
        assert!(
            rendered
                .description
                .contains("*This schedule is archived.*")
        );
    }

    #[test]
    fn uses_schedule_timezone_for_timestamps() {
        let mut schedule = schedule(ScheduleStatus::Active);
        schedule.timezone = "America/New_York".to_string();
        let d = date(2026, 1, 5);
        let items = [item(11, 0, "Alice", "Waves", Some(d), ItemStatus::Pending)];

        let rendered = render_schedule(&schedule, &items);

        assert!(rendered.description.contains("<t:1767632400:d>"));
        assert!(rendered.description.contains("<t:1767632400:R>"));
    }

    #[test]
    fn uses_class_time_for_timestamps() {
        let mut schedule = schedule(ScheduleStatus::Active);
        schedule.class_time = NaiveTime::from_hms_opt(8, 30, 0).unwrap();
        let d = date(2026, 1, 5);
        let items = [item(11, 0, "Alice", "Waves", Some(d), ItemStatus::Pending)];
        let unix = d.and_hms_opt(8, 30, 0).unwrap().and_utc().timestamp();

        let rendered = render_schedule(&schedule, &items);

        assert!(rendered.description.contains(&format!("<t:{unix}:t>")));
        assert!(rendered.description.contains(&format!("<t:{unix}:R>")));
    }

    #[test]
    fn markdown_in_names_is_escaped() {
        let items = [item(
            11,
            0,
            "Alice & *Bob*",
            "Rust_101",
            Some(date(2026, 1, 5)),
            ItemStatus::Pending,
        )];

        let rendered = render_schedule(&schedule(ScheduleStatus::Active), &items);

        assert!(rendered.description.contains("**Alice & \\*Bob\\***"));
        assert!(rendered.description.contains("*Rust\\_101*"));
    }
}
