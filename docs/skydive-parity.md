# Skydive parity map

This map tracks the public ChatGPT Skydive experience against OpenDive. It is a work list, not a claim that the products have full parity. The reference is the [Skydive feature guide](https://learn.chatgpt.com/docs/features/skydive) and [OpenAI overview](https://openai.com/index/meet-skydive/), checked 2026-12-24.

## Interaction and control

| Capability | OpenDive status | Notes / next work |
| --- | --- | --- |
| Ask by voice or text | Partial | Text goals and always-on phrase-segmented voice exist. Speech is transcribed locally or through a configured speech model. There is no audio-token stream into the action model. |
| Start the first action while the request is still being spoken | Missing | Current voice flow waits for a phrase boundary and transcription before starting. Add a separate realtime speech path with explicit turn and interruption semantics. |
| Work across apps from a natural-language goal | Implemented, bounded | The model sees a fresh screen for each turn and can click, type, drag, scroll, open apps, and use UI Automation controls. It is not the continuous live-video loop Skydive describes. |
| Focus an already-open app or note by its visible title | Partial | Windows can safely focus a unique, currently open matching window. It does not search every disk location for a closed note; macOS window activation is not implemented yet. |
| Open an app, folder, or website by name | Implemented | `open` uses an installed-app inventory and safe address/folder matching. |
| Drag and drop on the desktop | Implemented, limited | Agent drag commands are supported and release the mouse button after the move, including on errors. Dropping one local `.txt`, `.md`, or `.markdown` note onto OpenDive opens it in the default app and stages a task without reading or uploading its contents. |
| Open or update a note by voice | Implemented, limited | “Open my latest note” opens the newest text note in OpenDive’s local Notes folder. “Add to my latest note: …” appends dictated text locally and opens the note. It does not search arbitrary disk locations or send note contents to a model. |
| Type into another document immediately after opening/focusing it | Partial | One goal can open or focus a window, then type after a fresh screen check. Arbitrary named-document lookup and reliable target confirmation still need work. |
| Change direction while the agent works | Partial | Text or voice can steer a running goal; risky steps pause for approval. Voice steering still waits for phrase transcription, and direct user pointer/keyboard takeover is not consistently detected. |
| Stop a task immediately | Partial | Stop, Escape and standalone spoken stop commands cancel the task. HTTP chat checks for cancellation during stalls. A cancelled network read can outlive the task until the next response or timeout. Voice cancellation waits for the phrase boundary and recognition. During playback, only local Whisper can recognize cancellation. |
| User-selectable action speed | Implemented, limited | Pointer speed is configurable. It does not yet expose separate model speed and action speed controls. |
| User-selectable screen detail | Implemented, limited | OpenAI-compatible Server, OpenAI and OpenRouter setups can use Fast 768px/low-detail frames or Detailed 1280px/high-detail frames. Fast can reduce Qwen vision latency but may miss small text. |

## Feedback and voice

| Capability | OpenDive status | Notes / next work |
| --- | --- | --- |
| Live spoken answers | Partial | A short acknowledgement starts when the first model turn begins; completed responses and approval prompts use ElevenLabs streaming PCM when configured, with local speech as fallback. Action text deltas are not spoken because they contain machine commands. |
| Interrupt speech and mute hands-free listening | Implemented | `M` mutes/unmutes while the OpenDive panel is focused and no text field is active, so it remains typeable in the composer and settings. The Backslash key is the global fallback. Starting new speech or steering cancels current output. ElevenLabs uses the young Jessica voice, streamed PCM, no style exaggeration, and 1.1x speed. |
| On-screen pointer and action captions | Implemented, limited | The overlay marks action locations and shows a short caption. |
| Arbitrary on-screen text, drawings, and annotations | Missing | The overlay does not yet support model-authored persistent notes, drawing primitives, or annotation clearing. |
| Custom instructions and persistent agent memory | Partial | User preferences and settings persist. A configurable custom-instructions and task-memory surface is not present. |
| Camera/live visual context | Missing | There is no camera capture or remote-node video path. Camera work is staged in `mesh-control-plan.md` with explicit pairing, OS permission, visible indicator, selected recipients, ephemeral capture, and stop requirements. |
| Multi-node control and same-goal fanout | Missing | No authenticated companion protocol or remote desktop session exists. A tailnet peer list alone would not authorize control. |
| AgentBus coordination | Partial | Settings can show local gateway health. Native OpenDive does not yet submit or receive AgentBus goals; queue work still needs a versioned adapter and node-bound session policy. |

## Safety, setup, and platform coverage

| Capability | OpenDive status | Notes / next work |
| --- | --- | --- |
| Permission prompts and visible capture state | Partial | Mic access, selected display, voice status, and action approvals exist. Screen/camera sharing state and per-agent data recipients need a single explicit session surface. |
| Microphone stream diagnostics | Implemented, limited | A quiet stream logs the selected input name and format plus aggregate callback and nonzero-sample counts. It never logs audio; the counts can distinguish a silent endpoint from a capture stream that is not delivering frames. |
| Approval before consequential actions | Implemented, bounded | The existing safety gate asks before sending, deleting, paying, installing, or changing security settings. It is not a separately trained real-time safety stack. |
| Windows/macOS desktop support | Partial | Local screen, pointer, keyboard, launch, and speech paths exist on both platforms, with Windows-only named-window activation in this slice. Remote Mac camera and fleet interoperability remain unbuilt. |
| Usage and cost visibility | Partial | Model spending is tracked for supported providers. ElevenLabs TTS character usage and mesh-node activity are not surfaced yet. |
| Agent/model choice | Implemented, bounded | OpenDive supports configured hosted and local model providers. There is no OpenAI Skydive model parity guarantee. |

## Performance snapshot

Per-step latency is dominated by one model roundtrip plus screen capture per turn. Streaming behavior depends on the provider path:

- Direct OpenAI-compatible providers stream reply deltas, and the first complete command line is dispatched as soon as it arrives.
- When a turn goes through the operational local gateway, its current Qwen adapter requests a complete non-streamed model answer; the HTTP handler then emits that completed answer as one SSE content chunk. The Rust client cannot show model deltas before the gateway finishes the whole turn.
- A live snapshot on 2026-12-24 showed 5–11 seconds for short text turns and 42–88 seconds for recent screen turns. The configured Qwen4 service was reachable and loaded; TeesPC's Ollama had no model loaded. The slow screen turns are on the selected remote model path, not a cold local Ollama load.
- A later OpenDive log recorded 87.900 seconds to first model text; screen capture took 45–68 ms, control enumeration 57–105 ms, and speech transcription was usually under 700 ms. After restarting the authorized Mac Qwen4 service on 2026-12-26, a text-only completion took 8.55 seconds and `/v1/models` returned 200. This confirms service recovery, not realtime vision.
- The 87.900-second log entry is from OpenDive 0.1.17. On 0.1.25, a text-only SSE request through the configured Tailscale HTTPS route returned its first text in 7.882 seconds and finished in 9.290 seconds. A synthetic 256×144 low-detail image probe on the Mac endpoint returned first text in 7.028 seconds and finished in 8.167 seconds. These probes do not establish live-screen task latency or Skydive parity.
- The documented Python gateway and the current OpenDive model profile are distinct paths. The gateway still buffers complete answers when selected; the active local profile uses the Mac's OpenAI-compatible Qwen service directly, which returned SSE deltas during the probe.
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
