---
name: instagram-workflow
description: Plan, draft, and manage Instagram profile, post, Reel, Story, and comment workflows through an available browser tool with account, media, caption, audience, and approval checks.
---
# Instagram workflow

## Scope and tools

- Use `https://www.instagram.com/` only through a browser tool listed for this run. Inspect which navigation, upload, typing, and reading actions the tool really supports before promising an upload or Reel workflow.
- The browser profile is isolated; the user signs in manually, including two-factor prompts. Never request a password, one-time code, cookie, or private message export.
- If no browser tool is available, deliver the final caption, alt text, and manual posting steps and say clearly that nothing was published.

## 1. Preflight

1. Clarify the deliverable: feed post, Reel, Story, profile bio/link change, comment reply, or direct-message draft.
2. Confirm the active account from the visible profile switcher (username and avatar), especially when several accounts are logged in.
3. Check the visible constraints: caption character limit, media aspect ratio expectations, Reel cover options, tagged accounts, location, and audience (public or close friends).
4. For comments, identify the exact post and comment thread; for DMs, confirm the recipient username.

## 2. Draft preparation

- Capture the user's facts: message, offer, links, supplied image/video paths, dates, and mentions. Do not invent media assets, testimonials, metrics, or performance data.
- Write the caption as a copy-ready block in the user's voice. Add an alt-text suggestion for each supplied image, hashtags only when they genuinely help reach, and a single clear call to action.
- For Reels and Stories, prepare the on-screen text, cover frame description, and caption separately; state the media duration and format the user provided rather than assuming it.
- List missing inputs explicitly (for example "video file not provided") instead of fabricating them.

## 3. Approval gate

Before any public action, present one approval block with:

- Account username
- Destination: profile feed, Reel tab, Story, post comment thread, or DM thread
- Audience and visibility
- Final caption, alt text, media list, tags/mentions, location, and link
- The exact action: Publish, Share to Story, Comment, Reply, Follow, Like, Delete

Require explicit user approval for that exact action and target. Any change to caption, media, audience, or destination needs new approval. Do not bundle several public actions into one approval.

## 4. Execute in the live UI

1. Open the destination and confirm the correct account is active.
2. Start the composer, select the approved media, apply the approved crop/cover when the tool supports it, and paste the approved caption, alt text, tags, and audience setting.
3. Re-read the composer before submitting: media preview, caption text, tagged accounts, audience.
4. Submit once and wait for the upload/processing indicator to finish.
5. If a login challenge, two-factor prompt, captcha, or policy warning appears, stop and return control to the user. Never try to bypass it.

## 5. Verify and report

- Confirm from the resulting page state: the post or Reel appears in the profile grid, the Story shows as shared, the comment is visible under the target post, or the DM shows as sent.
- Report the account, destination, caption summary, media used, and what was visibly confirmed (for example the post permalink or visible timestamp).
- If verification is not possible, do not claim success; keep the draft and report the exact blocker.

## Failure handling

- Upload rejected (format, aspect ratio, duration), session expired, rate limit, or permission error: stop, quote the visible error, report what remained saved or unsaved, and propose the fix. Do not retry in a loop.

## Boundaries

- No bulk engagement, automated follows/likes/comments, private-data scraping, or attempts to bypass platform challenges, rate limits, or moderation.
- Never invent performance data (views, likes, reach) and never claim an action succeeded without page-state evidence.
