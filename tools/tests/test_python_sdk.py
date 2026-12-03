import hashlib
import json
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
            self.assertNotIn("crs", col)

            # CGCS2000 resolve, boundary output, and coordinate conversion
            res_cgcs = tb.resolve(0.5, 0.5, coord_type="cgcs2000", allow_snap=False)
            self.assertEqual(res_cgcs["stable_id"], "sample_district")
            col_cgcs = tb.boundary(output_coord_type="cgcs2000")
            self.assertEqual(col_cgcs["crs"]["properties"]["name"], "EPSG:4490")
            self.assertEqual(col_cgcs["numberReturned"], 1)
            gx, gy = tb.convert_coord(116.4074, 39.9042, "cgcs2000", "gcj02")
            bx, by = tb.convert_coord(gx, gy, "gcj02", "bd09")
            rx, ry = tb.convert_coord(bx, by, "bd09", "cgcs2000")
            self.assertAlmostEqual(rx, 116.4074, places=5)
            self.assertAlmostEqual(ry, 39.9042, places=5)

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

    def test_extensions_sidecar_and_multi_i18n(self):
        suffix = ".exe" if os.name == "nt" else ""
        builder = ROOT / "target/debug" / ("terrabound-FGBbuilder" + suffix)

        def write_gj(path: Path, features: list[dict]) -> None:
            path.write_text(
                json.dumps({"type": "FeatureCollection", "features": features}, ensure_ascii=False),
                encoding="utf-8",
            )

        def write_i18n(i18n_dir: Path, lang: str, adm0_tree: dict) -> None:
            i18n_dir.mkdir(parents=True, exist_ok=True)
            pack_path = i18n_dir / f"{lang}.json"
            payload = {
                "schema_version": 1,
                "identity_schema": 1,
                "lang": lang,
                "adm0": adm0_tree,
            }
            data = json.dumps(payload, ensure_ascii=False).encode("utf-8")
            pack_path.write_bytes(data)
            manifest = {
                "schema_version": 1,
                "identity_schema": 1,
                "languages": {
                    lang: {
                        "file": pack_path.name,
                        "sha256": hashlib.sha256(data).hexdigest(),
                        "size_bytes": len(data),
                    }
                },
            }
            (i18n_dir / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8")

        def make_feat(sid: str, adm3_sid: str, adm3_code: str, adm4=None, adm5=None, coords=None):
            x0, y0, x1, y1 = coords
            return {
                "type": "Feature",
                "id": sid,
                "properties": {
                    "schema_version": 1,
                    "stable_id": sid,
                    "source_id": f"test:{sid}",
                    "adm0": {
                        "stable_id": "COUNTRY_CN",
                        "code_scheme": "iso3166-1",
                        "code": "CN",
                        "name": {"zh": "中国", "en": "China"},
                    },
                    "adm1": {
                        "stable_id": "CN_440000",
                        "code_scheme": "gb2260",
                        "code": "440000",
                        "name": {"zh": "广东省", "en": "Guangdong"},
                    },
                    "adm2": {
                        "stable_id": "CN_440300",
                        "code_scheme": "gb2260",
                        "code": "440300",
                        "name": {"zh": "深圳市", "en": "Shenzhen"},
                    },
                    "adm3": {
                        "stable_id": adm3_sid,
                        "code_scheme": "gb2260",
                        "code": adm3_code,
                        "name": {"zh": "南山区", "en": "Nanshan District"},
                    },
                    "adm4": adm4,
                    "adm5": adm5,
                },
                "geometry": {
                    "type": "MultiPolygon",
                    "coordinates": [[[[x0, y0], [x1, y0], [x1, y1], [x0, y1], [x0, y0]]]],
                },
            }

        adm4_unit = {
            "stable_id": "CN_440305007",
            "code_scheme": "gb10114",
            "code": "440305007",
            "name": {"zh": "粤海街道", "en": "Yuehai Subdistrict"},
        }
        adm5_unit = {
            "stable_id": "CN_440305007001",
            "code_scheme": "gb10114",
            "code": "440305007001",
            "name": {"zh": "海珠社区", "en": "Haizhu Community"},
        }

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            ext_dir = root / "extensions"
            ext_dir.mkdir()
            base_gj = root / "base.geojson"
            adm4_gj = root / "adm4.geojson"
            adm5_gj = root / "adm5.geojson"
            base_fgb = root / "boundaries.fgb"
            adm4_fgb = ext_dir / "44_adm4.fgb"
            adm5_fgb = root / "44_adm5.fgb"

            write_gj(base_gj, [make_feat("CN_440305", "CN_440305", "440305", coords=(113.85, 22.45, 114.05, 22.65))])
            write_gj(adm4_gj, [make_feat("CN_440305007", "CN_440305", "440305", adm4=adm4_unit, coords=(113.90, 22.48, 114.04, 22.60))])
            write_gj(adm5_gj, [make_feat("CN_440305007001", "CN_440305", "440305", adm4=adm4_unit, adm5=adm5_unit, coords=(113.92, 22.52, 114.02, 22.58))])

            subprocess.run([str(builder), "--input", str(base_gj), "--output", str(base_fgb)], check=True)
            subprocess.run([str(builder), "--input", str(adm4_gj), "--output", str(adm4_fgb), "--build-sidecar-index"], check=True)
            subprocess.run([str(builder), "--input", str(adm5_gj), "--output", str(adm5_fgb), "--build-sidecar-index"], check=True)
            self.assertTrue(adm4_fgb.with_suffix(".tbidx").is_file())

            i18n_global = root / "i18n_global"
            i18n_zh = root / "i18n_zh"
            write_i18n(i18n_global, "ja", {"COUNTRY_CN": {"name": "中華人民共和国", "adm3": {"CN_440305": {"name": "南山区(JA)"}}}})
            write_i18n(i18n_zh, "zh", {"COUNTRY_CN": {"name": "中国", "adm5": {"CN_440305007001": {"name": "海珠社区(中国语包)"}}}})

            with TerraBoundEngine(
                base_fgb,
                mode="mmap",
                extension_dir=ext_dir,
                extensions=[adm5_fgb],
                i18n_dirs=[i18n_global, i18n_zh],
                library_path=DEBUG_LIB,
            ) as tb:
                r5 = tb.resolve(113.95, 22.55, lang="zh", allow_snap=False)
                self.assertEqual(r5["resolved_level"], 5)
                self.assertEqual(r5["stable_id"], "CN_440305007001")
                self.assertEqual(r5["display_names"]["adm5"]["name"], "海珠社区(中国语包)")

                r4 = tb.resolve(113.95, 22.50, allow_snap=False)
                self.assertEqual(r4["resolved_level"], 4)
                self.assertEqual(r4["stable_id"], "CN_440305007")

                r3 = tb.resolve(113.87, 22.50, lang="ja", allow_snap=False)
                self.assertEqual(r3["resolved_level"], 3)
                self.assertEqual(r3["display_names"]["adm3"]["name"], "南山区(JA)")

                # Sidecar attribute lookup on attached extension
                b4 = tb.boundary({"stable_id": "CN_440305007"})
                self.assertEqual(b4["numberReturned"], 1)
                self.assertEqual(b4["features"][0]["id"], "CN_440305007")

                # Dynamic attachment APIs also work post-construction
            with TerraBoundEngine(base_fgb, mode="in_memory", library_path=DEBUG_LIB) as tb2:
                tb2.attach_extension_dir(ext_dir)
                tb2.attach_extension(adm5_fgb)
                tb2.load_i18n_dir(i18n_zh)
                r5_dyn = tb2.resolve(113.95, 22.55, lang="zh", allow_snap=False)
                self.assertEqual(r5_dyn["resolved_level"], 5)
                self.assertEqual(r5_dyn["display_names"]["adm5"]["name"], "海珠社区(中国语包)")


if __name__ == "__main__":
    unittest.main()
