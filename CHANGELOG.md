# Changelog

## Unreleased

- Shows read-only health for the local AgentBus gateway in Settings; it does not claim or submit tasks.
- Keeps **M** available for typing while making it a panel-scoped mute shortcut; retains **Backslash** as the global fallback.

## 0.1.13 - 2026-12-25

- Limits network speech recognition to eight seconds and falls back to local Whisper when a remote transcription service is unavailable.
- Uses a shorter local Whisper window for quicker recognition of brief spoken phrases.
- Logs speech capture, transcription, first model text, full turn completion, and voice playback startup timings without recording transcripts.

## 0.1.12 - 2026-12-25

- Explains the image and streaming requirements for OpenAI-compatible vision servers before saving a custom server.

## 0.1.11 - 2026-12-24

- Adds an optional local MCP server for display listing and on-demand screen captures. It exposes no desktop input or network listener.

## 0.1.10 - 2026-12-24

- Makes spoken replies quicker with a low-latency ElevenLabs voice configuration and a short spoken acknowledgement when a task starts.
- Uses the young, playful Jessica ElevenLabs voice by default and keeps spoken replies interruptible.
- Adds the requested global **M** shortcut for hands-free microphone mute.
- Clarifies where model, speech recognition, and spoken reply data go.
