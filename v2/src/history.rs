use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Word {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Segment {
    pub start: f64,
    pub end: f64,
    pub text: String,
    #[serde(default)]
    pub words: Vec<Word>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryItem {
    pub id: i64,
    pub user_id: String,
    pub label: String,
    pub source: String,
    pub created_at: String,
}

fn connect(db_path: &Path) -> Result<Connection, String> {
    if let Some(parent) = db_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create_dir_all failed: {e}"))?;
    }
    let conn = Connection::open(db_path).map_err(|e| format!("sqlite open failed: {e}"))?;
    conn.execute_batch(
        "
        PRAGMA journal_mode=WAL;
        CREATE TABLE IF NOT EXISTS transcriptions (
            id              INTEGER PRIMARY KEY AUTOINCREMENT,
            user_id         TEXT NOT NULL,
            source_label    TEXT NOT NULL,
            source          TEXT,
            created_at      TEXT NOT NULL,
            segments_json   TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_transcriptions_user
            ON transcriptions(user_id, id DESC);
        CREATE TABLE IF NOT EXISTS downloads (
            id          INTEGER PRIMARY KEY AUTOINCREMENT,
            user_id     TEXT NOT NULL,
            url         TEXT NOT NULL,
            file_path   TEXT NOT NULL,
            created_at  TEXT NOT NULL
        );
        ",
    )
    .map_err(|e| format!("sqlite schema init failed: {e}"))?;
    Ok(conn)
}

pub fn add(
    db_path: &Path,
    user_id: &str,
    source_label: &str,
    source: &str,
    segments: &[Segment],
) -> Result<i64, String> {
    let payload =
        serde_json::to_string(segments).map_err(|e| format!("serialize segments failed: {e}"))?;
    let now = chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string();
    let conn = connect(db_path)?;
    conn.execute(
        "INSERT INTO transcriptions (user_id, source_label, source, created_at, segments_json)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![user_id, source_label, source, now, payload],
    )
    .map_err(|e| format!("sqlite insert failed: {e}"))?;
    Ok(conn.last_insert_rowid())
}

pub fn add_download(
    db_path: &Path,
    user_id: &str,
    url: &str,
    file_path: &str,
) -> Result<i64, String> {
    let now = chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string();
    let conn = connect(db_path)?;
    conn.execute(
        "INSERT INTO downloads (user_id, url, file_path, created_at)
         VALUES (?1, ?2, ?3, ?4)",
        params![user_id, url, file_path, now],
    )
    .map_err(|e| format!("sqlite insert download failed: {e}"))?;
    Ok(conn.last_insert_rowid())
}

pub fn recent(db_path: &Path, user_id: &str, limit: usize) -> Result<Vec<HistoryItem>, String> {
    let conn = connect(db_path)?;
    let mut stmt = conn
        .prepare(
            "SELECT id, user_id, source_label, COALESCE(source, ''), created_at
             FROM transcriptions
             WHERE user_id = ?1
             ORDER BY id DESC
             LIMIT ?2",
        )
        .map_err(|e| format!("sqlite prepare failed: {e}"))?;
    let rows = stmt
        .query_map(params![user_id, limit as i64], |r| {
            Ok(HistoryItem {
                id: r.get(0)?,
                user_id: r.get(1)?,
                label: r.get(2)?,
                source: r.get(3)?,
                created_at: r.get(4)?,
            })
        })
        .map_err(|e| format!("sqlite query failed: {e}"))?;
    let mut items = Vec::new();
    for row in rows {
        items.push(row.map_err(|e| format!("sqlite row failed: {e}"))?);
    }
    Ok(items)
}

pub fn get_segments(db_path: &Path, transcript_id: i64) -> Result<Option<Vec<Segment>>, String> {
    let conn = connect(db_path)?;
    let mut stmt = conn
        .prepare("SELECT segments_json FROM transcriptions WHERE id = ?1")
        .map_err(|e| format!("sqlite prepare failed: {e}"))?;
    let mut rows = stmt
        .query(params![transcript_id])
        .map_err(|e| format!("sqlite query failed: {e}"))?;
    if let Some(row) = rows.next().map_err(|e| format!("sqlite next failed: {e}"))? {
        let json_str: String = row.get(0).map_err(|e| format!("sqlite get failed: {e}"))?;
        let segs: Vec<Segment> =
            serde_json::from_str(&json_str).map_err(|e| format!("parse segments failed: {e}"))?;
        Ok(Some(segs))
    } else {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_transcriptions_v1_schema() {
        let tmp = std::env::temp_dir().join("vt_v2_test_history.db");
        let _ = fs::remove_file(&tmp);

        let segs = vec![Segment {
            start: 0.0,
            end: 4.5,
            text: "Привет мир.".to_string(),
            words: vec![],
        }];
        let id = add(&tmp, "desktop", "test.wav", "C:\\test.wav", &segs).unwrap();
        assert!(id > 0);

        let list = recent(&tmp, "desktop", 10).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].label, "test.wav");

        let loaded = get_segments(&tmp, id).unwrap().unwrap();
        assert_eq!(loaded, segs);

        let _ = fs::remove_file(&tmp);
    }
}
