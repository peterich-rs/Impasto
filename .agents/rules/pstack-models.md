---
trigger: always_on
description: pstack per-role model choices for Codex and Antigravity providers (overrides skill defaults)
---
# pstack model configuration. One line per role. Delete a line to fall back to the skill default.
# Providers in this environment: `codex` (uses `options: {"reasoningEffort": "<level>"}`) and `antigravity` (uses `options: {"thought_level": "<level>"}`).
# Pass `providerInstanceId`, `model`, and `options` via `delegate_task` when delegating across providers or overriding options.
# `inherit-parent` or `auto` as a value: the role runs on the parent chat model. Alias entries in a panel list still count toward its fan-out.
# Base replacement for upstream Opus 5.5 (`poteto-agent` fallback / heavyweight cross-vendor seat): antigravity/gemini-4-neon (thought_level: xhigh)
# defaults: 3
# budget: medium (high) — antigravity/gemini-4-neon pinned at xhigh as Opus 5.5 replacement
feature, refactoring: codex/gpt-6.2-sol (reasoningEffort: high)
bug-fix: codex/gpt-6.2-sol (reasoningEffort: high)
perf-issue: codex/gpt-6.2-sol (reasoningEffort: high)
hillclimb: codex/gpt-6.2-sol (reasoningEffort: high)
judgment and prose: antigravity/gemini-pro-orchestrator-neon (thought_level: high)
arena runners: codex/gpt-6.2-sol (reasoningEffort: high), antigravity/gemini-4-neon (thought_level: xhigh)
arena cross-judge pool: codex/gpt-6.2-astra (reasoningEffort: high), antigravity/gemini-4-neon (thought_level: xhigh)
swarm workers: codex/gpt-6.2-sol (reasoningEffort: high)
interrogate reviewers: codex/gpt-6.2-astra (reasoningEffort: high)
