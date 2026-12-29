//! Read-only, source-backed catalog of proposed adapter slots.
//!
//! This intentionally does not own adapter state. Channel state comes from
//! `ChannelManager`, tool availability from `ToolRegistry`, and channel flags
//! from the current runtime config snapshot.

use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use waseemos_agent::tools::ToolRegistry;
use waseemos_config::WaseemosConfig;
use waseemos_types::{channel::ChannelKind, WaseemError};

#[derive(Clone, Copy)]
struct SlotDescriptor {
    id: &'static str,
    title: &'static str,
    purpose: &'static str,
    source: &'static str,
    source_refs: &'static [&'static str],
    channel: Option<ChannelKind>,
}

const SLOTS: &[SlotDescriptor] = &[
    SlotDescriptor {
        id: "browser",
        title: "Browser",
        purpose: "Browser automation and page interaction",
        source: "agent_tool",
        source_refs: &["browser"],
        channel: None,
    },
    SlotDescriptor {
        id: "telegram",
        title: "Telegram",
        purpose: "Telegram messaging",
        source: "channel",
        source_refs: &["telegram"],
        channel: Some(ChannelKind::Telegram),
    },
    SlotDescriptor {
        id: "whatsapp",
        title: "WhatsApp",
        purpose: "WhatsApp integration",
        source: "channel",
        source_refs: &["whatsapp"],
        channel: Some(ChannelKind::Whatsapp),
    },
    SlotDescriptor {
        id: "discord",
        title: "Discord",
        purpose: "Discord integration",
        source: "channel",
        source_refs: &["discord"],
        channel: Some(ChannelKind::Discord),
    },
    SlotDescriptor {
        id: "slack",
        title: "Slack",
        purpose: "Slack integration",
        source: "channel",
        source_refs: &["slack"],
        channel: Some(ChannelKind::Slack),
    },
    SlotDescriptor {
        id: "email",
        title: "Email",
        purpose: "Email provider integration",
        source: "missing",
        source_refs: &[],
        channel: None,
    },
    SlotDescriptor {
        id: "filesystem",
        title: "Filesystem",
        purpose: "Workspace file operations",
        source: "agent_tool",
        source_refs: &["read", "write", "edit", "search"],
        channel: None,
    },
    SlotDescriptor {
        id: "terminal",
        title: "Terminal",
        purpose: "Command execution tools",
        source: "agent_tool",
        source_refs: &["exec", "process", "sandbox_exec"],
        channel: None,
    },
    SlotDescriptor {
        id: "windows",
        title: "Windows desktop",
        purpose: "Desktop and window controls",
        source: "agent_tool",
        source_refs: &["desktop"],
        channel: None,
    },
    SlotDescriptor {
        id: "android",
        title: "Android",
        purpose: "Android device and app operations",
        source: "missing",
        source_refs: &[],
        channel: None,
    },
    SlotDescriptor {
        id: "github",
        title: "GitHub",
        purpose: "GitHub repositories, issues and pull requests",
        source: "missing",
        source_refs: &[],
        channel: None,
    },
    SlotDescriptor {
        id: "git",
        title: "Git",
        purpose: "Local version control operations",
        source: "missing",
        source_refs: &[],
        channel: None,
    },
    SlotDescriptor {
        id: "database",
        title: "Database",
        purpose: "General database access",
        source: "missing",
        source_refs: &[],
        channel: None,
    },
    SlotDescriptor {
        id: "http",
        title: "HTTP",
        purpose: "Generic HTTP API client",
        source: "missing",
        source_refs: &[],
        channel: None,
    },
    SlotDescriptor {
        id: "websocket",
        title: "WebSocket",
        purpose: "Generic WebSocket client",
        source: "missing",
        source_refs: &[],
        channel: None,
    },
    SlotDescriptor {
        id: "media",
        title: "Media",
        purpose: "Audio, video and transcription workflows",
        source: "agent_tool",
        source_refs: &["audio", "video", "transcribe"],
        channel: None,
    },
    SlotDescriptor {
        id: "voice",
        title: "Voice",
        purpose: "General speech input and output",
        source: "missing",
        source_refs: &[],
        channel: None,
    },
    SlotDescriptor {
        id: "vision",
        title: "Vision",
        purpose: "Standalone image and video understanding adapter",
        source: "missing",
        source_refs: &[],
        channel: None,
    },
    SlotDescriptor {
        id: "notifications",
        title: "Notifications",
        purpose: "Operating system and app notifications",
        source: "missing",
        source_refs: &[],
        channel: None,
    },
    SlotDescriptor {
        id: "custom",
        title: "Custom",
        purpose: "User-defined adapter slot",
        source: "missing",
        source_refs: &[],
        channel: None,
    },
    SlotDescriptor {
        id: "signal",
        title: "Signal",
        purpose: "Signal messaging",
        source: "channel",
        source_refs: &["signal"],
        channel: Some(ChannelKind::Signal),
    },
    SlotDescriptor {
        id: "imessage",
        title: "iMessage",
        purpose: "Apple iMessage integration",
        source: "channel",
        source_refs: &["imessage"],
        channel: Some(ChannelKind::Imessage),
    },
    SlotDescriptor {
        id: "bluebubbles",
        title: "BlueBubbles",
        purpose: "BlueBubbles server integration",
        source: "channel",
        source_refs: &["bluebubbles"],
        channel: Some(ChannelKind::BlueBubbles),
    },
];

/// Construct the versioned catalog using only current source-owner snapshots.
pub fn list(
    params: &Value,
    config: &WaseemosConfig,
    channel_rows: &[(ChannelKind, bool, Option<Value>)],
    tools: &ToolRegistry,
) -> Result<Value, WaseemError> {
    let params = params.as_object().ok_or_else(|| {
        WaseemError::Config("adapters.slots.list params must be an object".into())
    })?;
    for field in params.keys() {
        if !matches!(field.as_str(), "source" | "id") {
            return Err(WaseemError::Config(format!(
                "Unknown adapters.slots.list parameter: {field}"
            )));
        }
    }
    let source_filter = params
        .get("source")
        .map(|value| {
            value
                .as_str()
                .ok_or_else(|| WaseemError::Config("source must be a string".into()))
        })
        .transpose()?;
    if let Some(source) = source_filter {
        if !["channel", "agent_tool", "gateway_transport", "missing"].contains(&source) {
            return Err(WaseemError::Config(format!(
                "Unknown adapter slot source: {source}"
            )));
        }
    }
    let id_filter = params
        .get("id")
        .map(|value| {
            value
                .as_str()
                .ok_or_else(|| WaseemError::Config("id must be a string".into()))
        })
        .transpose()?;

    let connected: HashMap<_, _> = channel_rows
        .iter()
        .map(|(kind, connected, _)| (*kind, *connected))
        .collect();
    let registered_tools: HashSet<_> = tools
        .definitions()
        .into_iter()
        .map(|tool| tool.name)
        .collect();

    let slots = SLOTS
        .iter()
        .filter(|slot| {
            source_filter.is_none_or(|source| slot.source == source)
                && id_filter.is_none_or(|id| slot.id == id)
        })
        .map(|slot| {
            let source_refs = slot.source_refs;
            let mut row = json!({
                "id": slot.id,
                "title": slot.title,
                "purpose": slot.purpose,
                "source": slot.source,
                "source_refs": source_refs,
            });
            match slot.source {
                "channel" => {
                    let kind = slot
                        .channel
                        .expect("channel descriptors have a channel kind");
                    let (implemented, platform_supported) = channel_build_support(kind);
                    let configured = channel_configured(config, kind);
                    let enabled = channel_enabled(config, kind);
                    let is_connected = connected.get(&kind).copied().unwrap_or(false);
                    let available = channel_rows
                        .iter()
                        .any(|(row_kind, _, _)| *row_kind == kind);
                    row["implemented"] = json!(implemented);
                    row["available"] = json!(available);
                    row["configured"] = json!(configured);
                    row["enabled"] = json!(enabled);
                    row["connected"] = json!(is_connected);
                    row["platform_supported"] = json!(platform_supported);
                    row["reason"] = json!(if !platform_supported {
                        "unsupported_platform"
                    } else if !implemented {
                        "not_implemented"
                    } else if !enabled {
                        "disabled"
                    } else if !configured {
                        "missing_credentials"
                    } else if is_connected {
                        "ready"
                    } else if available {
                        "disconnected"
                    } else {
                        "not_started"
                    });
                }
                "agent_tool" => {
                    let implemented = slot
                        .source_refs
                        .iter()
                        .all(|name| tools.get(name).is_some());
                    let enabled = implemented
                        && slot
                            .source_refs
                            .iter()
                            .all(|name| registered_tools.contains(*name));
                    let platform_supported = slot.id != "windows" || cfg!(target_os = "windows");
                    row["implemented"] = json!(implemented && platform_supported);
                    row["available"] = json!(implemented && platform_supported);
                    row["enabled"] = json!(enabled && platform_supported);
                    row["platform_supported"] = json!(platform_supported);
                    row["reason"] = json!(if !platform_supported {
                        "unsupported_platform"
                    } else if !implemented {
                        "not_implemented"
                    } else if !enabled {
                        "disabled"
                    } else {
                        "capability_only"
                    });
                }
                "gateway_transport" => {
                    row["implemented"] = json!(true);
                    row["available"] = json!(true);
                    row["reason"] = json!("capability_only");
                }
                "missing" => {
                    row["implemented"] = json!(false);
                    row["available"] = json!(false);
                    row["reason"] = json!("not_implemented");
                }
                _ => unreachable!("descriptor source is validated by the static catalog"),
            }
            row
        })
        .collect::<Vec<_>>();

    Ok(json!({"schema_version": 1, "slots": slots}))
}

fn channel_build_support(kind: ChannelKind) -> (bool, bool) {
    let platform_supported = kind != ChannelKind::Imessage || cfg!(target_os = "macos");
    let built = match kind {
        ChannelKind::Telegram | ChannelKind::Discord | ChannelKind::Whatsapp => {
            cfg!(feature = "native-channels")
        }
        _ => true,
    };
    (
        kind.has_network_adapter() && built && platform_supported,
        platform_supported,
    )
}

fn channel_configured(config: &WaseemosConfig, kind: ChannelKind) -> bool {
    let non_empty = |value: &str| !value.trim().is_empty();
    match kind {
        // WhatsApp has a real first-run QR pairing flow and needs no static secret.
        ChannelKind::Whatsapp | ChannelKind::Imessage | ChannelKind::Signal => true,
        ChannelKind::Telegram => config
            .channels
            .telegram
            .bot_token
            .as_deref()
            .is_some_and(non_empty),
        ChannelKind::Discord => config
            .channels
            .discord
            .token
            .as_deref()
            .is_some_and(non_empty),
        ChannelKind::Slack => {
            config
                .channels
                .slack
                .bot_token
                .as_deref()
                .is_some_and(non_empty)
                && config
                    .channels
                    .slack
                    .app_token
                    .as_deref()
                    .is_some_and(non_empty)
        }
        ChannelKind::BlueBubbles => {
            non_empty(&config.channels.bluebubbles.server_url)
                && non_empty(&config.channels.bluebubbles.api_password)
        }
        _ => false,
    }
}

fn channel_enabled(config: &WaseemosConfig, kind: ChannelKind) -> bool {
    match kind {
        ChannelKind::Whatsapp => config.channels.whatsapp.enabled,
        ChannelKind::Telegram => config.channels.telegram.enabled,
        ChannelKind::Discord => config.channels.discord.enabled,
        ChannelKind::Slack => config.channels.slack.enabled,
        ChannelKind::Signal => config.channels.signal.enabled,
        ChannelKind::Imessage => config.channels.imessage.enabled,
        ChannelKind::BlueBubbles => config.channels.bluebubbles.enabled,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_has_exact_stable_ids_and_maps_all_network_channels() {
        let ids: Vec<_> = SLOTS.iter().map(|slot| slot.id).collect();
        assert_eq!(
            ids,
            [
                "browser",
                "telegram",
                "whatsapp",
                "discord",
                "slack",
                "email",
                "filesystem",
                "terminal",
                "windows",
                "android",
                "github",
                "git",
                "database",
                "http",
                "websocket",
                "media",
                "voice",
                "vision",
                "notifications",
                "custom",
                "signal",
                "imessage",
                "bluebubbles",
            ]
        );
        let mut unique = ids.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), ids.len());
        let channel_slots: HashSet<_> = SLOTS.iter().filter_map(|slot| slot.channel).collect();
        assert_eq!(
            channel_slots,
            ChannelKind::ADAPTER_CHANNELS.into_iter().collect()
        );
        assert!(!channel_build_support(ChannelKind::Matrix).0);
        assert!(SLOTS.iter().all(|slot| matches!(
            slot.source,
            "channel" | "agent_tool" | "gateway_transport" | "missing"
        )));
    }

    #[test]
    fn list_reports_independent_channel_facts_without_config_values() {
        let mut config = WaseemosConfig::default();
        config.channels.bluebubbles.enabled = true;
        config.channels.bluebubbles.server_url = "http://127.0.0.1:1234".into();
        config.channels.bluebubbles.api_password = "slot-secret-canary".into();
        let tools = ToolRegistry::new();
        let response = list(&json!({"id":"bluebubbles"}), &config, &[], &tools).unwrap();
        let row = &response["slots"][0];
        assert_eq!(row["implemented"], true);
        assert_eq!(row["configured"], true);
        assert_eq!(row["enabled"], true);
        assert_eq!(row["connected"], false);
        assert_eq!(row["available"], false);
        assert_eq!(row["reason"], "not_started");
        assert!(!response.to_string().contains("slot-secret-canary"));
        assert!(!response.to_string().contains("127.0.0.1:1234"));
    }

    #[test]
    fn invalid_filters_fail_closed_and_missing_slots_stay_inactive() {
        let config = WaseemosConfig::default();
        let tools = ToolRegistry::new();
        assert!(list(&json!({"source":"made_up"}), &config, &[], &tools).is_err());
        assert!(list(&json!({"unknown":true}), &config, &[], &tools).is_err());
        let response = list(&json!({"id":"github"}), &config, &[], &tools).unwrap();
        assert_eq!(response["slots"][0]["implemented"], false);
        assert_eq!(response["slots"][0]["enabled"], Value::Null);
        assert_eq!(response["slots"][0]["connected"], Value::Null);
        assert_eq!(response["slots"][0]["reason"], "not_implemented");
    }
}
