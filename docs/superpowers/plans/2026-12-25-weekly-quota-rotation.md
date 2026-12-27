# Weekly Quota Rotation Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans or superpowers:subagent-driven-development. Steps use checkbox syntax.

**Goal:** Activate the eligible account with the highest remaining Weekly percentage, while preserving the current 5h safeguards.

**Architecture:** Parse the windows separately into `Quota`, then share health and eligibility rules between the policy and the engine's safety checks. The existing UI continues to consume only the 5h fields.

**Tech Stack:** Rust, Serde, existing 9Router client and test harness.

**Spec:** `docs/superpowers/specs/2026-12-25-weekly-quota-rotation-design.md`

## Global Constraints

No dependency, poll cadence, persistence, UI, or live-router writes for verification.

## Review Focus

Weekly missing or malformed; Weekly zero despite full 5h; tie with manual priority; exhausted survivor during retirement; standby losing Weekly eligibility during an in-progress handoff.

### Task 1: Carry both windows through the rotation path

**Files:** `src/router.rs`, `src/rotation.rs`, `src/engine.rs`, `src/panel.rs`, `tests/policy.rs`, `tests/router_contract.rs`, `tests/runtime.rs`.

- [ ] Extend parser and mock payload fixtures. Assert independent parsing, including Weekly 0%, invalid/missing Weekly, and valid Weekly even with missing 5h. Existing HTTP 429 behavior must not assert Weekly exhaustion.
- [ ] Add policy cases for Weekly-first ordering, manual priority only on ties, 5h floors, and differing decisions for exhausted versus missing Weekly. Add a mock-router runtime case where a previously eligible standby loses Weekly eligibility during confirmation.
- [ ] Store Weekly percentage/reset separately from 5h. Use the same eligibility and health predicates in selection, recovery, readiness, survivor checks, and pre-activation. Leave panel's 5h display intact.
- [ ] Run `cargo test --locked --lib --bin netnut-rotator-rust --test policy --test router_contract --test runtime` and `cargo fmt --check`; verify no live router writes.
