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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SubtitleMessage {
    pub speaker: String,
    pub original: String,
    #[serde(default)]
    pub translated: Option<String>,
    pub timestamp: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubtitleDialogItem {
    pub id: i64,
    pub title: String,
    pub created_at: String,
    pub message_count: usize,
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
        CREATE TABLE IF NOT EXISTS subtitle_dialogs (
            id            INTEGER PRIMARY KEY AUTOINCREMENT,
            title         TEXT NOT NULL,
            created_at    TEXT NOT NULL,
            message_count INTEGER NOT NULL,
            messages_json TEXT NOT NULL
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

pub fn delete(db_path: &Path, id: i64) -> Result<(), String> {
    let conn = connect(db_path)?;
    conn.execute("DELETE FROM transcriptions WHERE id = ?1", params![id])
        .map_err(|e| format!("sqlite delete failed: {e}"))?;
    Ok(())
}

pub fn save_subtitle_dialog(
    db_path: &Path,
    title: &str,
    messages: &[SubtitleMessage],
) -> Result<i64, String> {
    let payload = serde_json::to_string(messages)
        .map_err(|e| format!("serialize subtitle messages failed: {e}"))?;
    let now = chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string();
    let conn = connect(db_path)?;
    conn.execute(
        "INSERT INTO subtitle_dialogs (title, created_at, message_count, messages_json)
         VALUES (?1, ?2, ?3, ?4)",
        params![title, now, messages.len() as i64, payload],
    )
    .map_err(|e| format!("sqlite insert subtitle dialog failed: {e}"))?;
    Ok(conn.last_insert_rowid())
}

pub fn recent_subtitle_dialogs(
    db_path: &Path,
    limit: usize,
) -> Result<Vec<SubtitleDialogItem>, String> {
    let conn = connect(db_path)?;
    let mut stmt = conn
        .prepare(
            "SELECT id, title, created_at, message_count
             FROM subtitle_dialogs
             ORDER BY id DESC
             LIMIT ?1",
        )
        .map_err(|e| format!("sqlite prepare failed: {e}"))?;
    let rows = stmt
        .query_map(params![limit as i64], |r| {
            Ok(SubtitleDialogItem {
                id: r.get(0)?,
                title: r.get(1)?,
                created_at: r.get(2)?,
                message_count: r.get::<_, i64>(3)? as usize,
            })
        })
        .map_err(|e| format!("sqlite query failed: {e}"))?;
    let mut items = Vec::new();
    for row in rows {
        items.push(row.map_err(|e| format!("sqlite row failed: {e}"))?);
    }
    Ok(items)
}

pub fn get_subtitle_dialog_messages(
    db_path: &Path,
    id: i64,
) -> Result<Option<Vec<SubtitleMessage>>, String> {
    let conn = connect(db_path)?;
    let mut stmt = conn
        .prepare("SELECT messages_json FROM subtitle_dialogs WHERE id = ?1")
        .map_err(|e| format!("sqlite prepare failed: {e}"))?;
    let mut rows = stmt
        .query(params![id])
        .map_err(|e| format!("sqlite query failed: {e}"))?;
    if let Some(row) = rows.next().map_err(|e| format!("sqlite next failed: {e}"))? {
        let json_str: String = row.get(0).map_err(|e| format!("sqlite get failed: {e}"))?;
        let msgs: Vec<SubtitleMessage> = serde_json::from_str(&json_str)
            .map_err(|e| format!("parse subtitle messages failed: {e}"))?;
        Ok(Some(msgs))
    } else {
        Ok(None)
    }
}

pub fn delete_subtitle_dialog(db_path: &Path, id: i64) -> Result<(), String> {
    let conn = connect(db_path)?;
    conn.execute("DELETE FROM subtitle_dialogs WHERE id = ?1", params![id])
        .map_err(|e| format!("sqlite delete subtitle dialog failed: {e}"))?;
    Ok(())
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

    #[test]
    fn delete_transcription() {
        let tmp = std::env::temp_dir().join("vt_v2_test_history_delete.db");
        let _ = fs::remove_file(&tmp);

        let segs = vec![Segment {
            start: 0.0,
            end: 1.0,
            text: "Удалить меня.".to_string(),
            words: vec![],
        }];
        let id = add(&tmp, "desktop", "del.wav", "C:\\del.wav", &segs).unwrap();
        assert_eq!(recent(&tmp, "desktop", 10).unwrap().len(), 1);

        delete(&tmp, id).unwrap();
        assert!(recent(&tmp, "desktop", 10).unwrap().is_empty());
        assert!(get_segments(&tmp, id).unwrap().is_none());

        let _ = fs::remove_file(&tmp);
    }

    #[test]
    fn subtitle_dialogs_roundtrip_and_delete() {
        let tmp = std::env::temp_dir().join("vt_v2_test_subtitle_dialogs.db");
        let _ = fs::remove_file(&tmp);

        let msgs = vec![
            SubtitleMessage {
                speaker: "Speaker 1".to_string(),
                original: "Привет".to_string(),
                translated: Some("Hello".to_string()),
                timestamp: "00:00:01".to_string(),
            },
            SubtitleMessage {
                speaker: "Speaker 2".to_string(),
                original: "Пока".to_string(),
                translated: None,
                timestamp: "00:00:02".to_string(),
            },
        ];
        let id = save_subtitle_dialog(&tmp, "Диалог 1", &msgs).unwrap();
        assert!(id > 0);
        let id2 = save_subtitle_dialog(&tmp, "Диалог 2", &msgs[..1]).unwrap();
        assert!(id2 > id);

        let recent_list = recent_subtitle_dialogs(&tmp, 10).unwrap();
        assert_eq!(recent_list.len(), 2);
        assert_eq!(recent_list[0].id, id2);
        assert_eq!(recent_list[0].title, "Диалог 2");
        assert_eq!(recent_list[0].message_count, 1);
        assert_eq!(recent_list[1].id, id);
        assert_eq!(recent_list[1].message_count, 2);

        let loaded = get_subtitle_dialog_messages(&tmp, id).unwrap().unwrap();
        assert_eq!(loaded, msgs);
        assert!(get_subtitle_dialog_messages(&tmp, 9999).unwrap().is_none());

        delete_subtitle_dialog(&tmp, id).unwrap();
        assert!(get_subtitle_dialog_messages(&tmp, id).unwrap().is_none());
        let after_delete = recent_subtitle_dialogs(&tmp, 10).unwrap();
        assert_eq!(after_delete.len(), 1);
        assert_eq!(after_delete[0].id, id2);

        let _ = fs::remove_file(&tmp);
    }
}
