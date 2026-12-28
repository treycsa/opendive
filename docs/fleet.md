# Managed desktop fleet

Each enrolled desktop can request a task on any other member. A person at the receiving desktop chooses **Run here** or **Decline**. Unless that person accepts, no task starts. Each target keeps its own model, display, browser pairing, microphone, Drive or Dry-run mode and risk approvals.

## Everyday use

| Say or type | What happens |
| --- | --- |
| Fleet status | Checks the other desktops in parallel and shows each OS, OpenDive version, supported goal-review/CCTV-wall/AgentBus-health capabilities, AgentBus availability and feed age where available. Settings → Fleet & CCTV has a Refresh button. |
| CCTV status | Runs the same checks, including the local hub. |
| Open CCTV wall | Opens the existing browser viewer on the hub computer. |
| Open CCTV wall on office | Checks for a local CCTV hub first, then requests local approval and opens that viewer. A desktop without its own hub reports that immediately and does not show an approval prompt. |
| Open CCTV wall on all desktops | Checks each enrolled desktop independently and reports which ones have a local hub, then opens each available viewer after that desktop's approval. |
| Ask the fleet to take a note for tomorrow | Requests the same goal on every enrolled peer, excluding the sender. |
| Fleet studio and office to take a note for tomorrow | Requests the goal on two named peers. The typed form is `Fleet studio, office: take a note for tomorrow`. |
| Run fleet goal / Decline fleet goal | Responds to the waiting request on this desktop with hands-free listening enabled. |
| Stop on studio / Stop | Requests a stop on one target or on all targets in this run. Completed actions cannot be undone by stopping. |

Dry-run on the sender previews the list without sending. A name that does not match cancels the whole selection. Direct input commands, nested fleet requests and goals over 1,024 UTF-8 bytes are rejected. A review expires after 90 seconds. An interrupted connection or a 15-minute session limit requests a stop on the target. There is no automatic retry. Check that desktop if the final result could not be delivered.

Remote CCTV wall requests use the same authenticated connection. A target must already have a local CCTV hub with at least one feed; only then does OpenDive ask that desktop's owner for approval. Approval opens the viewer on that target and the controller receives per-node completion state. A target without a hub returns `no local CCTV hub` without asking for approval. The central Windows hub at `127.0.0.1:8899` is loopback-only, so a Mac cannot open the Windows viewer through its own `127.0.0.1`. This opens a viewer only; it does not send camera frames to the controller or a model.

Fleet status reads a bounded list from the hub's existing `http://127.0.0.1:8899/status.json`. Feed labels, freshness and age are visible to enrolled peers. Fresh means that the hub reports a frame within ten seconds. The local viewer button opens `http://127.0.0.1:8899/`. A desktop feed does not indicate an active webcam. A separate one-camera preview can send bounded JPEG frames from one enrolled macOS source to one authorized controller over the authenticated Fleet connection. The source owner can approve a request by voice or button. “Allow camera once” covers one preview; “Always allow this controller” saves approval for that exact authenticated controller and auto-approves future requests from it. The Mac's operating system camera permission is also required. The controller can request stop, the source owner can say “stop camera,” and disconnect ends the preview. Frames stay in replaceable in-memory slots and are not written to disk. The preview transport itself sends no microphone audio, desktop screen, or model output. On the controller, a separate **Share with model** opt-in can include one latest preview still in each computer-action model request; the configured provider may be remote. A separate Listen In room choice can make one latest still available to the local configured model and active local MCP clients; remote Fleet rooms and CCTV hub frames receive no stills. CCTV hub frames remain feed health only. A target's own configured model may still receive its screen when a goal is accepted. New controllers request the capability inventory first and fall back to the original status message when a peer is still on an older version; the legacy response remains unchanged for older controllers.

## Enrolling a managed group

Install the same OpenDive version on each computer. This helper supports a Windows or macOS controller and up to 12 macOS peers. All users must have Tailscale running with permission to query peer identities. On each Mac, use the desktop owner's existing SSH account, a known host key, Python 3 and the Tailscale app. The controller needs Python 3.10 or later, the `cryptography` package and OpenSSH. Use trusted devices only. The controller generates all device identities in memory.

Keep the inventory outside the repository. For example, save this as `members.json` in a private folder.

```json
{
  "schema_version": 1,
  "local": {"name": "desk"},
  "peers": [
    {"name": "studio", "ssh_target": "studio-mac"},
    {"name": "office", "ssh_target": "office-mac"}
  ]
}
```

From the source directory, check the inventory, then install it once.

```sh
python tools/fleet_enroll.py preflight --inventory /private/path/members.json
python tools/fleet_enroll.py deploy --inventory /private/path/members.json
```

Restart OpenDive on each machine. Only the controller listens to the microphone at startup. Other installations have a `start-muted` marker in their fleet folder. Unmute locally to use voice on a companion. Confirm the same version on each with **Fleet status** before dispatching a goal.

## Trust and removal

Enrollment matches each peer's Tailscale ID and IPv4 address over verified SSH. The helper installs a private key per device, a public root certificate and pinned membership. The issuer key is discarded. The app listens only on its enrolled Tailscale address at TCP 51235 and checks the actual socket peer's Tailscale identity and its pinned TLS 1.3 certificate. Discovery alone grants no access. Keep access restricted to these devices.

- Windows stores enrollment in `%LOCALAPPDATA%\com.opendive.app\fleet`.
- macOS uses `~/Library/Application Support/com.opendive.app/fleet`.

Keep these folders private. Never copy an identity to another device or include it in a release. To disable enrollment, quit OpenDive and move the fleet folder to private storage. Restart the app. To revoke a peer, change membership, recover from a key compromise or renew before the one-year expiry, stop all remaining members, retire their old folders and enroll the trusted set again. Old memberships stay active on any machine where they have not been retired. The helper refuses to overwrite an existing enrollment.
