# Changelog

All notable changes to TerraBound are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [1.1.0] - 2026-12-03

### Added
- **Runtime ADM4–ADM5 Extensions & `.tbidx` Sidecars (`terrabound-core`, `terrabound-FGBbuilder`, `terrabound-cli`, `terrabound-server`, `terrabound-ffi`, `bindings/python`, `tools/build/`)**:
  - Zero-scan disk-indexed FlatGeobuf extension shards (`DiskIndexedExtension`, `SharedGeometryCache`, `ExtensionLayerInfo`) with optional read-only `.tbidx` sidecar attribute indexes (`--build-sidecar-index`, `--index-fgb`, `--index-fgb-dir`) and `extensions.json` directory manifests.
  - Three-tier Last-Wins point resolution (`adm5 > adm4 > adm3 > adm2 > adm1 > adm0`) and viewport parent suppression (`bbox` + `zoom` + `max_level=4|5`).
  - CLI and HTTP Server flags `--extension` (repeatable) and `--extension-dir`, repeatable `--i18n` transactional merging, `/api/v1/info` `extensions` reporting, C ABI (`tb_engine_attach_extension`, `tb_engine_attach_extension_dir`, `tb_engine_load_i18n_dir`), Python SDK (`extensions=`, `extension_dir=`, `i18n_dirs=`, `attach_extension`, `attach_extension_dir`, `load_i18n_dir`), and `release.py` / `release_matrix.py` `pack --extension` staging (`data/extensions/` + `release.json` `"extensions"`).
- **ADM5 Hierarchy Support**:
  - Added optional `adm5` (Village/Community) tier across Schema 1 models (`FeatureRecord`, `BoundaryQuery`, `ResolveResult`), spatial resolution, GeoJSON serialization (`skip_serializing_if = "Option::is_none"`), CLI/HTTP filters, and external i18n lookup.
- **CGCS2000 (`EPSG:4490`) & Coordinate Conversion**:
  - Added `CoordType::Cgcs2000` (`EPSG:4490`) support in dataset compilation (`--crs cgcs2000`), point resolution, and boundary output (`--coord`, `--output-coord`, `output_coord_type`).
  - Added standalone coordinate conversion (`wgs84`, `cgcs2000`, `gcj02`, `bd09`) via `terrabound_core::convert_coord`, CLI `convert`, HTTP `POST /api/v1/convert`, C ABI `tb_convert_coord`, and Python `TerraBoundEngine.convert_coord`.
  - Extended `/api/v1/info` with `crs` and `coord_type` fields.
- **Workspace Governance**:
  - Added `AGENTS.md` enforcing strict 3-repository separation (`TerraBound`, `TerraBound-Data`, `TerraBound-Docs`).

### Compatibility (vs. 1.0.0)
- **Data, Release Bundles, C ABI (`TB_ABI_VERSION = 1`), Python SDK, HTTP API & CLI**: **Backward-compatible with `1.0.0`**. Existing `1.0.0` `.fgb` datasets, `i18n` packs, `release.json` bundles, C/C++ ABI consumers, Python callers, CLI flags, and HTTP clients continue to work without modification (`schema_version = 1`, `identity_schema = 1`, `adm5` omitted from serialized JSON when `None`, and `/api/v1/info` / C ABI additions are strictly additive).
- **Rust Crate (`terrabound-core`) Direct Consumers**: Minor additive Rust source-level changes — `CoordType` gained the `Cgcs2000` variant, and `ResolveResult`, `BoundaryQuery`, and `FeatureRecord` gained `pub adm5: Option<...>`, which only affects downstream Rust callers performing exhaustive `match` on `CoordType` or struct-literal initialization without `..Default::default()`.
- **Forward Compatibility Note**: New artifacts that rely on `EPSG:4490` (`.fgb`), `adm5` records, `.tbidx` sidecars, or `release.json` `"extensions"` require binaries built from `[Unreleased]` or newer and are not readable by `1.0.0` binaries.

## [1.0.0] - 2026-12-01

### Added
- **Core Engine (`terrabound-core`)**:
  - Eager in-memory (`InMemoryEngine`) and `mmap` lazy-decoding (`MmapEngine`) spatial resolution engines with a 64 MiB $O(1)$ LRU geometry cache.
  - Unified `TerraBoundEngine` facade across CLI, HTTP Server, and C ABI.
  - Ray-casting Point-in-Polygon (with interior hole support), antimeridian (`±180°`) equivalence, and geodesic nearest-boundary snapping.
  - Built-in `WGS-84`, `GCJ-02`, and `BD-09` input coordinate normalization.
  - Multi-language dictionary loader keyed by stable administrative unit identity (`stable_id`) with explicit fallback reporting.
  - Strict topological validation and FlatGeobuf (`.fgb`) compiler (`terrabound-FGBbuilder`).
- **CLI & HTTP Server (`terrabound-cli`, `terrabound-server`)**:
  - `resolve`, `boundary`, `info`, and `bench` CLI subcommands with `--mode <in-memory|mmap>` and `--i18n` support.
  - Axum HTTP server with `/health`, `/api/v1/info`, `/api/v1/resolve`, `/api/v1/batch_resolve`, streaming `/api/v1/boundary` with backpressure, optional `--cors`, structured logging, and graceful shutdown.
- **FFI & Python SDK (`terrabound-ffi`, `bindings/python`)**:
  - C ABI (`terrabound.h`) supporting in-memory, on-demand, and verified release bundle loading.
  - Zero-dependency Python `ctypes` wrapper (`terrabound.TerraBoundEngine`).
- **Tools & Packaging (`tools/`)**:
  - FGB compiler wrapper (`run_builder.py`), standalone 2D polygon topology auditor (`check_geometry.py`), cross-platform SDK builder/inspector, and SHA-256 immutable release packager (`tools/build/`).
  - GitHub Actions CI/CD workflows and `Dockerfile`.
  - Upstream data acquisition (WOF, Natural Earth, HDX, Tianditu) and `i18n` dictionary pipelines are maintained in the companion `TerraBound-Data` repository.
