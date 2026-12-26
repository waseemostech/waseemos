//! Real browser acceptance of the packaged agent settings form; no simulated DOM.
use base64::Engine;
use chromiumoxide::{
    cdp::browser_protocol::page::{CaptureScreenshotFormat, CaptureScreenshotParams},
    page::Page,
};
use std::time::Duration;
use waseemos_browser::BrowserManager;
type Error = Box<dyn std::error::Error>;
async fn wait(page: &Page, expression: &str) -> Result<(), Error> {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if page.evaluate(expression).await?.into_value::<bool>()? {
                return Ok::<_, Error>(());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await??;
    Ok(())
}
async fn capture(page: &Page, path: &str) -> Result<(), Error> {
    let data = page
        .execute(
            CaptureScreenshotParams::builder()
                .format(CaptureScreenshotFormat::Png)
                .capture_beyond_viewport(false)
                .build(),
        )
        .await?
        .result
        .data;
    tokio::fs::write(
        path,
        base64::engine::general_purpose::STANDARD.decode(data)?,
    )
    .await?;
    Ok(())
}
#[tokio::main]
async fn main() -> Result<(), Error> {
    let args: Vec<_> = std::env::args().collect();
    let url = args
        .get(1)
        .ok_or("Pass the owned acceptance gateway URL, with auth fragment if needed")?;
    let config = args
        .get(2)
        .ok_or("Pass the owned acceptance configuration path")?;
    let original: serde_json::Value = serde_json::from_slice(&tokio::fs::read(config).await?)?;
    let manager = BrowserManager::with_viewport(1440, 1000)?;
    let page = manager.open_page(url).await?;
    wait(
        &page,
        "document.getElementById('status').textContent==='Connected'",
    )
    .await?;
    page.find_element("#navigation [data-view='settings']")
        .await?
        .click()
        .await?;
    wait(
        &page,
        "document.getElementById('agent-model').textContent.includes('/')",
    )
    .await?;
    page.evaluate("document.getElementById('agent-access').value='workspace';document.getElementById('agent-thinking').value='high';document.getElementById('agent-max_rounds').value='77';document.getElementById('agent-browser_enabled').checked=true;document.getElementById('agent-form').dispatchEvent(new Event('input',{bubbles:true}));").await?;
    page.find_element("#agent-save").await?.click().await?;
    wait(
        &page,
        "document.getElementById('toasts').textContent.includes('Agent settings saved')",
    )
    .await?;
    page.find_element("#agent-reload").await?.click().await?;
    wait(
        &page,
        "document.getElementById('agent-max_rounds').value==='77'",
    )
    .await?;
    let saved: serde_json::Value = serde_json::from_slice(&tokio::fs::read(config).await?)?;
    assert_eq!(saved["agent"]["access"], "workspace");
    assert_eq!(saved["agent"]["thinking"], "high");
    assert_eq!(saved["agent"]["max_rounds"], 77);
    assert_eq!(saved["providers"], original["providers"]);
    page.evaluate("document.getElementById('agent-form').scrollIntoView({block:'center'})")
        .await?;
    capture(&page, "target/agent-settings-desktop.png").await?;
    let desktop:serde_json::Value=page.evaluate("({width:innerWidth,scroll:document.documentElement.scrollWidth,model:document.getElementById('agent-model').textContent,access:document.getElementById('agent-access').value,rounds:document.getElementById('agent-max_rounds').value})").await?.into_value()?;
    assert_eq!(desktop["width"], desktop["scroll"]);
    page.close().await?;
    manager.close().await?;
    let mobile = BrowserManager::with_viewport(390, 844)?;
    let page = mobile.open_page(url).await?;
    wait(
        &page,
        "document.getElementById('status').textContent==='Connected'",
    )
    .await?;
    page.find_element("#sidebar-toggle").await?.click().await?;
    wait(&page,"document.getElementById('sidebar').getBoundingClientRect().left >= -0.5 && !document.getElementById('sidebar').inert").await?;
    page.find_element("#navigation [data-view='settings']")
        .await?
        .click()
        .await?;
    wait(
        &page,
        "document.getElementById('agent-max_rounds').value==='77'",
    )
    .await?;
    page.evaluate("document.getElementById('agent-form').scrollIntoView({block:'start'})")
        .await?;
    capture(&page, "target/agent-settings-mobile.png").await?;
    let viewport:serde_json::Value=page.evaluate("({width:innerWidth,scroll:document.documentElement.scrollWidth,formWidth:document.getElementById('agent-form').getBoundingClientRect().width})").await?.into_value()?;
    assert_eq!(viewport["width"], viewport["scroll"]);
    page.close().await?;
    mobile.close().await?;
    let result = serde_json::json!({"desktop":desktop,"mobile":viewport,"persisted_settings":true,"providers_preserved":true,"real_browser":true});
    tokio::fs::write(
        "target/agent-settings-web-results.json",
        serde_json::to_vec_pretty(&result)?,
    )
    .await?;
    println!("{result}");
    Ok(())
}
