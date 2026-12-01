import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch
import zipfile

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "bindings/python"))
import terrabound
from terrabound import TerraBoundEngine, TerraBoundError, _find_library

LIB_NAME = (
    "terrabound_ffi.dll"
    if os.name == "nt"
    else ("libterrabound_ffi.dylib" if sys.platform == "darwin" else "libterrabound_ffi.so")
)
DEBUG_LIB = (ROOT / "target/debug" / LIB_NAME).resolve()
FIXTURE = ROOT / "data/sample/sample.geojson"


@unittest.skipUnless(DEBUG_LIB.is_file(), f"Requires built {DEBUG_LIB}")
class PythonSdkTests(unittest.TestCase):
    def test_in_memory_resolve_roundtrip_and_diagnostics(self):
        with TerraBoundEngine(FIXTURE, mode="in_memory", library_path=DEBUG_LIB) as tb:
            self.assertEqual(tb.library_path, DEBUG_LIB)

            res = tb.resolve(0.5, 0.5, allow_snap=False)
            self.assertEqual(res["match_type"], "exact")
            self.assertEqual(res["stable_id"], "sample_district")

            # Round-trip exact boundary lookup via stable_id
            col = tb.boundary({"stable_id": res["stable_id"]})
            self.assertEqual(col["type"], "FeatureCollection")
            self.assertEqual(col["numberReturned"], 1)
            self.assertEqual(col["features"][0]["id"], "sample_district")

            # Out-of-coverage without snap returns no_match with null resolved_level
            miss = tb.resolve(10.0, 10.0, allow_snap=False)
            self.assertEqual(miss["match_type"], "no_match")
            self.assertIsNone(miss["resolved_level"])
            self.assertIsNone(miss["stable_id"])
            self.assertEqual(miss["adm0"]["code"], "ZZ")

            # Coastal/boundary snap within threshold returns nearest_snap
            snapped = tb.resolve(-0.01, 0.5, allow_snap=True)
            self.assertEqual(snapped["match_type"], "nearest_snap")
            self.assertGreater(snapped["snap_distance_meters"], 0.0)

            with self.assertRaises(TerraBoundError):
                tb.resolve(200.0, 0.0)

            self.assertFalse(tb.set_cache_budget_mb(32))

    def test_library_discovery_prefers_newer_build_and_validates_env(self):
        with tempfile.TemporaryDirectory() as tmp:
            fake_repo = Path(tmp) / "repo"
            fake_pkg = fake_repo / "bindings/python/terrabound/__init__.py"
            fake_pkg.parent.mkdir(parents=True)
            fake_pkg.write_text("# stub\n", encoding="utf-8")
            (fake_repo / "Cargo.toml").write_text("[workspace]\n", encoding="utf-8")

            rel_lib = fake_repo / "target/release" / LIB_NAME
            dbg_lib = fake_repo / "target/debug" / LIB_NAME
            rel_lib.parent.mkdir(parents=True)
            dbg_lib.parent.mkdir(parents=True)
            rel_lib.write_bytes(b"old-release")
            dbg_lib.write_bytes(b"new-debug")

            # Make debug strictly newer than release
            os.utime(rel_lib, ns=(1_000_000_000, 1_000_000_000))
            os.utime(dbg_lib, ns=(2_000_000_000, 2_000_000_000))

            with patch.dict(os.environ, {}, clear=False):
                os.environ.pop("TERRABOUND_LIB", None)
                with patch.object(terrabound, "__file__", str(fake_pkg)):
                    self.assertEqual(_find_library(), dbg_lib.resolve())
                    # Now make release newer than debug
                    os.utime(rel_lib, ns=(3_000_000_000, 3_000_000_000))
                    self.assertEqual(_find_library(), rel_lib.resolve())

            # Missing explicit path or TERRABOUND_LIB must fail loudly, never silently fall back
            with self.assertRaises(FileNotFoundError):
                _find_library(library_path=Path(tmp) / "missing_lib.dll")

            with patch.dict(os.environ, {"TERRABOUND_LIB": str(Path(tmp) / "missing_env.dll")}):
                with self.assertRaises(FileNotFoundError):
                    _find_library()

    def test_mmap_dynamic_cache_budget_and_standalone_python_example(self):
        suffix = ".exe" if os.name == "nt" else ""
        builder = ROOT / "target/debug" / ("terrabound-FGBbuilder" + suffix)
        with tempfile.TemporaryDirectory() as tmp:
            fgb = Path(tmp) / "sample.fgb"
            out_geojson = Path(tmp) / "out.geojson"
            subprocess.run([str(builder), "--input", str(FIXTURE), "--output", str(fgb)], check=True)
            with TerraBoundEngine(fgb, mode="mmap", cache_mb=16, library_path=DEBUG_LIB) as tb:
                self.assertTrue(tb.set_cache_budget_mb(0))
                res = tb.resolve(0.5, 0.5, allow_snap=False)
                self.assertEqual(res["match_type"], "exact")
                self.assertTrue(tb.set_cache_budget_mb(32))
                res2 = tb.resolve(0.5, 0.5, allow_snap=False)
                self.assertEqual(res2["stable_id"], "sample_district")

            # Verify standalone examples/sdk/python_example.py works with public sample FGB
            example = ROOT / "examples/sdk/python_example.py"
            proc = subprocess.run(
                [
                    sys.executable,
                    str(example),
                    str(fgb),
                    "--library",
                    str(DEBUG_LIB),
                    "--output",
                    str(out_geojson),
                ],
                capture_output=True,
                text=True,
                encoding="utf-8",
                check=True,
            )
            self.assertIn(f"Loaded library: {DEBUG_LIB}", proc.stdout)
            self.assertTrue(out_geojson.is_file())

    def test_wheel_builds_from_package_root_and_runs_isolated(self):
        with tempfile.TemporaryDirectory() as tmp:
            wheel_dir = Path(tmp) / "wheels"
            site_dir = Path(tmp) / "site"
            wheel_dir.mkdir()
            site_dir.mkdir()
            subprocess.run(
                [
                    sys.executable,
                    "-m",
                    "pip",
                    "wheel",
                    "--no-deps",
                    "--no-build-isolation",
                    str(ROOT / "bindings/python"),
                    "-w",
                    str(wheel_dir),
                ],
                capture_output=True,
                text=True,
                check=True,
            )
            wheels = list(wheel_dir.glob("terrabound-*.whl"))
            self.assertEqual(len(wheels), 1)
            with zipfile.ZipFile(wheels[0]) as zf:
                zf.extractall(site_dir)

            env = os.environ.copy()
            env["PYTHONPATH"] = str(site_dir)
            env["TERRABOUND_LIB"] = str(DEBUG_LIB)
            code = (
                "import os; from pathlib import Path; from terrabound import TerraBoundEngine; "
                f"tb = TerraBoundEngine(r'{FIXTURE}', mode='in_memory'); "
                "assert tb.library_path == Path(os.environ['TERRABOUND_LIB']).resolve(); "
                "r = tb.resolve(0.5, 0.5, allow_snap=False); "
                "assert r['stable_id'] == 'sample_district'; "
                "b = tb.boundary({'stable_id': r['stable_id']}); "
                "assert b['numberReturned'] == 1; "
                "tb.close()"
            )
            subprocess.run([sys.executable, "-S", "-c", code], env=env, check=True)


if __name__ == "__main__":
    unittest.main()
