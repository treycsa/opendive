# Mesh control plan

## Current state

OpenDive 0.1.13 controls only the computer where it is running. `native/src/system.rs` creates one local `SystemScreen` and `MainInput`; `crates/core/src/desktop.rs` exposes local screen and input traits. The `Node` type in `native/src/ui/panel_view.rs` draws timeline markers and does not represent a computer. Settings now shows candidate-only Windows, macOS, and Linux peers from local `tailscale status --json`; it does not establish OpenDive identity or authorize remote control.

The `opendive-mesh` crate provides validated candidate metadata, identity fingerprints, versioned request IDs, expiring one-time pairing offers, attempt limits, and explicit local capability grants. Pairing state is in memory only. The Settings list is discovery only: candidates are labeled “Not paired,” and there are no remote controls. The crate does not authenticate a transport, persist identities, run a companion, or route desktop actions. Approval through these types alone must never be treated as proof that a remote connection is safe or live. No remote-control or multi-node behavior is available yet.

## Target behavior

- Discover interactive desktop peers on the tailnet and show their name, OS, OpenDive companion version, capabilities, and connection state.
- Pair each peer with an explicit action on that peer. Tailnet membership or a DNS name alone is not authorization.
- Run one submitted goal as an independent session on each selected node. Keep screenshots, coordinates, history, approvals, and errors scoped to that node.
- Show per-node progress and allow stopping one node or all selected nodes. A stopped, offline, or failed node must not silently retry a command against another node.
- Keep risk approval local to the affected node and visible in the controller. No remote input before pairing and selection.

## Suggested implementation slices

1. **Node identity and pairing:** add secure transport-authenticated pairing and a persistent allowlist in OS-protected storage. Bind the socket's authenticated Tailscale ID, companion public key, peer-entered one-time code, and local approval to the same transcript. Authenticate the companion identity on every connection; do not trust tailnet reachability by itself. Never expose an unauthenticated control listener.
2. **One-node remote session:** add a companion process that owns screen capture and input on its host. Route existing typed screen/input operations through a node-bound session. Bind every screenshot and command to the same node ID, and reject stale or cross-node coordinates.
3. **Multi-node goal runs:** fan out one goal into independent sessions, each with its own screenshot/model turn/approval state. Aggregate status in the UI, with per-node and stop-all controls. Do not share command output or approval between nodes.
4. **Fleet usability:** refresh peer online state, surface version/capability mismatch, support safe reconnect, and add local diagnostics. Keep bulk changes opt-in and preview the target list before execution.

## First acceptance slice

Pair two explicitly selected desktop peers; list them as online/offline; run one goal on each as separate sessions; show per-peer progress and approvals; stop one or all; prove that a failure or timeout never replays that node's last command on another peer. Existing local-only use must continue to work without a companion.

## Live camera and agent routing

- Treat each webcam as a separate node capability. Tailnet reachability does not grant access. Pair the companion, request the operating-system camera permission on that node, and require a visible per-session camera start before capture.
- Start with ephemeral frames and a controller preview. Do not retain footage by default. Show which node is sending frames and which selected model or agent can receive them; allow the user to stop sharing immediately.
- Keep raw frames on the paired node or controller unless the user explicitly enables a named provider or agent recipient. “All agents” must expand to a visible recipient list before any video is forwarded. Never give agents an ambient, unbounded camera stream outside the active session.
- Build general-purpose scene and action assistance around user-directed presence, posture or movement cues, gestures, and relevant objects. Do not infer identity, health, emotion, or disability from camera footage.
- Scope frames, derived observations, actions, history, and approvals to the source node and session. Camera availability must not be required for microphone use or desktop control.

Camera acceptance requires a paired Windows controller and macOS camera node, a visible camera indicator on the Mac, explicit recipient selection, end-to-end session authentication, no recording at rest by default, and a verified stop that ends capture and forwarding. Broad “agentic” analysis must stay within the configured purpose and recipients.

## Local development and release

Use local Rust checks and builds for each slice. Keep GitHub Actions disabled. Publish a release only after the companion and controller versions interoperate and the paired-node path has been exercised on real Windows and macOS desktop nodes.
