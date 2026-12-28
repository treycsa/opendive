# Mesh control plan

## Current state

[Managed fleet enrollment](fleet.md) supports Windows and macOS desktop invitations and health checks. Fleet status reports each peer's platform and currently supported goal-review, local CCTV-wall, AgentBus-health, and macOS camera-preview capabilities. The native listener accepts requests only on the enrolled Tailscale address, verifies the actual peer with Tailscale and requires a pinned TLS client certificate. The controller also verifies its target. Each desktop approves its own goal, controls its own input and keeps its own screen and model output. Discovery alone grants no access. The CCTV wall remains a local desktop viewer; CCTV shares bounded feed health only. A separate 0.1.44 camera preview can send a selected macOS webcam to one Windows controller after local approval.

The CCTV hub's local page uses a bearer-authenticated WebSocket for both JPEG frames and control input. The browser selects feeds client-side; the socket has no read-only per-feed capability. OpenDive does not reuse that bearer token or ingest hub frames. CCTV preview over the mesh needs a hub-side read-only capability bound to a selected feed before it can safely join the managed camera transport.

### Separate ScreenRead foundation

The opendive-mesh library implements protocol 1.2 with two local consents, role-bound proofs, a controller grant, companion acknowledgement and signed completion. The controller accepts a first acknowledgement through the offer deadline plus ten minutes. The companion uses a local review deadline. No monotonic timestamps cross machines. After signing, a companion can retry the exact acknowledgement or request cancellation. A cancellation pending confirmation blocks use even if delayed acceptance arrives. Only a verified controller result for the same grant and acknowledgement closes recovery. Cancellation after commit revokes that enrollment. Unknown state and transport errors cannot establish expiry. Recovery is in memory and does not survive restart.

This library also bounds JSON framing and remote JPEG dimensions and sizes. The ScreenRead transport is separate from managed fleet invitations. It is not connected to a live screen sharing UI. No managed desktop invitation grants remote input or screen access to the requesting machine.

## Target behavior

- Discover interactive desktop peers on the tailnet and show their name, OS, OpenDive companion version, capabilities, and connection state.
- Pair each peer with an explicit action on that peer. Tailnet membership or a DNS name alone is not authorization.
- Run one submitted goal as an independent session on each selected node. Keep screenshots, coordinates, history, approvals, and errors scoped to that node.
- Show per-node progress and allow stopping one node or all selected nodes. A stopped, offline, or failed node must not silently retry a command against another node.
- Keep risk approval local to the affected node and visible in the controller. No remote input before pairing and selection.

## Suggested implementation slices

1. **Node identity and pairing:** connect the signed transcript types to a real bounded transport and a companion-side consent screen. Obtain the accepted socket's peer address, resolve that exact address with local `tailscale whois`, and require its machine ID to match the selected candidate and the transcript. Require the companion owner to enter the one-time code and approve the exact capability set before signing; require the controller owner to approve locally. Add a final acknowledgement signed over the controller's exact grant before either side calls the node mutually paired. Bound frames before deserialization, set connection/read/write timeouts, and rate-limit unauthenticated signature failures per socket and offer. Persist the allowlist and private identity only through OS-protected storage. Authenticate the companion identity on every connection; do not trust tailnet reachability by itself. Never expose an unauthenticated control listener.
2. **One-node remote session:** add a companion process that owns screen capture and input on its host. Route existing typed screen/input operations through a node-bound session. Bind every screenshot and command to the same node ID, and reject stale or cross-node coordinates.
3. **Multi-node goal runs:** fan out one goal into independent sessions, each with its own screenshot/model turn/approval state. Aggregate status in the UI, with per-node and stop-all controls. Do not share command output or approval between nodes.
4. **Fleet usability:** refresh peer online state, surface version/capability mismatch, support safe reconnect, and add local diagnostics. Keep bulk changes opt-in and preview the target list before execution.

## First acceptance slice

Pair two explicitly selected desktop peers; list them as online/offline; run one goal on each as separate sessions; show per-peer progress and approvals; stop one or all; prove that a failure or timeout never replays that node's last command on another peer. Existing local-only use must continue to work without a companion.

## Live camera and agent routing

- **0.1.44 preview slice:** `open camera preview on <one enrolled macOS node>` opens an ephemeral preview on the Windows controller after the source owner approves that session locally. The spoken “allow camera” command remembers the exact authenticated Tailnet controller; “allow camera once” grants one preview. The source-side “Always allow this controller” button remains available. Saved approval is local to that source, can be cleared by voice or Settings, and never waives macOS camera permission. The source and recipient are shown; a start-muted source temporarily listens on-device only for camera approval and stop commands. Frames are bounded to 640×480 and 512 KiB, kept in memory, and stop on the UI, voice command, disconnect, or the 15-minute session limit. Stop cancels the permission wait and closes the encrypted transport; if AVFoundation blocks inside a frame read, device teardown waits for that call to return. Preview transport delivers frames only to its controller and does not expose CCTV hub frames.
- **Camera-to-action-model opt-in:** while a preview is active, the controller can say “share camera with the current model” or use the visible **Share with model** control. This sends at most the latest still on each computer-action model request. Sharing defaults off, can be stopped without ending the preview, and clears when the preview ends. The selected provider may be remote. Listen In participants and MCP clients do not receive the frame; sharing it with those recipients needs a separate per-session protocol and consent flow.
- Treat each webcam as a separate node capability. Tailnet reachability does not grant access. Pair the companion, request the operating-system camera permission on that node, and require a visible per-session camera start before capture.
- Keep frames ephemeral and show the source, recipient, and model-sharing state. Do not retain footage by default. Each named model or agent recipient needs its own consent and an immediate stop control.
- Keep raw frames on the paired node or controller unless the user explicitly enables a named provider or agent recipient. “All agents” must expand to a visible recipient list before any video is forwarded. Never give agents an ambient, unbounded camera stream outside the active session.
- Build general-purpose scene and action assistance around user-directed presence, posture or movement cues, gestures, and relevant objects. Do not infer identity, health, emotion, or disability from camera footage.
- Scope frames, derived observations, actions, history, and approvals to the source node and session. Camera availability must not be required for microphone use or desktop control.

Full camera acceptance requires a paired Windows controller and macOS camera node, macOS camera permission, a visible camera indicator on the Mac, explicit recipient selection, end-to-end session authentication, no recording at rest by default, and a verified stop that ends capture and forwarding. Auto-approval is only for a controller identity the source owner explicitly saved. The 0.1.44 software path is implemented, but real-device camera permission and stop acceptance still need to be exercised. Broad “agentic” analysis must stay within the configured purpose and recipients.

## Local development and release

Use local Rust checks and builds for each slice. Keep GitHub Actions disabled. Publish a release only after the companion and controller versions interoperate and the paired-node path has been exercised on real Windows and macOS desktop nodes.
