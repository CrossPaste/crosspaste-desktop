# Contributing

## Introduction

Welcome to the contribution guide for CrossPaste. We appreciate your participation and hope your contributions help improve the project.

## Getting Started

1. Install Rust `1.89+` (via [rustup](https://rustup.rs/)).
2. Follow the build instructions in the root [README](../../README.md#-getting-started-with-development) and the platform guide for the shell you are working on:
   - macOS: [apps/macos/README.md](../../apps/macos/README.md)
   - Windows: [apps/windows/README.md](../../apps/windows/README.md)
   - Linux: [apps/linux/README.md](../../apps/linux/README.md)
3. Review [docs/REWRITE.md](../../docs/REWRITE.md) and [docs/LICENSING.md](../../docs/LICENSING.md) for wire-compatibility, UI parity, and licensing rules.

## How to Contribute

We welcome various forms of contributions, including:

- Reporting bugs
- Submitting feature requests
- Submitting code improvements
- Updating documentation and translations

Steps to contribute:

1. Fork the repository
2. Create an independent branch from `main` (`git checkout -b feat/my-change`)
3. Commit your changes using the [commit message guide](CommitMessage.md)
4. Push to your branch (`git push origin feat/my-change`)
5. Open a Pull Request

## Reporting Issues

If you find a bug, please submit an [issue](https://github.com/CrossPaste/crosspaste-desktop/issues/new?template=bug.yml). Before submitting, check whether the issue has already been reported and include your OS, CrossPaste version, and reproduction steps.

## Pull Request Guidelines

To keep the codebase healthy and reliable:

- Format and lint Rust code before opening a PR:
  ```bash
  cargo fmt --all -- --check
  cargo clippy --all-targets -- -D warnings
  cargo test
  ```
- When touching `apps/linux`, also verify the GTK shell (`cargo clippy -p crosspaste-linux --all-targets` and `python3 apps/linux/scripts/check-deps.py`).
- When touching `apps/macos` or `apps/windows`, build and test locally on the target OS (`apps/macos/scripts/build.sh` / `swift test`, or `apps/windows/scripts/build.ps1` / `dotnet test`).
- Provide adequate unit test coverage and keep protocol changes verified against golden fixtures.
- Describe your changes clearly in the pull request description.
- Follow the project's [commit message style](CommitMessage.md).

## Contact Information

If you have questions or need assistance, please reach out:

- Email: support@crosspaste.com
- GitHub Issues: [CrossPaste Issues](https://github.com/CrossPaste/crosspaste-desktop/issues)
