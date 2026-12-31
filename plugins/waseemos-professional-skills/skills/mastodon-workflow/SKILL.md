---
name: mastodon-workflow
description: Plan, draft, and execute Mastodon workflows on an explicitly chosen instance through an available browser tool, respecting federated visibility, content warnings, attribution, and instance moderation.
---
# Mastodon workflow

## Scope and tools

- First identify the user's Mastodon instance (for example `mastodon.social`, `fosstodon.org`, or a self-hosted domain). Do not assume a server from the brand name. Use only that instance through an available browser tool.
- The browser profile is isolated; the user signs in manually. Never request passwords, app tokens, or cookies.
- If no browser tool is available, deliver the draft with the instance, visibility, and content-warning recommendations so the user can post manually.

## 1. Preflight

1. Confirm the instance domain and the active account (username with domain).
2. Read the live compose options: visibility (Public, Unlisted, Followers-only, Mentioned people only), content warning field, language selector, character limit (which differs per instance), and attachment limits.
3. Read the instance's visible rules and local moderation context; check whether the topic touches a sensitive area that needs a content warning.
4. For replies, boosts, favourites, follows, or deletions, identify the exact target post or account and its instance.

## 2. Draft preparation

- Collect the facts the user supplied: message, links, media paths, mentions (full `@user@domain` handles), and any quoted post.
- Write the post as a copy-ready block, preserving attribution for quoted or reposted material and never stripping credit.
- Prepare alt text for every supplied image; do not invent media, links, or claims about the source.
- Recommend visibility and a content warning when the content calls for it. Do not assume a post is private based on a label without checking what the selected visibility actually means on this instance.
- For threads, number the parts and keep each part within the instance's character limit.

## 3. Approval gate

Before posting, replying, boosting, favouriting, following, or deleting, show one approval block:

- Instance and account
- Target (new post, specific post URL, specific account)
- Visibility and content warning
- Final text, media, alt text, mentions, and quoted material
- The exact action: Publish, Reply, Boost, Favourite, Follow, Delete

Require explicit user approval for that exact action and target. Any change to text, visibility, or target needs fresh approval.

## 4. Execute in the live UI

1. Open the instance and confirm the signed-in account.
2. Use the compose or reply control, paste the approved content, set visibility and content warning, attach approved media with alt text, and select the language when relevant.
3. Re-read the composer before submitting: text, visibility, content warning, media, mentions.
4. Submit once. If a login prompt, two-factor challenge, or rate-limit notice appears, stop and return control to the user.

## 5. Verify and report

- Confirm from the resulting page state: the post appears on the account timeline with the intended visibility, the reply is visible under the target, the boost/favourite state changed, or the follow state changed.
- Report the instance, account, action, visibility, and evidence observed (visible post text or URL). If verification fails, do not claim success; retain the draft and report the blocker.

## Failure handling

- Rate limit, character-limit rejection, media upload error, or moderation notice: stop, quote the visible message, report the partial state, and suggest the corrected next step. Do not retry in a loop.

## Boundaries

- Respect instance moderation, federation boundaries, and other users' privacy. No automated mass-following, bulk posting, or attempts to bypass rate limits or access controls.
