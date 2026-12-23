use crate::anchor;
use crate::blocks;
use crate::types::{AnchorState, AnchorView, Block, Message, Remapped, ThreadStatus, ThreadView};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("{0} not found")]
    NotFound(String),
    #[error("{0}")]
    Invalid(String),
    #[error("database error: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, StoreError>;

#[derive(Debug, Clone, Serialize)]
pub struct FileInfo {
    pub path: String,
    pub latest_seq: i64,
    pub reviewed_seq: Option<i64>,
    pub open_threads: i64,
    pub awaiting_agent: i64,
    pub deleted: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct RevisionInfo {
    pub seq: i64,
    pub hash: String,
    pub created_at: i64,
}

#[derive(Debug, Clone)]
pub struct RevisionContent {
    pub seq: i64,
    pub created_at: i64,
    pub content: String,
}

#[derive(Debug, Clone)]
pub struct SnapshotResult {
    pub seq: i64,
    pub changed_threads: Vec<ThreadView>,
}

#[derive(Debug, Clone, Serialize, serde::Deserialize)]
pub struct ThreadDetail {
    pub thread: ThreadView,
    pub messages: Vec<Message>,
    pub current_text: Option<String>,
}

pub struct Store {
    conn: Mutex<Connection>,
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS blobs (hash TEXT PRIMARY KEY, content TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS files (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    path TEXT NOT NULL UNIQUE,
    deleted INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS revisions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    file_id INTEGER NOT NULL REFERENCES files(id),
    seq INTEGER NOT NULL,
    blob_hash TEXT NOT NULL REFERENCES blobs(hash),
    created_at INTEGER NOT NULL,
    UNIQUE(file_id, seq)
);
CREATE TABLE IF NOT EXISTS threads (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    file_id INTEGER NOT NULL REFERENCES files(id),
    rev_id INTEGER NOT NULL REFERENCES revisions(id),
    start_block INTEGER NOT NULL,
    end_block INTEGER NOT NULL,
    quote TEXT NOT NULL,
    status TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS anchors (
    thread_id INTEGER NOT NULL REFERENCES threads(id),
    rev_id INTEGER NOT NULL REFERENCES revisions(id),
    start_block INTEGER NOT NULL,
    end_block INTEGER NOT NULL,
    state TEXT NOT NULL,
    PRIMARY KEY (thread_id, rev_id)
);
CREATE TABLE IF NOT EXISTS messages (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    thread_id INTEGER NOT NULL REFERENCES threads(id),
    author TEXT NOT NULL,
    body TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS messages_by_thread ON messages(thread_id, id);
CREATE INDEX IF NOT EXISTS threads_by_file ON threads(file_id, status);
CREATE TABLE IF NOT EXISTS marks (
    file_id INTEGER PRIMARY KEY REFERENCES files(id),
    rev_id INTEGER NOT NULL REFERENCES revisions(id)
);
";

const THREAD_SELECT: &str = "
SELECT t.id, f.path, cr.seq, t.start_block, t.end_block, t.quote, t.status,
       ar.seq, a.start_block, a.end_block, a.state,
       COALESCE((SELECT author FROM messages m WHERE m.thread_id = t.id ORDER BY m.id DESC LIMIT 1), '') AS last_author,
       (SELECT COUNT(*) FROM messages m WHERE m.thread_id = t.id),
       t.created_at
FROM threads t
JOIN files f ON f.id = t.file_id
JOIN revisions cr ON cr.id = t.rev_id
JOIN anchors a ON a.thread_id = t.id AND a.rev_id = (SELECT MAX(rev_id) FROM anchors WHERE thread_id = t.id)
JOIN revisions ar ON ar.id = a.rev_id
";

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn status_str(s: ThreadStatus) -> &'static str {
    match s {
        ThreadStatus::Open => "open",
        ThreadStatus::Resolved => "resolved",
        ThreadStatus::Outdated => "outdated",
    }
}

fn parse_status(s: &str) -> ThreadStatus {
    match s {
        "resolved" => ThreadStatus::Resolved,
        "outdated" => ThreadStatus::Outdated,
        _ => ThreadStatus::Open,
    }
}

fn state_str(s: AnchorState) -> &'static str {
    match s {
        AnchorState::Exact => "exact",
        AnchorState::Modified => "modified",
        AnchorState::Lost => "lost",
    }
}

fn parse_state(s: &str) -> AnchorState {
    match s {
        "modified" => AnchorState::Modified,
        "lost" => AnchorState::Lost,
        _ => AnchorState::Exact,
    }
}

fn row_to_thread(r: &rusqlite::Row) -> rusqlite::Result<ThreadView> {
    Ok(ThreadView {
        id: r.get(0)?,
        path: r.get(1)?,
        created_seq: r.get(2)?,
        start_block: r.get::<_, i64>(3)? as usize,
        end_block: r.get::<_, i64>(4)? as usize,
        quote: r.get(5)?,
        status: parse_status(&r.get::<_, String>(6)?),
        anchor: AnchorView {
            seq: r.get(7)?,
            start_block: r.get::<_, i64>(8)? as usize,
            end_block: r.get::<_, i64>(9)? as usize,
            state: parse_state(&r.get::<_, String>(10)?),
        },
        last_author: r.get(11)?,
        message_count: r.get(12)?,
        created_at: r.get(13)?,
    })
}

fn thread_view(conn: &Connection, id: i64) -> Result<ThreadView> {
    let sql = format!("{THREAD_SELECT} WHERE t.id = ?1");
    conn.query_row(&sql, [id], row_to_thread)
        .optional()?
        .ok_or_else(|| StoreError::NotFound(format!("thread {id}")))
}

fn file_id(conn: &Connection, path: &str) -> Result<i64> {
    conn.query_row("SELECT id FROM files WHERE path = ?1", [path], |r| r.get(0))
        .optional()?
        .ok_or_else(|| StoreError::NotFound(format!("file {path}")))
}

fn rev_row(conn: &Connection, file_id: i64, seq: i64) -> Result<(i64, String, i64)> {
    conn.query_row(
        "SELECT id, blob_hash, created_at FROM revisions WHERE file_id = ?1 AND seq = ?2",
        params![file_id, seq],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )
    .optional()?
    .ok_or_else(|| StoreError::NotFound(format!("revision {seq}")))
}

fn latest_seq(conn: &Connection, file_id: i64) -> Result<i64> {
    conn.query_row(
        "SELECT COALESCE(MAX(seq), 0) FROM revisions WHERE file_id = ?1",
        [file_id],
        |r| r.get(0),
    )
    .map_err(Into::into)
}

fn blob_content(conn: &Connection, hash: &str) -> Result<String> {
    conn.query_row("SELECT content FROM blobs WHERE hash = ?1", [hash], |r| {
        r.get(0)
    })
    .map_err(Into::into)
}

fn blocks_of(conn: &Connection, file_id: i64, seq: i64) -> Result<(i64, Vec<Block>, String)> {
    let (id, hash, _) = rev_row(conn, file_id, seq)?;
    let content = blob_content(conn, &hash)?;
    Ok((id, blocks::split(&content), content))
}

fn slice_blocks(content: &str, blocks: &[Block], start: usize, end: usize) -> Option<String> {
    let s = blocks.get(start)?;
    let e = blocks.get(end)?;
    content.get(s.start..e.end).map(str::to_string)
}

fn insert_anchor(conn: &Connection, thread_id: i64, rev_id: i64, anchor: Remapped) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO anchors (thread_id, rev_id, start_block, end_block, state) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![thread_id, rev_id, anchor.start_block as i64, anchor.end_block as i64, state_str(anchor.state)],
    )?;
    Ok(())
}

fn set_thread_status(conn: &Connection, thread_id: i64, status: ThreadStatus) -> Result<()> {
    conn.execute(
        "UPDATE threads SET status = ?1 WHERE id = ?2",
        params![status_str(status), thread_id],
    )?;
    Ok(())
}

/// Remaps a thread's latest anchor through every later revision of its file. Returns the final state.
fn catch_up(
    conn: &Connection,
    thread_id: i64,
    file_id: i64,
    seq: i64,
    mut mapped: Remapped,
) -> Result<AnchorState> {
    let latest = latest_seq(conn, file_id)?;
    if mapped.state == AnchorState::Lost || seq == latest {
        return Ok(mapped.state);
    }
    let (_, mut old, _) = blocks_of(conn, file_id, seq)?;
    for seq in seq + 1..=latest {
        let (rev_id, new, _) = blocks_of(conn, file_id, seq)?;
        mapped = anchor::remap(&old, &new, mapped.start_block, mapped.end_block);
        insert_anchor(conn, thread_id, rev_id, mapped)?;
        if mapped.state == AnchorState::Lost {
            break;
        }
        old = new;
    }
    Ok(mapped.state)
}

fn remap_open(
    tx: &Connection,
    fid: i64,
    prev_id: i64,
    prev_hash: &str,
    new_rev_id: i64,
    content: &str,
) -> Result<Vec<ThreadView>> {
    let mut changed_threads = Vec::new();
    // Open threads always have an anchor at the preceding revision.
    let mut stmt = tx.prepare(
        "SELECT t.id, a.start_block, a.end_block, a.state
         FROM threads t JOIN anchors a ON a.thread_id = t.id
         WHERE t.file_id = ?1 AND t.status = 'open' AND a.rev_id = ?2",
    )?;
    let open = stmt
        .query_map(params![fid, prev_id], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                Remapped {
                    start_block: r.get::<_, i64>(1)? as usize,
                    end_block: r.get::<_, i64>(2)? as usize,
                    state: parse_state(&r.get::<_, String>(3)?),
                },
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if open.is_empty() {
        return Ok(changed_threads);
    }
    let old = blocks::split(&blob_content(tx, prev_hash)?);
    let alignment = anchor::align(&old, &blocks::split(content));
    for (tid, before) in open {
        let mapped = alignment.remap(before.start_block, before.end_block);
        insert_anchor(tx, tid, new_rev_id, mapped)?;
        if mapped.state == AnchorState::Lost {
            set_thread_status(tx, tid, ThreadStatus::Outdated)?;
        }
        if mapped != before {
            changed_threads.push(thread_view(tx, tid)?);
        }
    }

    Ok(changed_threads)
}

impl Store {
    pub fn open(workspace: &Path) -> Result<Store> {
        let dir = workspace.join(".galley");
        std::fs::create_dir_all(&dir)?;
        let conn = Connection::open(dir.join("galley.db"))?;
        Self::init(conn)
    }

    #[cfg(test)]
    fn open_memory() -> Result<Store> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Store> {
        conn.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()))?;
        conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000;")?;
        conn.execute_batch(SCHEMA)?;
        Ok(Store {
            conn: Mutex::new(conn),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn record_snapshot(&self, path: &str, content: &str) -> Result<Option<SnapshotResult>> {
        let mut guard = self.lock();
        let tx = guard.transaction()?;
        let hash = blake3::hash(content.as_bytes()).to_hex().to_string();

        let fid: i64 = tx.query_row(
            "INSERT INTO files (path) VALUES (?1)
             ON CONFLICT(path) DO UPDATE SET deleted = 0 RETURNING id",
            [path],
            |r| r.get(0),
        )?;

        let prev: Option<(i64, i64, String)> = tx
            .query_row(
                "SELECT id, seq, blob_hash FROM revisions WHERE file_id = ?1 ORDER BY seq DESC LIMIT 1",
                [fid],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        if matches!(&prev, Some((_, _, h)) if *h == hash) {
            tx.commit()?;
            return Ok(None);
        }

        tx.execute(
            "INSERT OR IGNORE INTO blobs (hash, content) VALUES (?1, ?2)",
            params![hash, content],
        )?;
        let seq = prev.as_ref().map_or(1, |p| p.1 + 1);
        tx.execute(
            "INSERT INTO revisions (file_id, seq, blob_hash, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![fid, seq, hash, now_ms()],
        )?;
        let new_rev_id = tx.last_insert_rowid();

        let changed_threads = match prev {
            Some((prev_id, _, prev_hash)) => {
                remap_open(&tx, fid, prev_id, &prev_hash, new_rev_id, content)?
            }
            None => Vec::new(),
        };
        tx.commit()?;
        Ok(Some(SnapshotResult {
            seq,
            changed_threads,
        }))
    }

    pub fn mark_deleted(&self, path: &str) -> Result<bool> {
        let n = self.lock().execute(
            "UPDATE files SET deleted = 1 WHERE path = ?1 AND deleted = 0",
            [path],
        )?;
        Ok(n > 0)
    }

    pub fn list_files(&self) -> Result<Vec<FileInfo>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT f.path, f.deleted,
                    (SELECT COALESCE(MAX(seq), 0) FROM revisions WHERE file_id = f.id),
                    (SELECT r.seq FROM marks m JOIN revisions r ON r.id = m.rev_id WHERE m.file_id = f.id),
                    (SELECT COUNT(*) FROM threads t WHERE t.file_id = f.id AND t.status = 'open'),
                    (SELECT COUNT(*) FROM threads t WHERE t.file_id = f.id AND t.status = 'open'
                       AND (SELECT author FROM messages m WHERE m.thread_id = t.id ORDER BY m.id DESC LIMIT 1) = 'user')
             FROM files f ORDER BY f.path",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(FileInfo {
                path: r.get(0)?,
                deleted: r.get::<_, i64>(1)? != 0,
                latest_seq: r.get(2)?,
                reviewed_seq: r.get(3)?,
                open_threads: r.get(4)?,
                awaiting_agent: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn paths(&self) -> Result<Vec<String>> {
        let conn = self.lock();
        let mut stmt = conn.prepare("SELECT path FROM files WHERE deleted = 0 ORDER BY path")?;
        Ok(stmt
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn revisions(&self, path: &str) -> Result<Vec<RevisionInfo>> {
        let conn = self.lock();
        let fid = file_id(&conn, path)?;
        let mut stmt = conn.prepare(
            "SELECT seq, blob_hash, created_at FROM revisions WHERE file_id = ?1 ORDER BY seq",
        )?;
        let rows = stmt.query_map([fid], |r| {
            Ok(RevisionInfo {
                seq: r.get(0)?,
                hash: r.get(1)?,
                created_at: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn content(&self, path: &str, seq: Option<i64>) -> Result<RevisionContent> {
        let conn = self.lock();
        let fid = file_id(&conn, path)?;
        let seq = match seq {
            Some(s) => s,
            None => latest_seq(&conn, fid)?,
        };
        let (_, hash, created_at) = rev_row(&conn, fid, seq)?;
        Ok(RevisionContent {
            seq,
            created_at,
            content: blob_content(&conn, &hash)?,
        })
    }

    pub fn reviewed_seq(&self, path: &str) -> Result<Option<i64>> {
        let conn = self.lock();
        let fid = file_id(&conn, path)?;
        Ok(conn
            .query_row("SELECT r.seq FROM marks m JOIN revisions r ON r.id = m.rev_id WHERE m.file_id = ?1", [fid], |r| r.get(0))
            .optional()?)
    }

    pub fn create_thread(
        &self,
        path: &str,
        seq: i64,
        start_block: usize,
        end_block: usize,
        body: &str,
        author: &str,
    ) -> Result<(ThreadView, Message)> {
        validate_message(author, body)?;
        let mut guard = self.lock();
        let tx = guard.transaction()?;
        let fid = file_id(&tx, path)?;
        let (rev_id, blocks, content) = blocks_of(&tx, fid, seq)?;
        if start_block > end_block || end_block >= blocks.len() {
            return Err(StoreError::Invalid(format!(
                "block range {start_block}..={end_block} is invalid for revision {seq} with {} blocks",
                blocks.len()
            )));
        }
        let quote = slice_blocks(&content, &blocks, start_block, end_block).unwrap_or_default();
        let now = now_ms();
        tx.execute(
            "INSERT INTO threads (file_id, rev_id, start_block, end_block, quote, status, created_at) VALUES (?1, ?2, ?3, ?4, ?5, 'open', ?6)",
            params![fid, rev_id, start_block as i64, end_block as i64, quote, now],
        )?;
        let tid = tx.last_insert_rowid();
        let initial = Remapped {
            start_block,
            end_block,
            state: AnchorState::Exact,
        };
        insert_anchor(&tx, tid, rev_id, initial)?;
        let message = insert_message(&tx, tid, author, body, now)?;
        if catch_up(&tx, tid, fid, seq, initial)? == AnchorState::Lost {
            set_thread_status(&tx, tid, ThreadStatus::Outdated)?;
        }
        let view = thread_view(&tx, tid)?;
        tx.commit()?;
        Ok((view, message))
    }

    pub fn threads(&self, path: Option<&str>, status: Option<&str>) -> Result<Vec<ThreadView>> {
        let filter = match status {
            None => "1",
            Some("open") => "t.status = 'open'",
            Some("resolved") => "t.status = 'resolved'",
            Some("outdated") => "t.status = 'outdated'",
            Some("awaiting_agent") => "t.status = 'open' AND last_author = 'user'",
            Some(s) => return Err(StoreError::Invalid(format!("unknown status filter {s}"))),
        };
        let conn = self.lock();
        let file = if path.is_some() {
            "AND f.path = ?1"
        } else {
            ""
        };
        let sql =
            format!("{THREAD_SELECT} WHERE {filter} {file} ORDER BY f.path, a.start_block, t.id");
        let mut stmt = conn.prepare(&sql)?;
        Ok(stmt
            .query_map(rusqlite::params_from_iter(path), row_to_thread)?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn thread(&self, id: i64) -> Result<ThreadView> {
        thread_view(&self.lock(), id)
    }

    pub fn thread_detail(&self, id: i64) -> Result<ThreadDetail> {
        let conn = self.lock();
        let thread = thread_view(&conn, id)?;
        let mut stmt = conn.prepare(
            "SELECT id, author, body, created_at FROM messages WHERE thread_id = ?1 ORDER BY id",
        )?;
        let messages = stmt
            .query_map([id], |r| {
                Ok(Message {
                    id: r.get(0)?,
                    author: r.get(1)?,
                    body: r.get(2)?,
                    html: blocks::render_comment(&r.get::<_, String>(2)?),
                    created_at: r.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let current_text = if thread.anchor.state == AnchorState::Lost {
            None
        } else {
            let fid = file_id(&conn, &thread.path)?;
            let (_, blocks, content) = blocks_of(&conn, fid, thread.anchor.seq)?;
            slice_blocks(
                &content,
                &blocks,
                thread.anchor.start_block,
                thread.anchor.end_block,
            )
        };
        Ok(ThreadDetail {
            thread,
            messages,
            current_text,
        })
    }

    pub fn add_message(
        &self,
        thread_id: i64,
        author: &str,
        body: &str,
    ) -> Result<(Message, String)> {
        validate_message(author, body)?;
        let conn = self.lock();
        let path: String = conn
            .query_row(
                "SELECT f.path FROM threads t JOIN files f ON f.id = t.file_id WHERE t.id = ?1",
                [thread_id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound(format!("thread {thread_id}")))?;
        let msg = insert_message(&conn, thread_id, author, body, now_ms())?;
        Ok((msg, path))
    }

    /// `open` on a resolved or outdated thread first remaps its anchor to the latest revision;
    /// the thread becomes `outdated` instead of `open` if the anchor is lost.
    pub fn set_status(&self, thread_id: i64, status: ThreadStatus) -> Result<ThreadView> {
        let mut guard = self.lock();
        let tx = guard.transaction()?;
        let current = thread_view(&tx, thread_id)?;
        match status {
            ThreadStatus::Resolved => set_thread_status(&tx, thread_id, ThreadStatus::Resolved)?,
            ThreadStatus::Open => {
                let fid = file_id(&tx, &current.path)?;
                let a = current.anchor;
                let state = catch_up(
                    &tx,
                    thread_id,
                    fid,
                    a.seq,
                    Remapped {
                        start_block: a.start_block,
                        end_block: a.end_block,
                        state: a.state,
                    },
                )?;
                let next = if state == AnchorState::Lost {
                    ThreadStatus::Outdated
                } else {
                    ThreadStatus::Open
                };
                set_thread_status(&tx, thread_id, next)?;
            }
            ThreadStatus::Outdated => {
                return Err(StoreError::Invalid(
                    "status must be open or resolved".into(),
                ));
            }
        }
        let view = thread_view(&tx, thread_id)?;
        tx.commit()?;
        Ok(view)
    }

    pub fn set_reviewed(&self, path: &str, seq: i64) -> Result<()> {
        let conn = self.lock();
        let fid = file_id(&conn, path)?;
        let (rev_id, _, _) = rev_row(&conn, fid, seq)?;
        conn.execute(
            "INSERT OR REPLACE INTO marks (file_id, rev_id) VALUES (?1, ?2)",
            params![fid, rev_id],
        )?;
        Ok(())
    }
}

fn validate_message(author: &str, body: &str) -> Result<()> {
    if body.trim().is_empty() {
        return Err(StoreError::Invalid("body must not be empty".into()));
    }
    if author != "user" && !author.starts_with("agent:") {
        return Err(StoreError::Invalid(
            "author must be \"user\" or \"agent:<name>\"".into(),
        ));
    }
    Ok(())
}

fn insert_message(
    conn: &Connection,
    thread_id: i64,
    author: &str,
    body: &str,
    now: i64,
) -> Result<Message> {
    conn.execute(
        "INSERT INTO messages (thread_id, author, body, created_at) VALUES (?1, ?2, ?3, ?4)",
        params![thread_id, author, body, now],
    )?;
    Ok(Message {
        id: conn.last_insert_rowid(),
        author: author.to_string(),
        body: body.to_string(),
        html: blocks::render_comment(body),
        created_at: now,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = "# Title\n\nFirst paragraph.\n\nSecond paragraph.\n\nThird paragraph.\n";

    fn store() -> Store {
        Store::open_memory().unwrap()
    }

    #[test]
    fn snapshot_dedup_and_seq() {
        let s = store();
        assert_eq!(s.record_snapshot("a.md", DOC).unwrap().unwrap().seq, 1);
        assert!(s.record_snapshot("a.md", DOC).unwrap().is_none());
        assert_eq!(
            s.record_snapshot("a.md", "# Other\n").unwrap().unwrap().seq,
            2
        );
        assert_eq!(s.record_snapshot("b.md", DOC).unwrap().unwrap().seq, 1);
        let revs = s.revisions("a.md").unwrap();
        assert_eq!(revs.iter().map(|r| r.seq).collect::<Vec<_>>(), vec![1, 2]);
        assert_eq!(s.content("a.md", Some(1)).unwrap().content, DOC);
        assert_eq!(s.content("a.md", None).unwrap().content, "# Other\n");
    }

    #[test]
    fn deleted_file_reappears() {
        let s = store();
        s.record_snapshot("a.md", DOC).unwrap();
        assert!(s.mark_deleted("a.md").unwrap());
        assert!(s.list_files().unwrap()[0].deleted);
        s.record_snapshot("a.md", DOC).unwrap();
        assert!(!s.list_files().unwrap()[0].deleted);
    }

    #[test]
    fn thread_follows_inserted_paragraph() {
        let s = store();
        s.record_snapshot("a.md", DOC).unwrap();
        let (t, _) = s.create_thread("a.md", 1, 2, 2, "why?", "user").unwrap();
        assert_eq!(t.quote, "Second paragraph.");
        let res = s
            .record_snapshot("a.md", "# Title\n\nInserted.\n\nFirst paragraph.\n\nSecond paragraph.\n\nThird paragraph.\n")
            .unwrap()
            .unwrap();
        assert_eq!(res.changed_threads.len(), 1);
        let t = s.thread(t.id).unwrap();
        assert_eq!(
            (t.anchor.seq, t.anchor.start_block, t.anchor.end_block),
            (2, 3, 3)
        );
        assert_eq!(t.anchor.state, AnchorState::Exact);
        assert_eq!(t.status, ThreadStatus::Open);
        assert_eq!(t.start_block, 2);
        let d = s.thread_detail(t.id).unwrap();
        assert_eq!(d.current_text.as_deref(), Some("Second paragraph."));
    }

    #[test]
    fn thread_outdated_when_paragraph_deleted() {
        let s = store();
        s.record_snapshot("a.md", DOC).unwrap();
        let (t, _) = s.create_thread("a.md", 1, 2, 2, "why?", "user").unwrap();
        let res = s
            .record_snapshot("a.md", "# Title\n\nFirst paragraph.\n\nThird paragraph.\n")
            .unwrap()
            .unwrap();
        assert_eq!(res.changed_threads.len(), 1);
        let t = s.thread(t.id).unwrap();
        assert_eq!(t.status, ThreadStatus::Outdated);
        assert_eq!(t.anchor.state, AnchorState::Lost);
        assert!(s.thread_detail(t.id).unwrap().current_text.is_none());
        assert_eq!(s.threads(None, Some("outdated")).unwrap().len(), 1);
        assert_eq!(s.threads(None, Some("open")).unwrap().len(), 0);
    }

    #[test]
    fn unchanged_thread_is_not_reported_changed() {
        let s = store();
        s.record_snapshot("a.md", DOC).unwrap();
        s.create_thread("a.md", 1, 1, 1, "hi", "user").unwrap();
        let res = s
            .record_snapshot("a.md", &format!("{DOC}\nTail.\n"))
            .unwrap()
            .unwrap();
        assert!(res.changed_threads.is_empty());
    }

    #[test]
    fn create_on_old_revision_remaps_forward() {
        let s = store();
        s.record_snapshot("a.md", DOC).unwrap();
        s.record_snapshot(
            "a.md",
            "# Title\n\nInserted.\n\nFirst paragraph.\n\nSecond paragraph.\n\nThird paragraph.\n",
        )
        .unwrap();
        let (t, _) = s
            .create_thread("a.md", 1, 2, 2, "old view", "user")
            .unwrap();
        assert_eq!(
            (t.start_block, t.anchor.seq, t.anchor.start_block),
            (2, 2, 3)
        );
    }

    #[test]
    fn create_thread_validates() {
        let s = store();
        s.record_snapshot("a.md", DOC).unwrap();
        assert!(matches!(
            s.create_thread("a.md", 1, 0, 9, "x", "user"),
            Err(StoreError::Invalid(_))
        ));
        assert!(matches!(
            s.create_thread("a.md", 1, 2, 1, "x", "user"),
            Err(StoreError::Invalid(_))
        ));
        assert!(matches!(
            s.create_thread("a.md", 7, 0, 0, "x", "user"),
            Err(StoreError::NotFound(_))
        ));
        assert!(matches!(
            s.create_thread("zzz.md", 1, 0, 0, "x", "user"),
            Err(StoreError::NotFound(_))
        ));
    }

    #[test]
    fn awaiting_agent_filter() {
        let s = store();
        s.record_snapshot("a.md", DOC).unwrap();
        let (t1, _) = s.create_thread("a.md", 1, 1, 1, "q1", "user").unwrap();
        let (t2, _) = s.create_thread("a.md", 1, 2, 2, "q2", "user").unwrap();
        s.add_message(t1.id, "agent:claude", "answer").unwrap();
        let waiting = s.threads(None, Some("awaiting_agent")).unwrap();
        assert_eq!(
            waiting.iter().map(|t| t.id).collect::<Vec<_>>(),
            vec![t2.id]
        );
        let f = &s.list_files().unwrap()[0];
        assert_eq!((f.open_threads, f.awaiting_agent), (2, 1));
        s.set_status(t2.id, ThreadStatus::Resolved).unwrap();
        assert!(s.threads(None, Some("awaiting_agent")).unwrap().is_empty());
        let d = s.thread_detail(t1.id).unwrap();
        assert_eq!(d.messages.len(), 2);
        assert_eq!(d.thread.last_author, "agent:claude");
        assert_eq!(d.thread.message_count, 2);
    }

    #[test]
    fn reviewed_mark() {
        let s = store();
        s.record_snapshot("a.md", DOC).unwrap();
        s.record_snapshot("a.md", "# Changed\n").unwrap();
        assert_eq!(s.list_files().unwrap()[0].reviewed_seq, None);
        s.set_reviewed("a.md", 1).unwrap();
        assert_eq!(s.list_files().unwrap()[0].reviewed_seq, Some(1));
        s.set_reviewed("a.md", 2).unwrap();
        assert_eq!(s.reviewed_seq("a.md").unwrap(), Some(2));
        assert!(s.set_reviewed("a.md", 5).is_err());
    }

    #[test]
    fn reopen_resolved_thread_catches_up() {
        let s = store();
        s.record_snapshot("a.md", DOC).unwrap();
        let (t, _) = s.create_thread("a.md", 1, 2, 2, "q", "user").unwrap();
        s.set_status(t.id, ThreadStatus::Resolved).unwrap();
        s.record_snapshot(
            "a.md",
            "# Title\n\nInserted.\n\nFirst paragraph.\n\nSecond paragraph.\n\nThird paragraph.\n",
        )
        .unwrap();
        assert_eq!(s.thread(t.id).unwrap().anchor.seq, 1);
        let t = s.set_status(t.id, ThreadStatus::Open).unwrap();
        assert_eq!(
            (t.status, t.anchor.seq, t.anchor.start_block),
            (ThreadStatus::Open, 2, 3)
        );
    }

    #[test]
    fn reopen_lost_thread_stays_outdated() {
        let s = store();
        s.record_snapshot("a.md", DOC).unwrap();
        let (t, _) = s.create_thread("a.md", 1, 2, 2, "q", "user").unwrap();
        s.record_snapshot("a.md", "# Title\n\nFirst paragraph.\n\nThird paragraph.\n")
            .unwrap();
        let t = s.set_status(t.id, ThreadStatus::Open).unwrap();
        assert_eq!(t.status, ThreadStatus::Outdated);
        let t = s.set_status(t.id, ThreadStatus::Resolved).unwrap();
        assert_eq!(t.status, ThreadStatus::Resolved);
        let t = s.set_status(t.id, ThreadStatus::Open).unwrap();
        assert_eq!(t.status, ThreadStatus::Outdated);
    }

    #[test]
    fn a_snapshot_remaps_all_open_threads_and_only_reports_changes() {
        let s = store();
        s.record_snapshot("a.md", DOC).unwrap();
        let ids: Vec<_> = (0..4)
            .map(|i| {
                s.create_thread("a.md", 1, i, i, "question", "user")
                    .unwrap()
                    .0
                    .id
            })
            .collect();
        s.set_status(ids[3], ThreadStatus::Resolved).unwrap();
        let result = s
            .record_snapshot(
                "a.md",
                "# Title

First paragraph edited.

Third paragraph.",
            )
            .unwrap()
            .unwrap();
        assert_eq!(result.changed_threads.len(), 2);
        assert_eq!(s.thread(ids[0]).unwrap().anchor.seq, 2);
        assert_eq!(
            s.thread(ids[1]).unwrap().anchor.state,
            AnchorState::Modified
        );
        assert_eq!(s.thread(ids[2]).unwrap().status, ThreadStatus::Outdated);
        assert_eq!(s.thread(ids[3]).unwrap().anchor.seq, 1);
        assert_eq!(
            s.threads(Some("a.md"), Some("awaiting_agent"))
                .unwrap()
                .len(),
            2
        );
        assert!(s.threads(Some("b.md"), None).unwrap().is_empty());
        assert!(s.threads(None, Some("unknown")).is_err());
    }

    #[test]
    fn initial_and_subsequent_messages_use_the_same_validation() {
        let s = store();
        s.record_snapshot("a.md", DOC).unwrap();
        let (t, _) = s.create_thread("a.md", 1, 0, 0, "ok", "user").unwrap();
        for (author, body) in [("invalid", "ok"), ("user", "  ")] {
            assert!(matches!(
                s.create_thread("a.md", 1, 0, 0, body, author),
                Err(StoreError::Invalid(_))
            ));
            assert!(matches!(
                s.add_message(t.id, author, body),
                Err(StoreError::Invalid(_))
            ));
        }
    }
}
