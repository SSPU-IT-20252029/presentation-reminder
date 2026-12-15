use std::path::PathBuf;

use anyhow::{Context, Result};

#[derive(Debug, Clone)]
pub struct Config {
    pub token: String,
    pub database_path: PathBuf,
    pub guild_id: Option<u64>,
    pub admin_user_ids: Vec<u64>,
    pub default_log_channel_id: Option<u64>,
}

impl Config {
    pub fn is_admin_user(&self, user_id: u64) -> bool {
        self.admin_user_ids.is_empty() || self.admin_user_ids.contains(&user_id)
    }

    pub fn from_env() -> Result<Self> {
        let token = std::env::var("DISCORD_TOKEN")
            .context("DISCORD_TOKEN is required (see .env.example)")?;
        let database_path = std::env::var("DATABASE_PATH")
            .unwrap_or_else(|_| "./data/presentations.db".to_string())
            .into();
        let guild_id = parse_optional_u64("GUILD_ID")?;
        if std::env::var("ADMIN_ROLE_ID").is_ok_and(|value| !value.trim().is_empty()) {
            anyhow::bail!("ADMIN_ROLE_ID is no longer supported; use ADMIN_USER_IDS instead");
        }
        let admin_user_ids = parse_u64_list("ADMIN_USER_IDS")?;
        let default_log_channel_id = parse_optional_u64("DEFAULT_LOG_CHANNEL_ID")?;

        Ok(Self {
            token,
            database_path,
            guild_id,
            admin_user_ids,
            default_log_channel_id,
        })
    }
}

fn parse_optional_u64(name: &str) -> Result<Option<u64>> {
    match std::env::var(name) {
        Ok(value) if !value.trim().is_empty() => value
            .trim()
            .parse::<u64>()
            .with_context(|| format!("{name} must be a Discord snowflake"))
            .map(Some),
        _ => Ok(None),
    }
}

fn parse_u64_list(name: &str) -> Result<Vec<u64>> {
    match std::env::var(name) {
        Ok(value) => parse_u64_list_value(name, &value),
        Err(_) => Ok(Vec::new()),
    }
}

fn parse_u64_list_value(name: &str, value: &str) -> Result<Vec<u64>> {
    value
        .split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(|part| {
            part.parse::<u64>().with_context(|| {
                format!("{name} must be a comma-separated list of Discord user IDs")
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_comma_separated_user_ids() {
        assert_eq!(
            parse_u64_list_value("ADMIN_USER_IDS", " 1, 2 ,3 ").unwrap(),
            vec![1, 2, 3]
        );
    }

    #[test]
    fn empty_user_id_list_allows_everyone() {
        assert!(
            parse_u64_list_value("ADMIN_USER_IDS", " , ")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn rejects_invalid_user_ids() {
        assert!(parse_u64_list_value("ADMIN_USER_IDS", "1,nope").is_err());
    }
}
