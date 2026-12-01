# TerraBound Python SDK (`terrabound`)

Zero-dependency `ctypes` wrapper for the TerraBound C ABI (`ABI 1`) offline administrative boundary engine.

## 1. Build or Obtain the Native Library

Build `terrabound_ffi` from the workspace root (or unpack a platform release bundle):

```bash
cargo build --release --locked -p terrabound-ffi
```

Artifacts produced in `target/release/`:
- Windows: `terrabound_ffi.dll`
- Linux: `libterrabound_ffi.so`
- macOS: `libterrabound_ffi.dylib`

## 2. Install the Python Package

```bash
# Editable install during development
python -m pip install -e bindings/python

# Or build and install a standard wheel
python -m pip wheel --no-deps bindings/python -w dist/wheels
python -m pip install dist/wheels/terrabound-*.whl
```

## 3. Native Library Selection Order

`TerraBoundEngine` locates the shared library in the following order:

1. Explicit `library_path=...` argument passed to `TerraBoundEngine(...)`.
2. `TERRABOUND_LIB` environment variable (raises `FileNotFoundError` if set to a missing path).
3. Release bundle directory (`bin/` or `lib/` next to `release.json` when `release=True`).
4. Workspace `target/release` and `target/debug` (only when imported from a source checkout; if both exist, the more recently built library is selected).

Inspect `engine.library_path` at runtime to verify the exact shared library loaded.

## 4. Quick Example (Public Sample Fixture)

```python
from terrabound import TerraBoundEngine

with TerraBoundEngine("target/sample.fgb", mode="mmap") as tb:
    print("Loaded library:", tb.library_path)
    hit = tb.resolve(0.5, 0.5, allow_snap=False)
    assert hit["match_type"] == "exact"
    geojson = tb.boundary({"stable_id": hit["stable_id"]})
    assert geojson["numberReturned"] == 1
```
