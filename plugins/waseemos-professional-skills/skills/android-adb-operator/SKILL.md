---
name: android-adb-operator
description: Use an Android device only through a real, installed, authorized ADB connection and verify each result.
---
# Android device workflow (ADB prerequisite)

WaseemOS does not include a native Android-control tool. Use the available shell only when ADB is actually installed. Start with `adb version` and `adb devices -l`; report the real output. If ADB is missing, no device is listed, or a device is `unauthorized`/`offline`, stop and explain the setup needed. Never bypass Android authorization or device security.

When more than one device is listed, ask which device to use or use a serial the user supplied. Target every command explicitly with `adb -s <serial>`. Confirm the task and current device state before changing settings, installing or removing apps, rebooting, entering text, or interacting with a screen. Never wipe data, unlock a device, access private files, or send a call/SMS/payment without explicit task-specific authorization.

Prefer reversible, narrow operations. After each requested action, query the device or inspect a real command result and report what succeeded. Do not claim visual understanding of a screenshot unless an available image-capable tool returned pixels for inspection. If ADB output is ambiguous, stop rather than guessing the device state.
