# Offline policy parity

Run from the Rust repo root in Bash. Requires sibling `proxy-checker` with `tsx` and TypeScript installed, stable Rust, cached Cargo dependencies, and the portable Rust Anything binary at the path below.

```bash
set -e -o pipefail
mkdir -p target/parity-work
node ../proxy-checker/node_modules/tsx/dist/cli.mjs tools/parity/legacy.ts --fixtures > target/parity-work/inputs.jsonl
target/parity-cli/rust-anything-v6.3.0-x86_64-pc-windows-msvc/rust-anything.exe app record --no-traps --inputs target/parity-work/inputs.jsonl --json target/parity-work -- node ../../../proxy-checker/node_modules/tsx/dist/cli.mjs ../../tools/parity/legacy.ts | tee target/parity-work/record.json
cargo +stable build --locked --offline --no-default-features --example policy_parity --target-dir target/parity-work/build 2>&1 | tee target/parity-work/build.log
target/parity-cli/rust-anything-v6.3.0-x86_64-pc-windows-msvc/rust-anything.exe app replay --build build/debug/examples/policy_parity.exe --json target/parity-work | tee target/parity-work/replay.json
```

The legacy driver executes only extracted TypeScript policy declarations, without loading server modules. It records activation and deactivation IDs, not ordering of active IDs or live writes. These fixtures cover single-decision, two-slot parity, not Rust-only three-slot or retirement rules or legacy multi-action plans.

Observed: 9 recorded, 0 unstable, 0 timed out; 9 replayed, 0 skipped, 0 mismatches. Outputs: `target/parity-work/record.json`, `target/parity-work/build.log`, `target/parity-work/replay.json`, and `target/parity-work/rust/app-cases/replay-report.md`.
