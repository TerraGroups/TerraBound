"""Python wrapper for the TerraBound C ABI shared library."""
from __future__ import annotations

import ctypes as C
import json
import os
from pathlib import Path
import sys
from typing import Any, Optional, Sequence, Union

EXPECTED_ABI_VERSION = 1


class TerraBoundError(RuntimeError):
    """Raised when the TerraBound native library reports an error."""


def _default_library_name() -> str:
    if os.name == "nt":
        return "terrabound_ffi.dll"
    if sys.platform == "darwin":
        return "libterrabound_ffi.dylib"
    return "libterrabound_ffi.so"


def _find_library(library_path: Optional[Union[str, Path]] = None, hint_root: Optional[Path] = None) -> Path:
    if library_path is not None:
        resolved = Path(library_path).resolve()
        if not resolved.is_file():
            raise FileNotFoundError(f"TerraBound shared library not found: {resolved}")
        return resolved

    env_path = os.environ.get("TERRABOUND_LIB")
    if env_path:
        resolved = Path(env_path).resolve()
        if not resolved.is_file():
            raise FileNotFoundError(f"TERRABOUND_LIB points to missing shared library: {resolved}")
        return resolved

    lib_name = _default_library_name()
    if hint_root is not None:
        for candidate in (
            hint_root / "bin" / lib_name,
            hint_root / "lib" / lib_name,
            hint_root / lib_name,
        ):
            if candidate.is_file():
                return candidate.resolve()

    parents = Path(__file__).resolve().parents
    if len(parents) > 3 and (parents[3] / "Cargo.toml").is_file():
        repo_root = parents[3]
        workspace_candidates = []
        for idx, profile in enumerate(("release", "debug")):
            candidate = repo_root / "target" / profile / lib_name
            if candidate.is_file():
                # Prefer the newer build; tie-break in favor of release (idx=0 -> priority 1 vs debug 0).
                workspace_candidates.append((candidate.stat().st_mtime_ns, 1 - idx, candidate.resolve()))
        if workspace_candidates:
            workspace_candidates.sort(key=lambda item: (item[0], item[1]), reverse=True)
            return workspace_candidates[0][2]

    raise FileNotFoundError(
        f"Could not locate {lib_name}. Pass library_path=... or set TERRABOUND_LIB."
    )


def _bind_library(lib_path: Path) -> tuple[C.CDLL, Any]:
    dll_dir = os.add_dll_directory(str(lib_path.parent)) if os.name == "nt" else None
    sdk = C.CDLL(str(lib_path))

    sdk.tb_abi_version.argtypes = []
    sdk.tb_abi_version.restype = C.c_uint32

    sdk.tb_version.argtypes = []
    sdk.tb_version.restype = C.c_char_p

    for fn in (
        sdk.tb_engine_open_in_memory,
        sdk.tb_engine_open_mmap,
        sdk.tb_engine_open_in_memory_release,
        sdk.tb_engine_open_mmap_release,
    ):
        fn.argtypes = [C.c_char_p]
        fn.restype = C.c_void_p

    for fn in (
        sdk.tb_engine_attach_extension,
        sdk.tb_engine_attach_extension_dir,
        sdk.tb_engine_load_i18n_dir,
    ):
        fn.argtypes = [C.c_void_p, C.c_char_p]
        fn.restype = C.c_int32

    sdk.tb_engine_set_cache_budget_bytes.argtypes = [C.c_void_p, C.c_size_t]
    sdk.tb_engine_set_cache_budget_bytes.restype = C.c_int32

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

    sdk.tb_convert_coord.argtypes = [
        C.c_double,
        C.c_double,
        C.c_char_p,
        C.c_char_p,
        C.POINTER(C.c_double),
        C.POINTER(C.c_double),
    ]
    sdk.tb_convert_coord.restype = C.c_int32

    sdk.tb_json_data.argtypes = [C.c_void_p]
    sdk.tb_json_data.restype = C.c_void_p

    sdk.tb_json_length.argtypes = [C.c_void_p]
    sdk.tb_json_length.restype = C.c_size_t

    sdk.tb_json_free.argtypes = [C.c_void_p]
    sdk.tb_json_free.restype = None

    abi = sdk.tb_abi_version()
    if abi != EXPECTED_ABI_VERSION:
        if dll_dir is not None:
            dll_dir.close()
        raise TerraBoundError(f"ABI mismatch: expected {EXPECTED_ABI_VERSION}, got {abi}")
    return sdk, dll_dir


class TerraBoundEngine:
    """Offline administrative boundary query engine backed by libterrabound_ffi."""

    def __init__(
        self,
        path: Union[str, Path],
        *,
        mode: str = "in_memory",
        release: bool = False,
        cache_mb: Optional[int] = None,
        library_path: Optional[Union[str, Path]] = None,
        extensions: Optional[Sequence[Union[str, Path]]] = None,
        extension_dir: Optional[Union[str, Path]] = None,
        i18n_dirs: Optional[Sequence[Union[str, Path]]] = None,
    ) -> None:
        if mode not in ("in_memory", "mmap"):
            raise ValueError(f"Unsupported engine mode: {mode!r} (expected 'in_memory' or 'mmap')")
        source_path = Path(path).resolve()
        hint_root = source_path.parent if release else None
        lib_file = _find_library(library_path, hint_root=hint_root)
        self._library_path: Path = lib_file
        self._sdk, self._dll_dir = _bind_library(lib_file)
        self._handle: Optional[int] = None

        encoded = str(source_path).encode("utf-8")
        mmap = mode == "mmap"
        if release and mmap:
            handle = self._sdk.tb_engine_open_mmap_release(encoded)
        elif release:
            handle = self._sdk.tb_engine_open_in_memory_release(encoded)
        elif mmap:
            handle = self._sdk.tb_engine_open_mmap(encoded)
        else:
            handle = self._sdk.tb_engine_open_in_memory(encoded)

        if not handle:
            self.close()
            raise TerraBoundError(f"Failed to open dataset or release: {source_path}")
        self._handle = handle
        try:
            if cache_mb is not None and mmap:
                self.set_cache_budget_mb(cache_mb)
            if i18n_dirs:
                for i18n_dir in i18n_dirs:
                    self.load_i18n_dir(i18n_dir)
            if extension_dir is not None:
                self.attach_extension_dir(extension_dir)
            if extensions:
                for ext in extensions:
                    self.attach_extension(ext)
        except Exception:
            self.close()
            raise

    def __enter__(self) -> "TerraBoundEngine":
        return self

    def __exit__(self, *_exc: object) -> None:
        self.close()

    def __del__(self) -> None:
        self.close()

    @property
    def library_path(self) -> Path:
        """Resolved filesystem path of the loaded native shared library."""
        return self._library_path

    @property
    def version(self) -> str:
        raw = self._sdk.tb_version()
        return raw.decode("utf-8") if raw else ""

    def close(self) -> None:
        handle = getattr(self, "_handle", None)
        if handle:
            self._sdk.tb_engine_close(handle)
            self._handle = None
        dll_dir = getattr(self, "_dll_dir", None)
        if dll_dir is not None:
            dll_dir.close()
            self._dll_dir = None

    def _require_open(self) -> int:
        if not self._handle:
            raise TerraBoundError("Engine handle is closed")
        return self._handle

    def attach_extension(self, path: Union[str, Path]) -> None:
        """Attach a read-only ADM4-ADM5 extension `.fgb` shard (must be called before concurrent queries)."""
        handle = self._require_open()
        resolved = Path(path).resolve()
        status = self._sdk.tb_engine_attach_extension(handle, str(resolved).encode("utf-8"))
        if status != 0:
            raise TerraBoundError(f"Failed to attach extension {resolved} (status {status})")

    def attach_extension_dir(self, directory: Union[str, Path]) -> None:
        """Discover and attach all extension `.fgb` shards inside `directory`."""
        handle = self._require_open()
        resolved = Path(directory).resolve()
        status = self._sdk.tb_engine_attach_extension_dir(handle, str(resolved).encode("utf-8"))
        if status != 0:
            raise TerraBoundError(f"Failed to attach extension directory {resolved} (status {status})")

    def load_i18n_dir(self, directory: Union[str, Path]) -> None:
        """Merge a verified i18n dictionary directory (`manifest.json` + `<lang>.json`) onto the engine."""
        handle = self._require_open()
        resolved = Path(directory).resolve()
        status = self._sdk.tb_engine_load_i18n_dir(handle, str(resolved).encode("utf-8"))
        if status != 0:
            raise TerraBoundError(f"Failed to load i18n directory {resolved} (status {status})")

    def set_cache_budget_bytes(self, num_bytes: int) -> bool:
        """Dynamically adjust mmap LRU cache budget in bytes. Returns False if in-memory."""
        if num_bytes < 0:
            raise ValueError("num_bytes must be non-negative")
        handle = self._require_open()
        status = self._sdk.tb_engine_set_cache_budget_bytes(handle, int(num_bytes))
        if status < 0:
            raise TerraBoundError(f"tb_engine_set_cache_budget_bytes failed with status {status}")
        return status == 0

    def set_cache_budget_mb(self, mb: int) -> bool:
        """Dynamically adjust mmap LRU cache budget in MiB."""
        return self.set_cache_budget_bytes(int(mb) * 1024 * 1024)

    def resolve(
        self,
        lon: float,
        lat: float,
        *,
        coord_type: str = "wgs84",
        allow_snap: bool = True,
        snap_threshold_meters: float = 50_000.0,
        lang: Optional[str] = None,
    ) -> dict[str, Any]:
        handle = self._require_open()
        opts: dict[str, Any] = {
            "coord_type": coord_type,
            "allow_snap": allow_snap,
            "snap_threshold_meters": snap_threshold_meters,
        }
        if lang is not None:
            opts["lang"] = lang
        encoded_opts = json.dumps(opts).encode("utf-8")

        required = C.c_size_t(0)
        capacity = 0
        buffer = None
        while True:
            status = self._sdk.tb_resolve_json(
                handle,
                float(lon),
                float(lat),
                encoded_opts,
                buffer,
                capacity,
                C.byref(required),
            )
            if status != 1:
                break
            capacity = required.value + 32
            buffer = C.create_string_buffer(capacity)

        if status != 0 or buffer is None:
            raise TerraBoundError(f"tb_resolve_json failed with status {status}")
        return json.loads(buffer.value.decode("utf-8"))

    def convert_coord(
        self,
        lon: float,
        lat: float,
        from_coord: str,
        to_coord: str,
    ) -> tuple[float, float]:
        """Convert (lon, lat) between supported coordinate systems ('wgs84', 'cgcs2000', 'gcj02', 'bd09')."""
        out_lon = C.c_double(0.0)
        out_lat = C.c_double(0.0)
        status = self._sdk.tb_convert_coord(
            float(lon),
            float(lat),
            from_coord.encode("utf-8"),
            to_coord.encode("utf-8"),
            C.byref(out_lon),
            C.byref(out_lat),
        )
        if status != 0:
            raise TerraBoundError(f"tb_convert_coord failed with status {status}")
        return (out_lon.value, out_lat.value)

    def boundary(
        self,
        query: Optional[dict[str, Any]] = None,
        *,
        coord_type: Optional[str] = None,
        output_coord_type: Optional[str] = None,
    ) -> dict[str, Any]:
        handle = self._require_open()
        if query is None and coord_type is None and output_coord_type is None:
            encoded_query = None
        else:
            payload = dict(query) if query is not None else {}
            if coord_type is not None:
                payload["coord_type"] = coord_type
            if output_coord_type is not None:
                payload["output_coord_type"] = output_coord_type
            encoded_query = json.dumps(payload).encode("utf-8")
        result = C.c_void_p()
        try:
            status = self._sdk.tb_boundary_json(handle, encoded_query, C.byref(result))
            if status != 0 or not result:
                raise TerraBoundError(f"tb_boundary_json failed with status {status}")
            length = self._sdk.tb_json_length(result)
            ptr = self._sdk.tb_json_data(result)
            raw = C.string_at(ptr, length)
            return json.loads(raw.decode("utf-8"))
        finally:
            if result:
                self._sdk.tb_json_free(result)


__all__ = ["EXPECTED_ABI_VERSION", "TerraBoundEngine", "TerraBoundError"]
