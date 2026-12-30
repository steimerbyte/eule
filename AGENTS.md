# AGENTS.md

Guidance for contributors and AI agents working on `camera-hub`.

## Branch and worktree workflow

- `main` is protected by CI gates; never develop directly on `main`.
- Create one branch per slice: `ws/<slice>` branched from `main`.
- Use a separate git worktree per slice: `../camera-hub-wt/<slice>`.
- Keep slices small and disjoint (separate files/modules). One owner per merge.
- Commit `Cargo.lock` together with manifest changes; never commit
  `target/`, `data/`, `media/`, `backups/`, `setup-token`, `config/secrets/`,
  `.env*`, `*.sqlite*` or release artifacts.

## Build and test commands (workstation)

All Cargo commands (including `check`, `clippy`, `test`, `fmt` if compiling)
run under the global build lock with at most 2 jobs and the shared target dir:

```sh
flock /tmp/omp-global-build.lock -c 'CARGO_TARGET_DIR="$HOME/.cache/camera-hub-target" CARGO_BUILD_JOBS=2 cargo check --workspace --locked'
flock /tmp/omp-global-build.lock -c 'CARGO_TARGET_DIR="$HOME/.cache/camera-hub-target" CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets --locked -- -D warnings'
flock /tmp/omp-global-build.lock -c 'CARGO_TARGET_DIR="$HOME/.cache/camera-hub-target" CARGO_BUILD_JOBS=2 cargo test --workspace --locked'
cargo fmt --all --check
python3 scripts/check-size-budget.py
```

Never run two builds concurrently, never exceed 2 jobs/threads.

## Rust-idiomatic gates

- Workspace lint policy lives only in root `Cargo.toml` (`[workspace.lints]`)
  and `clippy.toml`; every member inherits it via `[lints] workspace = true`.
- Pure crates add `#![forbid(unsafe_code)]` at the crate root. `unsafe_code`
  stays `deny` (not `forbid`) at workspace level so an FFI crate can override
  narrowly with a reasoned `#[allow(unsafe_code, reason = "...")]`.
- No `unwrap()` / `expect()` in production code; no `println!`/`eprintln!` in
  libraries; no `todo!()`/`dbg!()`.
- Any lint suppression needs a non-empty reason:
  `#[allow(clippy::..., reason = "...")]`.
- File/function budget: production `.rs` files target <= 800 LOC (hard cap
  1000), functions <= 60 lines (hard cap 80), <= 7 parameters. Enforced by
  `scripts/check-size-budget.py`.
- Before merging, run the full local gate set below; CI runs the same checks.

## Commit and merge rules

- Small, focused commits with imperative messages; do not mix unrelated
  slices.
- Before merging: rebase/merge latest `main`, run fmt, size budget, clippy and
  test gates green, then merge into `main` and push.
- Resolve conflicts in your own slice only; never rewrite `main` history.
- Never commit secrets or tokens, and never modify the production host from a
  repo-only slice.
- Never commit personal data (usernames, hostnames, IPs, home paths, emails)
  or credentials; use generic placeholders and environment variables. See
  `docs/SECURITY.md` for the repository privacy/secret policy.
- `docs/API_CONTRACT.md` and `docs/FEATURE_MATRIX.md` are owned by follow-up
  slices; keep them in sync when public contracts change.
