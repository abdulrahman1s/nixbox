use rusqlite::{Connection, OpenFlags, Result};
use std::{fs, os::unix::fs::OpenOptionsExt, path::Path, time::Duration};

const MIGRATIONS: [&str; 1] = [include_str!("../../assets/migrations/00001_activity.sql")];

/// Creates the file, which only the user may read, and brings it up to date.
pub fn connect(file: &Path) -> Result<Connection> {
    // When one of these fails, opening the file fails with the reason.
    if let Some(folder) = file.parent() {
        fs::create_dir_all(folder).ok();
    }
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(file)
        .ok();

    let mut connection = Connection::open(file)?;
    connection.busy_timeout(Duration::from_secs(10))?;
    // What is deleted must be gone from the file as well.
    connection.pragma_update(None, "secure_delete", true)?;
    migrate(&mut connection)?;

    Ok(connection)
}

/// None when there is no file yet.
pub fn connect_readonly(file: &Path) -> Result<Option<Connection>> {
    if !file.exists() {
        return Ok(None);
    }

    let connection = Connection::open_with_flags(
        file,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    connection.busy_timeout(Duration::from_secs(3))?;
    connection.pragma_update(None, "query_only", true)?;

    // Another process can be in the middle of creating it.
    Ok((version(&connection)? > 0).then_some(connection))
}

fn version(connection: &Connection) -> Result<u32> {
    connection.pragma_query_value(None, "user_version", |row| row.get(0))
}

fn migrate(connection: &mut Connection) -> Result<()> {
    let current = version(connection)?;

    for (number, migration) in (1u32..)
        .zip(MIGRATIONS)
        .filter(|(number, _)| *number > current)
    {
        log::debug!("Run migration {number}");

        let tx = connection.transaction()?;
        tx.execute_batch(migration)?;
        tx.pragma_update(None, "user_version", number)?;
        tx.commit()?;
    }

    Ok(())
}
