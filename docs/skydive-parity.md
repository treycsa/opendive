# Skydive parity map

This map tracks the public ChatGPT Skydive experience against OpenDive. It is a work list, not a claim that the products have full parity. The reference is the [Skydive feature guide](https://learn.chatgpt.com/docs/features/skydive) and [OpenAI overview](https://openai.com/index/meet-skydive/), checked 2026-12-27.

## Interaction and control

| Capability | OpenDive status | Notes / next work |
| --- | --- | --- |
| Ask by voice or text | Partial | Text goals and always-on phrase-segmented voice exist. When remote microphone use is explicitly enabled and OpenAI Realtime is selected, the finalized phrase is forwarded as bounded 24 kHz PCM chunks to the first action-model turn; other paths transcribe locally or through a configured speech model. The audio upload begins after local voice activity detection finalizes the phrase. |
| Start the first action while the request is still being spoken | Missing | The current Realtime voice slice still waits for a local phrase boundary before uploading audio and starting the action. Concurrent microphone uplink and full-duplex interruption remain future work. |
| Work across apps from a natural-language goal | Implemented, bounded | The model sees a fresh screen for each turn and can click, type, drag, scroll, open apps, and use UI Automation controls. It is not the continuous live-video loop Skydive describes. |
| Focus an already-open app or note by its visible title | Partial | Windows can safely focus a unique, currently open matching window. It does not search every disk location for a closed note; macOS window activation is not implemented yet. |
| Open an app, folder, or website by name | Implemented | `open` uses an installed-app inventory and safe address/folder matching. |
| Organize Chrome bookmarks, pinned tabs, and tab groups | Partial | A paired local Chrome companion provides exact bookmark/folder/tab/live-group inspection and verified bookmark moves, folder changes, tab pin changes, and live group membership. Bookmark moves and ordinary tab-pin changes support batches of up to 50. Saved group chips on the bookmarks bar still require visible Chrome UI because the extension API does not expose their pin state. Pairing is profile-specific; OpenDive Settings can reset a stale pairing and issue a fresh code. |
| Drag and drop on the desktop | Implemented, limited | Agent drag commands are supported and release the mouse button after the move, including on errors. Dropping one local `.txt`, `.md`, or `.markdown` note onto OpenDive opens it in the default app and stages a task without reading or uploading its contents. |
| Open or update a note by voice | Implemented, limited | “Open my latest note” opens the newest text note in OpenDive’s local Notes folder. “Add to my latest note: …” appends dictated text locally and opens the note. It does not search arbitrary disk locations or send note contents to a model. |
| Type into another document immediately after opening/focusing it | Partial | One goal can open or focus a window, then type after a fresh screen check. Arbitrary named-document lookup and reliable target confirmation still need work. |
| Change direction while the agent works | Partial | Text or voice can steer a running goal; risky steps pause for approval. Voice steering still waits for phrase transcription, and direct user pointer/keyboard takeover is not consistently detected. |
| Stop a task immediately | Partial | Stop, Escape and standalone spoken stop commands cancel the task. HTTP chat checks for cancellation during stalls. A cancelled network read can outlive the task until the next response or timeout. Voice cancellation waits for the phrase boundary and recognition. During playback, only local Whisper can recognize cancellation. |
| User-selectable action speed | Implemented, limited | Pointer speed is configurable. It does not yet expose separate model speed and action speed controls. |
| User-selectable screen detail | Implemented, limited | Ollama, OpenAI-compatible Server, OpenAI and OpenRouter setups can use Fast 768px frames or Detailed 1280px frames. Fast can reduce Qwen vision latency but may miss small text. |

## Feedback and voice

| Capability | OpenDive status | Notes / next work |
| --- | --- | --- |
| Live spoken answers | Partial | A short acknowledgement starts when the first model turn begins; completed responses and approval prompts use ElevenLabs streaming PCM when configured, with local speech as fallback. Action text deltas are not spoken because they contain machine commands. Spoken feedback can run at 1x, 1.5x, or 2x. |
| Listen in to active agents | Partial | Listen In opens a temporary room for connected MCP clients and relays bounded public messages through authenticated Fleet TLS to same-version enrolled OpenDive nodes. The panel shows and speaks replies by identity. `roundtable.status` separates observed speakers from heartbeat-backed MCP stdio connections on the local node and nodes advertising a separate roster capability. The roster does not prove an AI is responding. Fleet node identity is authenticated; MCP client names are self-reported and optional subagent labels caller-claimed. Users can set one to six replies per participant, with two by default; the room enforces the cap and 24-message maximum. `M` mutes audio, and global speech speed supports 2×. Direct Muse desktop sessions, participant selection, and per-agent voices remain future work. The room never exposes hidden reasoning or launches unattended loops. |
| Interrupt speech and mute hands-free listening | Implemented | `M` mutes/unmutes while the OpenDive panel is focused and no text field is active, so it remains typeable in the composer and settings. While Listen In is active, `M` mutes its spoken updates; the mic button still toggles microphone input. The Backslash key is the global microphone-mute fallback. Starting new speech or steering cancels current output. ElevenLabs uses the young Jessica voice and streamed PCM; its API speed limit is supplemented by local resampling for the 2x option. |
| On-screen pointer and action captions | Implemented, limited | The overlay marks action locations and shows a short caption. |
| Arbitrary on-screen text, drawings, and annotations | Missing | The overlay does not yet support model-authored persistent notes, drawing primitives, or annotation clearing. |
| Custom instructions and persistent agent memory | Partial | User preferences and settings persist. A configurable custom-instructions and task-memory surface is not present. |
| Camera/live visual context | Partial | 0.1.44 adds a one-node macOS webcam preview on a Windows controller with target-local approval, a visible source and recipient, bounded in-memory frames, and UI or voice stop. A source can remember an exact authenticated controller with the “Always allow this controller” button or “always allow camera” voice command and revoke saved approvals in Settings or by voice; macOS camera permission remains separate. The preview still needs real-device acceptance; frames do not reach models or agents. OpenDive's CCTV integration remains feed-health plus a local wall. The hub page uses a bearer-authenticated WebSocket for both JPEG frames and control input, with no read-only per-feed capability; OpenDive does not consume or forward those frames. See `mesh-control-plan.md`. |
| Multi-node control and same-goal fanout | Implemented, bounded | Enrolled desktops exchange version, AgentBus availability, and feed health over mutually authenticated TLS. A goal can reach multiple enrolled desktops with local review, independent execution and individual or group stop. CCTV viewer requests use the same transport and target-side review. The separate ScreenRead protocol is still a library. |
| AgentBus coordination | Partial | Settings can show local gateway health. Native OpenDive does not yet submit or receive AgentBus goals or conversation messages; queue and transcript work still needs a versioned adapter and node-bound session policy. |

## Safety, setup, and platform coverage

| Capability | OpenDive status | Notes / next work |
| --- | --- | --- |
| Permission prompts and visible capture state | Partial | Mic access, selected display, voice status, and action approvals exist. The camera preview names its source and controller recipient and can be stopped from either endpoint; model and agent recipients are not implemented. |
| Microphone stream diagnostics | Implemented, limited | A quiet stream logs the selected input name and format plus aggregate callback and nonzero-sample counts. It never logs audio; the counts can distinguish a silent endpoint from a capture stream that is not delivering frames. |
| Approval before consequential actions | Implemented, bounded | The existing safety gate asks before sending, deleting, paying, installing, or changing security settings. It is not a separately trained real-time safety stack. |
| Windows/macOS desktop support | Partial | Local screen, pointer, keyboard, launch, and speech paths exist on both platforms, with Windows-only named-window activation in this slice. See [fleet enrollment](fleet.md) for cross-platform requests. Camera capture is macOS-only in 0.1.44; Windows camera capture and remote CCTV frames remain absent. |
| Usage and cost visibility | Partial | Model spending is tracked for supported providers. Fleet requests show per-node progress. ElevenLabs character usage is not surfaced yet. |
| Agent/model choice | Implemented, bounded | OpenDive supports configured hosted and local model providers. There is no OpenAI Skydive model parity guarantee. |

## Performance snapshot

Per-step latency is dominated by one model roundtrip plus screen capture per turn. Streaming behavior depends on the provider path:

- Direct OpenAI-compatible providers and local Ollama stream reply deltas, and the first complete command line is dispatched as soon as it arrives. Local Ollama turns are capped at 64 output tokens.
- Local Ollama now receives the selected Fast 768px frame too; previously its settings value did not reach the model.
- Qwen vision models from Ollama return 0–1000 coordinates even when asked for pixels. OpenDive now asks for that normalized grid so the existing frame-to-screen mapping lands on the intended target; other Ollama vision models keep pixel coordinates.
- A synthetic local Qwen3.5:9b screen-command probe with Fast 768px took 7.149 seconds to first text and 7.258 seconds total. This measures a single screen turn, not voice endpointing or audio playback.
- When a turn goes through the operational local gateway, its current Qwen adapter requests a complete non-streamed model answer; the HTTP handler then emits that completed answer as one SSE content chunk. The Rust client cannot show model deltas before the gateway finishes the whole turn.
- A live snapshot on 2026-12-24 showed 5–11 seconds for short text turns and 42–88 seconds for recent screen turns. The 87.900-second log entry is from OpenDive 0.1.17; screen capture took 45–68 ms, control enumeration 57–105 ms, and speech transcription was usually under 700 ms. Model inference dominated those runs.
- The 2026-12-27 0.1.40 fleet check covered TEESPC and three Macs. Authenticated status requests took 187–812 ms. This measures mesh health only; it does not measure model inference, screen tasks, voice turn-taking, or CCTV image delivery.
- On 2026-12-26, the configured Mac Qwen4 endpoint returned empty 502 responses because its registered launchd job had exited. Restarting only that job briefly restored `/v1/models`; the job exited again and the endpoint returned another empty 502 on the next check. A short text-only request during the recovered interval took 16.543 seconds. That confirms intermittent service recovery, not realtime vision.
- The Windows tower's already-running Ollama advertises `qwen3.5:4b` with vision. A local streamed short-command probe delivered first text in 5.467 seconds and finished in 5.487 seconds. This is a synthetic text-only check, not an end-to-end screen task measurement.
- Cold local Ollama vision probes with a synthetic 1×1 image returned the first `qwen3.5:4b` delta in 12.420 seconds and the first `qwen3.5:9b` delta in 17.560 seconds. The requests finished immediately after the short `OK` reply. They show 4B is the faster installed vision choice, but do not establish live-screen task latency. OpenDive now keeps its selected local model loaded for ten minutes between turns to avoid repeated cold starts.
- A 52.935-second first-text log event is inside the model request path; current timings do not separate image preparation, network/server wait, inference, and stream delivery. The 50 ms cancellation polling and SSE buffering cannot explain it. Fast screen mode was already selected for the configured Qwen4 profile.
- The 87.900-second log entry is from OpenDive 0.1.17. On 0.1.25, a text-only SSE request through the configured Tailscale HTTPS route returned its first text in 7.882 seconds and finished in 9.290 seconds. A synthetic 256×144 low-detail image probe on the Mac endpoint returned first text in 7.028 seconds and finished in 8.167 seconds. These probes do not establish live-screen task latency or Skydive parity.
- The documented Python gateway and the current OpenDive model profile are distinct paths. The gateway still buffers complete answers when selected; direct Qwen4 and local Ollama have separate provider paths.
- A synthetic screen probe took 30.801 seconds to first text and 37.452 seconds total at 1280×720 with low image detail. Fast mode's 768×432 low-detail probe took 19.345 seconds to first text and 26.919 seconds total. It improves this sample, but does not meet realtime; 512×288 reached 11.617 seconds to first text with visibly less reliable UI targeting. Keep 1280px Detailed as the compatibility default and let the user select Fast.
- The operational gateway source is outside this repository's Git worktree. Version its source in the OpenDive PR flow before changing this route. The streaming implementation needs a request/job-scoped bounded event queue between the worker and HTTP handler, upstream SSE parsing, cancellation on disconnect, and one fully assembled validated response as the only input to command parsing and approval.
- `look`/`peek` take one monitor enumeration per frame (`Screen::capture_display`) rather than listing displays twice for every picture.
- Screen-change checks while streaming stay capped at twice a second and only interrupt on a broad change.
- Words already waiting before an ask no longer discard the in-flight request; they are carried to the command loop and next turn.

Next candidates after true gateway streaming: prelist UI-automation controls in parallel with the model request, capture the next picture off the UI thread, and shorten the fixed post-turn settle with desktop-change events.

## Release gates for the current slice

- Build OpenDive locally without GitHub Actions.
- Verify the configured ElevenLabs voice streams to the selected output, falls back when unavailable, and stops on mute/steer/close.
- Verify a unique already-open note window can be focused on Windows and an ambiguous title does not activate any window.
- Keep the mic input, screen preview, note title matching, and provider routing visible and scoped to the active local session.
- Do not mark full Skydive parity until realtime speech turn-taking, user takeover, annotation output, and authenticated mesh-node control have separate acceptance evidence.
