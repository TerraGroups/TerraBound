/* TerraBound C ABI 1. MIT License. */
#ifndef TERRABOUND_H
#define TERRABOUND_H
#include <stdint.h>
#include <stddef.h>
#ifdef __cplusplus
extern "C" {
#endif
#define TB_ABI_VERSION 1
typedef struct tb_engine tb_engine_t;
typedef struct tb_json tb_json_t;
/* Verify this before opening handles or calling other functions. */
uint32_t tb_abi_version(void);
/* GeoJSON/FGB in-memory loader (eager R*-Tree). Returns NULL on load/validation failure. */
tb_engine_t *tb_engine_open_in_memory(const char *path);
/*
 * Memory-mapped FGB loader (lazy decoding + bounded LRU cache).
 * Input must be a builder-validated FGB and remain immutable while open.
 * Returns NULL for malformed headers, metadata, offsets or missing spatial index.
 */
tb_engine_t *tb_engine_open_mmap(const char *path);
/* Verify a target-matched release, open its FGB in mmap mode, and load bundled languages. */
tb_engine_t *tb_engine_open_mmap_release(const char *manifest_path);
/* Verify and load a complete immutable release in in-memory mode with its dictionaries. */
tb_engine_t *tb_engine_open_in_memory_release(const char *manifest_path);
/*
 * Complete UTF-8 JSON (including stable_id, nullable resolved_level, display names).
 * options is NULL for defaults, or UTF-8 JSON ResolveOptions.
 * required receives bytes INCLUDING the NUL terminator.
 * Probe with output=NULL, capacity=0; allocate required bytes, then call again.
 * If recomputation needs more bytes, resize to required and retry on status 1.
 * 0=success; 1=buffer too small; -1=invalid pointer contract;
 * -2=invalid options/coordinate; -3=serialization failure.
 * Errors set required=0 and, if available, output[0]=0. No partial strings.
 * Handles support concurrent queries with distinct output/required buffers.
 * All pointers must be valid for the specified lengths and cannot overlap.
 */
int32_t tb_resolve_json(const tb_engine_t *engine, double lon, double lat,
    const char *options, char *output, size_t capacity, size_t *required);
/*
 * One synchronous call returns COMPLETE original-precision boundaries selected by
 * UTF-8 BoundaryQuery JSON using stable_id/adm0/code_scheme/code/name/adm1/adm2/adm3/adm4/adm5/bbox/max_level/coord_type/output_coord_type,
 * including all selected components and holes, without streaming or detail layers.
 * NULL or {} explicitly selects a whole-dataset export. Unknown/blank filters fail.
 * Complete query results do not require eager loading of all dataset geometries.
 * No result-count, vertex-count, or byte-count cap; no partial pages or previews.
 * The SDK measures and allocates its full result; no caller size-probe is needed.
 * 0=complete success; -1=invalid pointer contract; -2=invalid query;
 * -3=serialization failure; -4=complete output allocation/size failure.
 * On failure *result is NULL. Output slot cannot contain an unreleased result.
 * The result owns its bytes and stays valid after closing the engine.
 * Concurrent queries require distinct result slots. All pointer contracts apply.
 */
int32_t tb_boundary_json(const tb_engine_t *engine, const char *query, tb_json_t **result);
/* Borrowed complete NUL-terminated UTF-8, valid until tb_json_free. NULL -> NULL. */
const char *tb_json_data(const tb_json_t *result);
/* UTF-8 byte count excluding NUL. NULL -> 0. */
size_t tb_json_length(const tb_json_t *result);
/* Free exactly once, with this function only. NULL is allowed. */
void tb_json_free(tb_json_t *result);
/*
 * Attach a read-only ADM4-ADM5 extension `.fgb` shard (and optional `.tbidx` sidecar)
 * before running concurrent queries. Must not run concurrently with active queries.
 * Returns 0 on success, -1 on invalid pointer, or -2 on load/verification error.
 */
int32_t tb_engine_attach_extension(tb_engine_t *engine, const char *path);
/*
 * Discover and attach all extension `.fgb` shards inside `dir` (respects `extensions.json` if present)
 * before running concurrent queries. Returns 0 on success, -1 on invalid pointer, or -2 on error.
 */
int32_t tb_engine_attach_extension_dir(tb_engine_t *engine, const char *dir);
/*
 * Load or merge an `i18n` dictionary directory (`manifest.json` + `<lang>.json`) onto the engine
 * before running concurrent queries. Returns 0 on success, -1 on invalid pointer, or -2 on error.
 */
int32_t tb_engine_load_i18n_dir(tb_engine_t *engine, const char *dir);
/*
 * Dynamically adjust the LRU geometry cache budget (in bytes) for an mmap engine.
 * Setting bytes=0 clears and disables the cache.
 * Returns 0 on success, 1 if the engine is in-memory (no-op), or -1 if engine is NULL.
 */
int32_t tb_engine_set_cache_budget_bytes(const tb_engine_t *engine, size_t bytes);
/*
 * Convert (lon, lat) between supported coordinate systems ("wgs84", "cgcs2000", "gcj02", "bd09").
 * 0=success; -1=invalid pointer contract; -2=invalid coordinate or coord_type.
 */
int32_t tb_convert_coord(double lon, double lat,
    const char *from_coord, const char *to_coord,
    double *out_lon, double *out_lat);
/* Close once, only after all queries finish. NULL is allowed. */
void tb_engine_close(tb_engine_t *engine);
/* Static library-owned UTF-8 string; do not free. */
const char *tb_version(void);
#ifdef __cplusplus
}
#endif
#endif
