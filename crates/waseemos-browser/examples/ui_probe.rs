//! Real embedded app acceptance: themes, persisted preference, chat, files and mobile navigation.
use base64::Engine;
use chromiumoxide::{
    cdp::browser_protocol::page::{
        CaptureScreenshotFormat, CaptureScreenshotParams, GetLayoutMetricsParams, Viewport,
    },
    layout::Point,
    page::Page,
};
use std::time::Duration;
use waseemos_browser::BrowserManager;
type Error = Box<dyn std::error::Error>;

async fn capture(page: &Page, path: &str) -> Result<(), Error> {
    // Capturing beyond the viewport preserves the actual configured layout.
    let content = page
        .execute(GetLayoutMetricsParams::default())
        .await?
        .result
        .css_content_size;
    let image = page
        .execute(
            CaptureScreenshotParams::builder()
                .format(CaptureScreenshotFormat::Png)
                .capture_beyond_viewport(true)
                .clip(Viewport {
                    x: 0.0,
                    y: 0.0,
                    width: content.width,
                    height: content.height,
                    scale: 1.0,
                })
                .build(),
        )
        .await?
        .result;
    tokio::fs::write(
        path,
        base64::engine::general_purpose::STANDARD.decode(image.data)?,
    )
    .await?;
    Ok(())
}
async fn wait_for(page: &Page, condition: &str, seconds: u64) -> Result<(), Error> {
    let result = tokio::time::timeout(Duration::from_secs(seconds), async {
        loop {
            if page.evaluate(condition).await?.into_value::<bool>()? {
                return Ok::<(), Error>(());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await;
    if result.is_err() {
        let state: serde_json::Value = page.evaluate("({status:document.getElementById('status')?.textContent,theme:document.documentElement.dataset.theme,view:document.body.dataset.view,body:document.body.innerText,input:document.getElementById('input')?.value,activeElement:{tag:document.activeElement?.tagName,id:document.activeElement?.id,className:document.activeElement?.className},sidebarLeft:document.getElementById('sidebar').getBoundingClientRect().left,sidebarInert:document.getElementById('sidebar').inert,workspaceInert:document.querySelector('.workspace').inert,expanded:document.getElementById('sidebar-toggle').getAttribute('aria-expanded'),sidebarVisibility:getComputedStyle(document.getElementById('sidebar')).visibility})").await?.into_value()?;
        eprintln!("Actual UI timeout state: {state}");
        capture(page, "target/themed-ui-failure.png").await?;
    }
    result??;
    Ok(())
}
async fn navigate(page: &Page, view: &str) -> Result<(), Error> {
    page.find_element(format!("#navigation [data-view='{view}']"))
        .await?
        .click()
        .await?;
    wait_for(page, &format!("document.body.dataset.view === '{view}'"), 5).await
}
async fn theme(page: &Page, wanted: &str) -> Result<(), Error> {
    let current: String = page
        .evaluate("document.documentElement.dataset.theme")
        .await?
        .into_value()?;
    if current != wanted {
        page.find_element("#theme-toggle").await?.click().await?;
    }
    wait_for(
        page,
        &format!("document.documentElement.dataset.theme === '{wanted}'"),
        5,
    )
    .await?;
    let actual: serde_json::Value = page.evaluate("({background:getComputedStyle(document.documentElement).backgroundColor,text:getComputedStyle(document.documentElement).color,logoFilter:getComputedStyle(document.querySelector('.brand-icon')).filter,stored:localStorage.getItem('waseemos.theme')})").await?.into_value()?;
    assert_eq!(
        actual["logoFilter"], "none",
        "original branding must not be recolored"
    );
    if wanted == "light" {
        assert_eq!(actual["background"], "rgb(255, 255, 255)");
        assert_eq!(actual["text"], "rgb(13, 13, 13)");
    } else {
        assert_eq!(actual["background"], "rgb(33, 33, 33)");
        assert_eq!(actual["text"], "rgb(236, 236, 236)");
    }
    println!("Actual {wanted} theme: {actual}");
    Ok(())
}
async fn welcome_layout(page: &Page) -> Result<(), Error> {
    let actual: serde_json::Value = page.evaluate("({heading:document.querySelector('.chat-welcome h2').textContent,headingTop:document.querySelector('.chat-welcome h2').getBoundingClientRect().top,welcomeBottom:document.querySelector('.chat-welcome').getBoundingClientRect().bottom,composerTop:document.getElementById('chat').getBoundingClientRect().top})").await?.into_value()?;
    assert_eq!(actual["heading"], "How can I help?");
    assert!(actual["headingTop"].as_f64().unwrap() >= 60.0, "{actual}");
    assert!(
        actual["welcomeBottom"].as_f64().unwrap() <= actual["composerTop"].as_f64().unwrap(),
        "welcome overlaps composer: {actual}"
    );
    println!("Actual welcome layout: {actual}");
    Ok(())
}
async fn control_buttons(page: &Page) -> Result<(), Error> {
    navigate(page, "providers").await?;
    page.find_element("#codex-status").await?.click().await?;
    wait_for(
        page,
        "document.getElementById('codex-state').textContent.trim().length > 0 && !document.getElementById('codex-state').textContent.includes('Check the installed official Codex client')",
        15,
    )
    .await?;
    let codex_status: String = page
        .evaluate("document.getElementById('codex-state').textContent")
        .await?
        .into_value()?;
    assert!(
        !codex_status.contains("Unknown RPC method"),
        "Codex status control reached an unknown WS method: {codex_status}"
    );
    println!("Actual Codex status button reached gateway: {codex_status}");

    navigate(page, "automation").await?;
    page.find_element("#create-job").await?.click().await?;
    wait_for(page, "document.getElementById('job-dialog').open", 5).await?;
    let job_name = format!("ui-probe-{}", std::process::id());
    let fill = format!(
        "document.getElementById('job-name').value={};document.getElementById('job-schedule').value='0 * * * * *';document.getElementById('job-prompt').value='Acceptance probe schedule; do not run';",
        serde_json::to_string(&job_name)?
    );
    page.evaluate(fill).await?;
    page.find_element("#job-form button[type='submit']")
        .await?
        .click()
        .await?;
    let expected = serde_json::to_string(&job_name)?;
    wait_for(
        page,
        &format!(
            "Array.from(document.querySelectorAll('#jobs-list .job h3')).some(node=>node.textContent==={expected})"
        ),
        10,
    )
    .await?;
    println!("Actual automation create button persisted and reloaded {job_name}");
    Ok(())
}

async fn desktop(
    url: &str,
    workspace: Option<&std::path::Path>,
    skip_model: bool,
) -> Result<(), Error> {
    let manager = BrowserManager::with_viewport(1440, 1000)?;
    let page = manager.open_page(url).await?;
    wait_for(
        &page,
        "document.getElementById('status').textContent === 'Connected'",
        20,
    )
    .await?;
    assert_eq!(
        page.evaluate("document.body.dataset.view")
            .await?
            .into_value::<String>()?,
        "chat"
    );
    assert_eq!(
        page.evaluate("document.querySelectorAll('#session-list').length")
            .await?
            .into_value::<u32>()?,
        1
    );
    wait_for(
        &page,
        "document.querySelector('.brand-icon').naturalWidth > 0",
        10,
    )
    .await?;

    theme(&page, "dark").await?;
    page.find_element("#new").await?.click().await?;
    wait_for(
        &page,
        "document.querySelector('.conversation').classList.contains('is-empty')",
        5,
    )
    .await?;
    welcome_layout(&page).await?;
    capture(&page, "target/gpt-style-dark-welcome.png").await?;
    theme(&page, "light").await?;
    capture(&page, "target/gpt-style-light-welcome.png").await?;
    // Save an explicit choice and reload the actual application, not a styled mock.
    theme(&page, "dark").await?;
    page.reload().await?;
    wait_for(
        &page,
        "document.getElementById('status').textContent === 'Connected'",
        20,
    )
    .await?;
    assert_eq!(
        page.evaluate("document.documentElement.dataset.theme")
            .await?
            .into_value::<String>()?,
        "dark"
    );
    println!("Theme preference survived an actual page reload");

    if !skip_model {
        page.find_element("#new").await?.click().await?;
        page.find_element("#input")
            .await?
            .click()
            .await?
            .type_str("What is 7 plus 8? Reply with just the number.")
            .await?;
        wait_for(&page, "document.getElementById('input').value === 'What is 7 plus 8? Reply with just the number.'", 5).await?;
        page.find_element("#send").await?.click().await?;
        wait_for(&page, "document.getElementById('status').textContent === 'Connected' && Array.from(document.querySelectorAll('#messages .assistant')).some(node=>node.textContent.includes('15'))", 180).await?;
        let conversation: serde_json::Value = page.evaluate("Array.from(document.querySelectorAll('#messages .message')).map(node=>node.textContent)").await?.into_value()?;
        println!("Actual UI -> gateway -> real model -> persisted reply: {conversation}");
        capture(&page, "target/gpt-style-dark-chat.png").await?;
        theme(&page, "light").await?;
        capture(&page, "target/gpt-style-light-chat.png").await?;
    } else {
        println!("Live model round trip not requested; provider inference is not claimed by this probe run");
    }

    for wanted in ["light", "dark"] {
        theme(&page, wanted).await?;
        for view in [
            "overview",
            "providers",
            "automation",
            "files",
            "activity",
            "settings",
        ] {
            navigate(&page, view).await?;
            let overflow: bool = page
                .evaluate("document.documentElement.scrollWidth > innerWidth")
                .await?
                .into_value()?;
            assert!(!overflow, "horizontal overflow: {wanted} / {view}");
        }
    }
    navigate(&page, "providers").await?;
    assert!(page
        .evaluate("document.getElementById('provider-key').type === 'password'")
        .await?
        .into_value::<bool>()?);
    control_buttons(&page).await?;
    navigate(&page, "files").await?;
    if let Some(ws_dir) = workspace {
        let fixture_name = format!("probe-fixture-{}.png", std::process::id());
        let fixture_path = ws_dir.join(&fixture_name);
        let img = image::RgbImage::from_fn(32, 32, |x, y| {
            image::Rgb([(x * 8) as u8, (y * 8) as u8, 180])
        });
        img.save(&fixture_path)?;
        // Refresh via actual navigation; the files view intentionally retains
        // its rendered list until a real files.list action occurs.
        navigate(&page, "activity").await?;
        navigate(&page, "files").await?;
        let selector_js = format!(
            "Array.from(document.querySelectorAll('.file-row')).some(row=>row.textContent.includes('{fixture_name}'))"
        );
        let mark_js = format!(
            "Array.from(document.querySelectorAll('.file-row')).find(row=>row.textContent.includes('{fixture_name}')).id='probe-selected-file'"
        );
        let check = async {
            wait_for(&page, &selector_js, 10).await?;
            page.evaluate(mark_js).await?;
            page.find_element("#probe-selected-file")
                .await?
                .click()
                .await?;
            wait_for(
                &page,
                "document.querySelector('#file-preview img')?.naturalWidth > 0",
                30,
            )
            .await?;
            capture(&page, "target/gpt-style-files.png").await?;
            page.find_element("#file-attach").await?.click().await?;
            wait_for(
                &page,
                "document.querySelector('#attachments .attachment img')?.naturalWidth > 0",
                10,
            )
            .await?;
            Ok::<_, Error>(())
        }
        .await;
        let cleanup_result = std::fs::remove_file(&fixture_path);
        check?;
        cleanup_result?;
    }
    navigate(&page, "chat").await?;
    page.find_element("#sidebar-toggle").await?.click().await?;
    wait_for(
        &page,
        "document.getElementById('sidebar').inert === true",
        5,
    )
    .await?;
    page.find_element("#sidebar-toggle").await?.click().await?;
    wait_for(
        &page,
        "document.getElementById('sidebar').inert === false",
        5,
    )
    .await?;
    println!("Both themes passed all feature views; real image preview, key masking and desktop sidebar controls passed");
    page.close().await?;
    manager.close().await?;
    Ok(())
}
async fn open_sidebar(page: &Page) -> Result<(), Error> {
    page.find_element("#sidebar-toggle").await?.click().await?;
    wait_for(page, "document.getElementById('sidebar-toggle').getAttribute('aria-expanded') === 'true' && Math.abs(document.getElementById('sidebar').getBoundingClientRect().left) < 0.5 && document.getElementById('sidebar').contains(document.activeElement) && document.querySelector('.workspace').inert", 5).await
}
async fn mobile(url: &str) -> Result<(), Error> {
    let manager = BrowserManager::with_viewport(390, 844)?;
    let page = manager.open_page(url).await?;
    wait_for(
        &page,
        "document.getElementById('status').textContent === 'Connected'",
        20,
    )
    .await?;
    assert!(page
        .evaluate("document.getElementById('sidebar').inert")
        .await?
        .into_value::<bool>()?);
    open_sidebar(&page).await?;
    assert!(page
        .evaluate("document.getElementById('sidebar').contains(document.activeElement)")
        .await?
        .into_value::<bool>()?);
    navigate(&page, "providers").await?;
    wait_for(
        &page,
        "document.getElementById('sidebar').inert === true",
        5,
    )
    .await?;
    open_sidebar(&page).await?;
    page.click(Point::new(380.0, 100.0)).await?;
    wait_for(
        &page,
        "document.getElementById('sidebar').inert === true",
        5,
    )
    .await?;
    open_sidebar(&page).await?;
    page.find_element("#sidebar-close")
        .await?
        .press_key("Escape")
        .await?;
    wait_for(
        &page,
        "document.getElementById('sidebar').inert === true",
        5,
    )
    .await?;
    open_sidebar(&page).await?;
    page.find_element("#new").await?.click().await?;
    wait_for(
        &page,
        "document.body.dataset.view === 'chat' && document.getElementById('sidebar').inert",
        5,
    )
    .await?;
    for wanted in ["light", "dark"] {
        theme(&page, wanted).await?;
        page.find_element("#input").await?.click().await?;
        welcome_layout(&page).await?;
        let layout: serde_json::Value = page.evaluate("({width:innerWidth,height:innerHeight,overflow:document.documentElement.scrollWidth>innerWidth,right:document.getElementById('chat').getBoundingClientRect().right,bottom:document.getElementById('chat').getBoundingClientRect().bottom,filtered:getComputedStyle(document.querySelector('.welcome-mark')).filter})").await?.into_value()?;
        assert_eq!(layout["width"], 390);
        assert_eq!(layout["height"], 844);
        assert_eq!(layout["overflow"], false, "{layout}");
        assert_eq!(layout["filtered"], "none");
        assert!(layout["right"].as_f64().unwrap() <= 390.5, "{layout}");
        assert!(layout["bottom"].as_f64().unwrap() <= 844.5, "{layout}");
        capture(&page, &format!("target/gpt-style-mobile-{wanted}.png")).await?;
        println!("Actual mobile {wanted} layout: {layout}");
    }
    page.close().await?;
    manager.close().await?;
    Ok(())
}
#[tokio::main]
async fn main() -> Result<(), Error> {
    let args: Vec<String> = std::env::args().collect();
    let url = args.get(1).ok_or(
        "usage: ui_probe <running-gateway-url> [--mobile-only] [--skip-model] [--workspace <path>]",
    )?;
    let mut mobile_only = false;
    let mut skip_model = false;
    let mut workspace: Option<std::path::PathBuf> = None;
    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--mobile-only" => mobile_only = true,
            "--skip-model" => skip_model = true,
            "--workspace" => {
                let path = args
                    .get(i + 1)
                    .ok_or("--workspace requires a directory path")?;
                workspace = Some(std::path::PathBuf::from(path));
                i += 1;
            }
            other => return Err(format!("unknown argument: {other}").into()),
        }
        i += 1;
    }
    if !mobile_only {
        desktop(url, workspace.as_deref(), skip_model).await?;
    }
    mobile(url).await?;
    println!("PASS: real themed web application acceptance completed");
    Ok(())
}
