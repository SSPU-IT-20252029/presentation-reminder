use std::path::Path;

use anyhow::Result;
use r2d2_sqlite::SqliteConnectionManager;

pub mod models;
pub mod queries;

pub type Pool = r2d2::Pool<SqliteConnectionManager>;

const MIGRATION: &str = include_str!("../../migrations/0001_init.sql");
const MIGRATION_2: &str = include_str!("../../migrations/0002_holidays.sql");
const MIGRATION_3: &str = include_str!("../../migrations/0003_class_time.sql");

pub fn init_pool(path: &Path) -> Result<Pool> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }

    let manager = manager_for_file(path);
    let pool = r2d2::Pool::builder().max_size(8).build(manager)?;

    {
        let conn = pool.get()?;
        migrate(&conn)?;
    }

    Ok(pool)
}

#[cfg(test)]
pub fn memory_pool() -> Result<Pool> {
    let manager = SqliteConnectionManager::memory().with_init(|conn| {
        conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000;")
    });
    let pool = r2d2::Pool::builder().max_size(1).build(manager)?;
    {
        let conn = pool.get()?;
        migrate(&conn)?;
    }
    Ok(pool)
}

fn migrate(conn: &rusqlite::Connection) -> Result<()> {
    conn.execute_batch(MIGRATION)?;

    apply_if_missing(conn, 2, MIGRATION_2)?;
    apply_if_missing(conn, 3, MIGRATION_3)?;

    Ok(())
}

fn apply_if_missing(conn: &rusqlite::Connection, version: i64, migration: &str) -> Result<()> {
    let applied: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = ?1)",
        [version],
        |row| row.get(0),
    )?;
    if !applied {
        conn.execute_batch(migration)?;
    }
    Ok(())
}

fn manager_for_file(path: &Path) -> SqliteConnectionManager {
    SqliteConnectionManager::file(path).with_init(|conn| {
        conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000;")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column_exists(conn: &rusqlite::Connection, column: &str) -> bool {
        let mut stmt = conn
            .prepare("PRAGMA table_info(schedule_messages)")
            .unwrap();
        let mut rows = stmt.query([]).unwrap();
        while let Some(row) = rows.next().unwrap() {
            let name: String = row.get(1).unwrap();
            if name == column {
                return true;
            }
        }
        false
    }

    #[test]
    fn upgrading_a_version_one_database_adds_new_schema() {
        let unique = format!(
            "presentation-reminder-migration-{}-{}.db",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let path = std::env::temp_dir().join(unique);

        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch(MIGRATION).unwrap();
            assert!(!column_exists(&conn, "week_offset"));
            assert!(!column_exists(&conn, "class_time"));
        }

        let pool = init_pool(&path).unwrap();
        {
            let conn = pool.get().unwrap();
            assert!(column_exists(&conn, "week_offset"));
            assert!(column_exists(&conn, "class_time"));
            let version: i64 = conn
                .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(version, 3);
        }
        drop(pool);

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }
}
