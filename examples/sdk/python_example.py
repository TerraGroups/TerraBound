#!/usr/bin/env python3
"""Standalone C-ABI example working with the public sample dataset or a custom release."""
from __future__ import annotations

import argparse
import ctypes as C
import json
import os
from pathlib import Path
import sys


def _default_lib_name() -> str:
    if os.name == "nt":
        return "terrabound_ffi.dll"
    if sys.platform == "darwin":
        return "libterrabound_ffi.dylib"
    return "libterrabound_ffi.so"


def _resolve_library(explicit: Path | None, input_path: Path, is_release: bool) -> Path:
    if explicit is not None:
        resolved = explicit.resolve()
        if not resolved.is_file():
            raise FileNotFoundError(f"Shared library not found: {resolved}")
        return resolved

    env_path = os.environ.get("TERRABOUND_LIB")
    if env_path:
        resolved = Path(env_path).resolve()
        if not resolved.is_file():
            raise FileNotFoundError(f"TERRABOUND_LIB points to missing file: {resolved}")
        return resolved

    lib_name = _default_lib_name()
    if is_release:
        root = input_path.parent
        for rel in (Path("bin") / lib_name, Path("lib") / lib_name, Path(lib_name)):
            candidate = root / rel
            if candidate.is_file():
                return candidate.resolve()

    repo_root = Path(__file__).resolve().parents[2]
    if (repo_root / "Cargo.toml").is_file():
        found = []
        for idx, profile in enumerate(("release", "debug")):
            candidate = repo_root / "target" / profile / lib_name
            if candidate.is_file():
                found.append((candidate.stat().st_mtime_ns, 1 - idx, candidate.resolve()))
        if found:
            found.sort(key=lambda item: (item[0], item[1]), reverse=True)
            return found[0][2]

    raise FileNotFoundError(
        f"Could not locate {lib_name}. Pass --library or set TERRABOUND_LIB."
    )


def _resolve_point(sdk: C.CDLL, engine: int, lon: float, lat: float, opts: dict) -> dict:
    encoded_opts = json.dumps(opts).encode("utf-8")
    required = C.c_size_t()
    capacity = 0
    buffer = None
    while True:
        status = sdk.tb_resolve_json(
            engine, lon, lat, encoded_opts, buffer, capacity, C.byref(required)
        )
        if status != 1:
            break
        capacity = required.value + 32
        buffer = C.create_string_buffer(capacity)
    if status != 0 or buffer is None:
        raise RuntimeError(f"Coordinate lookup failed with status {status}")
    return json.loads(buffer.value.decode("utf-8"))


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "input",
        type=Path,
        help="Path to sample.fgb, sample.geojson, or release.json",
    )
    parser.add_argument("--library", type=Path, help="Override shared library path")
    parser.add_argument("--output", type=Path, help="Optional path to write boundary GeoJSON")
    parser.add_argument("--lon", type=float, default=0.5, help="Longitude to resolve (default: 0.5)")
    parser.add_argument("--lat", type=float, default=0.5, help="Latitude to resolve (default: 0.5)")
    parser.add_argument("--lang", help="Optional display language code (e.g. zh, en, ja)")
    parser.add_argument(
        "--expect-id",
        default="sample_district",
        help="Expected stable_id (default: sample_district; pass '' to skip check)",
    )
    parser.add_argument(
        "--query",
        help='Optional BoundaryQuery JSON (defaults to {"stable_id": <resolved stable_id>})',
    )
    parser.add_argument(
        "--expect-count",
        type=int,
        default=1,
        help="Expected numberReturned for boundary query (default: 1)",
    )
    args = parser.parse_args()

    input_path = args.input.resolve()
    is_release = input_path.name.lower() == "release.json"
    is_fgb = input_path.suffix.lower() == ".fgb"
    custom_mode = (
        args.lon != 0.5
        or args.lat != 0.5
        or args.lang is not None
        or args.expect_id != "sample_district"
        or args.query is not None
        or args.expect_count != 1
    )

    library = _resolve_library(args.library, input_path, is_release)
    dll_directory = os.add_dll_directory(str(library.parent)) if os.name == "nt" else None
    sdk = C.CDLL(str(library))
    sdk.tb_abi_version.restype = C.c_uint32
    sdk.tb_version.restype = C.c_char_p
    for fn in (
        sdk.tb_engine_open_in_memory,
        sdk.tb_engine_open_mmap,
        sdk.tb_engine_open_in_memory_release,
        sdk.tb_engine_open_mmap_release,
    ):
        fn.argtypes = [C.c_char_p]
        fn.restype = C.c_void_p
    sdk.tb_engine_close.argtypes = [C.c_void_p]
    sdk.tb_engine_close.restype = None
    sdk.tb_resolve_json.argtypes = [
        C.c_void_p,
        C.c_double,
        C.c_double,
        C.c_char_p,
        C.c_void_p,
        C.c_size_t,
        C.POINTER(C.c_size_t),
    ]
    sdk.tb_resolve_json.restype = C.c_int32
    sdk.tb_boundary_json.argtypes = [C.c_void_p, C.c_char_p, C.POINTER(C.c_void_p)]
    sdk.tb_boundary_json.restype = C.c_int32
    sdk.tb_json_data.argtypes = [C.c_void_p]
    sdk.tb_json_data.restype = C.c_void_p
    sdk.tb_json_length.argtypes = [C.c_void_p]
    sdk.tb_json_length.restype = C.c_size_t
    sdk.tb_json_free.argtypes = [C.c_void_p]
    sdk.tb_json_free.restype = None

    if sdk.tb_abi_version() != 1:
        raise RuntimeError("C header/library ABI mismatch")
    print(f"Loaded library: {library}")

    encoded_path = str(input_path).encode("utf-8")
    if is_release:
        engine = sdk.tb_engine_open_mmap_release(encoded_path) or sdk.tb_engine_open_in_memory_release(encoded_path)
    elif is_fgb:
        engine = sdk.tb_engine_open_mmap(encoded_path)
    else:
        engine = sdk.tb_engine_open_in_memory(encoded_path)
    if not engine:
        raise RuntimeError(f"Open failed: check architecture, target, paths, and hashes for {input_path}")

    result = C.c_void_p()
    try:
        opts: dict = {"allow_snap": False}
        if args.lang:
            opts["lang"] = args.lang
        point = _resolve_point(sdk, engine, args.lon, args.lat, opts)
        if args.expect_id and point.get("stable_id") != args.expect_id:
            raise RuntimeError(f"Unexpected stable_id: {point.get('stable_id')!r} != {args.expect_id!r}")
        if args.lang and point.get("display_names", {}).get("adm0", {}).get("language") != args.lang:
            raise RuntimeError(f"Requested language {args.lang!r} not active in display_names")
        print(json.dumps(point, ensure_ascii=False))

        if not custom_mode:
            outside = _resolve_point(sdk, engine, 10.0, 10.0, {"allow_snap": False})
            if outside["match_type"] != "no_match" or outside["resolved_level"] is not None:
                raise RuntimeError(f"Expected no_match outside sample coverage, got {outside}")
            bad_req = C.c_size_t(99)
            bad_status = sdk.tb_resolve_json(engine, 200.0, 0.0, None, None, 0, C.byref(bad_req))
            if bad_status != -2 or bad_req.value != 0:
                raise RuntimeError(f"Expected status -2 on invalid coordinate, got {bad_status}")

        query_json = args.query or json.dumps({"stable_id": point["stable_id"]})
        status = sdk.tb_boundary_json(engine, query_json.encode("utf-8"), C.byref(result))
        if status != 0 or not result:
            raise RuntimeError(f"Boundary lookup failed with status {status}")
        length = sdk.tb_json_length(result)
        data = C.string_at(sdk.tb_json_data(result), length)
        collection = json.loads(data)
        if (
            collection["numberReturned"] != len(collection["features"])
            or len(collection["features"]) != args.expect_count
        ):
            raise RuntimeError(
                f"Unexpected boundary count: got {collection['numberReturned']}, expected {args.expect_count}"
            )
        if args.output is not None:
            args.output.write_bytes(data)
            print(f"Complete boundary: {len(data)} bytes -> {args.output}")
        else:
            print(f"Complete boundary: {len(data)} bytes ({collection['numberReturned']} feature(s))")
    finally:
        sdk.tb_json_free(result)
        sdk.tb_engine_close(engine)
        if dll_directory is not None:
            dll_directory.close()


if __name__ == "__main__":
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8")
    main()
