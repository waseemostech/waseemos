//! Self-contained Chromium acceptance probe for the real embedded UI and an
//! isolated gateway with a deterministic local OpenAI-compatible fixture.
//! Run with `cargo test -p waseemos-ui-acceptance --features browser-acceptance
//! --test ui_acceptance --locked -- --ignored --nocapture` after installing
//! Chrome/Chromium/Edge. Browser-only dependencies stay outside ordinary
//! gateway test targets and the default workspace suite.
use axum::{body::Body, extract::Json, http::header, response::Response, routing::post, Router};
use serde_json::{json, Value};
use std::{convert::Infallible, time::Duration};
use tokio::net::TcpListener;
use waseemos_browser::BrowserManager;
use waseemos_config::{schema::ProviderConfig, WaseemosConfig};
use waseemos_gateway::{client::GatewayClient, service::GatewayService};

async fn completion(Json(_request): Json<Value>) -> Response {
    let body = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"15\"},\"finish_reason\":\"stop\"}]}\r\n\r\n",
        "data: [DONE]\r\n\r\n"
    );
    let chunks = body
        .bytes()
        .map(|byte| Ok::<_, Infallible>(vec![byte]))
        .collect::<Vec<_>>();
    Response::builder()
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(Body::from_stream(futures_util::stream::iter(chunks)))
        .unwrap()
}

async fn wait_for(
    page: &chromiumoxide::page::Page,
    condition: &str,
    timeout: Duration,
) -> Result<(), Box<dyn std::error::Error>> {
    let result = tokio::time::timeout(timeout, async {
        loop {
            if page.evaluate(condition).await?.into_value::<bool>()? {
                return Ok::<(), Box<dyn std::error::Error>>(());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    if result.is_err() {
        let diagnostic = page
            .evaluate(
                "JSON.stringify({status:document.getElementById('status')?.textContent, view:document.body.dataset.view, connected:document.body.dataset.connected, session:document.getElementById('session')?.value, sendDisabled:document.getElementById('send')?.disabled, resetDisabled:document.getElementById('reset-session')?.disabled, viewport:[innerWidth,innerHeight], resetHit:(()=>{const r=document.getElementById('reset-session').getBoundingClientRect(); const el=document.elementFromPoint(r.x+r.width/2,r.y+r.height/2); return JSON.stringify({rect:[r.x,r.y,r.width,r.height],hit:(el?.id?('#'+el.id):(el?.tagName+'.'+el?.className)), html:el?.outerHTML?.slice(0,120)})})(), confirm:window.confirm.toString().slice(0,60), input:document.getElementById('input')?.value, messages:document.getElementById('messages')?.textContent?.slice(0,500), toasts:document.getElementById('toasts')?.textContent, activity:document.getElementById('activity-list')?.textContent?.slice(0,300)})",
            )
            .await
            .ok()
            .and_then(|value| value.into_value::<String>().ok())
            .unwrap_or_else(|| "unavailable".into());
        return Err(format!("wait_for timed out on `{condition}`: {diagnostic}").into());
    }
    result.unwrap()?;
    Ok(())
}

async fn navigate(
    page: &chromiumoxide::page::Page,
    view: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    page.find_element(format!("#navigation [data-view='{view}']"))
        .await?
        .click()
        .await?;
    wait_for(
        page,
        &format!("document.body.dataset.view === '{view}'"),
        Duration::from_secs(5),
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires installed Chromium/Edge; self-contained local gateway and provider fixture"]
async fn actual_web_ui_settings_provider_chat_reset_and_delete_are_connected() {
    let directory = tempfile::tempdir().unwrap();
    let workspace = directory.path().join("workspace");
    tokio::fs::create_dir_all(&workspace).await.unwrap();

    let provider_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let provider_address = provider_listener.local_addr().unwrap();
    let provider_task = tokio::spawn(async move {
        axum::serve(
            provider_listener,
            Router::new().route("/v1/chat/completions", post(completion)),
        )
        .await
        .unwrap();
    });

    let gateway_port = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut config = WaseemosConfig::default();
    config.gateway.port = gateway_port;
    config.agent.model = "openai/ui-probe".into();
    config.agents.defaults.workspace = workspace.to_string_lossy().into_owned();
    config.providers.insert(
        "openai".into(),
        ProviderConfig {
            api_format: Some(waseemos_types::model::ProviderKind::OpenAiCompatible),
            base_url: Some(format!("http://{provider_address}/v1")),
            auth_required: Some(false),
            ..Default::default()
        },
    );
    let mut gateway = GatewayService::start(
        config,
        directory.path().join("waseemos.json"),
        directory.path().join("data"),
    )
    .await
    .unwrap();
    let rpc = GatewayClient::new(&format!("ws://{}/ws", gateway.address));
    let manager = BrowserManager::new();

    let result: Result<(), Box<dyn std::error::Error>> = async {
        let page = manager
            .open_page(&format!("http://{}/", gateway.address))
            .await?;
        wait_for(
            &page,
            "document.getElementById('status').textContent === 'Connected'",
            Duration::from_secs(20),
        )
        .await?;

        navigate(&page, "settings").await?;
        wait_for(
            &page,
            "document.getElementById('agent-max_rounds').value === '64'",
            Duration::from_secs(10),
        )
        .await?;
        page.evaluate("document.getElementById('agent-max_rounds').value='63'")
            .await?;
        page.find_element("#agent-form button[type='submit']")
            .await?
            .click()
            .await?;
        wait_for(
            &page,
            "document.getElementById('agent-max_rounds').value === '63'",
            Duration::from_secs(10),
        )
        .await?;
        page.reload().await?;
        wait_for(
            &page,
            "document.getElementById('status').textContent === 'Connected'",
            Duration::from_secs(20),
        )
        .await?;
        navigate(&page, "settings").await?;
        wait_for(
            &page,
            "document.getElementById('agent-max_rounds').value === '63'",
            Duration::from_secs(10),
        )
        .await?;
        println!("PASS: agent settings persisted through a full page reload");

        navigate(&page, "providers").await?;
        page.find_element("#test-provider").await?.click().await?;
        wait_for(
            &page,
            "document.getElementById('provider-test-result').textContent.includes('Response received')",
            Duration::from_secs(20),
        )
        .await?;
        let provider_status: String = page
            .evaluate("document.getElementById('provider-test-result').textContent")
            .await?
            .into_value()?;
        assert!(!provider_status.contains("Cleanup warning"), "{provider_status}");
        println!("PASS: real provider-test button reached local SSE model: {provider_status}");

        page.find_element("#new").await?.click().await?;
        page.find_element("#input")
            .await?
            .click()
            .await?
            .type_str("What is 7 plus 8?")
            .await?;
        page.find_element("#send").await?.click().await?;
        wait_for(
            &page,
            "Array.from(document.querySelectorAll('#messages .assistant')).some(node=>node.textContent.includes('15'))",
            Duration::from_secs(20),
        )
        .await?;
        let session_id: String = page
            .evaluate("document.getElementById('session').value")
            .await?
            .into_value()?;
        page.evaluate("window.confirm=()=>true").await?;
        page.find_element("#reset-session").await?.click().await?;
        wait_for(
            &page,
            "document.getElementById('messages').querySelectorAll('.message').length === 0",
            Duration::from_secs(10),
        )
        .await?;
        let history = rpc
            .request("sessions.history", json!({"session_id": session_id}))
            .await?;
        if !history.as_array().is_some_and(Vec::is_empty) {
            return Err(format!("sessions.reset left persisted history: {history}").into());
        }
        println!("PASS: chat response was persisted and sessions.reset cleared rendered history");

        page.find_element("#input")
            .await?
            .click()
            .await?
            .type_str("Send another persisted turn before delete.")
            .await?;
        page.find_element("#send").await?.click().await?;
        wait_for(
            &page,
            "Array.from(document.querySelectorAll('#messages .assistant')).some(node=>node.textContent.includes('15'))",
            Duration::from_secs(20),
        )
        .await?;
        let deleted_session_id: String = page
            .evaluate("document.getElementById('session').value")
            .await?
            .into_value()?;
        page.find_element("#delete-session").await?.click().await?;
        wait_for(
            &page,
            "document.getElementById('messages').querySelectorAll('.message').length === 0 && document.body.dataset.view === 'chat'",
            Duration::from_secs(10),
        )
        .await?;
        let sessions = rpc.request("sessions.list", json!({})).await?;
        if sessions
            .as_array()
            .is_none_or(|ids| ids.iter().any(|id| id.as_str() == Some(&deleted_session_id)))
        {
            return Err(format!(
                "sessions.delete left {deleted_session_id} in persisted list: {sessions}"
            )
            .into());
        }
        println!("PASS: sessions.delete removed the stored session and opened a fresh chat");

        page.close().await?;
        Ok(())
    }
    .await;

    let browser_close = manager.close().await;
    let gateway_stop = gateway.stop().await;
    provider_task.abort();
    let _ = provider_task.await;
    result.unwrap();
    browser_close.unwrap();
    gateway_stop.unwrap();
}
