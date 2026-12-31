---
name: snapchat-workflow
description: Plan and execute Snapchat content and account workflows only where the live web interface and available browser tools actually allow them, with manual sign-in and explicit approval.
---
# Snapchat workflow

## Scope and tools

- Use `https://web.snapchat.com/` only through an available browser tool. Browser sign-in is isolated and must be completed manually by the user. Never request credentials, login codes, recovery data, or session cookies.
- Web features can differ from mobile features. Inspect the live interface first and do not promise camera, lens, Spotlight, or device-only functions that the web client does not offer.
- If no browser tool is available, or the web client cannot perform the requested action, deliver the draft/plan and the exact manual mobile steps instead of pretending.

## 1. Preflight

1. Confirm the active account from the visible profile/avatar.
2. Inspect what the live web interface supports in this session: Chat, Snaps, Stories, Spotlight upload, friend management, privacy settings.
3. Identify the target: a specific friend or group chat, a Story, or a profile/privacy setting.
4. For private conversations, confirm the user is an authorized participant and only work within the requested thread; never read or expose unrelated private Snaps or messages.

## 2. Draft preparation

- Collect only what the user supplied: message text, caption, media paths, recipient names, and timing intent.
- Prepare the caption or message as a copy-ready block, an alt-text description for supplied media, and a short list of any missing inputs.
- For Stories, note that content is visible to the audience shown in the live composer; for Snaps, note whether the recipient can replay or save based on the current settings visible in the UI.
- Do not invent filters, lenses, effects, or analytics.

## 3. Approval gate

Before sending, posting, adding a friend, changing privacy, or deleting, show one approval block:

- Account
- Recipient(s) or audience (Story audience, friend name, group chat name)
- Media and caption/message text
- The exact action: Send Snap, Post Story, Send Chat, Add friend, Change privacy, Delete

Require explicit user approval for that exact action and target. Any change to recipient, media, or text needs fresh approval. Do not send to multiple recipients unless each recipient is listed in the approval.

## 4. Execute in the live UI

1. Open the target chat or Story surface and verify the correct account and recipient.
2. Attach only the approved media, enter the approved text, and confirm the audience or recipient list shown in the composer.
3. Re-read the composer once before sending: recipient, media, caption, timer/privacy setting.
4. Send once. If a login prompt, verification code, or captcha appears, stop and hand control back to the user. Never bypass disappearing-content or access controls.

## 5. Verify and report

- Confirm from the resulting page state: the chat shows the message as sent, the Story appears as posted, the friend request shows as pending, or the privacy setting shows the new value.
- Report the account, recipient or audience, action, and evidence observed. If verification is not possible, do not claim success; retain the draft and report the blocker.

## Failure handling

- Unsupported web feature, session expired, media rejected, or rate limit: stop, quote the visible message, state what was not done, and give the manual mobile steps. Do not retry in a loop.

## Boundaries

- Never access or expose private Snaps or messages outside the requested context, automate bulk engagement, or bypass disappearing-content, privacy, or access controls. Report only what the live tool result confirms.
