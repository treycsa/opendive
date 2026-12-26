Fork-side review record (Tyler 2026-12-25: reviews go on the treycsa fork, not the upstream author's repo). Upstream PR: sourabhsinha396/opendive#49, branch `feat/push-to-talk`. This branch is already inside this fork's `main`, so no fork PR can be opened â€” this file is the review record (fork PR with these records is the landing vehicle). Independent review by Muse Code (muse-code-teespc) via a fresh reviewer agent.

## Summary
Configurable global push-to-talk (hold-to-record/release-to-transcribe) across 10 files (+422/-25): persisted push_to_talk setting, second global hotkey with Pressed/Released events, capped PTT recording path in Desk::listen, panel/settings UI, FakeDesktop support. Transcripts land via Progress::PushToTalkHeard -> Panel::write for review before sending.

## What was verified
Every diff hunk plus full hotkeys.rs change() and shortcut.rs at head. Settings save/forget preservation, startup clearing of invalid/colliding keys, release-before-start double guard (held flag + Arc::ptr_eq), 120s cap, panel voice-state transitions. No CI run exists and the PR body admits cargo was never run.

## Findings
1. **`native/src/system.rs` â€” push_to_talk_up is unguarded.** push_to_talk_down early-returns on swap(true), but push_to_talk_up ignores swap(false) and always calls stop_listening(), closing whatever sits in the shared listening slot. A release after the 2-minute cap (or whose down never started) kills an unrelated click-to-toggle listen() session. Mirror the down-guard.
2. **No tests for any new behavior.** Zero test files in the diff despite testable seams (FakeDesktop was extended for this). Missing: save/forget round-trip, invalid/colliding key clearing, set_push_to_talk rollback, down/up panel state machine.
3. **Collision check is one-way.** Keys::set_push_to_talk rejects summon/stop keys, but Keys::change (summon) never checks the PTT key; outcomes are a misleading "taken by another program" error or a silently dead PTT.
4. **Nit:** PushToTalkSetting::press and ShortcutSetting recording flags toggle independently; both can be armed at once.
5. **Nit:** PTT capture loop silently discards too_short() recordings, unlike toggle mode which surfaces an error.

## Verdict
**Request changes:** fix the unguarded push_to_talk_up (1), add persistence/hotkey tests (2), get one green CI run; 3â€“5 can follow as nits.

Not verified: compilation/tests (no cargo run); macOS/Windows Released/key-repeat behavior; sample-rate matching in the capture loop.

