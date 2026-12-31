# Contributing

Thank you for helping improve wefton. You can open an issue to discuss a change before making it. Please do not post keys, sign-in details, or private code.

## Build and check

Install the Rust toolchain specified by `rust-toolchain.toml` and the system dependencies described in the [release checklist](docs/release-checklist.md). Build with `cargo build -p wefton`. To make a release package, follow the [build instructions](README.md#build-from-source).

Before opening a pull request, run `cargo xtask check --frozen` and `python3 -m unittest discover -s tools/release/tests`. The CI checks, including licence and source checks, must be green. For a bug fix, add a test and confirm that it fails before the repair and passes afterwards. Describe the change and how you tested it in the pull request.

Contributions are licensed under [Apache-2.0](LICENSE): by submitting a contribution, you agree that it is offered under the same licence as the project (inbound = outbound).

Report security problems privately as described in [SECURITY.md](SECURITY.md), not in a public issue.
