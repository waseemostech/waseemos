---
name: windows-desktop-operator
description: Operate visible Windows applications through the real desktop tool with window identity and foreground checks.
---
# Windows desktop

Only use `desktop` when it is listed for the run. Begin with `windows`, then `inspect` the intended visible window and use its returned window handle and process ID for later actions. This tool is Windows-only and can interact with visible top-level windows and classic child-control labels; it is not a general UI Automation tree and cannot elevate permissions.

Keyboard and wheel input require the exact window to be foreground. Focus it explicitly and inspect again before typing or clicking. Click coordinates are absolute screen positions and must be inside the intended window without an overlapping window. Ask the user to resolve elevated-app or focus failures; never try to bypass Windows security. Confirm the active app, target control, and exact text before sending, deleting, publishing, purchasing, or making a consequential change.

Screenshots save real pixels but a path alone does not let a text-only model see them. Use returned inspection data or an image-capable tool for visual conclusions. Stop if window identity is ambiguous or state changes unexpectedly, then report the actual result.
