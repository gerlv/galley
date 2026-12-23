use galley::store::Store;
use serde_json::{Value, json};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdout, Command};
use tokio::time::timeout;

const PATH: &str = "plan + café & notes.md";
const LIMIT: Duration = Duration::from_secs(5);

struct Session {
    child: Child,
    lines: Lines<BufReader<ChildStdout>>,
    base: String,
    _workspace: tempfile::TempDir,
}

impl Session {
    async fn start(args: &[&str]) -> (Self, Value) {
        let dir = tempfile::tempdir().unwrap();
        // The daemon will move the pending comment forward on its initial scan.
        let store = Store::open(dir.path()).unwrap();
        store
            .record_snapshot(PATH, "First line\nSecond line\n\nTail")
            .unwrap();
        store
            .create_thread(PATH, 1, 0, 1, "backlog comment", "user")
            .unwrap();
        drop(store);
        std::fs::write(
            dir.path().join(PATH),
            "# Heading\n\nFirst line\nSecond line\n\nTail",
        )
        .unwrap();
        let (addr, _server) = galley::server::start(dir.path().into(), 0).await.unwrap();

        let mut child = Command::new(env!("CARGO_BIN_EXE_galley"))
            .arg("mcp")
            .args(args)
            .arg("--dir")
            .arg(dir.path())
            .env_remove("GALLEY_AGENT_NAME")
            .env_remove("GALLEY_NO_BACKLOG")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut session = Self {
            child,
            lines,
            base: format!("http://{addr}"),
            _workspace: dir,
        };
        session.send(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2026-07-28"}})).await;
        let init = session.read().await;
        session
            .send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .await;
        (session, init["result"].clone())
    }

    async fn send(&mut self, msg: Value) {
        self.child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(format!("{msg}\n").as_bytes())
            .await
            .unwrap();
    }

    async fn read(&mut self) -> Value {
        let line = timeout(LIMIT, self.lines.next_line())
            .await
            .expect("MCP timeout")
            .unwrap()
            .expect("unexpected EOF");
        serde_json::from_str(&line).unwrap()
    }

    async fn call(&mut self, name: &str, args: Value) -> String {
        self.send(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":name,"arguments":args}})).await;
        let response = self.read().await;
        assert_eq!(response["id"], 2, "{response}");
        assert_eq!(response["result"]["isError"], false, "{response}");
        response["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .into()
    }

    async fn close(mut self) {
        drop(self.child.stdin.take());
        assert!(
            timeout(LIMIT, self.child.wait())
                .await
                .unwrap()
                .unwrap()
                .success()
        );
        assert_eq!(self.lines.next_line().await.unwrap(), None);
    }
}

#[tokio::test]
async fn pushes_channel_notifications_and_serves_tools() {
    let (mut session, init) = Session::start(&["--channels"]).await;
    assert!(init["capabilities"]["experimental"]["claude/channel"].is_object());
    assert_eq!(init["protocolVersion"], "2025-06-18");
    let backlog = session.read().await;
    assert_eq!(backlog["method"], "notifications/claude/channel");
    assert_eq!(
        backlog["params"]["meta"],
        json!({"thread_id":"1","path":PATH,"blocks":"1-2","seq":"2"})
    );
    let content = backlog["params"]["content"].as_str().unwrap();
    assert!(content.starts_with("Comment on "));
    assert!(content.contains("> First line\n> Second line"));
    assert!(content.ends_with("backlog comment"));

    session
        .send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
        .await;
    session
        .call("reply", json!({"thread_id":1,"body":"done"}))
        .await;
    reqwest::Client::new()
        .post(format!("{}/api/threads/1/messages", session.base))
        .json(&json!({"author":"user","body":"please shorten it"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let live = session.read().await;
    assert_eq!(live["method"], "notifications/claude/channel");
    let body = live["params"]["content"].as_str().unwrap();
    assert!(body.starts_with("Reply in thread #1"));
    assert!(body.ends_with("please shorten it"));
    session.call("resolve", json!({"thread_id":1})).await;
    let detail = session.call("get_thread", json!({"thread_id":1})).await;
    let detail: Value = serde_json::from_str(&detail).unwrap();
    assert_eq!(detail["messages"][1]["author"], "agent:claude");
    assert!(detail["messages"][1].get("html").is_none());
    assert_eq!(detail["thread"]["status"], "resolved");
    let id = add_comment(&mut session, "agent:claude").await;
    reqwest::Client::new()
        .post(format!("{}/api/threads/{id}/messages", session.base))
        .json(&json!({"author":"user","body":"which part?"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let live = session.read().await;
    assert_eq!(live["params"]["meta"]["thread_id"], id.to_string());
    let body = live["params"]["content"].as_str().unwrap();
    assert!(body.starts_with(&format!("Reply in thread #{id}")));
    assert!(body.ends_with("which part?"));
    session.close().await;
}

async fn add_comment(session: &mut Session, author: &str) -> i64 {
    let created = session
        .call(
            "add_comment",
            json!({"path":PATH,"start_block":0,"body":"is this right?"}),
        )
        .await;
    let id: i64 = created
        .strip_prefix("Created thread #")
        .and_then(|s| s.split_once(' '))
        .unwrap()
        .0
        .parse()
        .unwrap();
    assert!(created.ends_with("blocks 0-0."));
    let detail = session.call("get_thread", json!({"thread_id":id})).await;
    let detail: Value = serde_json::from_str(&detail).unwrap();
    assert_eq!(detail["messages"][0]["author"], author);
    assert_eq!(detail["thread"]["anchor"]["seq"], 2);
    let waiting = session
        .call("list_threads", json!({"status":"awaiting_agent"}))
        .await;
    let waiting: Value = serde_json::from_str(&waiting).unwrap();
    assert!(waiting.as_array().unwrap().iter().all(|t| t["id"] != id));
    id
}

#[tokio::test]
async fn codex_pulls_reviews_without_channel_notifications() {
    pulls_reviews(&["--client", "codex"], "agent:codex").await;
}

#[tokio::test]
async fn claude_pulls_reviews_without_channel_notifications_by_default() {
    pulls_reviews(&[], "agent:claude").await;
}

async fn pulls_reviews(args: &[&str], author: &str) {
    let (mut session, init) = Session::start(args).await;
    assert_eq!(init["capabilities"], json!({"tools":{}}));
    assert_eq!(init["protocolVersion"], "2025-11-25");
    assert!(!init["instructions"].as_str().unwrap().contains("channel"));

    let query = json!({"status":"awaiting_agent", "path":PATH});
    let list = session.call("list_threads", query.clone()).await;
    let threads: Value = serde_json::from_str(&list).unwrap();
    assert_eq!(threads[0]["id"], 1);
    let thread = json!({"thread_id":1});
    let detail = session.call("get_thread", thread.clone()).await;
    assert!(detail.contains("backlog comment"));
    let file = session.call("get_file", json!({"path":PATH,"seq":1})).await;
    assert!(file.starts_with(&format!("{PATH} @ revision 1")));
    let diff = session
        .call("diff", json!({"path":PATH,"from":1,"to":2}))
        .await;
    assert!(diff.contains("+# Heading"));
    session
        .call("reply", json!({"thread_id":1,"body":"done"}))
        .await;
    assert_eq!(session.call("list_threads", query).await, "[]");
    session.call("resolve", thread.clone()).await;
    let detail = session.call("get_thread", thread).await;
    let detail: Value = serde_json::from_str(&detail).unwrap();
    assert_eq!(detail["messages"][1]["author"], author);
    assert_eq!(detail["thread"]["status"], "resolved");
    add_comment(&mut session, author).await;
    session.close().await;
}

#[test]
fn channels_are_rejected_for_codex() {
    for command in ["mcp", "init"] {
        let workspace = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_galley"))
            .args([command, "--client", "codex", "--channels"])
            .current_dir(workspace.path())
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("--client claude"));
        assert!(!workspace.path().join(".codex").exists());
    }
}

#[test]
fn init_keeps_clients_and_user_scope_separate() {
    let workspace = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let init = |args: &[&str]| {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_galley"))
            .env("HOME", home.path())
            .arg("init")
            .arg(workspace.path())
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    let root = workspace.path();
    init(&["--client", "codex", "--user"]);
    assert!(home.path().join(".agents/skills/galley/SKILL.md").is_file());
    assert!(!root.join(".codex").exists());
    init(&["--client", "codex"]);
    assert!(!root.join(".mcp.json").exists());
    let config = root.join(".codex/config.toml");
    let saved = std::fs::read_to_string(&config).unwrap();
    assert!(saved.contains("[mcp_servers.galley]"));
    init(&[]);
    assert_eq!(std::fs::read_to_string(config).unwrap(), saved);
    assert!(root.join(".mcp.json").is_file());
    for dir in [".agents", ".claude"] {
        assert!(root.join(dir).join("skills/galley/SKILL.md").is_file());
    }
}
