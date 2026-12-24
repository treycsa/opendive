# Mesh control plan

## Current state

OpenDive 0.1.8 controls only the computer where it is running. `native/src/system.rs` creates one local `SystemScreen` and `MainInput`; `crates/core/src/desktop.rs` exposes local screen and input traits. The `Node` type in `native/src/ui/panel_view.rs` draws timeline markers and does not represent a computer. Tailscale discovery, remote control, and fleet execution do not exist yet.

## Target behavior

- Discover interactive desktop peers on the tailnet and show their name, OS, OpenDive companion version, capabilities, and connection state.
- Pair each peer with an explicit action on that peer. Tailnet membership or a DNS name alone is not authorization.
- Run one submitted goal as an independent session on each selected node. Keep screenshots, coordinates, history, approvals, and errors scoped to that node.
- Show per-node progress and allow stopping one node or all selected nodes. A stopped, offline, or failed node must not silently retry a command against another node.
- Keep risk approval local to the affected node and visible in the controller. No remote input before pairing and selection.

## Suggested implementation slices

1. **Node identity and pairing:** define stable `NodeId`, typed node status/capabilities, an expiring one-time pairing flow, and a persistent allowlist. Authenticate the companion identity on every connection; do not trust tailnet reachability by itself. Never expose an unauthenticated control listener.
2. **One-node remote session:** add a companion process that owns screen capture and input on its host. Route existing typed screen/input operations through a node-bound session. Bind every screenshot and command to the same node ID, and reject stale or cross-node coordinates.
3. **Multi-node goal runs:** fan out one goal into independent sessions, each with its own screenshot/model turn/approval state. Aggregate status in the UI, with per-node and stop-all controls. Do not share command output or approval between nodes.
4. **Fleet usability:** refresh peer online state, surface version/capability mismatch, support safe reconnect, and add local diagnostics. Keep bulk changes opt-in and preview the target list before execution.

## First acceptance slice

Pair two explicitly selected desktop peers; list them as online/offline; run one goal on each as separate sessions; show per-peer progress and approvals; stop one or all; prove that a failure or timeout never replays that node's last command on another peer. Existing local-only use must continue to work without a companion.

## Local development and release

Use local Rust checks and builds for each slice. Keep GitHub Actions disabled. Publish a release only after the companion and controller versions interoperate and the paired-node path has been exercised on real Windows and macOS desktop nodes.
