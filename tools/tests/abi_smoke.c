#include "terrabound.h"
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

int main(int argc, char **argv) {
    assert(argc == 2 || argc == 3 || argc == 6);
    assert(tb_abi_version() == TB_ABI_VERSION);
    tb_engine_t *engine = (argc >= 3 && strcmp(argv[2], "on-demand") == 0)
        ? tb_engine_open_mmap(argv[1])
        : tb_engine_open_in_memory(argv[1]);
    assert(engine != NULL);
    if (argc == 6) {
        assert(tb_engine_attach_extension(NULL, argv[4]) == -1);
        assert(tb_engine_attach_extension_dir(engine, "nonexistent_dir_xyz") == -2);
        assert(tb_engine_attach_extension_dir(engine, argv[3]) == 0);
        assert(tb_engine_attach_extension(engine, argv[4]) == 0);
        assert(tb_engine_load_i18n_dir(engine, argv[5]) == 0);
        size_t ext_required = 0;
        int ext_status = tb_resolve_json(engine, 113.95, 22.55, "{\"lang\":\"zh\"}", NULL, 0, &ext_required);
        assert(ext_status == 1 && ext_required > 1);
        size_t ext_cap = 0;
        char *ext_buf = NULL;
        while (ext_status == 1) {
            ext_cap = ext_required;
            char *resized = (char *)realloc(ext_buf, ext_cap + 1);
            assert(resized != NULL);
            ext_buf = resized;
            ext_status = tb_resolve_json(engine, 113.95, 22.55, "{\"lang\":\"zh\"}", ext_buf, ext_cap, &ext_required);
        }
        assert(ext_status == 0);
        assert(strstr(ext_buf, "\"resolved_level\":5") != NULL);
        assert(strstr(ext_buf, "CN_440305007001") != NULL);
        assert(strstr(ext_buf, "CN_440305007001_ZH") != NULL);
        free(ext_buf);
        tb_engine_close(engine);
        puts("ABI 1 extension consumer passed");
        return 0;
    }
    size_t required = 0;
    int status = tb_resolve_json(engine, 0.5, 0.5, NULL, NULL, 0, &required);
    assert(status == 1 && required > 1);
    size_t capacity = 0;
    unsigned char *buffer = NULL;
    /* Queries are recomputed; latency digit count can change the required size. */
    while (status == 1) {
        capacity = required;
        unsigned char *resized = (unsigned char *)realloc(buffer, capacity + 1);
        assert(resized != NULL);
        buffer = resized;
        memset(buffer, 42, capacity + 1);
        status = tb_resolve_json(engine, 0.5, 0.5, NULL, (char *)buffer, capacity, &required);
    }
    assert(status == 0);
    assert(buffer[capacity] == 42);
    assert(strlen((char *)buffer) + 1 == required);
    assert(strstr((char *)buffer, "sample_district") != NULL);
    assert(strstr((char *)buffer, "exact") != NULL);
    status = tb_resolve_json(engine, 200.0, 0.5, NULL, (char *)buffer, capacity, &required);
    assert(status == -2 && required == 0 && buffer[0] == 0);
    status = tb_resolve_json(engine, 0.5, 0.5, "{\"coord_type\":\"unknown\"}", (char *)buffer, capacity, &required);
    assert(status == -2 && required == 0 && buffer[0] == 0);
    status = tb_resolve_json(engine, 0.5, 0.5, "{\"coord_type\":\"cgcs2000\"}", (char *)buffer, capacity, &required);
    if (status == 1) {
        capacity = required;
        unsigned char *resized = (unsigned char *)realloc(buffer, capacity + 1);
        assert(resized != NULL);
        buffer = resized;
        status = tb_resolve_json(engine, 0.5, 0.5, "{\"coord_type\":\"cgcs2000\"}", (char *)buffer, capacity, &required);
    }
    assert(status == 0 && strstr((char *)buffer, "sample_district") != NULL);
    double conv_lon = 0.0, conv_lat = 0.0;
    assert(tb_convert_coord(116.4074, 39.9042, "cgcs2000", "wgs84", &conv_lon, &conv_lat) == 0);
    assert(conv_lon == 116.4074 && conv_lat == 39.9042);
    assert(tb_convert_coord(116.4074, 39.9042, "unknown", "wgs84", &conv_lon, &conv_lat) == -2);
    tb_json_t *cgcs_boundary = NULL;
    assert(tb_boundary_json(engine, "{\"output_coord_type\":\"cgcs2000\"}", &cgcs_boundary) == 0 && cgcs_boundary != NULL);
    assert(strstr(tb_json_data(cgcs_boundary), "EPSG:4490") != NULL);
    tb_json_free(cgcs_boundary);
    tb_json_t *boundaries = NULL;
    status = tb_boundary_json(engine, NULL, &boundaries);
    assert(status == 0 && boundaries != NULL);
    const char *boundary_data = tb_json_data(boundaries);
    size_t boundary_length = tb_json_length(boundaries);
    assert(boundary_data != NULL && strlen(boundary_data) == boundary_length);
    assert(strstr(boundary_data, "FeatureCollection") != NULL);
    assert(strstr(boundary_data, "sample_district") != NULL);
    assert(strstr(boundary_data, "MultiPolygon") != NULL);
    tb_json_t *empty = NULL;
    status = tb_boundary_json(engine, "{\"adm0\":\"US\"}", &empty);
    assert(status == 0 && empty != NULL);
    assert(strstr(tb_json_data(empty), "\"numberReturned\":0") != NULL);
    tb_json_free(empty);
    tb_json_t *failed = NULL;
    assert(tb_boundary_json(engine, "{\"adm0\":\" \"}", &failed) == -2);
    assert(failed == NULL);
    tb_engine_close(engine);
    assert(strlen(tb_json_data(boundaries)) == boundary_length);
    tb_json_free(boundaries);
    tb_json_free(NULL);
    assert(tb_json_data(NULL) == NULL && tb_json_length(NULL) == 0);
    tb_engine_close(NULL);
    free(buffer);
    puts("ABI 1 consumer passed");
    return 0;
}
