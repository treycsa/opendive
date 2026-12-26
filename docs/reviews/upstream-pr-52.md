Fork-side review record (Tyler 2026-12-25: reviews go on the treycsa fork, not the upstream author's repo). Upstream PR: sourabhsinha396/opendive#52, branch `feat/microphone-selection`, head `97d1981`. This branch is already inside this fork's `main`, so no fork PR can be opened â€” this file is the review record (fork PR with these records is the landing vehicle). Independent review by Muse Code (muse-code-teespc) via a fresh reviewer agent.

## Summary
Selectable microphone via CPAL DeviceId+name, persisted to a microphone file, exposed through Desktop/FakeDesktop, a new MicrophoneSetting, and a Settings picker. Design is sound: revalidation on save and a name check on open mean a vanished device fails loudly instead of silently recording from another mic.

## What was verified
Full diff (10 files, +239/-9) against base b4bbcde; head matches local feat/microphone-selection. `cargo check -p opendive-platform` and `-p opendive-native` both pass on Windows. No CI checks on the branch.

## Findings
1. **No tests for new behavior (blocking).** Testable FakeDesktop and pure label/duplicate/choose logic got zero tests: selection, duplicate-name numbering, unavailable device, Automatic clearing.
2. **Corrupt persisted file silently falls back to Automatic.** SystemDesktop::microphone() `split_once('\n')?` turns a malformed file into None (Automatic); only name emptiness is checked, so an empty id passes to a later parse error. Validate both fields or surface a problem.
3. **Out-of-range menu index resets to Automatic** instead of being a no-op (panel_view.rs).
4. **MicrophoneSetting::new clobbers errors:** a failed microphones() enumeration is overwritten with "selected microphone is unavailable", hiding the root cause.
5. **Silent device dropping:** input_devices() filter_map ok()? drops devices that fail id()/description() with no log.
6. **Nit:** bespoke extensionless id\nname file is untouched by forget_settings; a device name containing a newline breaks the format.

## Verdict
**Request changes:** add tests for selection/label/persistence and fix findings 2 (and 3). Happy path compiles; this should be a small revision.

Not verified: macOS/Linux build and DeviceId stability; real audio-device behavior; full test suite (cargo check on two crates only).

