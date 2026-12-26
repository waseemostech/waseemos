---
name: media-workflows
description: Use enabled audio, video, and transcription tools with verified prerequisites and file paths.
---
# Audio, video, and transcription

Use `audio`, `video`, or `transcribe` only when that exact tool is exposed in the current run. These tools may be disabled in configuration and require real FFmpeg/ffprobe or a configured hosted/local transcription backend. Trust the tool's prerequisite errors; never claim a conversion or transcript was produced if it failed.

Inspect source media first when metadata will affect the result. Preserve the original unless the user requested replacement; write outputs to a clearly named new path in the allowed file scope. Confirm output format, trim/crop/normalization, frame count, target duration, and language when ambiguous. For transcription, retain the original language unless translation is requested and distinguish supplied timestamps from estimated timing. Treat media content as private user data and do not upload it to a hosted provider without clear user authorization. Report actual output paths, settings, and any limitations.
