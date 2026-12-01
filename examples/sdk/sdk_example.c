#include "terrabound.h"
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static void require_ok(int ok, const char *message) {
    if (!ok) {
        fprintf(stderr, "Error: %s\n", message);
        exit(2);
    }
}

static int ends_with_ci(const char *str, const char *suffix) {
    size_t len = strlen(str);
    size_t slen = strlen(suffix);
    if (slen > len) return 0;
    const char *tail = str + (len - slen);
    for (size_t i = 0; i < slen; ++i) {
        char a = tail[i];
        char b = suffix[i];
        if (a >= 'A' && a <= 'Z') a = (char)(a - 'A' + 'a');
        if (b >= 'A' && b <= 'Z') b = (char)(b - 'A' + 'a');
        if (a != b) return 0;
    }
    return 1;
}

static tb_engine_t *open_source(const char *path) {
    if (ends_with_ci(path, "release.json")) {
        tb_engine_t *eng = tb_engine_open_mmap_release(path);
        if (eng == NULL) {
            eng = tb_engine_open_in_memory_release(path);
        }
        return eng;
    }
    if (ends_with_ci(path, ".fgb")) {
        return tb_engine_open_mmap(path);
    }
    return tb_engine_open_in_memory(path);
}

static char *resolve_coord(const tb_engine_t *engine, double lon, double lat, const char *options) {
    size_t required = 0;
    int32_t status = tb_resolve_json(engine, lon, lat, options, NULL, 0, &required);
    char *buffer = NULL;
    while (status == 1) {
        require_ok(required > 0 && required < SIZE_MAX - 32, "Invalid point output length");
        size_t capacity = required + 32;
        char *next = (char *)realloc(buffer, capacity);
        require_ok(next != NULL, "Caller point buffer allocation failed");
        buffer = next;
        status = tb_resolve_json(engine, lon, lat, options, buffer, capacity, &required);
    }
    require_ok(status == 0 && buffer != NULL, "Coordinate lookup failed");
    require_ok(strlen(buffer) + 1 == required, "Point response was incomplete");
    return buffer;
}

int main(int argc, char **argv) {
    const char *input_path = NULL;
    const char *output_path = NULL;
    double lon = 0.5;
    double lat = 0.5;
    int custom_mode = 0;
    const char *lang = NULL;
    const char *expect_id = "sample_district";
    const char *boundary_query = "{\"stable_id\":\"sample_district\"}";
    const char *expect_count_marker = "\"numberReturned\":1";

    if (argc < 2) {
        fprintf(stderr,
            "Usage:\n"
            "  %s <sample.fgb|sample.geojson|release.json> [output-boundary.geojson]\n"
            "  %s <dataset|release.json> [output.geojson] --lon LON --lat LAT "
            "[--lang LOCALE] [--expect-id ID] [--query JSON] [--expect-count N]\n",
            argv[0], argv[0]);
        return 2;
    }

    input_path = argv[1];
    int argi = 2;
    if (argi < argc && strncmp(argv[argi], "--", 2) != 0) {
        output_path = argv[argi++];
    }
    static char count_marker_buf[64];
    while (argi < argc) {
        if (strcmp(argv[argi], "--lon") == 0 && argi + 1 < argc) {
            lon = strtod(argv[++argi], NULL);
            custom_mode = 1;
        } else if (strcmp(argv[argi], "--lat") == 0 && argi + 1 < argc) {
            lat = strtod(argv[++argi], NULL);
            custom_mode = 1;
        } else if (strcmp(argv[argi], "--lang") == 0 && argi + 1 < argc) {
            lang = argv[++argi];
            custom_mode = 1;
        } else if (strcmp(argv[argi], "--expect-id") == 0 && argi + 1 < argc) {
            expect_id = argv[++argi];
            custom_mode = 1;
        } else if (strcmp(argv[argi], "--query") == 0 && argi + 1 < argc) {
            boundary_query = argv[++argi];
            custom_mode = 1;
        } else if (strcmp(argv[argi], "--expect-count") == 0 && argi + 1 < argc) {
            snprintf(count_marker_buf, sizeof(count_marker_buf), "\"numberReturned\":%s", argv[++argi]);
            expect_count_marker = count_marker_buf;
            custom_mode = 1;
        } else {
            fprintf(stderr, "Unknown or incomplete option: %s\n", argv[argi]);
            return 2;
        }
        ++argi;
    }

    require_ok(tb_abi_version() == TB_ABI_VERSION, "SDK/header ABI mismatch");
    printf("TerraBound FFI version %s (ABI %u): opening %s...\n",
           tb_version(), (unsigned)tb_abi_version(), input_path);
    fflush(stdout);

    tb_engine_t *engine = open_source(input_path);
    require_ok(engine != NULL,
               "Engine open failed: check path, target architecture, schema, or release hashes");

    char options[128];
    if (lang != NULL) {
        snprintf(options, sizeof(options), "{\"allow_snap\":false,\"lang\":\"%s\"}", lang);
    } else {
        snprintf(options, sizeof(options), "{\"allow_snap\":false}");
    }

    char *point = resolve_coord(engine, lon, lat, options);
    printf("Coordinate result: %s\n", point);
    if (expect_id != NULL && expect_id[0] != '\0') {
        char id_marker[256];
        snprintf(id_marker, sizeof(id_marker), "\"stable_id\":\"%s\"", expect_id);
        require_ok(strstr(point, id_marker) != NULL, "Unexpected resolved stable_id");
    }
    if (!custom_mode) {
        require_ok(strstr(point, "\"match_type\":\"exact\"") != NULL,
                   "Expected exact match on public sample coordinate (0.5, 0.5)");

        char *outside = resolve_coord(engine, 10.0, 10.0, "{\"allow_snap\":false}");
        require_ok(strstr(outside, "\"match_type\":\"no_match\"") != NULL,
                   "Expected no_match outside sample coverage");
        require_ok(strstr(outside, "\"resolved_level\":null") != NULL,
                   "Expected null resolved_level on no_match");
        free(outside);

        size_t bad_req = 99;
        int32_t bad_status = tb_resolve_json(engine, 200.0, 0.0, NULL, NULL, 0, &bad_req);
        require_ok(bad_status == -2 && bad_req == 0,
                   "Expected -2 error status for out-of-range longitude");
    }
    free(point); /* Point buffers belong to this caller. */

    tb_json_t *result = NULL;
    int32_t status = tb_boundary_json(engine, boundary_query, &result);
    require_ok(status == 0 && result != NULL, "Boundary lookup failed");
    size_t size = tb_json_length(result);
    const char *data = tb_json_data(result);
    require_ok(size > 0 && data != NULL && data[size] == 0, "Invalid boundary payload");
    require_ok(strstr(data, expect_count_marker) != NULL,
               "Boundary feature count did not match expectation");

    tb_engine_close(engine); /* The SDK-owned boundary result stays alive after engine close. */

    if (output_path != NULL) {
        FILE *output = fopen(output_path, "wb");
        require_ok(output != NULL, "Cannot open boundary output file");
        require_ok(fwrite(data, 1, size, output) == size, "Boundary file write failed");
        require_ok(fclose(output) == 0, "Boundary output close failed");
    }
    printf("Complete boundary bytes: %zu\n", size);
    tb_json_free(result); /* SDK results must use tb_json_free. */
    puts("SDK example verification passed.");
    return 0;
}
