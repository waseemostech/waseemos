//! Compile-time embedded assets with a fixed allowlist, never filesystem path resolution.
pub fn lookup(path: &str) -> Option<(&'static str, &'static [u8])> {
    Some(match path {
        "app.css" => (
            "text/css; charset=utf-8",
            include_bytes!("../assets/app.css"),
        ),
        "app.js" => (
            "application/javascript; charset=utf-8",
            include_bytes!("../assets/app.js"),
        ),
        "logo.svg" => ("image/svg+xml", include_bytes!("../assets/logo.svg")),
        "favicon.ico" => ("image/x-icon", include_bytes!("../assets/favicon.ico")),
        "brand.svg" => ("image/svg+xml", include_bytes!("../assets/brand.svg")),
        "core/theme.js" => (
            "application/javascript; charset=utf-8",
            include_bytes!("../assets/core/theme.js"),
        ),
        "core/shell.js" => (
            "application/javascript; charset=utf-8",
            include_bytes!("../assets/core/shell.js"),
        ),
        "core/dom.js" => (
            "application/javascript; charset=utf-8",
            include_bytes!("../assets/core/dom.js"),
        ),
        "core/rpc.js" => (
            "application/javascript; charset=utf-8",
            include_bytes!("../assets/core/rpc.js"),
        ),
        "core/state.js" => (
            "application/javascript; charset=utf-8",
            include_bytes!("../assets/core/state.js"),
        ),
        "features/automation.js" => (
            "application/javascript; charset=utf-8",
            include_bytes!("../assets/features/automation.js"),
        ),
        "features/chat.js" => (
            "application/javascript; charset=utf-8",
            include_bytes!("../assets/features/chat.js"),
        ),
        "features/files.js" => (
            "application/javascript; charset=utf-8",
            include_bytes!("../assets/features/files.js"),
        ),
        "features/markdown.js" => (
            "application/javascript; charset=utf-8",
            include_bytes!("../assets/features/markdown.js"),
        ),
        "features/overview.js" => (
            "application/javascript; charset=utf-8",
            include_bytes!("../assets/features/overview.js"),
        ),
        "features/providers.js" => (
            "application/javascript; charset=utf-8",
            include_bytes!("../assets/features/providers.js"),
        ),
        "features/quota.js" => (
            "application/javascript; charset=utf-8",
            include_bytes!("../assets/features/quota.js"),
        ),
        "features/plugins.js" => (
            "application/javascript; charset=utf-8",
            include_bytes!("../assets/features/plugins.js"),
        ),
        "features/settings.js" => (
            "application/javascript; charset=utf-8",
            include_bytes!("../assets/features/settings.js"),
        ),
        "features/agent.js" => (
            "application/javascript; charset=utf-8",
            include_bytes!("../assets/features/agent.js"),
        ),
        "features/adapters.js" => (
            "application/javascript; charset=utf-8",
            include_bytes!("../assets/features/adapters.js"),
        ),
        "styles/base.css" => (
            "text/css; charset=utf-8",
            include_bytes!("../assets/styles/base.css"),
        ),
        "styles/chat.css" => (
            "text/css; charset=utf-8",
            include_bytes!("../assets/styles/chat.css"),
        ),
        "styles/components.css" => (
            "text/css; charset=utf-8",
            include_bytes!("../assets/styles/components.css"),
        ),
        "styles/design.css" => (
            "text/css; charset=utf-8",
            include_bytes!("../assets/styles/design.css"),
        ),
        "styles/layout.css" => (
            "text/css; charset=utf-8",
            include_bytes!("../assets/styles/layout.css"),
        ),
        "styles/responsive.css" => (
            "text/css; charset=utf-8",
            include_bytes!("../assets/styles/responsive.css"),
        ),
        "styles/workspace.css" => (
            "text/css; charset=utf-8",
            include_bytes!("../assets/styles/workspace.css"),
        ),
        _ => return None,
    })
}
