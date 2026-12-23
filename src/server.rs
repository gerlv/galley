use crate::store::{Store, StoreError};
use crate::types::{Block, BlockChange, Event, ThreadStatus};
use crate::{anchor, blocks, watcher};
use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{Path as AxPath, Query, State};
use axum::http::{StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use rust_embed::RustEmbed;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use similar::{ChangeTag, TextDiff};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::broadcast;
use tokio::task::JoinHandle;

#[derive(RustEmbed)]
#[folder = "ui/"]
struct Assets;

#[derive(Clone)]
struct AppState {
    store: Arc<Store>,
    tx: broadcast::Sender<Event>,
}

struct ApiError(StatusCode, String);

impl From<StoreError> for ApiError {
    fn from(e: StoreError) -> Self {
        let code = match &e {
            StoreError::NotFound(_) => StatusCode::NOT_FOUND,
            StoreError::Invalid(_) => StatusCode::BAD_REQUEST,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };
        ApiError(code, e.to_string())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

type ApiResult<T> = Result<Json<T>, ApiError>;

pub async fn run(dir: PathBuf, port: u16) -> anyhow::Result<()> {
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .try_init();
    let (addr, handle) = start(dir, port).await?;
    tracing::info!("galley listening on http://{addr}");
    handle.await??;
    Ok(())
}

pub async fn start(
    dir: PathBuf,
    port: u16,
) -> anyhow::Result<(SocketAddr, JoinHandle<anyhow::Result<()>>)> {
    let root = std::fs::canonicalize(&dir)?;
    let store = Arc::new(Store::open(&root)?);
    let (tx, _) = broadcast::channel(256);

    let listener = match tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
        Ok(l) => l,
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
            tracing::warn!(port, "port busy, picking a free one");
            tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?
        }
        Err(e) => return Err(e.into()),
    };
    let addr = listener.local_addr()?;

    let watcher_store = store.clone();
    let watcher_tx = tx.clone();
    let watcher_root = root.clone();
    let watcher_handle = tokio::task::spawn_blocking(move || {
        watcher::start(watcher_store, watcher_root, watcher_tx)
    })
    .await??;

    std::fs::write(
        root.join(".galley").join("daemon.json"),
        serde_json::to_vec(&json!({ "port": addr.port(), "pid": std::process::id() }))?,
    )?;

    let app = router(AppState { store, tx });
    let handle = tokio::spawn(async move {
        let _keep_alive = watcher_handle;
        axum::serve(listener, app).await?;
        Ok(())
    });
    Ok((addr, handle))
}

fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/files", get(files))
        .route("/api/revisions", get(revisions))
        .route("/api/file", get(file))
        .route("/api/diff", get(diff))
        .route("/api/review", post(review))
        .route("/api/threads", get(list_threads).post(create_thread))
        .route("/api/threads/{id}", get(thread_detail))
        .route("/api/threads/{id}/messages", post(add_message))
        .route("/api/threads/{id}/status", post(set_status))
        .route("/api/events", get(events))
        .fallback(static_asset)
        .with_state(state)
}

async fn static_asset(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let path = if path.is_empty() { "index.html" } else { path };
    match Assets::get(path) {
        Some(file) => {
            let mime = mime_guess::from_path(path).first_or_octet_stream();
            (
                [(header::CONTENT_TYPE, mime.to_string())],
                file.data.into_owned(),
            )
                .into_response()
        }
        None => ApiError(StatusCode::NOT_FOUND, format!("{path} not found")).into_response(),
    }
}

async fn files(State(s): State<AppState>) -> ApiResult<Vec<crate::store::FileInfo>> {
    Ok(Json(s.store.list_files()?))
}

#[derive(Deserialize)]
struct PathQuery {
    path: String,
}

async fn revisions(
    State(s): State<AppState>,
    Query(q): Query<PathQuery>,
) -> ApiResult<Vec<crate::store::RevisionInfo>> {
    Ok(Json(s.store.revisions(&q.path)?))
}

#[derive(Deserialize)]
struct FileQuery {
    path: String,
    seq: Option<i64>,
    base: Option<i64>,
}

#[derive(Serialize)]
struct BlockView {
    #[serde(flatten)]
    block: Block,
    html: String,
    change: BlockChange,
    old_index: Option<usize>,
    old_text: Option<String>,
}

#[derive(Serialize)]
struct RemovedView {
    old_index: usize,
    old_text: String,
    after_index: Option<usize>,
}

#[derive(Serialize)]
struct FileView {
    path: String,
    seq: i64,
    base_seq: Option<i64>,
    created_at: i64,
    content: String,
    blocks: Vec<BlockView>,
    removed: Vec<RemovedView>,
}

async fn file(State(s): State<AppState>, Query(q): Query<FileQuery>) -> ApiResult<FileView> {
    let cur = s.store.content(&q.path, q.seq)?;
    let base_seq = match q.base {
        Some(b) => Some(b),
        None if cur.seq <= 1 => None,
        None => match s.store.reviewed_seq(&q.path)? {
            Some(r) if r < cur.seq => Some(r),
            _ => Some(cur.seq - 1),
        },
    };
    let new_blocks = blocks::split(&cur.content);
    let mut old = match base_seq {
        Some(b) => blocks::split(&s.store.content(&q.path, Some(b))?.content),
        None => Vec::new(),
    };
    let alignment = base_seq.map(|_| anchor::align(&old, &new_blocks));
    let mut views = Vec::with_capacity(new_blocks.len());
    for block in new_blocks {
        let (change, old_index, old_text) = match &alignment {
            None => (BlockChange::Unchanged, None, None),
            Some(al) => match al.new_to_old[block.index] {
                None => (BlockChange::Added, None, None),
                Some((i, true)) => (BlockChange::Unchanged, Some(i), None),
                Some((i, false)) => (
                    BlockChange::Modified,
                    Some(i),
                    Some(std::mem::take(&mut old[i].text)),
                ),
            },
        };
        views.push(BlockView {
            html: blocks::render(&block.text),
            block,
            change,
            old_index,
            old_text,
        });
    }
    let mut removed = Vec::new();
    if let Some(al) = alignment {
        for &i in &al.removed {
            removed.push(RemovedView {
                old_index: i,
                old_text: std::mem::take(&mut old[i].text),
                after_index: al.preceding(i),
            });
        }
    }
    Ok(Json(FileView {
        path: q.path,
        seq: cur.seq,
        base_seq,
        created_at: cur.created_at,
        content: cur.content,
        blocks: views,
        removed,
    }))
}

#[derive(Deserialize)]
struct DiffQuery {
    path: String,
    from: i64,
    to: i64,
}

async fn diff(State(s): State<AppState>, Query(q): Query<DiffQuery>) -> ApiResult<Value> {
    let a = s.store.content(&q.path, Some(q.from))?.content;
    let b = s.store.content(&q.path, Some(q.to))?.content;
    let d = TextDiff::from_lines(&a, &b);
    let lines: Vec<Value> = d
        .iter_all_changes()
        .map(|c| {
            let op = match c.tag() {
                ChangeTag::Equal => "equal",
                ChangeTag::Delete => "delete",
                ChangeTag::Insert => "insert",
            };
            json!({
                "op": op,
                "old_no": c.old_index().map(|i| i + 1),
                "new_no": c.new_index().map(|i| i + 1),
                "text": c.value().trim_end_matches(['\n', '\r']),
            })
        })
        .collect();
    Ok(Json(json!({ "from": q.from, "to": q.to, "lines": lines })))
}

#[derive(Deserialize)]
struct ReviewBody {
    path: String,
    seq: i64,
}

async fn review(State(s): State<AppState>, Json(b): Json<ReviewBody>) -> ApiResult<Value> {
    s.store.set_reviewed(&b.path, b.seq)?;
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
struct ThreadsQuery {
    path: Option<String>,
    status: Option<String>,
}

async fn list_threads(
    State(s): State<AppState>,
    Query(q): Query<ThreadsQuery>,
) -> ApiResult<Vec<crate::types::ThreadView>> {
    Ok(Json(
        s.store.threads(q.path.as_deref(), q.status.as_deref())?,
    ))
}

#[derive(Deserialize)]
struct CreateThreadBody {
    path: String,
    seq: i64,
    start_block: usize,
    end_block: usize,
    body: String,
    author: Option<String>,
}

async fn create_thread(
    State(s): State<AppState>,
    Json(b): Json<CreateThreadBody>,
) -> ApiResult<crate::types::ThreadView> {
    let author = b.author.unwrap_or_else(|| "user".into());
    let (thread, message) =
        s.store
            .create_thread(&b.path, b.seq, b.start_block, b.end_block, &b.body, &author)?;
    let _ = s.tx.send(Event::ThreadCreated {
        thread: thread.clone(),
    });
    let _ = s.tx.send(Event::MessageCreated {
        thread_id: thread.id,
        path: thread.path.clone(),
        message,
    });
    Ok(Json(thread))
}

async fn thread_detail(
    State(s): State<AppState>,
    AxPath(id): AxPath<i64>,
) -> ApiResult<crate::store::ThreadDetail> {
    Ok(Json(s.store.thread_detail(id)?))
}

#[derive(Deserialize)]
struct MessageBody {
    author: String,
    body: String,
}

async fn add_message(
    State(s): State<AppState>,
    AxPath(id): AxPath<i64>,
    Json(b): Json<MessageBody>,
) -> ApiResult<crate::types::Message> {
    let (message, path) = s.store.add_message(id, &b.author, &b.body)?;
    let _ = s.tx.send(Event::MessageCreated {
        thread_id: id,
        path,
        message: message.clone(),
    });
    Ok(Json(message))
}

#[derive(Deserialize)]
struct StatusBody {
    status: ThreadStatus,
}

async fn set_status(
    State(s): State<AppState>,
    AxPath(id): AxPath<i64>,
    Json(b): Json<StatusBody>,
) -> ApiResult<crate::types::ThreadView> {
    let thread = s.store.set_status(id, b.status)?;
    let _ = s.tx.send(Event::ThreadUpdated {
        thread: thread.clone(),
    });
    Ok(Json(thread))
}

async fn events(ws: WebSocketUpgrade, State(s): State<AppState>) -> Response {
    let rx = s.tx.subscribe();
    ws.on_upgrade(move |socket| forward_events(socket, rx))
}

async fn forward_events(mut socket: WebSocket, mut rx: broadcast::Receiver<Event>) {
    loop {
        tokio::select! {
            ev = rx.recv() => match ev {
                Ok(ev) => {
                    let Ok(text) = serde_json::to_string(&ev) else { continue };
                    if socket.send(WsMessage::Text(text.into())).await.is_err() {
                        break;
                    }
                }
                // Reconnection refreshes the UI and replays pending Claude comments.
                Err(_) => break,
            },
            msg = socket.recv() => match msg {
                None | Some(Err(_)) | Some(Ok(WsMessage::Close(_))) => break,
                Some(Ok(_)) => {}
            },
        }
    }
}
