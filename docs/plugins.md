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
| `source_url` | string | omitted | recorded public HTTPS Git source |
| `source_ref` | string | omitted | selected branch or tag; omitted means repository default branch |
| `source_commit` | string | omitted | resolved commit checked out at install/update time |

`SKILL.md` uses the shared parser (`waseemos-skills`): YAML frontmatter with
non-empty `name` and `description`, at most 64 KiB per raw file (60 KiB body).
Symlinks are skipped during discovery; duplicate names and invalid dependency
graphs are rejected. The runtime selects a dependency-closed relevant set
within its per-task budget (up to 64 KiB of combined active skill text), so
unused skills do not consume prompt budget.


Optional skill frontmatter fields are `priority` (`-100..=100`, default `0`),
`tags` (up to 32 strings, 64 bytes each), and `depends_on` (up to 32 skill
names in the same workspace skill tree or plugin pack). Missing, duplicate,
self-referential, and cyclic dependencies are validation errors. Skill text
and remote repository contents are untrusted instructions; WaseemOS installs
the skill files as prompt data and does not execute repository code.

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

Bundled packs: every pack under the repository `plugins/` directory is compiled
into the gateway binary at build time (`crates/waseemos-gateway/build.rs`
generates `bundled_plugins.rs` from `plugin.json` and all pack files).
`plugins.catalog` lists them with real skill names and descriptions parsed from
the embedded `SKILL.md` frontmatter plus the current installed/enabled state.
`plugins.install_pack {name}` writes the embedded files to a staging directory,
validates the manifest, skills and dependencies, then atomically renames it to
`<data-dir>/plugins/<name>`; an existing directory or any validation failure
leaves nothing behind. Bundled installs require no local checkout, Git or
network access.

`plugins.install_git {url, ref?}` accepts only public HTTPS Git URLs without
embedded credentials, uses Git with prompts/LFS smudging disabled and a 180
second deadline, records the resolved commit, validates the root plugin and
skills, and copies data without `.git`, hooks, or submodules. Git must be
installed on the gateway host. `plugins.update_git {name}` only updates packs
that record a Git source; it stages and validates the replacement, preserves
the enabled state, and restores the previous directory if the swap fails.
Branch and tag refs are supported. The full resolved commit is recorded for
audit; install using a branch or tag that points to the desired commit.

## Agent integration

Each run loads `<workspace>/skills` first, then merges enabled pack skills in
deterministic directory order (`runtime.rs`, `SkillsManager::merge`). A skill
name provided by both a workspace skill and a pack fails the run with
`Skill '<name>' is provided twice …` — never a silent shadow. Disabled packs
and packs with parse errors contribute nothing.

Task relevance is scored from skill names, tags, descriptions, and bounded
priority. The initial set is dependency-closed and fits a per-task byte budget.
The `skills` tool can search/load/unload/status between model rounds; if context
preparation fails, the runner removes the lowest-relevance nonessential skill
and retries before failing. Skill text is cached by path, modification time,
and file size; edits invalidate that cache.

Persistent working state remains in session history and its durable checkpoint
writer. Long-term memory remains the existing workspace Tantivy/BM25 index
with source-session and timestamp provenance. Knowledge memory is the local
and plugin skill catalog plus project instruction files. Search is keyword/BM25,
not embedding-based semantic retrieval; no external vector service is claimed.

## RPC (live on `/ws`)

| Method | Params | Result |
| --- | --- | --- |
| `plugins.list` | `{}` | `{root, plugins:[{name, version, description, enabled, skills:[{name, description}], path, error?}]}` |
| `plugins.catalog` | `{}` | `{root, packs:[{name, version, description, skill_count, skills:[{name, description, dir}], installed, enabled, installed_version, source:"bundled"}]}` |
| `plugins.install_pack` | `{name}` | installed pack row from the bundled catalog (one click, no path/network) |
| `plugins.install` | `{path}` | installed pack row |
| `plugins.install_git` | `{url, ref?}` | installed pack row with resolved commit |
| `plugins.update_git` | `{name}` | updated Git pack row |
| `plugins.set_enabled` | `{name, enabled}` | updated pack row |
| `plugins.remove` | `{name}` | `{removed}` |

Invalid parameters fail with explicit config errors; the methods are part of
the live method table in `README.md` enforced by `tests/protocol_sync.rs`.

## Web UI

The **Plugins** page (nav, Alt+4) leads with a **Plugin catalog** of bundled
packs: each card shows name, version, description, skill count and a preview of
skill names, with a one-click **Install** button (or Enable when installed but
disabled). The installed list on the left shows pack cards with version, skill
names and ENABLED/DISABLED/ERROR tags, Enable/Disable, a confirmed Remove and
Git source/ref/commit provenance with per-pack Update. Local-directory and
public Git install forms live under a collapsed **Advanced install**
disclosure. All actions call the real RPC above; failures surface as error
toasts with the gateway message.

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

The pack is compiled into the gateway binary and listed in the **Plugins**
catalog. Open **Plugins** in the Web UI and click **Install** on the
`waseemos-professional-skills` card (one click, no path or network needed);
Enable it if it was disabled. Its instructions are included in the next agent
request. A local checkout can still be installed from the Advanced install
folder form if you want to modify it. The browser tool uses an isolated browser profile, so the
operator must sign in there manually when a site requires an account. Public
actions such as publishing, sending, reacting, following, deleting or buying
still need the user's explicit approval for that specific action and target.
The Skydive Skills project licenses original guides under CC BY 4.0 and factual
catalog indexes under CC0 1.0; this pack links to upstream guides and does not
redistribute their full text. Source: `https://github.com/xfey/skydive-skills`.

## Verification

`crates/waseemos-gateway/tests/plugins_rpc.rs` exercises install/list/enable/
remove over a real `/ws` socket including persistence on disk and honest
failure paths; `crates/waseemos-agent` unit tests cover the merge conflict rule;
`plugins.rs` unit tests cover the embedded catalog (all 21 real skills), the
one-click `install_pack` path, refusal of a second install, and unknown pack
names.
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
