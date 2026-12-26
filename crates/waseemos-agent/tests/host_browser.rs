//! Opt-in verification against a real installed Chromium/Edge and an owned local page.
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use waseemos_agent::tools::{browser::BrowserTool, AgentTool};
use waseemos_types::{
    channel::ChannelKind,
    session::{SessionKey, SessionState},
    tool::ToolCall,
};
async fn run(tool: &BrowserTool, session: &mut SessionState, input: Value) -> Value {
    let result = tool
        .execute(
            &ToolCall {
                id: uuid::Uuid::new_v4().to_string(),
                name: "browser".into(),
                input,
                thought_signature: None,
            },
            session,
        )
        .await
        .unwrap();
    assert!(!result.is_error, "{}", result.content);
    serde_json::from_str(&result.content).unwrap()
}
#[tokio::test]
#[ignore = "Requires a real installed Chromium/Edge; WASEEMOS_BROWSER_PATH overrides detection"]
async fn actual_browser_input_click_evaluation_screenshot_and_session_isolation() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                let mut bytes = [0u8; 8192];
                let _ = socket.read(&mut bytes).await;
                let body="<!doctype html><meta charset=utf-8><title>Owned browser acceptance</title><input id=name><button id=apply onclick=\"document.getElementById('result').textContent=document.getElementById('name').value\">Apply</button><p id=result></p>";
                let _=socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await;
            });
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let tool = BrowserTool::new(dir.path().to_path_buf());
    let mut session = SessionState::new(SessionKey::main(ChannelKind::Cli, "browser-owner"));
    let open = run(
        &tool,
        &mut session,
        json!({"action":"open","url":format!("http://{address}")}),
    )
    .await;
    let id = open["page_id"].as_str().unwrap();
    run(
        &tool,
        &mut session,
        json!({"action":"type","page_id":id,"selector":"#name","text":"actual-browser-اردو"}),
    )
    .await;
    run(
        &tool,
        &mut session,
        json!({"action":"key","page_id":id,"selector":"#name","key":"Backspace"}),
    )
    .await;
    run(
        &tool,
        &mut session,
        json!({"action":"type","page_id":id,"selector":"#name","text":"و"}),
    )
    .await;
    run(
        &tool,
        &mut session,
        json!({"action":"click","page_id":id,"selector":"#apply"}),
    )
    .await;
    let output=run(&tool,&mut session,json!({"action":"evaluate","page_id":id,"expression":"document.getElementById('result').textContent"})).await;
    assert_eq!(
        serde_json::from_str::<String>(output["content"].as_str().unwrap()).unwrap(),
        "actual-browser-اردو"
    );
    let screenshot = run(
        &tool,
        &mut session,
        json!({"action":"screenshot","page_id":id}),
    )
    .await;
    let image = image::open(screenshot["path"].as_str().unwrap()).unwrap();
    assert!(image.width() > 0 && image.height() > 0);
    let mut other = SessionState::new(SessionKey::main(ChannelKind::Cli, "different-owner"));
    assert!(
        run(&tool, &mut other, json!({"action":"list"})).await["pages"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(tool
        .execute(
            &ToolCall {
                id: "not-owner".into(),
                name: "browser".into(),
                input: json!({"action":"close","page_id":id}),
                thought_signature: None
            },
            &mut other
        )
        .await
        .is_err());
    run(&tool, &mut session, json!({"action":"close","page_id":id})).await;
    assert!(
        run(&tool, &mut session, json!({"action":"list"})).await["pages"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    server.abort();
    println!("Verified real Edge/Chromium typing, Backspace, DOM click, rendered result, PNG capture, per-session page ownership and browser shutdown");
}
