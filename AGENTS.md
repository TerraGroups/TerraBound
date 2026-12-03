# TerraBound Project Group Workspace Rules

This project group is strictly split into three separate repositories. All contributors and AI agents MUST strictly follow this division of responsibilities and MUST NOT duplicate scripts, data artifacts, or documentation across repositories (避免多头管理和存放).

## 1. Repository Responsibilities

| Repository | Local Path | Scope & Responsibility | Prohibited Content |
| :--- | :--- | :--- | :--- |
| **`TerraBound`** *(Main)* | `D:\DEV\MyProjects\TerraBound` | Rust core engine (`crates/`), language/FFI bindings & SDKs (`bindings/`), FGB/SDK build & release tooling (`tools/build/`, `tools/bin/`, `tools/check_geometry.py`), and the MIT synthetic test fixture (`data/sample/`). | Upstream GIS/ETL/i18n processing scripts, generated global/regional data packs or sidecars (`data/i18n/`, `data/meta/`, etc.), and standalone user documentation pages. |
| **`TerraBound-Data`** *(Data Processing)* | `D:\DEV\MyProjects\TerraBound-Data` | All upstream data acquisition, boundary stitching, permissive polygon backfill (`etl/`), multi-language dictionary and metadata builders (`i18n/`), and processed/exported data artifacts (`data/`). | Core Rust engine source code, SDK bindings, or full user documentation sites. |
| **`TerraBound-Docs`** *(Documentation Site)* | `D:\DEV\MyProjects\TerraBound-Docs` | **Single Source of Truth** for all user guides, architecture benchmarks, SDK manuals, Schema 1 specifications, and data-pipeline/metadata docs (Hugo site under `content/docs/**`). | Standalone engine code or bulk processed data packs. |

## 2. Enforcement Guidelines

1. **Data scripts & outputs → `TerraBound-Data` only**: Any script that downloads, transforms, stitches, enriches, translates, or builds administrative data or metadata (e.g., `etl/*`, `i18n/*`, `adm0_meta.json`, `<lang>.json`, SQLite warehouses) must live exclusively in `TerraBound-Data`.
2. **User-facing documentation → `TerraBound-Docs` only**: Any feature documentation, schema reference, or CLI guide must be authored in `TerraBound-Docs/content/docs/**` (both English `.md` and Chinese `.zh.md`). `TerraBound` and `TerraBound-Data` keep only concise READMEs and links pointing to `TerraBound-Docs`.
3. **Move, don't copy**: If an existing file is found in the wrong repository, relocate it to its authoritative repository and remove the duplicate copy from the other repository.
