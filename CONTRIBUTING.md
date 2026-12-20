# Contributing to nokcam

## License and CLA

The code is distributed under **AGPL-3.0-or-later**. By submitting a Pull Request, you agree to the Contributor License Agreement (CLA): you retain copyright while granting the project the right to distribute your contribution under a commercial license as well. Device profiles in `data/devices/` are distributed under **CC BY 4.0**.

## Code rules

- The core (`core/`) never calls OS APIs directly — only through the traits in `core/src/platform.rs`.
- Check the license before adding any dependency: MIT, Apache-2.0, BSD, ISC, and Unicode are allowed. GPL/LGPL/AGPL dependencies are not accepted without prior agreement.
- One commit — one logical change. Code comments are written in English.
- No silent catches: handle concrete errors and log them.
- Before submitting a PR: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`.

## Device profiles and third-party modules

- Compatibility reports for specific models are submitted as JSON profiles in `data/devices/` following the schema in `data/devices/README.md`.
- External modules for new devices are designed as separate platform layers or data packages; they enter the core only after license, security, and test-repeatability review.
