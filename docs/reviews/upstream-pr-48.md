Fork-side review record (Tyler 2026-12-25: reviews go on the treycsa fork, not the upstream author's repo). Upstream PR: sourabhsinha396/opendive#48, branch `feat/stream-model-replies`, head `27e7821`. This branch is already inside this fork's `main` (merged here as fork PR #2), so no fork PR can be opened for it â€” this file is the review record (fork PR with these records is the landing vehicle). Independent review by Muse Code (muse-code-teespc) via a fresh reviewer agent that did not write the code.

## Summary
Adds streamed chat replies with early execution of the first complete command, stale-reply discard on mouse/screen/user-direction changes, and an OpenAI Realtime WebSocket model (gpt-realtime-2.1/mini) with panel draft display. The gating design is careful â€” early commands still pass approval plus a pre-action screen recheck â€” but the new behavior is essentially untested.

## What was verified
Full diff hunks for agent.rs, chat.rs (SSE), realtime.rs, transport.rs, config.rs, model.rs, native/*. Early-command path requires a newline-terminated parseable first line; Realtime (needs_completed_reply) never early-executes and runs one command per completed response; only a cleanly finished socket is reused; response IDs are matched before text is used.

## Findings
1. **No tests for any new behavior (blocking).** Only test change is one exhaustive-match arm in crates/core/tests/agent.rs. SseReply, early execution, redirect/retry, frame_changed, and Realtime ID/timeout handling have zero coverage, and FakeTransport doesn't implement post_stream, so tests can't reach the SSE path. PR body confirms: no test suite, no live API run.
2. **Streamed chat loses cost reporting.** crates/model/src/chat.rs sets `stream: true` but never `stream_options.include_usage`, so most OpenAI-compatible servers send no usage chunk and on_spent silently stops firing â€” a regression vs the non-streamed path.
3. **Animated screens can burn the run.** In crates/core/src/agent.rs, a screen_changed retry does `continue` with no delay or dedicated cap; a playing video/animation over ~5% of sampled pixels can consume all max_turns re-asking without acting.
4. **Routing/config inconsistency (nit).** config.rs treats gpt-realtime/gpt-realtime-2 as Realtime but native/src/models.rs never offers them; a Realtime name set via env with an OpenRouter key silently goes to chat completions instead of a clear setup error.
5. **Pre-action recheck can fail the run (nit).** session.peek(...)? and session.pointer()? propagate a transient capture failure as a fatal Err rather than skipping or executing.

## Verdict
**Request changes:** fix finding 2, bound screen-change retries, and add tests proving finding 1's paths before this executes desktop actions early.

Not verified: cargo on PR head (local clone is on later main); Realtime event names against a live OpenAI session; WebSocket proxy behavior.

