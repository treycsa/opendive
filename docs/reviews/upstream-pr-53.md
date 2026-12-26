Fork-side review record (Tyler 2026-12-25: reviews go on the treycsa fork, not the upstream author's repo). Upstream PR: sourabhsinha396/opendive#53, branch `feat/voice-detection-settings`. This branch is already inside this fork's `main`, so no fork PR can be opened â€” this file is the review record (fork PR with these records is the landing vehicle). Independent review by Muse Code (muse-code-teespc) via a fresh reviewer agent.

## Summary
Voice settings are cleanly modelled and defaults preserve prior behaviour (Normal=0.01, Balanced=3.0x, Normal pause=900ms in crates/core/src/phrases.rs), but the PR also ships an unrelated streaming feature and has no tests for any new behaviour.

## What was verified
Full diff (15 files, +575/-23). Defaults match the removed constants; Phrases::with_settings preserves settings across mic-rate reset; Panel snapshots review_transcript at Talk start and Desk snapshots PhraseSettings before spawning the mic thread. Missing/corrupt prefs fall back to defaults; save errors surface in the settings UI.

## Findings
1. **Undisclosed scope (blocking):** ~half the diff is model streaming â€” Event::TextDelta, Model::next_stream, SseReply SSE decoder (crates/model/src/chat.rs), Transport::post_stream, Progress::TextDelta/Replied, Entry::Draft. The PR body never mentions it. Split it out or describe and justify it.
2. **No tests (blocking):** zero new #[test]; nothing covers threshold/pause boundaries, PhraseSettings serde defaults, prefs round-trip, review-mode staging, or the SSE decoder. PR body admits tests were not run; CI checks are empty.
3. **All-or-nothing prefs decode:** read_voice_preferences deserialises the whole file; one unknown enum value silently resets every voice preference.
4. **Non-atomic save:** save_voice_preferences writes voice-preferences.json directly; a crash mid-write corrupts it and the next read silently defaults. Write-then-rename fixes this.
5. **Nit:** separate voice-preferences.json diverges from the existing Settings persistence pattern.

## Verdict
**Request changes:** split or document the streaming work, and add tests for the new settings, review staging, and SSE paths before merge.

Not verified: cargo check/test (not run in this review); some unchanged surrounding context; model impls beyond the trait default.

