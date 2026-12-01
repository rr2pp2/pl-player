//! 設定（キー・値（JSON））。

use rusqlite::{params, OptionalExtension};

use super::Db;
use crate::error::AppResult;

pub fn get(db: &Db, key: &str) -> AppResult<Option<serde_json::Value>> {
    let conn = db.reader();
    let v: Option<String> = conn
        .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| r.get(0))
        .optional()?;
    Ok(v.and_then(|s| serde_json::from_str(&s).ok()))
}

pub fn set(db: &Db, key: &str, value: &serde_json::Value) -> AppResult<()> {
    set_in(&db.writer(), key, value)
}

/// v3.15.1：`set` を、渡された接続（設定の読み込みのトランザクション）で書く
pub fn set_in(conn: &rusqlite::Connection, key: &str, value: &serde_json::Value) -> AppResult<()> {
    conn.execute(
        "INSERT INTO settings (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, serde_json::to_string(value)?],
    )?;
    Ok(())
}

/// キーを消す（無ければ何もしない）
pub fn remove(db: &Db, key: &str) -> AppResult<()> {
    db.writer().execute("DELETE FROM settings WHERE key = ?1", [key])?;
    Ok(())
}
