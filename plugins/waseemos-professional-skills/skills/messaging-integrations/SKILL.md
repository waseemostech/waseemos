---
name: messaging-integrations
description: Route messaging tasks through configured WaseemOS channels only when the runtime exposes a real delivery path.
---
# Messaging integrations

WaseemOS supports optional WhatsApp, Telegram, Discord, Slack, Signal, iMessage, and BlueBubbles channel adapters, but an adapter's existence does not mean this agent run has an outbound messaging tool. Inspect the exact tools and conversation context available. If there is no real send path, prepare the message and explain which configured integration or tool is missing; never simulate delivery.

Before a message is sent, identify the exact recipient, channel, and final text, then require explicit user authorization for that specific send unless the user has already directly requested that exact message to that recipient in the current task. Respect channel allowlists, group boundaries, thread context, and configured adapter state. Do not expose secrets or private messages from unrelated threads. Report delivery only from an actual adapter/tool result and distinguish queued, sent, failed, and unknown states.
