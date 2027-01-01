# Contributing

Contributions to `dot1os-ui` are welcome under the Apache-2.0 license.

## Prerequisites

- Rust 1.94.0 with `rustfmt` and `clippy`
- Docker with Buildx for multi-architecture container builds
- Bash and `curl` for live verification scripts

## Development setup

Run the idempotent bootstrap script from the repository root:

```sh
./scripts/bootstrap.sh
```

## Checks before opening a pull request

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
```

Every pull request must keep `#![forbid(unsafe_code)]`, stay free of external runtime dependencies inside the container image, and avoid idle writes to disk.

## Commits and pull requests

- Use Conventional Commits for commit messages and PR titles (`feat(area): summary`, `fix(area): summary`, `docs(area): summary`).
- PRs squash-merge to `main`; the PR title sets the changelog entry and version bump.
- Never commit secrets, subscriber data, credentials, or local machine paths.
- Keep user-facing text concise and declarative without emoji or decorative punctuation.

## Security

Do not open public issues for security vulnerabilities. Report them through GitHub Private Vulnerability Reporting or email `security@ispx.co`.
