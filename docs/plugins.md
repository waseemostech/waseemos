# Plugins (WorkBuddy-style capability packs)

WaseemOS plugins are installable **skill packs**: a directory with a
`plugin.json` manifest and one or more `SKILL.md` skills. They mirror the
WorkBuddy plugin idea (installable capability bundles) using WaseemOS's real
skill pipeline — enabled packs contribute their skills to the agent system
prompt. MCP connectors and CLI-tool bundles are **not** part of this format;
the boundary is deliberate and documented here rather than advertised.

## Pack format

```
my-pack/
  plugin.json
  skills/
    log-reader/
      SKILL.md
```

`plugin.json` (unknown fields rejected):

| Field | Type | Default | Meaning |
| --- | --- | --- | --- |
| `name` | string | required | 1–64 ASCII letters/digits/`-`/`_`; becomes the installed directory name |
| `version` | string | `"0.1.0"` | display version |
| `description` | string | `""` | card description |
| `enabled` | bool | `true` | whether the pack contributes skills |

`SKILL.md` uses the shared parser (`waseemos-skills`): YAML frontmatter with
non-empty `name` and `description`, at most 64 KiB per raw file (60 KiB body),
symlinks skipped, duplicate names inside one pack rejected. All loaded skill
bodies together have a strict 64 KiB prompt budget; over-budget packs fail
explicitly instead of being silently truncated.

## Storage and lifecycle

Packs live under `<data-dir>/plugins/<name>` (the gateway data directory, next
to `sessions/` and `cron.db`). `plugins.install {path}` validates the source
manifest and skills, then **copies** the tree (symlinks in the source are
rejected); source directories are never modified and arbitrary source folder
names are accepted. Re-installing an existing name fails with an actionable
error instead of overwriting. `plugins.set_enabled {name, enabled}` rewrites
the manifest atomically (temp file + rename). `plugins.remove {name}` deletes
only the validated pack directory. `plugins.list` returns every pack directory
with manifest fields, discovered skills and an `error` string for broken packs
(broken packs are shown as `ERROR` in the UI and contribute nothing).

## Agent integration

Each run loads `<workspace>/skills` first, then merges enabled pack skills in
deterministic directory order (`runtime.rs`, `SkillsManager::merge`). A skill
name provided by both a workspace skill and a pack fails the run with
`Skill '<name>' is provided twice …` — never a silent shadow. Disabled packs
and packs with parse errors contribute nothing.

## RPC (live on `/ws`)

| Method | Params | Result |
| --- | --- | --- |
| `plugins.list` | `{}` | `{root, plugins:[{name, version, description, enabled, skills:[{name, description}], path, error?}]}` |
| `plugins.install` | `{path}` | installed pack row |
| `plugins.set_enabled` | `{name, enabled}` | updated pack row |
| `plugins.remove` | `{name}` | `{removed}` |

Invalid parameters fail with explicit config errors; the methods are part of
the live method table in `README.md` enforced by `tests/protocol_sync.rs`.

## Web UI

The **Plugins** page (nav, Alt+4) lists pack cards with version, skill names
and ENABLED/DISABLED/ERROR tags, an install form taking a local source
directory, per-pack Enable/Disable and a confirmed Remove. All actions call
the real RPC above; failures surface as error toasts with the gateway message.

## Repository professional assistant pack

The repository includes an installable pack at
`plugins/waseemos-professional-skills`. It provides guided workflows for the
isolated browser, Windows desktop, Android devices through an already installed
and authorized ADB, Instagram, Facebook, LinkedIn, X, Reddit, YouTube, TikTok,
Threads, Snapchat, Pinterest, Twitch, Bluesky, Mastodon, media processing, and
configured messaging integrations. It also includes `skydive-desktop-reference`,
which routes unfamiliar app workflows to the public Skydive Skills catalog.
That catalog currently lists 66 apps and 4,186 CUA skills; the pack loads only
the matching online guide instead of copying the entire catalog into every
agent prompt. These skills route work through tools
that the current run actually exposes; they do not add platform APIs, install
ADB, retain social sign-ins, or make screenshots visible to a text-only model.

To load the pack, open **Plugins** in the Web UI, paste the full local path to
`plugins/waseemos-professional-skills` into the source-directory field, and
install it. Enable the pack if needed. Its instructions are included in the
next agent request. The browser tool uses an isolated browser profile, so the
operator must sign in there manually when a site requires an account. Public
actions such as publishing, sending, reacting, following, deleting or buying
still need the user's explicit approval for that specific action and target.
The Skydive Skills project licenses original guides under CC BY 4.0 and factual
catalog indexes under CC0 1.0; this pack links to upstream guides and does not
redistribute their full text. Source: `https://github.com/xfey/skydive-skills`.

## Verification

`crates/waseemos-gateway/tests/plugins_rpc.rs` exercises install/list/enable/
remove over a real `/ws` socket including persistence on disk and honest
failure paths; `crates/waseemos-agent` unit tests cover the merge conflict rule.
`plugin_skills_reach_model_prompt_and_broken_packs_never_break_runs` in
`plugins_rpc.rs` proves end-to-end that an enabled pack's `SKILL.md` body
reaches the real `chat/completions` request sent to a loopback HTTP provider,
that disabled and corrupted enabled packs contribute nothing without failing
runs, and that a workspace/pack name collision fails before any model call.
Live end-to-end evidence (installed pack skill reaching a real model turn,
plus 13/13 headless Microsoft Edge CDP checks against the built `waseemos`
binary covering Plugins page install/disable/remove/ERROR DOM, qualified
model datalists, and remembered sign-in / sign-out) is recorded in
`verification/verification-plugins-ui.json` (`W-P1-27`).
