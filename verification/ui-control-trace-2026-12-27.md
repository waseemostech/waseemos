# TUI, CLI and Web UI control trace (2026-12-27)

## Web UI

The embedded page has 47 static buttons and 7 forms. Navigation buttons route
through `state.navigate`, which updates the active page, hash and view event;
the owning feature then loads its gateway data. The automated wiring test
scans every static button and form and compares literal Web UI RPCs with the
gateway's canonical method table.

| Control group | UI event | Backend or local action |
| --- | --- | --- |
| Chat and sessions | Submit/send, stop, new, resume, clear, delete, image attach | `agent.send` streaming and `agent.abort`; `sessions.list`, `sessions.history`, `sessions.reset`, `sessions.delete`; local image preparation. Destructive clear/delete asks for confirmation. |
| Providers | Select card, save, test, Codex status/login | `providers.list`, `providers.configure`, isolated temporary-session `agent.send` plus `sessions.delete`, `auth.status`, `auth.login`. Provider tests reject empty output and report cleanup failures. |
| Plugins | Refresh, install local/Git pack, enable, disable, update, remove | `plugins.list`, `plugins.install`, `plugins.install_git`, `plugins.set_enabled`, `plugins.update_git`, `plugins.remove`. Remove asks for confirmation. |
| Automation | Create, refresh, run, enable/disable, show runs, delete | `cron.create`, `cron.list`, `cron.run`, `cron.update`, `cron.runs`, `cron.delete`. Delete asks for confirmation. |
| Workspace files | Browse directory, parent, preview, attach image | `files.list`, `files.read`; parent is disabled at the configured root, and image attach routes to the next chat message. |
| Settings and shell | Refresh config, agent save/reload, stop gateway, disable Web UI, connection dialog, theme, sidebar, activity clear | `config.get`, `agent.settings`, `agent.configure`, `gateway.stop`, `webui.set`; local theme, responsive sidebar and activity state. Gateway stop and Web UI disable ask for confirmation. |

An actual Chromium session exercised all eight page routes, provider-card
selection, settings refresh, plugin refresh, automation create/enable/disable/
delete, file open/parent navigation, theme, connection dialog and overview-to-
chat. The provider form's name pattern was also checked by the browser.

## TUI

Keyboard, mouse and visible action-row controls share `Control::activate` and
dispatch the same `Action` variants. `actions.rs` performs gateway calls and
local service work asynchronously; `lib.rs` owns chat streaming and cancellation.

| Visible action | Downstream behavior |
| --- | --- |
| F8 Gateway | Start the owned gateway or request stop and wait for shutdown. |
| F9 Web UI | Read gateway status and persist the toggle, or update local config while stopped. |
| F10 Open | Check health/Web UI state and open the loopback address. |
| F11 Login | Run the official Codex login path and report status. |
| Chat Send/Cancel, Resume | Stream `agent.send`, cooperatively request `agent.abort`, or load `sessions.list` and `sessions.history`. |
| Provider Save/Custom/Refresh | Persist or apply `providers.configure`; refresh `providers.list`; validate forms before dispatch. |
| Settings Save | Validate and persist the gateway/agent form; reject live external-gateway address/auth edits. |
| Automation New/Run/Delete/Refresh | Persist with `cron.create`, `cron.run`, `cron.delete`, `cron.list`; delete requires a second `d` and cancels on movement/Escape. |
| Files Open/Parent/Attach | Inspect canonical workspace content, navigate only within the configured root, and pass image bytes to the next message. |
| Logs Latest and Quit | Reset the local log viewport or leave the terminal cleanly. |

The TUI test suite exercises page navigation, keyboard and mouse activation,
form save/cancel, session resume, root-safe file navigation and confirmed cron
deletion.

## CLI

| CLI command | Downstream behavior |
| --- | --- |
| `gateway` / `tui` | Start the gateway service or run the same TUI action/runtime path. |
| `agent` / `send` | Send `agent.send` through the authenticated client or route `gateway.send` to a configured channel. |
| `channels login/status/start/stop/logout` | Route to the corresponding `channels.*` RPC. Logout requires `--confirm` and rejects unsupported channels. |
| `pairing list/approve` | Route to `pairing.list` and `pairing.approve`. |
| `providers` / `doctor` / `version` / healthcheck | Show local provider metadata, validate current runtime/config, report build info, or check the local HTTP health endpoint. |
| `onboard` | Validate and save a candidate configuration through the onboarding wizard. |

`update` and `onboard --install-daemon` remain explicit unavailable operations:
there is no signed release source or implemented cross-platform service
installer. Their CLI help/README says they fail, and this review does not claim
them as working actions.

## Defects fixed

1. The custom-provider identifier input used a character-class pattern rejected
   by modern Chromium's `v` regex mode. It now uses an equivalent valid pattern;
   the browser and Node regression checks both compile it and test valid/invalid
   names.
2. `sessions.delete` used to call `SessionStore::get` before checking existence,
   creating a phantom entry and making a stale delete return success. Delete now
   checks the store without inserting; unknown IDs return `deleted: false`, do
   not enter the list, and do not close resources for a nonexistent session.

## Verification

- [Machine-readable UI/control evidence](verification-ui-controls-2026-12-27.json)
- `cargo test -p waseemos-tui --lib --locked` — 16 passed.
- `cargo test -p waseemos-cli --tests --locked` — 13 passed.
- `cargo test -p waseemos-gateway --test gateway_flow --locked` — passed, including stale-session false/no-phantom regression.
- `node --test scripts/tests/web_ui_test.mjs scripts/tests/ui_control_wiring_test.mjs` — 5 passed.
- Disposable loopback browser run with a local fake SSE provider — provider test returned `15`, preserved the composer draft and attached PNG, reported no cleanup warning, and successful plus stale session deletion paths behaved as expected. Final browser console had zero errors and warnings.

The provider endpoint was local test infrastructure. No hosted-provider,
messaging-channel, model-quality or Codex sign-in claim is made.
