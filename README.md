<p align="center">
  <img alt="TerraBound" src="docs/assets/logo-banner.svg" width="820">
</p>

<p align="center">
  <a href=".github/workflows/ci.yml"><img src="https://img.shields.io/badge/CI-GitHub_Actions-14b8a6?style=flat-square&amp;logo=githubactions&amp;logoColor=white&amp;labelColor=0f172a" alt="" height="20"></a>
  &nbsp;
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-38bdf8?style=flat-square&amp;labelColor=0f172a" alt="" height="20"></a>
</p>

<p align="center">
  <strong>English</strong> &nbsp;·&nbsp; <a href="README.zh.md">简体中文</a>
  &nbsp;&nbsp;|&nbsp;&nbsp;
  <a href="https://terragroups.github.io/TerraBound-Docs/">Documentation Site</a> &nbsp;·&nbsp;
  <a href="https://terragroups.github.io/TerraBound-Docs/docs/getting-started/quickstart/">Quickstart</a> &nbsp;·&nbsp;
  <a href="https://terragroups.github.io/TerraBound-Docs/docs/sdk/quickstart/">SDK Guide</a> &nbsp;·&nbsp;
  <a href="https://terragroups.github.io/TerraBound-Docs/docs/reference/schema/">Schema Reference</a>
</p>

---

**TerraBound** is an offline-first administrative boundary reverse-geocoding and full-precision GeoJSON boundary query engine written in Rust. It resolves `(longitude, latitude)` across multi-tier hierarchies (`adm0`–`adm5`, including dynamic runtime ADM4–ADM5 extensions) and `wgs84`/`cgcs2000`/`gcj02`/`bd09` coordinate systems, returning original-precision boundaries via **`InMemoryEngine`** or **`MmapEngine`** (FlatGeobuf memory-mapped lazy decoding), with Rust, CLI, HTTP, C ABI, and zero-dependency Python SDK delivery.

## Key Features

- **Offline-First & Zero External Services**: Sub-millisecond point-in-polygon reverse geocoding using local FlatGeobuf (`.fgb`) datasets—no network calls, API keys, or external spatial databases required.
- **Dual Execution Engines**: Choose **`InMemoryEngine`** for maximum throughput or **`MmapEngine`** for low-RSS memory-mapped lazy decoding with disk R-Tree spatial indexing.
- **Multi-Tier & Extensible Hierarchy (`adm0`–`adm5`)**: Built-in global `adm0`–`adm3` resolution plus runtime-mountable regional **ADM4 (township/subdistrict)** and **ADM5 (village/community)** extension shards with `.tbidx` sidecars.
- **Multi-CRS & Full-Precision GeoJSON**: Native support for `wgs84`, `cgcs2000`, `gcj02`, and `bd09` coordinates, returning original-precision GeoJSON boundaries by `stable_id` or L0–L3 LOD tiers.
- **Multi-Language Delivery**: Ships as a Rust library (`terrabound-core`), CLI (`terrabound-cli`), Axum HTTP microservice (`terrabound-server`), FGB compiler & 2D topology auditor (`terrabound-FGBbuilder`), C ABI (`terrabound-ffi`), and zero-dependency Python SDK (`terrabound`).

## Use Cases

- **Air-gapped & Privacy-Preserving Geocoding**: Resolve GPS coordinates to administrative regions inside private VPCs, edge devices, or compliance-sensitive environments.
- **Geospatial Analytics & Data Enrichment**: Batch-enrich `(lon, lat)` logs with standardized `adm0`–`adm5` hierarchies and `stable_id` keys via Rust, CLI, or Python.
- **Map Visualization & Fence Rendering**: Fetch exact-precision GeoJSON administrative polygons for UI rendering and geofencing without running PostGIS.

## Quickstart

```bash
# 1. Build & test the Rust workspace
cargo build --workspace --locked
cargo test --workspace --locked

# 2. Compile the bundled MIT synthetic fixture into FlatGeobuf (.fgb)
cargo run --locked -p terrabound-FGBbuilder -- --input data/sample/sample.geojson --output target/sample.fgb

# 3. Resolve a coordinate and fetch its boundary by stable_id
cargo run --locked -p terrabound-cli -- resolve --data target/sample.fgb --mode mmap --lon 0.5 --lat 0.5 --snap false --json
cargo run --locked -p terrabound-cli -- boundary --data target/sample.fgb --mode mmap --stable-id sample_district --geojson
```

## Documentation & Companion Repositories

All user guides, architecture benchmarks, SDK manuals, data pipeline docs, and Schema 1 specifications are maintained in one unified documentation site (Single Source of Truth):

- **Documentation Site**: [https://terragroups.github.io/TerraBound-Docs/](https://terragroups.github.io/TerraBound-Docs/) ([`TerraBound-Docs`](https://github.com/TerraGroups/TerraBound-Docs))
  - [Overview & Behavioral Contracts (`allow_snap`, `no_match`/`ZZ`)](https://terragroups.github.io/TerraBound-Docs/docs/getting-started/overview/)
  - [Architecture & Measured Performance](https://terragroups.github.io/TerraBound-Docs/docs/engine/architecture/)
  - [FGB Compiler, Topology Audit & Packaging](https://terragroups.github.io/TerraBound-Docs/docs/engine/fgb-compiler-and-audit/)
  - [Runtime ADM4–ADM5 Extensions](https://terragroups.github.io/TerraBound-Docs/docs/engine/extensions-adm4-adm5/)
  - [C / C++ & Python SDK Integration](https://terragroups.github.io/TerraBound-Docs/docs/sdk/guide/)
  - [Schema 1, HTTP/C ABI & Operations Reference](https://terragroups.github.io/TerraBound-Docs/docs/reference/schema/)
- **Data & i18n Pipelines**: [`TerraBound-Data`](https://github.com/TerraGroups/TerraBound-Data) — upstream WOF / Natural Earth / HDX / Tianditu acquisition, stitching, and multi-language dictionary builds.

## Contributing & License

- See [CONTRIBUTING.md](CONTRIBUTING.md), [SECURITY.md](SECURITY.md), and [CHANGELOG.md](CHANGELOG.md).
- Licensed under the [MIT License](LICENSE).
