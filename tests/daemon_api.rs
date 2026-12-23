use futures_util::StreamExt;
use serde_json::{Value, json};
use std::time::Duration;

async fn get(client: &reqwest::Client, url: &str) -> Value {
    client.get(url).send().await.unwrap().json().await.unwrap()
}

async fn wait_for<F: Fn(&Value) -> bool>(client: &reqwest::Client, url: &str, ok: F) -> Value {
    for _ in 0..60 {
        let v = get(client, url).await;
        if ok(&v) {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    panic!("timed out waiting on {url}");
}

#[tokio::test]
async fn full_flow() {
    let dir = tempfile::tempdir().unwrap();
    let doc = dir.path().join("doc.md");
    std::fs::write(&doc, "# Title\n\nFirst paragraph.\n\nSecond paragraph.\n").unwrap();
    std::fs::create_dir(dir.path().join("sub")).unwrap();
    std::fs::write(dir.path().join("sub/inner.md"), "hello\n").unwrap();
    std::fs::create_dir(dir.path().join(".hidden")).unwrap();
    std::fs::write(dir.path().join(".hidden/x.md"), "nope\n").unwrap();

    let (addr, _handle) = galley::server::start(dir.path().to_path_buf(), 0)
        .await
        .unwrap();
    let base = format!("http://{addr}");
    let client = reqwest::Client::new();

    let daemon: Value =
        serde_json::from_slice(&std::fs::read(dir.path().join(".galley/daemon.json")).unwrap())
            .unwrap();
    assert_eq!(daemon["port"], addr.port());

    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/api/events"))
        .await
        .unwrap();

    let files = get(&client, &format!("{base}/api/files")).await;
    let paths: Vec<&str> = files
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, vec!["doc.md", "sub/inner.md"]);
    assert_eq!(files[0]["latest_seq"], 1);

    let file = get(&client, &format!("{base}/api/file?path=doc.md")).await;
    assert_eq!(file["seq"], 1);
    assert!(file["base_seq"].is_null());
    assert_eq!(file["blocks"].as_array().unwrap().len(), 3);
    assert!(file["blocks"][1]["html"].as_str().unwrap().contains("<p>"));

    let thread: Value = client
        .post(format!("{base}/api/threads"))
        .json(
            &json!({"path": "doc.md", "seq": 1, "start_block": 2, "end_block": 2, "body": "why?"}),
        )
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let id = thread["id"].as_i64().unwrap();
    assert_eq!(thread["quote"], "Second paragraph.");
    assert_eq!(thread["status"], "open");

    let awaiting = get(
        &client,
        &format!("{base}/api/threads?status=awaiting_agent"),
    )
    .await;
    assert_eq!(awaiting.as_array().unwrap().len(), 1);

    let msg: Value = client
        .post(format!("{base}/api/threads/{id}/messages"))
        .json(&json!({"author": "agent:claude", "body": "because"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(msg["author"], "agent:claude");
    let awaiting = get(
        &client,
        &format!("{base}/api/threads?status=awaiting_agent"),
    )
    .await;
    assert!(awaiting.as_array().unwrap().is_empty());

    let bad = client
        .post(format!("{base}/api/threads"))
        .json(&json!({"path": "doc.md", "seq": 1, "start_block": 0, "end_block": 9, "body": "x"}))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), 400);
    assert!(bad.json::<Value>().await.unwrap()["error"].is_string());

    std::fs::write(
        &doc,
        "# Title\n\nInserted paragraph.\n\nFirst paragraph.\n\nSecond paragraph.\n",
    )
    .unwrap();
    let revs = wait_for(&client, &format!("{base}/api/revisions?path=doc.md"), |v| {
        v.as_array().unwrap().len() == 2
    })
    .await;
    assert_eq!(revs[1]["seq"], 2);

    let detail = get(&client, &format!("{base}/api/threads/{id}")).await;
    assert_eq!(detail["thread"]["anchor"]["seq"], 2);
    assert_eq!(detail["thread"]["anchor"]["start_block"], 3);
    assert_eq!(detail["thread"]["anchor"]["state"], "exact");
    assert_eq!(detail["thread"]["start_block"], 2);
    assert_eq!(detail["current_text"], "Second paragraph.");
    assert_eq!(detail["messages"].as_array().unwrap().len(), 2);

    let file = get(&client, &format!("{base}/api/file?path=doc.md")).await;
    assert_eq!(file["seq"], 2);
    assert_eq!(file["base_seq"], 1);
    assert_eq!(file["blocks"][1]["change"], "added");
    assert_eq!(file["blocks"][1]["index"], 1);
    assert_eq!(file["blocks"][1]["kind"], "paragraph");
    assert_eq!(file["blocks"][1]["text"], "Inserted paragraph.");
    let reverse = get(
        &client,
        &format!("{base}/api/file?path=doc.md&seq=1&base=2"),
    )
    .await;
    assert_eq!(
        reverse["removed"],
        json!([{"old_index": 1, "old_text":"Inserted paragraph.", "after_index":0}])
    );
    assert_eq!(file["blocks"][3]["change"], "unchanged");
    assert_eq!(file["blocks"][3]["old_index"], 2);

    let diff = get(&client, &format!("{base}/api/diff?path=doc.md&from=1&to=2")).await;
    let inserts = diff["lines"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|l| l["op"] == "insert")
        .count();
    assert_eq!(inserts, 2);

    let r = client
        .post(format!("{base}/api/review"))
        .json(&json!({"path": "doc.md", "seq": 2}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.json::<Value>().await.unwrap(), json!({}));
    let files = get(&client, &format!("{base}/api/files")).await;
    assert_eq!(files[0]["reviewed_seq"], 2);

    let t: Value = client
        .post(format!("{base}/api/threads/{id}/status"))
        .json(&json!({"status": "resolved"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(t["status"], "resolved");

    std::fs::remove_file(dir.path().join("sub/inner.md")).unwrap();
    wait_for(&client, &format!("{base}/api/files"), |v| {
        v[1]["deleted"] == true
    })
    .await;

    let mut types = Vec::new();
    while let Ok(Some(Ok(m))) = tokio::time::timeout(Duration::from_millis(500), ws.next()).await {
        if let Ok(text) = m.into_text() {
            let v: Value = serde_json::from_str(&text).unwrap();
            types.push(v["type"].as_str().unwrap().to_string());
        }
    }
    for expected in [
        "thread_created",
        "message_created",
        "revision_created",
        "thread_updated",
        "file_deleted",
    ] {
        assert!(
            types.iter().any(|t| t == expected),
            "missing {expected} in {types:?}"
        );
    }
}

#[tokio::test]
async fn message_bodies_are_rendered_safely() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("doc.md"), "hello\n").unwrap();
    let (addr, _handle) = galley::server::start(dir.path().to_path_buf(), 0)
        .await
        .unwrap();
    let base = format!("http://{addr}");
    let client = reqwest::Client::new();

    let thread: Value = client
        .post(format!("{base}/api/threads"))
        .json(
            &json!({"path": "doc.md", "seq": 1, "start_block": 0, "end_block": 0, "body": "**hi**"}),
        )
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let id = thread["id"].as_i64().unwrap();

    let posted: Value = client
        .post(format!("{base}/api/threads/{id}/messages"))
        .json(&json!({"author": "agent:claude", "body": "<script>alert(1)</script>"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(posted["html"].as_str().unwrap().contains("&lt;script&gt;"));

    let detail = get(&client, &format!("{base}/api/threads/{id}")).await;
    let first = detail["messages"][0]["html"].as_str().unwrap();
    assert!(first.contains("<strong>hi</strong>"));
    let second = detail["messages"][1]["html"].as_str().unwrap();
    assert!(second.contains("&lt;script&gt;"));
    assert!(!second.contains("<script>"));
}
