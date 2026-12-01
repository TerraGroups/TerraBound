# Changelog

All notable changes to TerraBound are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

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
