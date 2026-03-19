# Agents

## Commit messages

Use one-liner commit messages. No multi-line bodies.

## Before pushing

Run all CI checks locally before pushing:

```bash
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo build --locked
cargo test --locked
```

Fix any issues before pushing.
