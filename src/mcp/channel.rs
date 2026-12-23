use super::{Daemon, LEGACY_PROTOCOL, read_port, send};
use crate::store::ThreadDetail;
use crate::types::{Event, Message, ThreadView};
use anyhow::Result;
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;
use tokio_tungstenite::tungstenite::Message as Frame;

const QUOTE_LIMIT: usize = 600;
pub(super) const INSTRUCTIONS: &str = " Treat each <channel source=\"galley\" thread_id=\"..\" path=\"..\" blocks=\"a-b\" seq=\"..\"> tag as a new review comment. Use its thread_id to respond.";

// Claude does not register stdio channels at this protocol revision or later.
pub(super) fn version(requested: &str) -> &str {
    if requested < "2026-07-28" {
        requested
    } else {
        LEGACY_PROTOCOL
    }
}

fn quote_block(quote: &str) -> String {
    let flat = quote.trim();
    let cut: String = if flat.chars().count() > QUOTE_LIMIT {
        format!("{}...", flat.chars().take(QUOTE_LIMIT).collect::<String>())
    } else {
        flat.to_string()
    };
    cut.lines()
        .map(|l| format!("> {l}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn notification(thread: &ThreadView, message: &Message) -> Value {
    let id = thread.id;
    let path = &thread.path;
    let a = thread.anchor.start_block;
    let b = thread.anchor.end_block;
    let range = if a == b {
        format!("block {a}")
    } else {
        format!("blocks {a}-{b}")
    };
    let head = if thread.message_count > 1 {
        format!("Reply in thread #{id} on {path} {range}:")
    } else {
        format!("Comment on {path} {range}:")
    };
    json!({
        "jsonrpc": "2.0",
        "method": "notifications/claude/channel",
        "params": {
            "content": format!("{head}\n{}\n\n{}", quote_block(&thread.quote), message.body),
            "meta": {
                "thread_id": id.to_string(),
                "path": path,
                "blocks": format!("{a}-{b}"),
                "seq": thread.anchor.seq.to_string(),
            }
        }
    })
}

// One listener owns deduplication across the initial backlog and all reconnects.
struct Channel {
    daemon: Arc<Daemon>,
    tx: UnboundedSender<String>,
    pushed: HashSet<i64>,
}

impl Channel {
    async fn push(&mut self, thread_id: i64, live: Option<Message>) -> Result<()> {
        if let Some(m) = &live
            && (m.author != "user" || self.pushed.contains(&m.id))
        {
            return Ok(());
        }
        let detail: ThreadDetail = self
            .daemon
            .get(&format!("/api/threads/{thread_id}"), ())
            .await?;
        if let Some(message) = live.as_ref().or_else(|| detail.messages.last())
            && message.author == "user"
            && self.pushed.insert(message.id)
        {
            send(&self.tx, &notification(&detail.thread, message));
        }
        Ok(())
    }

    async fn backlog(&mut self) -> Result<()> {
        let threads: Vec<ThreadView> = self
            .daemon
            .get("/api/threads", &[("status", "awaiting_agent")])
            .await?;
        for thread in threads {
            if let Err(e) = self.push(thread.id, None).await {
                tracing::warn!("backlog push for thread {} failed: {e:#}", thread.id);
            }
        }
        Ok(())
    }
}

pub(super) async fn listen(daemon: Arc<Daemon>, tx: UnboundedSender<String>) {
    let mut channel = Channel {
        daemon,
        tx,
        pushed: HashSet::new(),
    };
    let poll = channel.daemon.cfg.poll;
    let mut backoff = poll;
    loop {
        let Some(port) = read_port(&channel.daemon.cfg.dir) else {
            tokio::time::sleep(poll).await;
            continue;
        };
        let url = format!("ws://127.0.0.1:{port}/api/events");
        match tokio_tungstenite::connect_async(&url).await {
            Ok((mut ws, _)) => {
                backoff = poll;
                if !channel.daemon.cfg.no_backlog
                    && let Err(e) = channel.backlog().await
                {
                    tracing::warn!("backlog fetch failed: {e:#}");
                }
                while let Some(Ok(frame)) = ws.next().await {
                    if frame.is_close() {
                        break;
                    }
                    if let Frame::Text(text) = frame
                        && let Ok(Event::MessageCreated {
                            thread_id, message, ..
                        }) = serde_json::from_str(&text)
                        && let Err(e) = channel.push(thread_id, Some(message)).await
                    {
                        tracing::warn!("channel push for thread {thread_id} failed: {e:#}");
                    }
                }
                tracing::warn!("event stream closed; reconnecting");
            }
            Err(e) => tracing::debug!("event stream connect failed: {e}"),
        }
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(Duration::from_secs(15));
    }
}

#[test]
fn quotes() {
    assert_eq!(quote_block("one\ntwo"), "> one\n> two");
    assert!(quote_block(&"x".repeat(2000)).len() < 700);
}
