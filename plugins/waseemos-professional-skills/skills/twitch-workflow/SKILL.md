---
name: twitch-workflow
description: Assist Twitch channel, stream, schedule, chat, and Creator Dashboard workflows through only the available live tools, treating stream keys and moderation data as secrets and requiring explicit approval.
---
# Twitch workflow

## Scope and tools

- Use `https://www.twitch.tv/` or the Creator Dashboard only through a listed browser tool. The isolated browser requires manual sign-in. Never collect credentials, one-time codes, stream keys, or cookies. Treat stream keys, subscriber data, and private moderation details as secrets that must never be displayed, logged, or copied.
- If no browser tool is available, deliver the drafted channel copy, schedule, or moderation guidance with manual steps and say nothing was changed.

## 1. Preflight

1. Confirm the active account and channel from the visible profile menu or dashboard header; verify the channel name matches the user's intent.
2. Identify the surface: channel page, Stream Manager, Creator Dashboard settings, schedule, chat, moderation tools, or channel bio/panels.
3. Read the current visible state before changing anything: stream title, category, tags, schedule entries, chat rules, and moderator list.
4. Confirm whether the task is a draft only, a settings change, or going live. Never start a stream unless the user explicitly asked for that exact stream.

## 2. Draft preparation

- Build channel copy from the user's details only: stream title, category, tags, description, and schedule (date, start time with timezone, expected duration).
- For chat or moderation guidance, draft messages and rules that match the channel's stated community standards; quote the target message when proposing a timeout, ban, or deletion.
- Never invent viewer counts, follower numbers, sponsor claims, or event dates. Never ask for or reproduce a stream key; if the UI exposes one, do not read it aloud or store it.

## 3. Approval gate

Before going live, changing stream settings, publishing a schedule, chatting, banning/unbanning, following, subscribing, or deleting, show one approval block:

- Account and channel
- Surface and target (stream title field, schedule entry, chat message, specific user in chat)
- Current state and proposed new state
- Exact content (title, category, tags, message, moderation action and duration)
- The exact action: Go Live, End Stream, Update settings, Publish schedule, Send chat, Timeout/Ban, Delete

Require explicit user approval for that exact action and target. Any change to title, category, target user, or duration needs fresh approval.

## 4. Execute in the live UI

1. Open the dashboard or channel surface and verify the correct channel and current values.
2. Apply the approved change in the visible controls, then re-read the form or dialog before confirming: title, category, tags, schedule time/timezone, or chat message and target.
3. Confirm once. For moderation actions, verify the exact username and duration before confirming.
4. If a login prompt, two-factor challenge, captcha, or platform warning appears, stop and hand control back to the user. Never bypass moderation or stream restrictions.

## 5. Verify and report

- Confirm from the resulting page state: the dashboard shows the new title/category/settings, the schedule entry appears with the right time, the chat message is visible, the moderation action shows in the moderation log or user state, or the stream status changed.
- Report the channel, action, and evidence observed. If the result cannot be verified, do not claim success; state what remained unchanged or uncertain.

## Failure handling

- Session expired, permission denied, rate limit, chat restrictions, or platform warning: stop, quote the visible message, report the state left behind, and propose the next manual step. Do not retry in a loop.

## Boundaries

- Never expose stream keys, fake viewer counts, manipulate engagement, or evade moderation and stream restrictions. Verify the actual dashboard or channel state before claiming success.
