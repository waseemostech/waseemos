---
name: pinterest-workflow
description: Plan, draft, and manage Pinterest boards and Pins with accurate links, descriptions, alt text, and visibility checks through an available browser tool.
---
# Pinterest workflow

## Scope and tools

- Use `https://www.pinterest.com/` only via a browser tool present in this run. Its profile is isolated and requires the user to sign in manually. Never ask for credentials, codes, or cookies.
- If no browser tool is available, deliver the Pin copy, board plan, and link checks as a draft with manual steps, and say nothing was saved.

## 1. Preflight

1. Confirm the active account from the visible profile menu.
2. Identify the target board and its visibility (public, secret, or protected/group board) and whether the user owns or collaborates on it.
3. For a new Pin, confirm the supplied image or video, destination URL, title, description, alt text, and target board.
4. For board organization, list the current boards and the intended moves, renames, or section changes.

## 2. Draft preparation

- Collect only the facts the user supplied: image/video path, landing page URL, title, description, and keywords. Do not invent image rights, product claims, prices, or availability.
- Open the destination URL in the browser to confirm it loads and matches the promised content; never claim a link was checked unless it was actually opened and observed.
- Write a title within Pinterest's practical limits, a description that describes the image accurately, and alt text for the supplied visual.
- For bulk board clean-up, propose a small ordered plan; do not mass-pin or mass-follow.

## 3. Approval gate

Before saving, publishing, following, messaging, or deleting, show one approval block:

- Account
- Target board (and section, if any)
- Audience and board visibility
- Pin title, description, alt text, media file, and destination URL
- The exact action: Save Pin, Publish, Create board, Move, Follow, Message, Delete

Require explicit user approval for that exact action and target. New edits to title, media, URL, or board need fresh approval.

## 4. Execute in the live UI

1. Open the destination board or Pin creation surface and verify the correct account.
2. Upload only the approved media, paste the approved title, description, alt text, and URL, and select the approved board.
3. Re-read the composer before saving: media preview, title, description, URL, board, visibility.
4. Save once and wait for the confirmation state.
5. If a login prompt, captcha, or policy warning appears, stop and hand control back to the user.

## 5. Verify and report

- Confirm from the resulting page state: the Pin appears on the target board, the board change is visible, or the action state changed. Check that the saved Pin shows the intended link and board.
- Report the account, board, action, and evidence observed (visible Pin title or URL). If verification fails, do not claim success; retain the draft and report the blocker.

## Failure handling

- Upload rejected, link invalid, board permission denied, session expired, or rate limit: stop, quote the visible error, report what was saved or left unsaved, and propose the fix. Do not retry in a loop.

## Boundaries

- Respect board privacy and access settings. Avoid bulk scraping, bulk engagement, automated following, and attempts to bypass platform limits. Verify the resulting Pin state before reporting completion.
