# Changelog

## Unreleased

## 0.1.51 - 2026-12-28

- Use local voice activity detection so background noise does not keep hands-free phrases open.
- Build Windows with CPU Whisper by default; CUDA remains an opt-in feature for compatible toolchains.
- Show configured model participants separately from MCP presence in Listen In, and return room status and messages as readable MCP content.
- Stream configured model replies in Listen In, show live drafts, and queue sentence-level speech while preserving mute and stop behavior.
- Relay transient model replies across enrolled Fleet peers with bounded stream frames and separate durable message cursors.

## 0.1.50 - 2026-12-28

- Use CUDA on Windows and Metal on macOS for local Whisper speech recognition, with automatic CPU fallback when an accelerator is unavailable.

## 0.1.49 - 2026-12-28

- Let users list and assign Listen In voices to exact participant identities by typed or hands-free command; apply changes to queued and future speech on the local computer.

## 0.1.48 - 2026-12-28

- Report Listen In participant reply counts per authenticated mesh node, so identical model or MCP labels on different nodes keep independent reply budgets.

## 0.1.47 - 2026-12-28

- Add separate per-room camera consent for Listen In. Configured local models may receive one latest still per public reply, and active MCP clients on the same computer may request one still through a loopback capability; remote Fleet camera delivery and CCTV-frame access remain unavailable.
- Add visible and hands-free stop controls for Listen In camera sharing, and report its local-only scope through MCP room status.

## 0.1.46 - 2026-12-28

- Add an explicit camera-to-action-model opt-in with hands-free and visible on/off controls; send one latest still per model request and keep Listen In, MCP, and CCTV feeds separate.

## 0.1.45 - 2026-12-27

- Route typed all-agent Listen In commands through the same bounded roundtable flow as hands-free speech, including topic, reply limit, and playback speed.
- Recognize the natural all-AIs, agents, and subagents discussion phrase as a configured-model roundtable request.
- Give each Listen In speaker a stable voice slot, using the configured default voice for the first identity and distinct ElevenLabs or installed system voices for later identities.
- Add an explicitly selected, one-node macOS webcam preview over the authenticated fleet connection, with local per-session approval, a visible source and recipient, ephemeral bounded frames, and UI or voice stop.
- Keep camera consent and stop speech local on a start-muted Mac; unrelated speech is not submitted as a task.
- Keep CCTV feed-health and local-wall behavior separate. This release does not stream CCTV feeds or send webcam frames to models or agents.
- Queue Listen In progress speech without interrupting an utterance already playing; coalesce stale updates per source and cancel queued speech on mute or stop.
- Change spoken playback speed hands-free to 1×, 1.5×, or 2× while Talk is listening.
- Open a temporary local room during Listen In so connected MCP agents can exchange bounded public messages that OpenDive displays and speaks.
- Allow one to six public replies per MCP participant in Listen In, two by default, and expose the remaining turns through MCP.
- Show heartbeat-backed MCP connections on the local desktop and capability-matched enrolled peers, separately from agents that have posted.
- Show live Listen In MCP roster changes in the panel and speak newly connected clients, separately identifying connection presence from participants who have actually posted.
- Direct each active MCP host to join a user-requested all-agent Listen In exchange immediately, using its host identity and distinct caller-declared labels for actual subagents.
- Start an explicitly requested agent debate by voice, and have connected clients challenge and revise public conclusions within the room's reply limit; speak replies with their identities at the selected speed.
- Start a six-reply agent debate at 2× with a single hands-free utterance, or choose another supported round count and playback speed.
- Print a Muse Code stdio configuration for a roundtable-only MCP server, leaving screen capture tools out of that client.
- Print a Claude Desktop configuration for the same roundtable-only MCP server.
- Keep spoken stop detection responsive with a short, single-pass Whisper check while preserving full-phrase transcription for user requests.
- Let the spoken “allow camera” approval remember only the exact authenticated controller; “allow camera once” remains available for a single preview.
- Bundle the local MCP server in the Windows portable and MSI packages, plus the macOS app package, so installed clients can join Listen In.

## 0.1.43 - 2026-12-27

- Show each enrolled desktop's operating system and supported goal-review, local CCTV-wall, and AgentBus health capabilities in Fleet status.
- Keep the previous status request and response available so 0.1.42 peers remain readable during a staged update.
- Report webcam capture as unsupported until a paired, consented camera session exists.

## 0.1.42 - 2026-12-27

- Run an approved remote CCTV wall request on the target desktop, and report a missing local hub before asking for approval.
- Keep the Windows hub's four feeds on its loopback-only viewer; this does not forward CCTV frames to other desktops or models.

## 0.1.41 - 2026-12-27

- Request CCTV wall opening on selected enrolled desktops or the full fleet, with separate local approval, per-node results, and no camera-frame forwarding.
- Document current mesh and CCTV boundaries against the public Skydive feature set.

## 0.1.40 - 2026-12-27

- Add managed desktop enrollment, authenticated fleet requests with local approval, independent stop controls, and CCTV status.
- Add local portable Windows and Apple silicon releases and update checks for this fork.
- Add signed terminal notice, retry and cancellation behavior to the ScreenRead protocol.
- Add `--print-config` to `opendive-mcp` for Claude Code, Codex and Cursor.
- Prevent agent-originated mode changes from escalating Dry-run to Drive.
- Add an opt-in tailnet bind policy requiring token authentication and peer verification.
- Keep CameraCapture separate from ScreenRead grants.
- Add an opt-in loopback local Whisper speech endpoint.
- Keep controller completion receipts replayable while paired and retain signed acknowledgements for recovery.
- Improve saved Chrome group-chip unpin recovery without changing bookmark data during a paused pairing step.

- Check enrolled desktop versions, AgentBus availability and CCTV desktop feed age from Settings or by voice.
- Request the same goal on several desktops with mutual TLS, Tailscale identity checks, local review, independent results and stop controls.
- Resolve the bundled Tailscale CLI on macOS, prevent duplicate Mac instances and check for platform-specific updates on this fork.

## 0.1.39 - 2026-12-26

- Cap Windows UI Automation control listing at 300 ms and bound pending work, keeping slow accessibility providers from adding 1.5 seconds to every turn.

## 0.1.38 - 2026-12-26

- Let Chrome companion inspections page through bookmark and folder inventories, and report when the offset cap prevents completeness.
- Propose conservative bookmark moves with source paths, destinations, item counts, and exclusions before any approved changes.

## 0.1.37 - 2026-12-26

- Explain when speech is captured but no words are recognized, and keep hands-free listening open.

## 0.1.36 - 2026-12-26

- Reject ordinary tab unpin requests unless the exact tab is currently pinned and ungrouped; keep saved-group chip unpinning on its separate visual flow.

## 0.1.35 - 2026-12-26

- Match Qwen vision's normalized 0–1000 coordinates so clicks land on the intended screen locations, including Fast 768px frames.

## 0.1.34 - 2026-12-26

- Reset a stale Chrome companion pairing from Settings and issue a fresh one-time code without restarting OpenDive.
- Keep Chrome companion, microphone, and language controls readable in narrow Settings windows.
- Route saved-group chip unpinning directly through its visible Chrome menu, even when the companion is not paired.

## 0.1.33 - 2026-12-26

- Add the OpenDive Chrome companion for filtered bookmark, folder, tab, and live tab-group inspection with exact state checks and verified readback.
- Move up to 50 bookmarks in one approved operation, with full preflight and explicit recovery guidance for partial changes.
- Pin or unpin up to 50 ordinary tabs in one approved operation; keep saved tab-group chips separate and unpin them through a verified Chrome UI action without deleting or changing group membership.
- Store the companion session in the Windows/macOS credential store (or a private local file on Linux), authenticate over loopback, and expose pairing and connection status in Settings.
- Keep browser inspection limited to requested results; do not read page content, close tabs, or delete bookmarks.

## 0.1.32 - 2026-12-26

- Clarify broad Chrome bookmark organization and group-pin behavior; v0.1.33 corrects saved-group chip unpinning without changing group membership.
- Use Chrome's bookmark manager shortcut on each desktop platform, ask before guessing an organization scheme, and require visible checks for every changed entry.
- Chrome browser state is still inferred from screenshots and UI Automation; direct extension-based state and readback are not included.

## 0.1.31 - 2026-12-26

- Improve Chrome bookmark moves and tab pin/group tasks with exact identity checks and fresh-screen verification; final state is still model-judged through screenshots.
- Prewarm the selected installed local Ollama model off the UI thread, without sending a prompt, to reduce cold-start delay.
- Add opt-in OpenAI Realtime microphone input after local phrase detection, with local Whisper as the default and a 30-second audio cap.
- Complete mesh pairing only after the companion signs the controller's exact capability grant; remote control and camera runtime are not included yet.

## 0.1.30 - 2026-12-26

- Require visible verification before claiming desktop changes succeeded, and clarify Chrome bookmark, pinned-tab, and tab-group handling.

## 0.1.29 - 2026-12-26

- Distinguish a disconnected or idle microphone endpoint from a microphone that is sending silence, with hands-free guidance that does not mislabel an already-open stream as a permissions failure.

## 0.1.28 - 2026-12-26

- Apply the selected Fast 768px screen mode to local Ollama turns, including the user's saved Qwen setup.

## 0.1.27 - 2026-12-26

- Stream local Ollama answers into the panel as they arrive and stop on the first complete action. Limit each local turn to 64 output tokens so small local models do not spend minutes writing a single answer.
- Keep local Ollama models loaded for ten minutes between turns, and give hands-free users faster, clearer feedback when the microphone receives no input.

## 0.1.26 - 2026-12-26

- Diagnose quiet microphone streams with the selected device, input format, and aggregate callback/sample counts. Audio samples are not written to the log.

## 0.1.25 - 2026-12-26

- Open the latest local OpenDive note by voice and append dictated text directly, without sending its existing contents to a model.

## 0.1.24 - 2026-12-26

- Add a saved Fast screen detail option for OpenAI-compatible model servers, using 768px frames and low image detail to reduce vision latency. Detailed 1280px frames stay the default for clearer small text.

## 0.1.23 - 2026-12-26

- Drop one `.txt`, `.md`, or `.markdown` note onto the command box to open it in its default app and stage a follow-up task. Note contents are not imported or uploaded, and the task is not submitted automatically.

## 0.1.18 - 2026-12-26

- Capture a new note by voice or text without a screenshot or a desktop model call. Drive opens the saved text file directly. Dry-run previews it without writing to disk.

## 0.1.17 - 2026-12-26

- Say “stop” or “cancel” to interrupt a task, including during startup or an approval prompt. During speech playback, only local Whisper can recognize a stop. Other overlapping speech is discarded.
- Let the desktop agent stop waiting for a stalled HTTP chat stream before the next token arrives.
- Bound mesh JSON messages before allocating their bodies or sending bytes. Remote desktop pairing is still in development.

## 0.1.16 - 2026-12-26

- Prevents a second Windows desktop instance from opening another microphone session for the same user.
- Answers standalone spoken microphone checks such as “Can you hear me?” without sending a screenshot or waiting for the desktop model.
- Explains empty HTTP 502, 503 and 504 responses as service availability errors and suggests checking the model behind the gateway.

## 0.1.15 - 2026-12-26

- Resolves the current Windows default microphone and speaker to concrete endpoints before opening CPAL streams, avoiding fragile default-device activation after Bluetooth or other audio endpoint changes.

## 0.1.14 - 2026-12-26

- Shows read-only health for the local AgentBus gateway in Settings, without claiming or submitting tasks.
- Makes **M** mute only while the OpenDive panel is focused and no text field is active; retains **Backslash** as the global fallback.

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
