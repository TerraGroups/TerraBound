# Contributing to TerraBound

Thank you for your interest in contributing to **TerraBound**!

## Development Setup

### Prerequisites
- **Rust** (stable toolchain, 2021 edition)
- **Python 3.11+** (for geometry audit, packaging, and integration tests)
- Optional: **C/C++ compiler** (MSVC on Windows, GCC/Clang on Linux/macOS) for testing the C ABI examples

### Building and Testing

```bash
# Build all workspace crates
cargo build --workspace --locked

# Run Rust unit and integration tests
cargo test --workspace --locked

# Run Clippy and formatting checks
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings

# Run Python tool, SDK, and interface tests (requires cargo build first)
python -m pip install -r tools/requirements.txt
python -m unittest discover -s tools/tests -v
```

## Coding Standards

1. **Data & ABI Contracts**: Follow the [Schema 1 Specification](https://terragroups.github.io/TerraBound-Docs/docs/reference/schema/) when modifying GeoJSON/FGB schemas, HTTP endpoints, or the C ABI.
2. **Geometry Integrity**: All ingested geometries must pass topological validation. Do not introduce lossy simplification or quantization without preserving shared boundaries and passing topology tests.
3. **No Unchecked Panics**: Avoid `unwrap()` / `expect()` in library or server request paths; return structured `TerraBoundError` or `ApiError` responses.
4. **Tests**: Add unit or integration tests for new features and bug fixes. Ensure `cargo clippy -- -D warnings` passes cleanly.

## Pull Request Process

1. Fork the repository and create a feature branch from `main`.
2. Ensure all Rust and Python tests pass locally.
3. Keep PRs focused and concise, using the provided PR template.
4. Do not commit large binary datasets, third-party map data without license verification, or compiled executables.

See the [first release checklist](docs/internal/GITHUB_RELEASE.md) for the source and binary release steps.
