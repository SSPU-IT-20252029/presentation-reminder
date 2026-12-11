use chrono::{DateTime, NaiveDate, NaiveTime, Utc};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduleStatus {
    Active,
    Archived,
}

impl ScheduleStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Archived => "archived",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "archived" => Self::Archived,
            _ => Self::Active,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemStatus {
    Pending,
    Done,
    Skipped,
    Archived,
}

impl ItemStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Done => "done",
            Self::Skipped => "skipped",
            Self::Archived => "archived",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "done" => Self::Done,
            "skipped" => Self::Skipped,
            "archived" => Self::Archived,
            _ => Self::Pending,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemSource {
    Manual,
    Csv,
}

impl ItemSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Csv => "csv",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "csv" => Self::Csv,
            _ => Self::Manual,
        }
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct Schedule {
    pub id: i64,
    pub guild_id: i64,
    pub channel_id: i64,
    pub message_id: Option<i64>,
    pub title: String,
    pub class_weekday: u32,
    pub timezone: String,
    pub class_time: NaiveTime,
    pub start_date: NaiveDate,
    pub week_offset: i64,
    pub log_channel_id: Option<i64>,
    pub status: ScheduleStatus,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub archived_at: Option<DateTime<Utc>>,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct Item {
    pub id: i64,
    pub schedule_id: i64,
    pub position: i64,
    pub who: String,
    pub theme: String,
    pub scheduled_date: Option<NaiveDate>,
    pub status: ItemStatus,
    pub source: ItemSource,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub done_at: Option<DateTime<Utc>>,
    pub archived_at: Option<DateTime<Utc>>,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mention {
    pub user_id: i64,
    pub muted: bool,
}
