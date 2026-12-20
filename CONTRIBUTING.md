# Contributing to Harbor

Thank you for helping improve Harbor. Open an issue or discussion for a substantial change so its scope can be discussed before implementation. For a small fix, a pull request is welcome.

## Pull requests

1. Create a branch from the current `master` branch and keep the change focused.
2. Explain the problem, the change and any user-visible effects in the pull request. Link related issues where applicable.
3. Add or update tests for behavior that changes, and update the documentation when users or maintainers need different instructions.
4. Run `cargo fmt --all -- --check` and `cargo test --locked --workspace`. For changes involving live databases, use the disposable database tests described in the [development guide](docs/development/development.md).
5. Review the diff before submitting and respond to review feedback. Do not include credentials, private data, generated build artifacts or unrelated changes.

## AI assistance

AI tools are permitted for research, drafting and implementation. The human contributor is responsible for understanding, reviewing, testing and maintaining everything submitted, including AI-assisted code and documentation. Verify correctness, security, licenses and attribution before opening a pull request.

Commits must use the human contributor's name and email as the author. Do not use an AI tool's or bot's identity, such as Claude, as the author or co-author. The contributor is responsible for the committed work.

## Releases

Maintainers prepare versions through pull requests and create releases from version tags. See [Releasing Harbor](docs/development/releasing.md) for the process.
