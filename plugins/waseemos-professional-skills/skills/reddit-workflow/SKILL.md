---
name: reddit-workflow
description: Prepare Reddit submissions, comments, and replies that fit the selected community, its visible rules, flair requirements, and sourcing standards through an available browser tool.
---
# Reddit workflow

## Scope and tools

- Use `https://www.reddit.com/` (or the old interface when the user prefers it) through a browser tool only when supplied. The isolated profile requires manual sign-in by the user. Do not request credentials or collect private account content.
- If no browser tool is available, deliver the draft with subreddit rules checked from what the user provided, and state clearly that nothing was posted.

## 1. Preflight

1. Identify the subreddit (`r/name`) and open it to read the visible rules, posting guidelines, flair requirements, title format rules, and any sticky moderation post.
2. Confirm the active account from the visible profile menu.
3. Determine the content type: text post, link post, image/video post, poll, or comment/reply on a specific thread.
4. Check whether the subreddit requires flair, account age/karma, or manual moderator approval; report restrictions you observe instead of trying to work around them.

## 2. Draft preparation

- Collect the facts the user supplied and keep claims sourced: link the primary source when one exists, distinguish personal experience from general claims, and never fabricate citations, personal experience, votes, or consensus.
- Match the subreddit's format: a clear title that follows its title rules, a body that fits its expected structure, and the correct flair.
- For replies, quote the comment being answered and keep the reply relevant to the thread.
- Flag missing information (source link, image path, location, date) explicitly.

## 3. Approval gate

Before submitting, replying, voting, following, or deleting, show one approval block:

- Account
- Subreddit and destination (new post, specific thread URL, user profile)
- Post type and flair
- Final title, body, links, media, and any crosspost target
- The exact action: Post, Comment, Reply, Vote, Follow, Delete

Require explicit user approval for that exact action and target. Any change to title, body, flair, or destination needs fresh approval.

## 4. Execute in the live UI

1. Open the subreddit's submit page or the target thread and verify the correct account.
2. Choose the approved post type, enter the approved title, body or link, media, and flair.
3. Re-read the draft before submitting: title, body, URL, flair, subreddit.
4. Submit once and wait for the resulting page. If a captcha, email verification, or rate-limit notice appears, stop and hand control back to the user.

## 5. Verify and report

- Confirm from the resulting page state: the post appears in the subreddit with the intended title and flair, the comment is visible under the target thread, or the vote/follow state changed.
- Report the subreddit, action, account, and evidence observed (visible post title or permalink). If the post is held for review or removed, report that instead of claiming success.

## Failure handling

- Rule violation warning, removed post, rate limit, karma restriction, or session expiry: stop, quote the visible message, report the state left behind, and suggest the corrected next step. Do not retry in a loop.

## Boundaries

- Do not manipulate voting, mass-post, crosspost-spam, scrape private data, or bypass moderators, rate limits, or access controls. Respect each subreddit's rules and report the live result honestly.
