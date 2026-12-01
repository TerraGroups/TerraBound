#include "terrabound.h"
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

int main(int argc, char **argv) {
    assert(argc == 2 || argc == 3);
    assert(tb_abi_version() == TB_ABI_VERSION);
    tb_engine_t *engine = argc == 3 ? tb_engine_open_mmap(argv[1]) : tb_engine_open_in_memory(argv[1]);
    assert(engine != NULL);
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
