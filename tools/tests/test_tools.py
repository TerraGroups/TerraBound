import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools"))
import check_geometry as geom_audit
import run_builder
from build import release_matrix
from geojson_stream import features as geojson_features


def polygon(x=0, size=1):
    return {"type": "Polygon", "coordinates": [[[x, 0], [x + size, 0], [x + size, size], [x, size], [x, 0]]]}


class EngineToolsTests(unittest.TestCase):
    def test_sample_provenance_matches_fixture_bytes(self):
        sample = ROOT / "data/sample"
        source, = json.loads((sample / "provenance.json").read_text(encoding="utf-8"))["sources"]
        self.assertEqual(source["sha256"], hashlib.sha256((sample / "sample.geojson").read_bytes()).hexdigest())
        for material in source["license_materials"]:
            self.assertTrue((sample / material).is_file())

    def test_geojson_stream_handles_chunk_boundaries_and_rejects_trailing_data(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "collection.geojson"
            record = {
                "type": "Feature",
                "properties": {"id": 1, "large_name": "测试" * 40000},
                "geometry": polygon(),
            }
            record2 = {"type": "Feature", "properties": {"id": 2}, "geometry": polygon(2)}
            collection = {"metadata": {"number": 123456}, "type": "FeatureCollection", "features": [record, record2]}
            path.write_text(json.dumps(collection, ensure_ascii=False), encoding="utf-8")
            self.assertEqual([f["properties"]["id"] for f in geojson_features(path)], [1, 2])
            with path.open("a", encoding="utf-8") as output:
                output.write("trailing")
            with self.assertRaises(ValueError):
                list(geojson_features(path))

    def test_wrapper_uses_project_root_and_has_no_debug_fallback(self):
        with (
            patch.object(run_builder, "find_builder_binary", return_value=None),
            patch.object(sys, "argv", ["run_builder.py", "--help"]),
            patch.object(run_builder.subprocess, "run") as process,
        ):
            process.return_value.returncode = 7
            self.assertEqual(run_builder.main(), 7)
            command = process.call_args.args[0]
            self.assertIn(str(ROOT / "Cargo.toml"), command)
            self.assertIn("--locked", command)
            self.assertEqual(process.call_args.kwargs["cwd"], ROOT)

    def test_geometry_audit_handles_single_multi_geojson_and_truncated_files(self):
        suffix = ".exe" if os.name == "nt" else ""
        builder = ROOT / "target/debug" / ("terrabound-FGBbuilder" + suffix)
        if not builder.is_file():
            self.skipTest(f"Requires built {builder}")

        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            # 1. Single-feature FGB (regression test for Packed Hilbert R-Tree 1-item index size = 2 nodes)
            single_fgb = root / "single.fgb"
            subprocess.run(
                [str(builder), "--input", str(ROOT / "data/sample/sample.geojson"), "--output", str(single_fgb)],
                check=True,
            )
            single_report = root / "single-report.json"
            proc_single = subprocess.run(
                [sys.executable, str(ROOT / "tools/check_geometry.py"), str(single_fgb), "--output", str(single_report)],
                capture_output=True,
                text=True,
                encoding="utf-8",
            )
            self.assertEqual(proc_single.returncode, 0, proc_single.stderr)
            rep1 = json.loads(single_report.read_text(encoding="utf-8"))
            self.assertEqual(rep1["declared_features"], 1)
            self.assertEqual(rep1["invalid_features"], 0)
            self.assertTrue(rep1["quality_gate_passed"])

            # 2. Multi-feature FGB (3 features)
            sample_feat = json.loads((ROOT / "data/sample/sample.geojson").read_text(encoding="utf-8"))["features"][0]
            multi_feats = []
            for idx in range(3):
                clone = json.loads(json.dumps(sample_feat))
                clone["id"] = f"dist_{idx}"
                clone["properties"]["stable_id"] = f"dist_{idx}"
                clone["properties"]["adm3"]["stable_id"] = f"dist_{idx}"
                clone["properties"]["adm3"]["code"] = f"code-{idx}"
                clone["geometry"] = {"type": "MultiPolygon", "coordinates": [polygon(x=idx * 2)["coordinates"]]}
                multi_feats.append(clone)
            multi_geojson = root / "multi.geojson"
            multi_geojson.write_text(json.dumps({"type": "FeatureCollection", "features": multi_feats}), encoding="utf-8")
            multi_fgb = root / "multi.fgb"
            subprocess.run([str(builder), "--input", str(multi_geojson), "--output", str(multi_fgb)], check=True)
            rep3 = geom_audit.audit(multi_fgb)
            self.assertEqual(rep3["declared_features"], 3)
            self.assertTrue(rep3["quality_gate_passed"])

            # 3. Direct GeoJSON audit (valid passes with exit 0; bow-tie polygon exits 1 with entity ID)
            bad_feat = json.loads(json.dumps(sample_feat))
            bad_feat["properties"]["stable_id"] = "bad_bowtie_entity"
            bad_feat["geometry"] = {
                "type": "Polygon",
                "coordinates": [[[0, 0], [2, 2], [0, 2], [2, 0], [0, 0]]],
            }
            bad_geojson = root / "bad.geojson"
            bad_geojson.write_text(json.dumps({"type": "FeatureCollection", "features": [bad_feat]}), encoding="utf-8")
            bad_report = root / "bad-report.json"
            proc_bad = subprocess.run(
                [sys.executable, str(ROOT / "tools/check_geometry.py"), str(bad_geojson), "--output", str(bad_report)],
                capture_output=True,
                text=True,
                encoding="utf-8",
            )
            self.assertEqual(proc_bad.returncode, 1)
            bad_data = json.loads(bad_report.read_text(encoding="utf-8"))
            self.assertFalse(bad_data["quality_gate_passed"])
            self.assertEqual(bad_data["issues"][0]["stable_id"], "bad_bowtie_entity")

            # 4. Truncated FGB files exit cleanly with status 2 (container_error)
            raw_bytes = single_fgb.read_bytes()
            for cut in (6, 20, len(raw_bytes) - 5):
                trunc_fgb = root / f"trunc_{cut}.fgb"
                trunc_fgb.write_bytes(raw_bytes[:cut])
                trunc_report = root / f"trunc_{cut}.json"
                proc_trunc = subprocess.run(
                    [sys.executable, str(ROOT / "tools/check_geometry.py"), str(trunc_fgb), "--output", str(trunc_report)],
                    capture_output=True,
                    text=True,
                    encoding="utf-8",
                )
                self.assertEqual(proc_trunc.returncode, 2)
                self.assertIn("container_error", json.loads(trunc_report.read_text(encoding="utf-8")))

    def test_release_matrix_archive_reads_cargo_version(self):
        import tarfile
        import zipfile
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            stage_dir = root / "x86_64-unknown-linux-gnu"
            (stage_dir / "include").mkdir(parents=True)
            (stage_dir / "include/terrabound.h").write_text("// header\n", encoding="utf-8")
            tar_out = root / "terrabound-linux-amd64.tar.gz"
            archive_meta = release_matrix.archive(stage_dir, tar_out)
            self.assertTrue(tar_out.is_file())
            self.assertEqual(archive_meta["file"], "terrabound-linux-amd64.tar.gz")
            with tarfile.open(tar_out, "r:gz") as tf:
                names = tf.getnames()
                self.assertEqual(names, ["terrabound-1.1.0-linux-amd64/include/terrabound.h"])
                self.assertNotIn("unknown", names[0])


if __name__ == "__main__":
    unittest.main()
