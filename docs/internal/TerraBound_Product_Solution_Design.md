# TerraBound (辨疆) Product & Technical Solution Design

[English](TerraBound_Product_Solution_Design.md) | [简体中文](TerraBound_Product_Solution_Design.zh.md)

> **Note**: This document captures the original product vision and solution design roadmap. For the authoritative current implementation, Schema 1 data format, HTTP API, and C ABI contracts, refer to [`docs/SCHEMA.md`](https://terragroups.github.io/TerraBound-Docs/docs/reference/schema/) and [`docs/DESIGN.md`](https://terragroups.github.io/TerraBound-Docs/docs/engine/architecture/).

## Global Offline GPS-to-Administrative-Division Resolution Engine & SDK

---

## 1. Project Overview

### 1.1 Naming & Vision
- **English Name**: **TerraBound** ("Terra" = Earth, "Bound" = Administrative Boundary & Inbound Containment)
- **Chinese Name**: **辨疆** ("辨" = Point-in-Polygon spatial resolution, "疆" = Administrative boundaries)
- **Core Vision**: Build a lightweight, compliant, sub-millisecond, completely air-gapped global administrative boundary reverse-geocoding engine and cross-platform SDK for maritime vessels, field surveys, in-vehicle systems, and isolated enterprise networks.

---

## 2. Target Product Requirements & Design Goals

### 2.1 Functional Goals
1. **Coordinate Input**: Accept global `(longitude, latitude)` coordinates with coordinate-system normalization (`WGS-84`, `GCJ-02`, `BD-09` normalized to `WGS-84`).
2. **Offline Resolution**: Resolve coordinates with zero network connectivity to standardized multi-level administrative divisions (Country, State/Province, City/Prefecture, County/District) and codes.
3. **Boundary Retrieval**: Retrieve full-precision or progressive LOD polygon boundaries by identifier, code, name, or viewport bounding box.

### 2.2 Target Service-Level Objectives (Design Targets)
- **Query Latency**: Sub-millisecond warm point resolution.
- **Memory Footprint**: Bounded RAM growth via `mmap` memory mapping + configurable LRU geometry cache rather than eager full-dataset deserialization.
- **Compliance Governance**: Clean separation of engine code from datasets, allowing authoritative national boundary overlays to replace global base polygons via reviewed policy masks.

---

## 3. Global Boundary Data Governance Strategy

```text
             [Global Base Dataset]                     [Authoritative Local Dataset]
             Who's On First (WOF)                      National Surveying GeoJSON
                      │                                             │
                      ▼                                             ▼
      [Exclude Replaced Country Geometries]            [Validate Authoritative Polygons]
                      │                                             │
                      └──────────────────────┬──────────────────────┘
                                             ▼
                              [Policy-Masked Topological Stitcher]
                                      (WGS-84 / EPSG:4326)
                                             │
                                             ▼
                              [Multi-Language Dictionary Alignment]
                                (CLDR / Wikidata / GeoNames / WOF)
```

### 3.1 Upstream Data Source Roles

| Source | Coverage | Typical License | Role |
| :--- | :--- | :--- | :--- |
| **Who's On First (WOF)** | Global (200+ countries/territories) | CC0 / CC-BY | Primary global skeleton with hierarchical `country -> region -> macrocounty -> county` relations and multilingual concordances. |
| **Authoritative National Datasets** *(e.g. Tianditu)* | Specific country/region | Subject to upstream terms | Replaces WOF geometries in regulated regions via `custom_overlays` and `--policy-mask`. |
| **CLDR / Wikidata / GeoNames** | Global | Unicode / CC0 / CC-BY | Enriches external `i18n/` language packs keyed by `stable_id`. |

---

## 4. Storage Format Evaluation & FlatGeobuf Selection

| Dimension | Option A: SQLite + SpatiaLite | Option B: FlatGeobuf (`.fgb`) **[Selected]** | Option C: Pure Discrete Grid (H3/S2) |
| :--- | :--- | :--- | :--- |
| **Startup Cost** | Connection pool + index warm-up | **Sub-second `mmap` header/leaf scan (`0` coords decoded)** | Fast |
| **Memory Overhead** | Moderate–High | **Bounded (`mmap` + configurable 64 MiB LRU cache)** | Moderate |
| **Boundary Precision** | Exact vector | **Exact `f64` vector (plus optional L0–L2 LOD tiers)** | Stair-step cell approximation error |
| **Runtime Dependencies** | C SQLite + GEOS/Proj | **Self-contained Rust FlatBuffers + Hilbert R-Tree** | Custom codec |

> **Format Decision**: FlatGeobuf (`.fgb`) combines FlatBuffers binary encoding with a built-in **Packed Hilbert R-Tree**, enabling zero-coordinate-decode startup in `MmapEngine` and on-demand candidate polygon decoding by byte offset.

---

## 5. Three-Stage Spatial Resolution Pipeline

```text
                   Offline Input: (longitude, latitude) [WGS-84]
                                        │
                                        ▼
         ┌──────────────────────────────────────────────────────────────┐
         │ Stage 1: R-Tree Bounding-Box Pruning                         │
         │ Filters tens of thousands of polygons down to 0–N candidates │
         └──────────────────────────────┬───────────────────────────────┘
                                        │
                       ┌────────────────┴────────────────┐
                       ▼ ( Exact Hit )                   ▼ ( No Exact Hit & allow_snap )
         ┌───────────────────────────────┐ ┌─────────────────────────────────┐
         │ Stage 2: Ray-Casting PIP      │ │ Stage 3: Geodesic Coastal Snap  │
         │ Hole-aware containment;       │ │ Nearest exterior/hole segment   │
         │ deepest level + stable_id tie │ │ within snap_threshold_meters    │
         └───────────────┬───────────────┘ └─────────────────┬───────────────┘
                         │                                   │
                         └─────────────────┬─────────────────┘
                                           ▼
                       [Assemble Localized Hierarchy & Return JSON]
```

### 5.1 Edge Cases Handled in Implementation
1. **Antimeridian (`±180°`)**: Polygons crossing `±180°` are split into east/west components during ETL; runtime queries treat `-180°` and `+180°` equivalently and expand snap search boxes across the antimeridian.
2. **Coastal & Island Drift**: Configurable `allow_snap` + `snap_threshold_meters` (default 50 km, max 100 km) returns `match_type = "nearest_snap"` and exact geodesic `snap_distance_meters`.
3. **Unmatched Coordinates**: Coordinates outside loaded polygons and beyond the snap threshold return `match_type = "no_match"`, `resolved_level = null`, `stable_id = null`, and placeholder `adm0.code = "ZZ"` (see [`docs/SCHEMA.md`](https://terragroups.github.io/TerraBound-Docs/docs/reference/schema/)).
4. **Countries Without Lower Subdivisions**: `adm1..adm4` remain `null` and `resolved_level` reflects the actual matched depth (`0..4`) without fabricating synthetic child districts.

---

## 6. Delivery Targets

1. **Embedded Cross-Platform SDK (`terrabound-ffi` + `bindings/python`)**:
   - C ABI (`terrabound.h`) producing `.dll` / `.so` / `.dylib` / `.a` across desktop, Android, and iOS targets, plus a zero-dependency Python `ctypes` package.
2. **Bounded Offline HTTP Microservice (`terrabound-server`)**:
   - Single static-friendly Rust binary / Docker container exposing `/health`, `/api/v1/info`, `/api/v1/resolve`, `/api/v1/batch_resolve`, and chunked streaming `/api/v1/boundary` with progressive `L0`–`L3` LOD support.
3. **Command-Line & Build Tooling (`terrabound-cli`, `terrabound-FGBbuilder`, `tools/`)**:
   - Dataset compiler, topology auditor (`check_geometry.py`), benchmark runner, and SHA-256 immutable release packager (`release.py`).
