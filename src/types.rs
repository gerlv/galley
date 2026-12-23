use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Block {
    pub index: usize,
    pub kind: String,
    pub start: usize,
    pub end: usize,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnchorState {
    Exact,
    Modified,
    Lost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Remapped {
    pub start_block: usize,
    pub end_block: usize,
    pub state: AnchorState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockChange {
    Unchanged,
    Modified,
    Added,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Alignment {
    /// For each new block: its matching old block index and whether the match is exact.
    pub new_to_old: Vec<Option<(usize, bool)>>,
    /// Old block indices with no counterpart in the new list.
    pub removed: Vec<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadStatus {
    Open,
    Resolved,
    Outdated,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub id: i64,
    pub author: String,
    pub body: String,
    #[serde(default)]
    pub html: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnchorView {
    pub seq: i64,
    pub start_block: usize,
    pub end_block: usize,
    pub state: AnchorState,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThreadView {
    pub id: i64,
    pub path: String,
    pub created_seq: i64,
    pub start_block: usize,
    pub end_block: usize,
    pub quote: String,
    pub status: ThreadStatus,
    pub anchor: AnchorView,
    pub last_author: String,
    pub message_count: i64,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    RevisionCreated {
        path: String,
        seq: i64,
    },
    FileDeleted {
        path: String,
    },
    ThreadCreated {
        thread: ThreadView,
    },
    ThreadUpdated {
        thread: ThreadView,
    },
    MessageCreated {
        thread_id: i64,
        path: String,
        message: Message,
    },
}
