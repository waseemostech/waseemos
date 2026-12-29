---
name: "WaseemOS Obsidian & Indigo"
description: "High-precision Rust gateway and personal AI workspace design system with crisp tonal surfaces, indigo-teal telemetry, and dual Web/TUI parity."
---

## Overview

**WaseemOS** is a self-hosted personal AI assistant and gateway built in Rust (`waseemos-cli`, `waseemos-gateway`, `waseemos-web`). Its interface balances high-precision systems engineering with calm, scannable daily chat. The aesthetic pairs crisp neutral surfaces with deep indigo primary actions, teal live-connection telemetry, and warm amber accents for Rust runtime indicators and execution approvals.

The system serves both the **Embedded Browser Workspace** (light and dark modes, responsive desktop and mobile) and the **Native Terminal UI** (box-drawn monospace console with F1–F12 function keys).

## Colors

Mode-specific surface and foreground roles ensure >= 4.5:1 contrast in both crisp light mode and deep obsidian dark mode (never pure `#000000`). Semantic status tokens (`success`, `warning`, `error`) carry state only and are never used decoratively.

```yaml
colors:
  accent-rust: "#D97707"
  success: "#00867B"
  warning: "#B56100"
  light:
    primary: "#2A14B4"
    on-primary: "#FFFFFF"
    primary-container: "#4338CA"
    on-primary-container: "#C1BEFF"
    secondary: "#006A61"
    on-secondary: "#FFFFFF"
    secondary-container: "#86F2E4"
    on-secondary-container: "#006F66"
    tertiary: "#5C2F00"
    on-tertiary: "#FFFFFF"
    tertiary-container: "#7D4200"
    on-tertiary-container: "#FFB477"
    error: "#BA1A1A"
    on-error: "#FFFFFF"
    error-container: "#FFDAD6"
    on-error-container: "#93000A"
    background: "#FBF8FC"
    on-background: "#1B1B1E"
    surface: "#FBF8FC"
    surface-dim: "#DCD9DD"
    surface-bright: "#FBF8FC"
    surface-container-lowest: "#FFFFFF"
    surface-container-low: "#F6F2F7"
    surface-container: "#F0EDF1"
    surface-container-high: "#EAE7EB"
    surface-container-highest: "#E4E1E6"
    on-surface: "#1B1B1E"
    surface-variant: "#E4E0F3"
    on-surface-variant: "#464554"
    outline: "#777586"
    outline-variant: "#C7C4D7"
    inverse-surface: "#303033"
    inverse-on-surface: "#F3F0F4"
    inverse-primary: "#C3C0FF"
  dark:
    primary: "#C3C0FF"
    on-primary: "#1F00A4"
    primary-container: "#4338CA"
    on-primary-container: "#C1BEFF"
    secondary: "#6BD8CB"
    on-secondary: "#003732"
    secondary-container: "#29A195"
    on-secondary-container: "#001D1A"
    tertiary: "#FFB77D"
    on-tertiary: "#4D2600"
    tertiary-container: "#7D4200"
    on-tertiary-container: "#FFB477"
    error: "#FFB4AB"
    on-error: "#690005"
    error-container: "#93000A"
    on-error-container: "#FFDAD6"
    background: "#131316"
    on-background: "#E4E1E6"
    surface: "#131316"
    surface-dim: "#131316"
    surface-bright: "#39393C"
    surface-container-lowest: "#0E0E11"
    surface-container-low: "#1B1B1E"
    surface-container: "#1F1F22"
    surface-container-high: "#2A2A2D"
    surface-container-highest: "#353438"
    on-surface: "#E4E1E6"
    surface-variant: "#464554"
    on-surface-variant: "#C7C4D7"
    outline: "#918FA0"
    outline-variant: "#464554"
    inverse-surface: "#E4E1E6"
    inverse-on-surface: "#303033"
    inverse-primary: "#5148D7"
```

## Typography

**Space Grotesk** anchors headings and section titles with geometric precision. **Geist** handles conversational UI copy, navigation, and settings labels. **Geist Mono** renders RPC telemetry, model IDs, cron expressions, tool outputs, and the entire Native Terminal UI (`waseemos tui`). Metrics and latency figures always use `tabular-nums`.

```yaml
typography:
  display-lg:
    fontFamily: "Space Grotesk"
    fontSize: 36px
    fontWeight: 700
    lineHeight: 42px
    letterSpacing: -0.75px
  display-lg-mobile:
    fontFamily: "Space Grotesk"
    fontSize: 28px
    fontWeight: 700
    lineHeight: 34px
    letterSpacing: -0.5px
  headline-lg:
    fontFamily: "Space Grotesk"
    fontSize: 24px
    fontWeight: 600
    lineHeight: 30px
    letterSpacing: -0.4px
  headline-md:
    fontFamily: "Space Grotesk"
    fontSize: 18px
    fontWeight: 600
    lineHeight: 24px
    letterSpacing: -0.2px
  title-md:
    fontFamily: "Geist"
    fontSize: 15px
    fontWeight: 600
    lineHeight: 20px
    letterSpacing: -0.1px
  body-md:
    fontFamily: "Geist"
    fontSize: 14px
    fontWeight: 400
    lineHeight: 22px
    letterSpacing: 0px
  body-sm:
    fontFamily: "Geist"
    fontSize: 13px
    fontWeight: 400
    lineHeight: 18px
    letterSpacing: 0px
  label-lg:
    fontFamily: "Geist"
    fontSize: 13px
    fontWeight: 600
    lineHeight: 18px
    letterSpacing: 0.1px
  label-sm:
    fontFamily: "Geist"
    fontSize: 12px
    fontWeight: 600
    lineHeight: 14px
    letterSpacing: 0.3px
  mono-md:
    fontFamily: "Geist Mono"
    fontSize: 13px
    fontWeight: 400
    lineHeight: 20px
    letterSpacing: 0px
  mono-sm:
    fontFamily: "Geist Mono"
    fontSize: 12px
    fontWeight: 500
    lineHeight: 16px
    letterSpacing: 0px
```

## Layout & Spacing

A 4px micro-step and 8px primary rhythm govern all panes. Desktop uses a fixed-header + collapsible left session rail + flexible main workspace + optional right telemetry inspector. On mobile (`< 768px`), sidebars collapse into slide-over drawers and multi-column status grids stack to a single column.

```yaml
spacing:
  gutter-xs: 4px
  gutter-sm: 8px
  gutter-md: 12px
  gutter-lg: 16px
  gutter-xl: 24px
  section: 32px
  page-margin: 20px
```

## Elevation & Depth

Hierarchy relies on tonal surface stepping (`surface` -> `surface-container-low` -> `surface-container-lowest`) paired with crisp `1px` `outline-variant` borders. Drop shadows are reserved for floating modals, command palettes, and composer focus rings. Backdrop blur and neon glow blobs are never used.

## Shapes

Crisp, technical corners keep cards and tool pills structured without feeling harsh.

```yaml
rounded:
  sm: 4px
  DEFAULT: 6px
  md: 8px
  lg: 12px
  xl: 16px
  full: 9999px
```

## Motion & Micro-interaction

State transitions (tab switches, tool pill expansions, theme toggles) land in `120ms` with `ease-out`. Drawers and status panels enter in `200ms` with decelerating curves. No infinite decorative animations; streaming indicators animate only while an active `agent.send` run is in progress.

```yaml
motion:
  state-change:
    duration: 120ms
    delay: 0ms
    timingFunction: ease-out
  surface-enter:
    duration: 200ms
    delay: 0ms
    timingFunction: cubic-bezier(0.2, 0, 0, 1)
  surface-exit:
    duration: 150ms
    delay: 0ms
    timingFunction: cubic-bezier(0.3, 0, 1, 1)
```

## Voice & Content Strategy

Copy is direct, technical, and honest — reflecting real Rust gateway states (`Connected · 12ms`, `4/4 runs`, `0 quarantined`). Use sentence case for headings and labels, verb-led action buttons (`Start Gateway`, `Test with real model`, `Approve Execution`, `Reset Session`), and `tabular-nums` for all latencies, token counts, and timestamps. Never use generic buzzwords or placeholder names.

## Production implementation

The embedded browser UI implements these tokens in `crates/waseemos-web/assets/styles/base.css` and `styles/design.css`. Its markup and live RPC handlers remain in the Rust-embedded application assets. Do not ship the generated preview HTML or its inline demo handlers as runtime code. The terminal UI shares the dark indigo, teal connection, amber Rust and red error roles through `crates/waseemos-tui/src/theme.rs`.

The adapter connections view reads `adapters.slots.list` from the authenticated gateway. It renders catalog facts independently: implemented, configured, enabled, connected and available. A prototype screenshot or slot catalog entry is never treated as evidence of a live connection.

## Do's and Don'ts

- **Do** use the repository's embedded WaseemOS brand asset and preserve its original colors.
- **Do** pair every surface token with its matching `on-` foreground token.
- **Don't** use pure `#000000` backgrounds, purple-to-cyan gradients, or decorative `border-l-4` stripes.
- **Don't** invent fake model names or unverified claims; use real WaseemOS models (`ollama/qwen3:1.7b`, `anthropic/claude-sonnet-4-20250514`, `codex/gpt-5-codex`) and real RPC method names.
