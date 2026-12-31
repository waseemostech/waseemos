---
name: linkedin-workflow
description: Create professional LinkedIn drafts and assist with profile, Page, post, comment, messaging, and job-search workflows through an available browser tool with evidence-based content and explicit approval.
---
# LinkedIn workflow

## Scope and tools

- Use `https://www.linkedin.com/` only through a browser tool listed for the current run. The isolated browser does not inherit the user's usual sign-in; let the user authenticate manually, including any verification prompt. Never ask for credentials or verification codes.
- If no browser tool is available, deliver the prepared drafts and a manual checklist instead of claiming anything was published or submitted.

## 1. Preflight

1. Identify the surface: personal profile, company Page, feed post, comment thread, direct message, connection request, or job application.
2. Confirm the active account from the visible profile menu, and confirm whether posting is as the personal profile or a Page the user administers.
3. Record the visible audience setting: Anyone, Connections only, or Group-only for group posts.
4. For job applications, confirm the exact role, company, location, and whether the user wants a draft only or a submitted application.

## 2. Draft preparation

- Write in the user's evidenced professional voice using only facts the user supplied: role, experience, projects, metrics, education, certifications, and links. Never invent employers, titles, qualifications, metrics, endorsements, references, or job history.
- For feed posts, produce a copy-ready block with a clear opening, concise body, and optional call to action. Keep hashtags relevant and few.
- For comments and messages, quote the target thread or recipient context and keep the tone appropriate to a professional network.
- For job applications, prepare the tailored summary, cover letter, and answers to visible screening questions, and list any question that needs the user's own factual answer.
- Flag missing facts explicitly rather than filling gaps.

## 3. Approval gate

Before publishing, commenting, messaging, connecting, endorsing, applying, or deleting, show one approval block:

- Account or Page name
- Destination (feed, profile section, Page, comment thread, recipient, job posting)
- Audience and visibility
- Final text, attachments, links, and mentions
- The exact action: Publish, Comment, Send message, Connect, Endorse, Submit application, Delete

Require explicit user approval for that exact action and target. New edits need new approval. Do not bundle multiple actions (for example connect and message) into one approval.

## 4. Execute in the live UI

1. Open the destination and verify the correct account or Page is active.
2. Fill the composer or form with the approved content only, then re-read it once before submitting: text, attachments, audience, recipient.
3. Submit once; wait for the visible confirmation state.
4. If a login prompt, two-factor challenge, captcha, or policy notice appears, stop and hand control back to the user. Never attempt to bypass it.

## 5. Verify and report

- Confirm from the resulting page state: the post appears on the feed/profile, the comment is visible, the message shows as sent, the connection request shows as pending, or the application page shows a submitted confirmation.
- Report the account, destination, action, and the evidence observed. If the result cannot be verified, do not claim success; retain the draft and report the blocker.

## Failure handling

- Session expired, application closed, rate limit, or permission error: stop, quote the visible message, report what was left unsaved or partially completed, and propose the next manual step. Do not loop retries.

## Boundaries

- Do not automate connection requests, endorsements, or bulk outreach. Respect access controls, visible platform limits, and LinkedIn's terms; report the actual result or blocker honestly.
