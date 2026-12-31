---
name: facebook-workflow
description: Plan, draft, and execute Facebook profile, Page, Group, event, and post workflows through an available browser tool with account, audience, rule, and approval checks.
---
# Facebook workflow

## Scope and tools

- Use `https://www.facebook.com/` only through a browser tool actually listed for this run. Discover the available navigation, click, typing, screenshot and reading capabilities first.
- The browser profile is isolated and does not reuse the user's normal browser session. The user signs in manually, including any two-factor prompt. Never ask for passwords, codes, recovery data, cookies, or private messages.
- If no browser tool is available, say so and deliver the finished draft plus exact manual steps instead of claiming anything was posted.

## 1. Preflight

1. Identify the target surface: personal profile timeline, Page, Group, event, Marketplace listing, or Messenger thread.
2. Identify the active account from the visible profile switcher (display name and Page/Group name) and confirm it matches the user's intent. Page posting as the wrong Page is a common mistake.
3. Record the visible audience control: Public, Friends, custom list, Group membership visibility, or Page audience restrictions.
4. For Groups, read the visible group rules, posting approval requirements, and whether posts need admin review. For Pages, check scheduled-post and role constraints.

## 2. Draft preparation

- Collect the facts the user supplied: topic, links, media paths, event date/location, call to action, and target audience. Never invent quotes, statistics, photos, dates, or links.
- Produce the final text as a copy-ready block. Keep the platform's practical limits in mind (long posts truncate in feed), add an alt-text suggestion for every image the user supplies, and list hashtags only when they fit the audience.
- For events, prepare title, date/time with timezone, location or online link, description, and co-host details. For replies/comments, keep the user's voice and quote the comment being answered.
- Flag any missing input explicitly (for example "no image supplied") instead of filling gaps with fabricated content.

## 3. Approval gate

Before any public or group-visible action, show one compact approval block containing:

- Account and Page/Group name
- Destination (timeline, Page, Group name, event, comment thread)
- Audience and visibility
- Final text, media list, tags/mentions, and any link preview
- The exact action: Publish, Comment, React, Follow, Invite, Join, Delete, or Marketplace listing

Require explicit user approval for that exact action and target. Any edit to text, media, audience, or destination requires fresh approval. Never bundle several public actions into one approval.

## 4. Execute in the live UI

1. Open the destination directly and verify it loaded under the correct account.
2. Open the composer, paste the approved text, attach only the approved media, and set the approved audience.
3. Re-read the composer state once before submitting: text, media, audience, mentions.
4. Submit once. Do not double-click or retry automatically.
5. If a login prompt, two-factor challenge, captcha, or policy notice appears, stop and hand control back to the user. Never attempt to bypass it.

## 5. Verify and report

- Confirm completion from the resulting page state: the post appears on the destination timeline, the comment is visible under the target post, or the event/listing page shows the saved details.
- Report the action taken, account, destination, audience, and the evidence observed (visible post text, timestamp, permalink if shown).
- If the result cannot be verified, do not claim success. Retain the draft and report the blocker.

## Failure handling

- Session expired, permission denied, admin-review queue, rate limit, or removed content: stop, report the exact visible message and what state was left behind, and offer the next manual step. Do not loop retries.

## Boundaries

- Never scrape restricted Group member data, private messages, or friend lists. Never mass-invite, mass-post, run automated engagement, or evade platform limits or moderation.
- Never claim a post was published, scheduled, or deleted unless the live page confirms it.
