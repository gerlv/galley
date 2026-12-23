use crate::Client;
use anyhow::{Context, Result, anyhow};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

mod channel;

const LEGACY_PROTOCOL: &str = "2025-06-18";
const BLOCK_PREVIEW: usize = 80;

const INSTRUCTIONS: &str = "When asked to check Galley reviews, use list_threads with status awaiting_agent. \
Use get_thread with the thread_id to read the discussion and current text. \
Edit the file if the user requests a change, answer using reply, and resolve fully handled threads. \
Use add_comment to start a new thread for the user.";

#[derive(Debug, Clone)]
pub struct Config {
    pub dir: PathBuf,
    pub agent_name: String,
    pub no_backlog: bool,
    pub poll: Duration,
}

impl Config {
    pub fn from_env(dir: PathBuf) -> Self {
        Self::for_client(dir, Client::Claude)
    }

    fn for_client(dir: PathBuf, client: Client) -> Self {
        let default_name = match client {
            Client::Claude => "claude",
            Client::Codex => "codex",
        };
        Self {
            dir,
            agent_name: std::env::var("GALLEY_AGENT_NAME")
                .ok()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| default_name.into()),
            no_backlog: std::env::var_os("GALLEY_NO_BACKLOG").is_some(),
            poll: Duration::from_secs(2),
        }
    }

    fn author(&self) -> String {
        format!("agent:{}", self.agent_name)
    }
}

pub async fn run(dir: PathBuf) -> Result<()> {
    run_for(dir, Client::Claude, false).await
}

pub async fn run_for(dir: PathBuf, client: Client, channels: bool) -> Result<()> {
    let dir = std::fs::canonicalize(&dir).unwrap_or(dir);
    serve_for(
        Config::for_client(dir, client),
        channels && client == Client::Claude,
        BufReader::new(tokio::io::stdin()),
        tokio::io::stdout(),
    )
    .await
}

pub async fn serve(
    cfg: Config,
    reader: impl AsyncBufRead + Unpin,
    writer: impl AsyncWrite + Unpin,
) -> Result<()> {
    serve_for(cfg, false, reader, writer).await
}

struct Daemon {
    cfg: Config,
    http: reqwest::Client,
}

async fn serve_for(
    cfg: Config,
    channels: bool,
    reader: impl AsyncBufRead + Unpin,
    mut writer: impl AsyncWrite + Unpin,
) -> Result<()> {
    let (tx, mut rx) = unbounded_channel::<String>();
    let output = async {
        while let Some(line) = rx.recv().await {
            writer.write_all(line.as_bytes()).await?;
            writer.write_all(b"\n").await?;
            writer.flush().await?;
        }
        Ok::<_, anyhow::Error>(())
    };
    let input = async move {
        let daemon = Arc::new(Daemon {
            cfg,
            http: reqwest::Client::new(),
        });
        let mut listener = tokio::task::JoinSet::new();
        let mut lines = reader.lines();
        while let Some(line) = lines.next_line().await? {
            if line.trim().is_empty() {
                continue;
            }
            let msg: Value = match serde_json::from_str(&line) {
                Ok(v) => v,
                Err(e) => {
                    send(
                        &tx,
                        &error_response(Value::Null, -32700, &format!("parse error: {e}")),
                    );
                    continue;
                }
            };
            if msg.get("method").is_none() {
                continue;
            }
            let Some(id) = msg.get("id").cloned() else {
                if channels && msg["method"] == "notifications/initialized" && listener.is_empty() {
                    listener.spawn(channel::listen(daemon.clone(), tx.clone()));
                }
                continue;
            };
            let daemon = daemon.clone();
            let tx = tx.clone();
            tokio::spawn(async move {
                send(&tx, &handle_request(&daemon, channels, id, msg).await);
            });
        }
        // Dropping the channel listener on EOF lets output drain outstanding replies.
        Ok::<_, anyhow::Error>(())
    };
    tokio::try_join!(input, output)?;
    Ok(())
}

fn send(tx: &UnboundedSender<String>, v: &Value) {
    let _ = tx.send(v.to_string());
}

fn error_response(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

async fn handle_request(daemon: &Daemon, channels: bool, id: Value, msg: Value) -> Value {
    let method = msg["method"].as_str().unwrap_or("");
    let params = &msg["params"];
    match method {
        "initialize" => {
            let requested = params["protocolVersion"]
                .as_str()
                .filter(|v| !v.is_empty())
                .unwrap_or(LEGACY_PROTOCOL);
            let mut capabilities = json!({"tools": {}});
            let mut instructions = INSTRUCTIONS.to_owned();
            let version = if channels {
                capabilities["experimental"] = json!({"claude/channel": {}});
                instructions.push_str(channel::INSTRUCTIONS);
                channel::version(requested)
            } else {
                negotiate_version(requested)
            };
            json!({"jsonrpc": "2.0", "id": id, "result": {
                "protocolVersion": version,
                "capabilities": capabilities,
                "serverInfo": {"name": "galley", "version": env!("CARGO_PKG_VERSION")},
                "instructions": instructions,
            }})
        }
        "ping" => json!({"jsonrpc": "2.0", "id": id, "result": {}}),
        "tools/list" => json!({"jsonrpc": "2.0", "id": id, "result": {"tools": tool_defs()}}),
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or("");
            if !tool_defs().iter().any(|t| t["name"] == name) {
                return error_response(id, -32602, &format!("unknown tool: {name}"));
            }
            let (text, is_error) = match call_tool(daemon, name, &params["arguments"]).await {
                Ok(t) => (t, false),
                Err(e) => (format!("{e:#}"), true),
            };
            json!({"jsonrpc": "2.0", "id": id, "result": {
                "content": [{"type": "text", "text": text}],
                "isError": is_error,
            }})
        }
        other => error_response(id, -32601, &format!("method not found: {other}")),
    }
}

fn negotiate_version(requested: &str) -> &str {
    match requested {
        "2024-11-05" | "2025-03-26" | LEGACY_PROTOCOL | "2025-11-25" => requested,
        _ => "2025-11-25",
    }
}

fn tool_defs() -> &'static [Value] {
    static TOOLS: std::sync::LazyLock<Vec<Value>> = std::sync::LazyLock::new(|| {
        vec![
            json!({
                "name": "list_threads",
                "description": "List review threads in the workspace. Use status=awaiting_agent to find user comments that have not been answered yet.",
                "inputSchema": {"type": "object", "properties": {
                    "path": {"type": "string", "description": "Only threads on this workspace-relative file path"},
                    "status": {"type": "string", "enum": ["open", "resolved", "outdated", "awaiting_agent"],
                        "description": "awaiting_agent = open threads whose last message is from the user"}
                }}
            }),
            json!({
                "name": "get_thread",
                "description": "Get one thread: all messages, the quoted text at creation, the anchor at the latest revision, and the current text of the anchored blocks (null if the anchor is lost).",
                "inputSchema": {"type": "object", "properties": {
                    "thread_id": {"type": "integer"}
                }, "required": ["thread_id"]}
            }),
            json!({
                "name": "reply",
                "description": "Post a reply to a thread as the agent. Use the id from list_threads.",
                "inputSchema": {"type": "object", "properties": {
                    "thread_id": {"type": "integer"},
                    "body": {"type": "string", "description": "Reply text (markdown)"}
                }, "required": ["thread_id", "body"]}
            }),
            json!({
                "name": "add_comment",
                "description": "Start a new review thread on a paragraph or range of paragraphs, as the agent, with a question or note for the user. Block indices are the ones shown by get_file. Do not use it to answer an existing thread; use reply for that.",
                "inputSchema": {"type": "object", "properties": {
                    "path": {"type": "string", "description": "Workspace-relative path"},
                    "start_block": {"type": "integer", "description": "First block index (0-based)"},
                    "end_block": {"type": "integer", "description": "Last block index, inclusive; defaults to start_block"},
                    "body": {"type": "string", "description": "Comment text (markdown)"},
                    "seq": {"type": "integer", "description": "Revision the block indices refer to; defaults to the latest"}
                }, "required": ["path", "start_block", "body"]}
            }),
            json!({
                "name": "resolve",
                "description": "Mark a thread resolved once the comment has been addressed.",
                "inputSchema": {"type": "object", "properties": {
                    "thread_id": {"type": "integer"}
                }, "required": ["thread_id"]}
            }),
            json!({
                "name": "get_file",
                "description": "Get a markdown file revision as raw content plus a numbered list of its blocks (paragraph-level units). Thread anchors refer to these block indices.",
                "inputSchema": {"type": "object", "properties": {
                    "path": {"type": "string", "description": "Workspace-relative path"},
                    "seq": {"type": "integer", "description": "Revision number; defaults to the latest"}
                }, "required": ["path"]}
            }),
            json!({
                "name": "diff",
                "description": "Line diff of a file between two revisions.",
                "inputSchema": {"type": "object", "properties": {
                    "path": {"type": "string"},
                    "from": {"type": "integer", "description": "Older revision seq"},
                    "to": {"type": "integer", "description": "Newer revision seq"}
                }, "required": ["path", "from", "to"]}
            }),
        ]
    });
    &TOOLS
}

fn arg_i64(args: &Value, key: &str) -> Result<i64> {
    match &args[key] {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
    .ok_or_else(|| anyhow!("missing or invalid integer argument `{key}`"))
}

fn arg_opt_i64(args: &Value, key: &str) -> Result<Option<i64>> {
    if args[key].is_null() {
        Ok(None)
    } else {
        arg_i64(args, key).map(Some)
    }
}

fn arg_str<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args[key]
        .as_str()
        .ok_or_else(|| anyhow!("missing string argument `{key}`"))
}

async fn call_tool(daemon: &Daemon, name: &str, args: &Value) -> Result<String> {
    match name {
        "list_threads" => {
            let query = [
                ("path", args["path"].as_str()),
                ("status", args["status"].as_str()),
            ];
            let v: Value = daemon.get("/api/threads", &query).await?;
            Ok(serde_json::to_string_pretty(&v)?)
        }
        "get_thread" => {
            let id = arg_i64(args, "thread_id")?;
            let mut v: Value = daemon.get(&format!("/api/threads/{id}"), ()).await?;
            for message in v["messages"].as_array_mut().into_iter().flatten() {
                if let Some(fields) = message.as_object_mut() {
                    fields.remove("html");
                }
            }
            Ok(serde_json::to_string_pretty(&v)?)
        }
        "reply" => {
            let id = arg_i64(args, "thread_id")?;
            let body = arg_str(args, "body")?;
            let v = daemon
                .post(
                    &format!("/api/threads/{id}/messages"),
                    json!({"author": daemon.cfg.author(), "body": body}),
                )
                .await?;
            Ok(format!("Replied to thread #{id} (message {}).", v["id"]))
        }
        "add_comment" => {
            let path = arg_str(args, "path")?;
            let body = arg_str(args, "body")?;
            let start = arg_i64(args, "start_block")?;
            let end = arg_opt_i64(args, "end_block")?.unwrap_or(start);
            if start < 0 || end < start {
                return Err(anyhow!(
                    "invalid block range {start}-{end}: need 0 <= start_block <= end_block"
                ));
            }
            let seq = match arg_opt_i64(args, "seq")? {
                Some(seq) => seq,
                None => {
                    let file: Value = daemon.get("/api/file", &[("path", path)]).await?;
                    file["seq"]
                        .as_i64()
                        .context("daemon response has no revision number")?
                }
            };
            let v = daemon
                .post(
                    "/api/threads",
                    json!({
                        "path": path,
                        "seq": seq,
                        "start_block": start,
                        "end_block": end,
                        "body": body,
                        "author": daemon.cfg.author(),
                    }),
                )
                .await?;
            Ok(format!(
                "Created thread #{} on {path} blocks {start}-{end}.",
                v["id"]
            ))
        }
        "resolve" => {
            let id = arg_i64(args, "thread_id")?;
            daemon
                .post(
                    &format!("/api/threads/{id}/status"),
                    json!({"status": "resolved"}),
                )
                .await?;
            Ok(format!("Thread #{id} resolved."))
        }
        "get_file" => {
            let path = arg_str(args, "path")?;
            let seq = arg_i64(args, "seq").ok().map(|n| n.to_string());
            let v = daemon
                .get(
                    "/api/file",
                    &[("path", Some(path)), ("seq", seq.as_deref())],
                )
                .await?;
            Ok(format_file(&v))
        }
        "diff" => {
            let path = arg_str(args, "path")?;
            let from = arg_i64(args, "from")?;
            let to = arg_i64(args, "to")?;
            let v = daemon
                .get(
                    "/api/diff",
                    &[
                        ("path", path),
                        ("from", &from.to_string()),
                        ("to", &to.to_string()),
                    ],
                )
                .await?;
            Ok(format_diff(&v, path, from, to))
        }
        other => Err(anyhow!("unknown tool: {other}")),
    }
}

fn preview(text: &str, limit: usize) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > limit {
        let cut: String = flat.chars().take(limit).collect();
        format!("{cut}...")
    } else {
        flat
    }
}

fn format_file(v: &Value) -> String {
    let mut out = format!(
        "{} @ revision {}\n\n--- content ---\n{}\n--- blocks ---\n",
        v["path"].as_str().unwrap_or(""),
        v["seq"],
        v["content"].as_str().unwrap_or("")
    );
    for b in v["blocks"].as_array().into_iter().flatten() {
        let mark = match b["change"].as_str() {
            Some("modified") => " [modified]",
            Some("added") => " [added]",
            _ => "",
        };
        out.push_str(&format!(
            "[{}] {}{}: {}\n",
            b["index"],
            b["kind"].as_str().unwrap_or(""),
            mark,
            preview(b["text"].as_str().unwrap_or(""), BLOCK_PREVIEW)
        ));
    }
    out
}

fn format_diff(v: &Value, path: &str, from: i64, to: i64) -> String {
    let mut out = format!("{path} r{from} -> r{to}\n");
    for l in v["lines"].as_array().into_iter().flatten() {
        let prefix = match l["op"].as_str() {
            Some("insert") => '+',
            Some("delete") => '-',
            _ => ' ',
        };
        out.push(prefix);
        out.push_str(l["text"].as_str().unwrap_or(""));
        if !out.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}

fn read_port(dir: &Path) -> Option<u16> {
    let s = std::fs::read_to_string(dir.join(".galley/daemon.json")).ok()?;
    let v: Value = serde_json::from_str(&s).ok()?;
    u16::try_from(v["port"].as_u64()?).ok()
}

impl Daemon {
    fn not_running(&self) -> anyhow::Error {
        let d = self.cfg.dir.display();
        anyhow!("galley daemon not running in {d}; start `galley serve {d}`")
    }

    fn base(&self) -> Result<String> {
        let port = read_port(&self.cfg.dir).ok_or_else(|| self.not_running())?;
        Ok(format!("http://127.0.0.1:{port}"))
    }

    async fn finish<T: DeserializeOwned>(&self, request: reqwest::RequestBuilder) -> Result<T> {
        let resp = request.send().await.map_err(|e| {
            if e.is_connect() || e.is_timeout() {
                self.not_running()
            } else {
                anyhow!(e)
            }
        })?;
        let status = resp.status();
        let text = resp.text().await.context("reading daemon response")?;
        if !status.is_success() {
            let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            let msg = parsed["error"].as_str().unwrap_or(&text);
            return Err(anyhow!("daemon returned {status}: {msg}"));
        }
        serde_json::from_str(&text).context("invalid JSON from galley daemon")
    }

    async fn get<T: DeserializeOwned>(
        &self,
        path: &str,
        query: impl serde::Serialize,
    ) -> Result<T> {
        let url = format!("{}{path}", self.base()?);
        self.finish(self.http.get(url).query(&query)).await
    }

    async fn post(&self, path: &str, body: Value) -> Result<Value> {
        let url = format!("{}{path}", self.base()?);
        self.finish(self.http.post(url).json(&body)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, duplex};

    async fn drive(input: &str) -> Vec<Value> {
        drive_with(false, input).await
    }

    async fn drive_with(channels: bool, input: &str) -> Vec<Value> {
        let cfg = Config {
            dir: std::env::temp_dir().join("galley-mcp-unit-nonexistent"),
            agent_name: "claude".into(),
            no_backlog: true,
            poll: Duration::from_millis(50),
        };
        let (mut w, r) = duplex(1 << 16);
        let (out_w, mut out_r) = duplex(1 << 16);
        w.write_all(input.as_bytes()).await.unwrap();
        drop(w);
        serve_for(cfg, channels, BufReader::new(r), out_w)
            .await
            .unwrap();
        let mut s = String::new();
        out_r.read_to_string(&mut s).await.unwrap();
        s.lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn by_id(msgs: &[Value], id: i64) -> &Value {
        msgs.iter().find(|m| m["id"] == id).unwrap()
    }

    #[tokio::test]
    async fn initialize_pins_legacy_protocol_and_channel_capability() {
        let out = drive_with(
            true,
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2026-07-28\"}}\n\
             {\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-03-26\"}}\n",
        )
        .await;
        let a = &by_id(&out, 1)["result"];
        assert_eq!(a["protocolVersion"], LEGACY_PROTOCOL);
        assert!(a["capabilities"]["experimental"]["claude/channel"].is_object());
        assert!(a["capabilities"]["tools"].is_object());
        assert!(a["instructions"].as_str().unwrap().contains("thread_id"));
        assert_eq!(by_id(&out, 2)["result"]["protocolVersion"], "2025-03-26");
    }

    #[tokio::test]
    async fn initialize_without_channels_only_advertises_tools() {
        let out = drive(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2026-07-28\"}}\n\
             {\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-03-26\"}}\n",
        )
        .await;
        let a = &by_id(&out, 1)["result"];
        assert_eq!(a["protocolVersion"], "2025-11-25");
        assert_eq!(a["capabilities"], json!({"tools": {}}));
        assert!(!a["instructions"].as_str().unwrap().contains("channel"));
        assert_eq!(by_id(&out, 2)["result"]["protocolVersion"], "2025-03-26");
    }

    #[tokio::test]
    async fn lists_tools_pings_and_rejects_unknown_methods() {
        let out = drive(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\"}\n\
             {\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}\n\
             {\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"bogus/method\"}\n\
             {\"jsonrpc\":\"2.0\",\"method\":\"notifications/whatever\"}\n\
             not json\n",
        )
        .await;
        let names: Vec<&str> = by_id(&out, 1)["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "list_threads",
                "get_thread",
                "reply",
                "add_comment",
                "resolve",
                "get_file",
                "diff"
            ]
        );
        assert!(by_id(&out, 2)["result"].is_object());
        assert_eq!(by_id(&out, 3)["error"]["code"], -32601);
        assert!(out.iter().any(|m| m["error"]["code"] == -32700));
        assert_eq!(out.len(), 4);
    }

    #[tokio::test]
    async fn add_comment_rejects_reversed_range_before_calling_daemon() {
        let out = drive(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"add_comment\",\"arguments\":{\"path\":\"a.md\",\"start_block\":2,\"end_block\":1,\"body\":\"x\"}}}\n",
        )
        .await;
        let r = &by_id(&out, 1)["result"];
        assert_eq!(r["isError"], true);
        assert!(
            r["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("invalid block range 2-1")
        );
    }

    #[tokio::test]
    async fn tool_call_without_daemon_reports_error() {
        let out = drive(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"list_threads\",\"arguments\":{}}}\n",
        )
        .await;
        let r = &by_id(&out, 1)["result"];
        assert_eq!(r["isError"], true);
        assert!(
            r["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("galley daemon not running")
        );
    }
}
