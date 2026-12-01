#!/usr/bin/env python3
"""Independent 2D Polygon/MultiPolygon FGB and GeoJSON topology quality ledger.

Supported inputs:
  - FlatGeobuf v3 (`.fgb`, 2D Polygon/MultiPolygon layers)
  - RFC 7946 GeoJSON `FeatureCollection` (`.geojson` / `.json`)

Scope:
  Audits individual feature 2D polygon topology (ring closure, finite WGS-84 coordinate bounds,
  antimeridian split requirement, GEOS validity, and positive area). Does not certify inter-feature
  shared-border coverage, legal status, or absolute surveying accuracy.

Exit codes:
  0 = all audited features passed individual topology checks
  1 = one or more features failed topology checks (issues written to --output)
  2 = unreadable, truncated, or malformed container file
"""
from __future__ import annotations

import argparse
from collections import Counter
import hashlib
import json
import math
from pathlib import Path
import struct
import sys

from flatbuffers.number_types import Uint8Flags, Uint16Flags, Uint64Flags
from flatbuffers.table import Table
from shapely.geometry import MultiPolygon, Polygon, shape
from shapely.validation import explain_validity

sys.path.insert(0, str(Path(__file__).resolve().parent))
from geojson_stream import features as geojson_features


def check_geometry(geometry) -> None:
    if not geometry or geometry.get("type") not in ("Polygon", "MultiPolygon"):
        raise ValueError("Expected polygon geometry")
    polygons = [geometry["coordinates"]] if geometry["type"] == "Polygon" else geometry["coordinates"]
    if not polygons:
        raise ValueError("Empty geometry")
    for polygon in polygons:
        if not polygon:
            raise ValueError("Empty polygon")
        for ring in polygon:
            if len(ring) < 4 or ring[0] != ring[-1] or len({tuple(p) for p in ring}) < 3:
                raise ValueError("Unclosed or degenerate ring")
            for point in ring:
                if (
                    len(point) != 2
                    or not all(math.isfinite(x) for x in point)
                    or abs(point[0]) > 180
                    or abs(point[1]) > 90
                ):
                    raise ValueError("Coordinate outside finite WGS84 range")
            if any(abs(a[0] - b[0]) > 180 for a, b in zip(ring, ring[1:])):
                raise ValueError("Unsplit antimeridian geometry unsupported")
    value = shape(geometry)
    if value.is_empty or value.area <= 0 or not value.is_valid:
        raise ValueError(explain_validity(value))


def _read_exact(stream, count: int, label: str) -> bytes:
    data = stream.read(count)
    if len(data) != count:
        raise ValueError(f"Truncated {label}: expected {count} bytes, got {len(data)}")
    return data


def scalar(table, slot, flag, default=0):
    offset = table.Offset(slot)
    return table.Get(flag, table.Pos + offset) if offset else default


def child(table, slot):
    offset = table.Offset(slot)
    return Table(table.Bytes, table.Indirect(table.Pos + offset)) if offset else None


def vector(table, slot, fmt):
    offset = table.Offset(slot)
    if not offset:
        return []
    length = table.VectorLen(offset)
    start = table.Vector(offset)
    byte_len = struct.calcsize("<" + fmt * length)
    if start < 0 or start + byte_len > len(table.Bytes):
        raise ValueError("Truncated FlatBuffers vector")
    return list(struct.unpack_from("<" + fmt * length, table.Bytes, start))


def children(table, slot):
    offset = table.Offset(slot)
    if not offset:
        return []
    length = table.VectorLen(offset)
    vec_start = table.Vector(offset)
    if vec_start < 0 or vec_start + length * 4 > len(table.Bytes):
        raise ValueError("Truncated FlatBuffers child vector")
    return [Table(table.Bytes, table.Indirect(vec_start + i * 4)) for i in range(length)]


def _check_ring_coords(ring_points: list[tuple[float, float]]) -> str | None:
    if len(ring_points) < 4 or ring_points[0] != ring_points[-1] or len(set(ring_points)) < 3:
        return "Unclosed or degenerate ring"
    for x, y in ring_points:
        if not (math.isfinite(x) and math.isfinite(y)) or abs(x) > 180.0 or abs(y) > 90.0:
            return "Coordinate outside finite WGS84 range"
    if any(abs(a[0] - b[0]) > 180.0 for a, b in zip(ring_points, ring_points[1:])):
        return "Unsplit antimeridian geometry unsupported"
    return None


def decode_fgb_polygon(table) -> tuple[Polygon | None, str | None]:
    if table is None:
        return None, "Missing polygon geometry"
    xy = vector(table, 6, "d")
    if len(xy) % 2 != 0 or not xy:
        return None, "Malformed polygon coordinate array"
    points = list(zip(xy[::2], xy[1::2]))
    ends = vector(table, 4, "I") or [len(points)]
    rings, start = [], 0
    for end in ends:
        if not start < end <= len(points):
            return None, "Invalid ring ends"
        ring_pts = points[start:end]
        ring_err = _check_ring_coords(ring_pts)
        if ring_err:
            return None, ring_err
        rings.append(ring_pts)
        start = end
    if start != len(points):
        return None, "Unaccounted coordinates"
    return Polygon(rings[0], rings[1:]), None


def decode_fgb_properties(table, columns) -> dict:
    raw = bytes(vector(table, 6, "B"))
    position, result = 0, {}
    while position < len(raw):
        if position + 6 > len(raw):
            raise ValueError("Truncated FGB feature properties")
        index = struct.unpack_from("<H", raw, position)[0]
        position += 2
        if index >= len(columns) or columns[index][1] != 11:
            raise ValueError("Audit decoder requires string properties")
        size = struct.unpack_from("<I", raw, position)[0]
        position += 4
        if position + size > len(raw):
            raise ValueError("Truncated FGB property string")
        result[columns[index][0]] = raw[position : position + size].decode("utf-8")
        position += size
    return json.loads(result["properties"]) if "properties" in result else result


def _fgb_index_nodes(count: int, node_size: int) -> int:
    if node_size < 2 or count <= 0:
        return 0
    level = count
    nodes = count
    while True:
        level = (level + node_size - 1) // node_size
        nodes += level
        if level == 1:
            break
    return nodes


def _record_issue(issues: list[dict], reasons: Counter, index: int, stable_id: str | None, reason: str) -> None:
    reasons[reason.split("[")[0].strip()] += 1
    issues.append(
        {
            "feature_index": index,
            "stable_id": stable_id,
            "reason": reason,
            "disposition": "blocked; requires source review, geometry repair, or explicit exclusion from coverage",
        }
    )


def _audit_fgb(path: Path) -> tuple[int, list[dict], Counter]:
    issues: list[dict] = []
    reasons: Counter = Counter()
    file_size = path.stat().st_size
    with path.open("rb") as stream:
        magic = _read_exact(stream, 8, "FGB magic signature")
        if magic != b"fgb\x03fgb\x00":
            raise ValueError("Invalid FGB v3 magic signature")
        header_size = struct.unpack("<I", _read_exact(stream, 4, "FGB header size"))[0]
        raw_header = _read_exact(stream, header_size, "FGB header")
        if len(raw_header) < 4:
            raise ValueError("Truncated FGB header root offset")
        header = Table(raw_header, struct.unpack_from("<I", raw_header)[0])
        count = int(scalar(header, 20, Uint64Flags))
        node_size = int(scalar(header, 22, Uint16Flags, 16))
        kind = int(scalar(header, 8, Uint8Flags))
        if kind not in (3, 6):
            raise ValueError("Audit supports 2D Polygon/MultiPolygon layers only")
        columns = [
            (t.String(t.Pos + t.Offset(4)).decode("utf-8"), scalar(t, 6, Uint8Flags))
            for t in children(header, 18)
        ]
        index_bytes = _fgb_index_nodes(count, node_size) * 40
        if stream.tell() + index_bytes > file_size:
            raise ValueError("Truncated FGB spatial index")
        if index_bytes:
            stream.seek(index_bytes, 1)

        for index in range(count):
            feat_size = struct.unpack("<I", _read_exact(stream, 4, f"FGB feature {index} size"))[0]
            raw_feat = _read_exact(stream, feat_size, f"FGB feature {index}")
            if len(raw_feat) < 4:
                raise ValueError(f"Malformed FGB feature {index}")
            feature = Table(raw_feat, struct.unpack_from("<I", raw_feat)[0])
            props = decode_fgb_properties(feature, columns)
            stable_id = props.get("stable_id")
            geometry = child(feature, 4)
            if geometry is None:
                _record_issue(issues, reasons, index, stable_id, "Missing geometry")
                continue
            part_tables = children(geometry, 18) if kind == 6 else [geometry]
            if not part_tables:
                _record_issue(issues, reasons, index, stable_id, "Empty MultiPolygon")
                continue
            polys = []
            err_msg = None
            for pt in part_tables:
                poly, err_msg = decode_fgb_polygon(pt)
                if err_msg:
                    break
                polys.append(poly)
            if err_msg:
                _record_issue(issues, reasons, index, stable_id, err_msg)
                continue
            multi = MultiPolygon(polys)
            if not multi.is_valid or multi.is_empty or multi.area <= 0:
                _record_issue(issues, reasons, index, stable_id, explain_validity(multi))

        if stream.read(1):
            raise ValueError("Trailing data beyond declared FGB feature count")
    return count, issues, reasons


def _audit_geojson(path: Path) -> tuple[int, list[dict], Counter]:
    issues: list[dict] = []
    reasons: Counter = Counter()
    count = 0
    for index, record in enumerate(geojson_features(path)):
        count += 1
        props = record.get("properties") if isinstance(record, dict) else None
        stable_id = props.get("stable_id") if isinstance(props, dict) else None
        geom = record.get("geometry") if isinstance(record, dict) else None
        try:
            check_geometry(geom)
            shp = shape(geom)
            if not shp.is_valid or shp.is_empty or shp.area <= 0:
                _record_issue(issues, reasons, index, stable_id, explain_validity(shp))
        except ValueError as err:
            _record_issue(issues, reasons, index, stable_id, str(err))
    return count, issues, reasons


def audit(path: str | Path, source: str | Path | None = None) -> dict:
    target = Path(path)
    if not target.is_file():
        raise FileNotFoundError(f"Input file not found: {target}")

    with target.open("rb") as probe:
        prefix = probe.read(8)

    suffix = target.suffix.lower()
    if prefix.startswith(b"fgb") or suffix == ".fgb":
        input_format = "fgb"
        count, issues, reasons = _audit_fgb(target)
    elif suffix in (".geojson", ".json"):
        input_format = "geojson"
        count, issues, reasons = _audit_geojson(target)
    else:
        raise ValueError(f"Unsupported input format for {target}: expected .fgb or .geojson/.json")

    if source:
        by_id = {issue["stable_id"]: issue for issue in issues if issue.get("stable_id")}
        for record in geojson_features(source):
            identity = (record.get("properties") or {}).get("stable_id")
            if identity in by_id:
                issue = by_id[identity]
                try:
                    check_geometry(record.get("geometry"))
                    issue["stitched_input_status"] = "valid before Rust builder"
                except ValueError as error:
                    issue["stitched_input_status"] = str(error)

    with target.open("rb") as stream:
        digest = hashlib.file_digest(stream, "sha256").hexdigest()

    return {
        "file": str(target),
        "format": input_format,
        "sha256": digest,
        "declared_features": count,
        "decoded_features": count,
        "invalid_features": len(issues),
        "quality_gate_passed": not issues,
        "reasons": dict(reasons),
        "issues": issues,
        "scope": "individual 2D polygon topology (ring closure, WGS84 bounds, antimeridian split, GEOS validity); does not certify inter-feature coverage or legal status",
    }


def main() -> int:
    parser = argparse.ArgumentParser(description="Audit 2D polygon topology in .fgb or .geojson datasets")
    parser.add_argument("input", help="Input .fgb or .geojson/.json file")
    parser.add_argument("--source", help="Optional upstream GeoJSON to cross-check failing stable_ids")
    parser.add_argument("--output", required=True, help="Output JSON quality report path")
    args = parser.parse_args()
    try:
        result = audit(args.input, args.source)
    except (OSError, ValueError, struct.error, json.JSONDecodeError) as error:
        err_payload = {
            "file": str(args.input),
            "quality_gate_passed": False,
            "container_error": str(error),
        }
        try:
            out_path = Path(args.output)
            out_path.parent.mkdir(parents=True, exist_ok=True)
            out_path.write_text(json.dumps(err_payload, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
        except OSError:
            pass
        print(json.dumps(err_payload, ensure_ascii=False), file=sys.stderr)
        return 2

    out_path = Path(args.output)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text(json.dumps(result, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print(json.dumps({k: v for k, v in result.items() if k != "issues"}, ensure_ascii=False))
    return 0 if result["quality_gate_passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
