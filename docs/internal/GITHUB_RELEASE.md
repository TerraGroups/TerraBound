# GitHub First Open-Source Release Checklist

[English](GITHUB_RELEASE.md) | [简体中文](GITHUB_RELEASE.zh.md)

The initial release delivers the Rust engine source code, CLI, HTTP server, C ABI, Python SDK source, and synthetic sample fixtures. Real-world administrative coverage, accuracy, and licensing depend on the upstream datasets chosen by the user. External datasets and derived dictionaries require separate provenance, licensing, and quality verification (see `TerraBound-Data/data/PROVENANCE.md` in the companion `TerraBound-Data` repository).

## Audit Remediations

| Finding | Remediation & Verification |
| --- | --- |
| Local downloads, dictionaries, and build outputs could enter the initial commit | Tightened `.gitignore` data rules and verified candidate paths in an isolated Git index. Locked the synthetic sample provenance digest with unit tests. |
| Generic `build/` ignore rule excluded release packaging scripts | Scoped ignore rule to `/build/`, preserved `tools/build/` scripts, fixed root path resolution and doc commands, and verified pack/verify in an isolated directory. |
| Initial doc commands, Docker default dataset, and current query fields diverged | Unified `adm0` and `stable_id` query fields, sample paths, and container defaults. CI probes `/health` on Linux containers. |
| Formatting, Clippy, or stale test assertions could block CI | Enforced `cargo fmt`, `clippy -D warnings`, clean Python wheel installation, and C/Python SDK example checks in CI. |
| Per-platform jobs could publish partial assets prematurely | Aggregated archives and `SHA256SUMS` from all three passing platform builds into a single draft GitHub Release for review. |

## Initial Commit Verification

1. Verify the GitHub remote URL and working tree status. After staging, inspect `git diff --cached --name-only`. Public `data/` paths must contain only the three files under `data/sample/` (`sample.geojson`, `provenance.json`, `fixture-license.txt`).
2. Build the workspace from candidate sources per [CONTRIBUTING.md](../../CONTRIBUTING.md), running formatting checks, Clippy, Rust tests, and Python integration tests. Compile the sample FGB per [README.md](../../README.md) and verify coordinate resolution, boundary lookup, and dataset info.
3. Enable Private Vulnerability Reporting on GitHub and confirm maintainer notification settings. Verify Windows, Linux, and macOS CI runs including the Linux container `/health` smoke check.

## Binary Release

1. Confirm the release commit and version, update [CHANGELOG.md](../../CHANGELOG.md), and push the matching `v<version>` tag.
2. After release builds and tests succeed on all three platforms, the workflow aggregates archives and `SHA256SUMS` into a draft GitHub Release. Inspect executables, FFI libraries, headers, and sample materials in each archive, compile `sample/sample.geojson` with the platform binary, and resolve `(0.5, 0.5)`.
3. Review release notes and SHA-256 digests before publishing. For immutable deployment bundles containing `.fgb` data and optional dictionaries, use the [release pack & verify commands](https://terragroups.github.io/TerraBound-Docs/docs/engine/fgb-compiler-and-audit/) to generate a `release.json` bundle.
