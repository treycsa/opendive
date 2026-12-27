# Repository integration map

OpenDive uses these repositories as capability references and integrates only the pieces that fit its Rust desktop boundary, licensing, and safety model. It does not vendor or merge any repository wholesale.

## Operational gateway boundary

The local Python gateway is currently an operational companion outside this repository. Its live source tree also imports user-specific bus and financial modules, so copying the full package into this public fork would cross the OpenDive scope and expose unrelated integration code. Keep its runtime state and credentials out of source control. Before changing gateway streaming, extract the OpenDive-only provider and orchestration interface into versioned source, preserve the existing complete-response validation and approval path, and keep exactly one live gateway process during deployment. The gateway currently emits one completed SSE chunk after the job finishes; the measured latency gap is tracked in `skydive-parity.md`.

## `llm.asm`

[llm.asm](https://github.com/treycsa/llm.asm) describes a low-level inference appliance with an OpenAI-style HTTP/SSE API. OpenDive's existing **Server** provider already speaks OpenAI-compatible chat completions and streams reply deltas, but every vision turn includes the current screen as an `image_url` JPEG. The appliance documentation does not establish that its chat endpoint accepts that image shape or returns the SSE form OpenDive expects.

OpenDive requires HTTPS for a server on another computer; the documented appliance endpoint is plaintext HTTP. A TLS proxy could address transport protection, but it would not prove vision compatibility. The repository also describes a 30-series/Ampere target and a flagship model configuration larger than the tower's 16 GB of VRAM. There is no supported, verified model preset for this machine today.

The repository's [custom MIT + NO CLAUDE license](https://github.com/treycsa/llm.asm/blob/main/LICENSE) has use restrictions and file provenance rules. OpenDive will not copy or derive code from it. The integration path is to validate a compatible HTTPS server through the existing generic provider first; add an appliance-specific setup only after its image and SSE behavior is proven on supported hardware.

## `freefall`

[freefall](https://github.com/treycsa/freefall) is an MIT-licensed Python and Swift voice-and-screen agent. Its useful product references are provisional speech while a person is talking, fast action after an utterance, and local MCP access. Its live multimodal path is described as experimental, and its app architecture does not fit OpenDive's native Rust/GPUI boundary.

OpenDive already streams model replies and begins handling each complete command line as it arrives. It still uses phrase-boundary transcription for speech input, so provisional transcript text must remain a draft until a streaming speech provider marks the turn final. Repeatedly transcribing overlapping audio chunks would add cost and latency and could revise words already acted on. The first voice integration should therefore add an incremental speech interface and preserve OpenDive's existing batch Whisper path as its fallback. No Freefall implementation code is copied.

## `openSkydive`

[openSkydive](https://github.com/treycsa/openSkydive) includes an Apache-2.0 license and combines a Tauri/TypeScript UI, Rust core, Python bridge, and openJiuwen agent. Its local MCP and task-status patterns are useful references, but its current repository does not provide the paired Tailscale desktop companion or webcam path OpenDive needs. Its [contributor instructions](https://github.com/treycsa/openSkydive/blob/main/CONTRIBUTING.md) require preserving safety boundaries and license notices if code is reused; verify the license scope of any specific files before copying them.

Implemented from this reference: the MCP binary (`opendive-mcp`) now accepts `--print-config`, printing the Claude Code, Codex, and Cursor client entries for its own binary path and exiting without starting the server or touching the desktop, and `opendive-core` carries the mode-escalation guard — an agent-originated change cannot escalate the non-acting mode (dry-run) into the acting mode (drive); only the local user can (`authorize_mode_change` / `Session::set_mode_as`). Both follow the behavior documented in openSkydive's `docs/mcp.md`; no openSkydive code was copied — these are OpenDive's own implementations of the documented patterns. Pattern attribution: ThinkFlowLab/openSkydive, Apache-2.0.

OpenDive's first MCP slice is a local stdio server with read-only display listing and screen capture. Later action tools must call the existing goal and approval path; they must not expose raw pointer or keyboard input. Multi-node control remains a separate authenticated companion protocol: pair each node explicitly, scope every task and approval to that node, and stop one node without replaying its command elsewhere. Camera capture will be a separately enabled node capability with a visible indicator, selected recipients, and no recording by default.

## Implementation order

1. Add local read-only MCP discovery, display listing, and bounded screen capture.
2. Add a streaming speech provider interface; show provisional words without routing them until the final turn boundary.
3. [Managed fleet invitations](fleet.md) now support independent requests with local review and per-node stop. Connecting the separate ScreenRead pairing protocol to native screen sharing remains open.
4. Add visible, permission-gated camera sharing on a paired node.
5. Validate OpenAI-compatible external server vision and streaming before adding any `llm.asm`-specific configuration.

Each slice keeps OpenDive's local Rust implementation and is reviewed independently. GitHub Actions remain disabled; verification uses local Rust builds.
