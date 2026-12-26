Fork-side review record (Tyler 2026-12-25: reviews go on the treycsa fork, not the upstream author's repo). Upstream PR: sourabhsinha396/opendive#51, branch `feat/voice-language`, head `e0c2ba1`. This branch is already inside this fork's `main`, so no fork PR can be opened â€” this file is the review record (fork PR with these records is the landing vehicle). Independent review by Muse Code (muse-code-teespc) via a fresh reviewer agent.

## Summary
Adds Automatic-or-explicit transcription language: canonical Whisper code stored in a separate voice-language file, applied locally via Whisper::open_with_language and remotely via SpeechModel::with_language, with a Settings picker. Logic is sound; no blocking bug found.

## What was verified
Full diff (12 files, +254/-29) and head versions of language.rs, speech.rs, whisper.rs, system.rs, plus existing speech/panel tests. The 99 UI names align positionally with the 99 Whisper codes; the hint-suppression change preserves automatic behavior and skips the English hint for explicit non-English; check() deliberately probes with None.

## Findings
1. **No new tests (main nit).** canonical/number/codes, the multipart language field, invalid-code deletion, and VoiceLanguageSetting::choices are uncovered.
2. **Dead code:** Whisper::supports_language is defined but never called (callers use canonical_language). Remove or use it.
3. **Fragile zip:** choices()/language_name() zip codes with the hand-maintained NAMES string; drift silently truncates/mislabels, with no assert or test.
4. **Minor:** voice_language() mutates on read (deletes an invalid file) and treats an unreadable file as Automatic.
5. **Minor:** an explicit language is sent to every remote endpoint regardless of provider; untested against some providers.

## Verdict
**Approve with nits** â€” mergeable once tests for the new behavior are added; nothing blocks on correctness.

Not verified: cargo/CI (none reported on the branch); supports_language search is diff-based, not full-tree at head.

