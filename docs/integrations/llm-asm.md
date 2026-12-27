# llm.asm — integration notes

Status: **reference only. Nothing from llm.asm is integrated, and no OpenDive
machine can run it today.** This note records why, and the one surface a future
integration would be allowed to touch. It was written from a verified
repository inventory (license text, README, and file listing, checked
2026-12-24), not from the llm.asm source.

## What it is

llm.asm (upstream `alesha-pro/llm.asm`; Tyler's fork is `treycsa/llm.asm`) is a
bare-metal AI operating system: a UEFI Ring-0 executable in x86-64 assembly
(NASM) with hand-written NVIDIA SM86 SASS kernels. It boots a single RTX 3090
with no Linux, no CUDA runtime, and no NVIDIA driver, and serves a large model
from the GPU.

Performance figures below are **the repository's own claims**, measured by its
author on an RTX 3090, not verified by OpenDive:

- Qwen4-35B-A3B decode at 145–150 tok/s (peak 153.5 tok/s claimed)
- 64K-token context (FP16 KV cache) in 22,398 of 24,576 MiB of VRAM
- Prefill (`pp512`) at 3,093 tok/s
- 26,641 custom SASS instruction slots, audited with 0 scheduler violations

## License: MIT + NO CLAUDE — quarantine applies

llm.asm is **not** MIT-licensed in the usual sense. Its LICENSE is a custom
"MIT + NO CLAUDE License (MITNC-1.0)", SPDX `LicenseRef-MITNC-1.0`,
© 2026 Alexey Fateev. GitHub classifies it as "Other / NOASSERTION".

- Section 2 grants **no rights at all** to Anthropic PBC, its affiliates, or
  its systems — named examples include Claude, Claude Code, and Anthropic's
  crawlers, training, and evaluation pipelines — for access, copying,
  training, evaluation, distillation, benchmarking, or any other use.
- The exclusion **flows down**: any redistribution, sublicense, or derivative
  work must remain subject to Section 2, and passing the work to an excluded
  party voids the sublicense.
- Per its NOTICE file, third-party contributions merged up to commit
  `c875cf61e4f0c1d7412b1ddcde59f19bfbebbcea` (2026-12-19) remain under the
  plain MIT License; the author's work and later contributions are MITNC-1.0.
  Files carrying their own notices keep them.

Rules for this repository, without exception:

- **No llm.asm code, text, assets, weights, or configuration may be copied
  into OpenDive**, in whole or in part, including by derivation.
- **Claude Code must never be used to read, copy, or evaluate llm.asm
  source.** Any future hands-on evaluation is done by Tyler or by
  non-Anthropic tooling only.
- This document itself was written from the inventory summary (license terms,
  README claims, file names) — the same summary any reader can check against
  the public repository listing — and contains no llm.asm source material.

## Hardware fit: SM86 only — a real gap, not a detail

The kernels target **SM86 (Ampere, RTX 3090) only**. Against the current
fleet:

| Machine | GPU | Fits? |
| --- | --- | --- |
| TeesPC (the tower) | RTX 5080 — SM120 | No target listed |
| MBP-1 | Apple Silicon (MLX) | No |
| Muse VM | No GPU | No |

The upstream repository also mentions an SM89 (Ada) porting document and an
RDNA 4 module; neither is an SM120 target, so neither closes the gap for the
tower. Until an SM120 build exists and is verified on a 5080, llm.asm cannot
serve OpenDive's local-model role — that role stays with the existing
qwen4/Inferrax route via MBP-1 and the local Ollama provider.

## Boot prohibition

llm.asm is a bootable Ring-0 operating system, not an application. **It must
never be installed, imaged, or booted on TeesPC, and TeesPC's boot
configuration must never be modified for it.** Any future evaluation happens
only on dedicated RTX 3090 hardware set aside for that purpose, in a scratch
environment, and only under the license rules above.

## The one integration surface: its :8080 OpenAI-compatible API

The repository describes a pure-assembly TCP stack serving an
**OpenAI-compatible HTTP/SSE API on port 8080** (with a web UI; protected
routes require a bearer token created at boot — that token is a secret of the
appliance host and is never collected, stored, or documented here).

That API shape is the *only* integration surface OpenDive will use, and it
needs no llm.asm code on our side:

- OpenDive already speaks OpenAI-compatible chat completions through its
  generic providers. `crates/model` now also carries a small
  **disabled-by-default** stub, `openai_compat`, which names the contract
  explicitly: `POST {base}/chat/completions` with the same message and
  `image_url` picture shape the existing chat provider sends, replies read
  from `choices[0].message.content`, streaming over SSE.
- The stub is configuration-gated (`OPENDIVE_LOCAL_COMPAT_ENABLED`), off by
  default, and makes **no network calls while disabled**. It exists so the
  existing qwen4/Inferrax routing can be conformance-tested against the
  contract shape today, on hardware OpenDive already has.
- Compatibility with the appliance itself is **unproven**: whether its chat
  endpoint accepts the `image_url` JPEG shape or returns the SSE form
  OpenDive expects has not been established (see
  `docs/repository-integrations.md`). OpenDive requires HTTPS for a server on
  another computer; the appliance endpoint is plaintext HTTP on a LAN, which
  a deployment would have to address at the transport layer first.

## What would change this status

1. A verified SM120 (RTX 5080) build, or dedicated RTX 3090 hardware.
2. A conformance run of the `openai_compat` contract against the real
   appliance endpoint — picture shape and SSE form proven, on that hardware.
3. The license quarantine above remains in force regardless of 1–2: the
   integration is API-only, forever. No code crosses over.
