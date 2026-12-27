//! Ordered schema migrations tracked in `PRAGMA user_version`.

use rusqlite::Connection;

use crate::StoreError;

/// One schema step. `version` values are 1, 2, 3 ... with no gaps.
#[derive(Debug, Clone, Copy)]
pub struct Migration {
    pub version: u32,
    pub name: &'static str,
    pub sql: &'static str,
}

/// Every migration this build knows, oldest first.
pub const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "init",
        sql: include_str!("../migrations/0001_init.sql"),
    },
    Migration {
        version: 2,
        name: "agentic",
        sql: include_str!("../migrations/0002_agentic.sql"),
    },
    Migration {
        version: 3,
        name: "hydra",
        sql: include_str!("../migrations/0003_hydra.sql"),
    },
    Migration {
        version: 4,
        name: "acp",
        sql: include_str!("../migrations/0004_acp.sql"),
    },
    Migration {
        version: 5,
        name: "sessions_settings",
        sql: include_str!("../migrations/0005_sessions_settings.sql"),
    },
    Migration {
        version: 6,
        name: "settings_tombstones",
        sql: include_str!("../migrations/0006_settings_tombstones.sql"),
    },
    Migration {
        version: 7,
        name: "m8",
        sql: include_str!("../migrations/0007_m8.sql"),
    },
    Migration {
        version: 8,
        name: "plugins",
        sql: include_str!("../migrations/0008_plugins.sql"),
    },
    Migration {
        version: 9,
        name: "artifacts",
        sql: include_str!("../migrations/0009_artifacts.sql"),
    },
    Migration {
        version: 10,
        name: "evidence",
        sql: include_str!("../migrations/0010_evidence.sql"),
    },
    Migration {
        version: 11,
        name: "seo",
        sql: include_str!("../migrations/0011_seo.sql"),
    },
    Migration {
        version: 12,
        name: "automations",
        sql: include_str!("../migrations/0012_automations.sql"),
    },
    Migration {
        version: 13,
        name: "remote",
        sql: include_str!("../migrations/0013_remote.sql"),
    },
    Migration {
        version: 14,
        name: "head_task",
        sql: include_str!("../migrations/0014_head_task.sql"),
    },
    Migration {
        version: 15,
        name: "seo_deep",
        sql: include_str!("../migrations/0015_seo_deep.sql"),
    },
    Migration {
        version: 16,
        name: "session_origins_by",
        sql: include_str!("../migrations/0016_session_origins_by.sql"),
    },
    Migration {
        version: 17,
        name: "forge_file_icons",
        sql: include_str!("../migrations/0017_forge_file_icons.sql"),
    },
    Migration {
        version: 18,
        name: "brain",
        sql: include_str!("../migrations/0018_brain.sql"),
    },
];

/// The highest version in `migrations` (0 when empty).
pub fn latest_version(migrations: &[Migration]) -> u32 {
    migrations.last().map_or(0, |m| m.version)
}

pub fn current_version(conn: &Connection) -> Result<u32, StoreError> {
    Ok(conn.query_row("PRAGMA user_version", [], |r| r.get(0))?)
}

/// Apply every migration newer than the database, each in its own transaction.
///
/// Returns the resulting version. A database newer than `migrations` is refused
/// with [`StoreError::TooNew`] and left untouched.
pub fn migrate(conn: &mut Connection, migrations: &[Migration]) -> Result<u32, StoreError> {
    let supported = latest_version(migrations);
    let found = current_version(conn)?;
    if found > supported {
        return Err(StoreError::TooNew { found, supported });
    }
    for m in migrations.iter().filter(|m| m.version > found) {
        apply(conn, m).map_err(|source| StoreError::Migration {
            version: m.version,
            source,
        })?;
    }
    current_version(conn)
}

fn apply(conn: &mut Connection, m: &Migration) -> Result<(), rusqlite::Error> {
    let tx = conn.transaction()?;
    tx.execute_batch(m.sql)?;
    // `user_version` takes no bound parameters; `version` is a u32, so this is safe.
    tx.execute_batch(&format!("PRAGMA user_version = {}", m.version))?;
    tx.commit()
}
