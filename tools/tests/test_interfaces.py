"""Real process checks. Run cargo build --workspace --offline before this suite."""
import copy
import json
import math
import os
from pathlib import Path
import socket
import struct
import subprocess
import tempfile
import time
import unittest
import requests

ROOT=Path(__file__).resolve().parents[2]
BIN=ROOT/"target/debug"
SUFFIX=".exe" if os.name=="nt" else ""
FIXTURE=ROOT/"data/sample/sample.geojson"
FLAGS=subprocess.CREATE_NO_WINDOW if os.name=="nt" else 0

def run(command, **kwargs):
    kwargs.setdefault("timeout",30)
    return subprocess.run([str(x) for x in command],capture_output=True,text=True,encoding="utf-8",errors="replace",creationflags=FLAGS,**kwargs)

class InterfaceTests(unittest.TestCase):
    def setUp(self):
        self.http = requests.Session()
        self.http.trust_env = False
        self.addCleanup(self.http.close)

    def test_cli_zero_iterations_is_a_parameter_error_and_snap_can_be_disabled(self):
        cli=BIN/("terrabound-cli"+SUFFIX)
        zero=run([cli,"bench","--iterations","0","--data","nonexistent.fgb"])
        self.assertEqual(zero.returncode,2,zero.stderr)
        self.assertNotIn("panicked",zero.stderr)
        self.assertNotIn("Loading",zero.stdout)
        one=run([cli,"bench","--iterations","1","--data",FIXTURE])
        self.assertEqual(one.returncode,0,one.stderr)
        for snap,expected in [("false","no_match"),("true","nearest_snap")]:
            result=run([cli,"resolve","--data",FIXTURE,"--lon","-0.01","--lat","0.5","--snap",snap,"--json"])
            self.assertEqual(result.returncode,0,result.stderr)
            self.assertEqual(json.loads(result.stdout)["match_type"],expected)

    def test_builder_failure_preserves_previously_valid_file(self):
        builder=BIN/("terrabound-FGBbuilder"+SUFFIX)
        with tempfile.TemporaryDirectory(prefix="TerraBound path with spaces ") as temporary:
            root=Path(temporary)
            output=root/"current.fgb"
            valid=run([builder,"--input",FIXTURE,"--output",output])
            self.assertEqual(valid.returncode,0,valid.stderr)
            before=output.read_bytes()
            source=json.loads(FIXTURE.read_text(encoding="utf-8"))
            source["features"][0]["properties"]["schema_version"]=999
            invalid=root/"invalid.geojson"
            invalid.write_text(json.dumps(source),encoding="utf-8")
            failure=run([builder,"--input",invalid,"--output",output])
            self.assertNotEqual(failure.returncode,0)
            self.assertEqual(output.read_bytes(),before)
            failure=run([builder,"--input",FIXTURE,"--output",output,"--simplify=-0.0005"])
            self.assertNotEqual(failure.returncode,0)
            self.assertEqual(output.read_bytes(),before)

    def test_http_and_cli_return_same_domain_result(self):
        with socket.socket() as reserved:
            reserved.bind(("127.0.0.1",0))
            port=reserved.getsockname()[1]
        server=subprocess.Popen([str(BIN/("terrabound-server"+SUFFIX)),"--data",str(FIXTURE),"--port",str(port)],
            stdout=subprocess.PIPE,stderr=subprocess.PIPE,creationflags=FLAGS)
        try:
            base=f"http://127.0.0.1:{port}"
            deadline=time.monotonic()+8
            while True:
                try:
                    if self.http.get(base+"/health",timeout=0.3).ok:
                        break
                except requests.RequestException:
                    pass
                if server.poll() is not None or time.monotonic()>deadline:
                    self.fail("Server did not become ready")
                time.sleep(0.025)
            response=self.http.post(base+"/api/v1/resolve",json={"longitude":0.5,"latitude":0.5},timeout=2)
            self.assertEqual(response.status_code,200)
            http=response.json()["data"]
            cli=run([BIN/("terrabound-cli"+SUFFIX),"resolve","--data",FIXTURE,"--lon","0.5","--lat","0.5","--json"])
            self.assertEqual(cli.returncode,0,cli.stderr)
            domain=json.loads(cli.stdout)
            for field in ("stable_id","resolved_level","match_type","adm0","adm1","adm2","adm3","adm4","hierarchy_codes","display_names"):
                self.assertEqual(http.get(field),domain.get(field),field)
        finally:
            server.terminate()
            try:
                server.wait(timeout=3)
            except subprocess.TimeoutExpired:
                server.kill()
                server.wait(timeout=3)
            server.communicate()

    def test_live_chunked_boundary_download_has_no_old_size_or_count_caps(self):
        template=json.loads(FIXTURE.read_text(encoding="utf-8"))["features"][0]
        points=[[1.123456789012345+0.1*math.cos(i*math.tau/128),
            2.234567890123456+0.1*math.sin(i*math.tau/128)] for i in range(128)]
        points.append(points[0])
        records=[]
        for i in range(512):
            record=copy.deepcopy(template)
            identity=f"precise_{i:04}"
            record["id"]=identity
            properties=record["properties"]
            properties["stable_id"]=identity
            properties["adm3"].update(stable_id=identity,code=f"precise-{i}")
            properties["adm3"]["name"].update(zh="边界"*650,en="x"*3900)
            record["geometry"]["coordinates"]=[[points]]
            records.append(record)
        with tempfile.TemporaryDirectory(prefix="TerraBound full precision ") as temporary:
            source=Path(temporary)/"source.geojson"
            source.write_text(json.dumps({"type":"FeatureCollection","features":records},ensure_ascii=False),encoding="utf-8")
            with socket.socket() as reserved:
                reserved.bind(("127.0.0.1",0))
                port=reserved.getsockname()[1]
            server=subprocess.Popen([str(BIN/("terrabound-server"+SUFFIX)),"--data",str(source),"--port",str(port)],
                stdout=subprocess.PIPE,stderr=subprocess.PIPE,creationflags=FLAGS)
            try:
                base=f"http://127.0.0.1:{port}"
                deadline=time.monotonic()+12
                while True:
                    try:
                        if self.http.get(base+"/health",timeout=0.3).ok:
                            break
                    except requests.RequestException:
                        pass
                    if server.poll() is not None or time.monotonic()>deadline:
                        self.fail("Full precision server did not become ready")
                    time.sleep(0.025)
                with self.http.get(base+"/api/v1/boundary",stream=True,timeout=10) as response:
                    self.assertEqual(response.status_code,200)
                    self.assertEqual(response.headers["content-type"],"application/geo+json")
                    self.assertEqual(response.headers["x-terrabound-feature-count"],"512")
                    self.assertEqual(response.headers["transfer-encoding"].lower(),"chunked")
                    chunks=list(response.iter_content(chunk_size=64*1024))
                self.assertGreater(len(chunks),2)
                body=b"".join(chunks)
                self.assertGreater(len(body),4*1024*1024)
                output=json.loads(body)
                self.assertEqual(output["type"],"FeatureCollection")
                self.assertEqual(output["numberReturned"],512)
                self.assertEqual(len(output["features"]),512)
                vertices=0
                for expected,actual in zip(records,output["features"]):
                    self.assertEqual(expected["properties"]["stable_id"],actual["id"])
                    self.assertEqual(actual["properties"]["adm3"],expected["properties"]["adm3"])
                    actual_points=actual["geometry"]["coordinates"][0][0]
                    self.assertEqual(len(actual_points),len(points))
                    for p,q in zip(points,actual_points):
                        self.assertEqual(struct.pack("<dd",*p),struct.pack("<dd",*q))
                    vertices+=len(actual_points)
                self.assertGreater(vertices,50_000)
                compact=self.http.get(base+"/api/v1/boundary?format=compact",timeout=10)
                self.assertEqual(compact.status_code,200)
                self.assertEqual(compact.json()["data"]["count"],512)
            finally:
                server.terminate()
                try:
                    server.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    server.kill()
                    server.wait(timeout=3)
                server.communicate()

    @unittest.skipUnless(os.name=="nt","MSVC consumer validation is Windows-specific")
    def test_real_c_and_cpp_abi_consumers(self):
        vswhere=Path("C:/Program Files (x86)/Microsoft Visual Studio/Installer/vswhere.exe")
        found=run([vswhere,"-latest","-prerelease","-products","*","-property","installationPath"])
        self.assertEqual(found.returncode,0,found.stderr)
        installation=Path(found.stdout.strip())
        setup=installation/"VC/Auxiliary/Build/vcvars64.bat"
        self.assertTrue(setup.is_file(),"MSVC x64 environment is required")
        header=ROOT/"crates/terrabound-ffi/include"
        source=ROOT/"tools/tests/abi_smoke.c"
        library=BIN/"terrabound_ffi.dll.lib"
        environment=os.environ.copy()
        environment["PATH"]=str(BIN)+os.pathsep+environment.get("PATH","")
        with tempfile.TemporaryDirectory(prefix="TerraBound C consumers ") as temporary:
            folder=Path(temporary)
            fgb=folder/"sample.fgb"
            built=run([BIN/("terrabound-FGBbuilder"+SUFFIX),"--input",FIXTURE,"--output",fgb])
            self.assertEqual(built.returncode,0,built.stdout+built.stderr)
            for language in ("TC","TP"):
                executable=folder/(language+".exe")
                obj=folder/(language+".obj")
                script=folder/"compile.cmd"
                script.write_text(f'@echo off\ncall "{setup}" >nul\nif errorlevel 1 exit /b %errorlevel%\ncl /nologo /W4 /WX /{language} /I"{header}" "{source}" /Fe"{executable}" /Fo"{obj}" /link "{library}" /INCREMENTAL:NO\nexit /b %errorlevel%\n',encoding="utf-8")
                compiled=run(["cmd.exe","/d","/c","compile.cmd"],cwd=folder,timeout=90)
                self.assertEqual(compiled.returncode,0,compiled.stdout+compiled.stderr)
                consumed=run([executable,FIXTURE],env=environment)
                self.assertEqual(consumed.returncode,0,consumed.stdout+consumed.stderr)
                self.assertIn("ABI 1 consumer passed",consumed.stdout)
                consumed=run([executable,fgb,"on-demand"],env=environment)
                self.assertEqual(consumed.returncode,0,consumed.stdout+consumed.stderr)
                self.assertIn("ABI 1 consumer passed",consumed.stdout)

            # Also compile and run the public standalone examples/sdk/sdk_example.c against sample.fgb & sample.geojson
            public_c = ROOT / "examples/sdk/sdk_example.c"
            pub_exe = folder / "sdk_example.exe"
            pub_obj = folder / "sdk_example.obj"
            pub_out = folder / "sample_boundary.geojson"
            pub_script = folder / "compile_example.cmd"
            pub_script.write_text(
                f'@echo off\ncall "{setup}" >nul\nif errorlevel 1 exit /b %errorlevel%\n'
                f'cl /nologo /W4 /WX /TC /I"{header}" "{public_c}" /Fe"{pub_exe}" /Fo"{pub_obj}" /link "{library}" /INCREMENTAL:NO\n'
                f'exit /b %errorlevel%\n',
                encoding="utf-8",
            )
            pub_compiled = run(["cmd.exe", "/d", "/c", "compile_example.cmd"], cwd=folder, timeout=90)
            self.assertEqual(pub_compiled.returncode, 0, pub_compiled.stdout + pub_compiled.stderr)
            for target_data in (FIXTURE, fgb):
                pub_run = run([pub_exe, target_data, pub_out], env=environment)
                self.assertEqual(pub_run.returncode, 0, pub_run.stdout + pub_run.stderr)
                self.assertIn("SDK example verification passed.", pub_run.stdout)
                self.assertEqual(json.loads(pub_out.read_text(encoding="utf-8"))["numberReturned"], 1)

    def test_lod_server_requires_l3_loads_i18n_and_supports_stable_id_roundtrip(self):
        import hashlib
        builder = BIN / ("terrabound-FGBbuilder" + SUFFIX)
        server_bin = BIN / ("terrabound-server" + SUFFIX)
        with tempfile.TemporaryDirectory(prefix="TerraBound LOD i18n ") as temporary:
            root = Path(temporary)
            no_l3_dir = root / "lods_no_l3"
            built_skip = run([builder, "--input", FIXTURE, "--lod-dir", no_l3_dir, "--skip-l3"])
            self.assertEqual(built_skip.returncode, 0, built_skip.stderr)
            self.assertFalse((no_l3_dir / "boundaries.fgb").exists())
            self.assertTrue((no_l3_dir / "boundaries_l0.fgb").is_file())
            self.assertTrue((no_l3_dir / "boundaries_l1.fgb").is_file())
            self.assertTrue((no_l3_dir / "boundaries_l2.fgb").is_file())

            # Missing boundaries.fgb without explicit --data or --allow-degraded-lod must fail startup
            with socket.socket() as s:
                s.bind(("127.0.0.1", 0))
                bad_port = s.getsockname()[1]
            failed_srv = run([server_bin, "--lod-dir", no_l3_dir, "--mode", "mmap", "--port", str(bad_port)])
            self.assertNotEqual(failed_srv.returncode, 0)
            self.assertIn("boundaries.fgb", failed_srv.stderr)

            # Full L0..L3 directory + valid i18n pack loads translations; invalid i18n fails startup
            full_lods = root / "lods_full"
            built_full = run([builder, "--input", FIXTURE, "--lod-dir", full_lods])
            self.assertEqual(built_full.returncode, 0, built_full.stderr)
            self.assertTrue((full_lods / "boundaries.fgb").is_file())

            bad_i18n = root / "bad_i18n"
            bad_i18n.mkdir()
            failed_i18n = run([server_bin, "--lod-dir", full_lods, "--i18n", bad_i18n, "--mode", "mmap", "--port", str(bad_port)])
            self.assertNotEqual(failed_i18n.returncode, 0)

            good_i18n = root / "good_i18n"
            good_i18n.mkdir()
            fr_bytes = json.dumps({
                "schema_version": 1,
                "identity_schema": 1,
                "lang": "fr",
                "adm0": {"COUNTRY_FR": {"name": "France", "adm3": {"sample_district": {"name": "District Synthétique"}}}},
            }).encode("utf-8")
            (good_i18n / "fr.json").write_bytes(fr_bytes)
            (good_i18n / "manifest.json").write_text(
                json.dumps({
                    "schema_version": 1,
                    "identity_schema": 1,
                    "languages": {
                        "fr": {
                            "file": "fr.json",
                            "size_bytes": len(fr_bytes),
                            "sha256": hashlib.sha256(fr_bytes).hexdigest(),
                        }
                    },
                }),
                encoding="utf-8",
            )

            with socket.socket() as s:
                s.bind(("127.0.0.1", 0))
                port = s.getsockname()[1]
            srv = subprocess.Popen(
                [str(server_bin), "--lod-dir", str(full_lods), "--i18n", str(good_i18n), "--mode", "mmap", "--port", str(port)],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                creationflags=FLAGS,
            )
            try:
                base = f"http://127.0.0.1:{port}"
                deadline = time.monotonic() + 8
                while True:
                    try:
                        if self.http.get(base + "/health", timeout=0.3).ok:
                            break
                    except requests.RequestException:
                        pass
                    if srv.poll() is not None or time.monotonic() > deadline:
                        self.fail("LOD + i18n server did not become ready")
                    time.sleep(0.025)

                info = self.http.get(base + "/api/v1/info", timeout=2).json()["data"]
                self.assertEqual(info["primary_source"], "l3")
                self.assertEqual(info["loaded_languages"], ["fr"])
                self.assertEqual(info["loaded_lods"], ["l0", "l1", "l2", "l3"])

                resolved = self.http.post(
                    base + "/api/v1/resolve",
                    json={"longitude": 0.5, "latitude": 0.5, "allow_snap": False, "lang": "fr"},
                    timeout=2,
                ).json()["data"]
                self.assertEqual(resolved["stable_id"], "sample_district")
                self.assertEqual(resolved["display_names"]["adm3"]["name"], "District Synthétique")

                boundary = self.http.get(
                    base + f"/api/v1/boundary?stable_id={resolved['stable_id']}",
                    timeout=2,
                ).json()
                self.assertEqual(boundary["numberReturned"], 1)
                self.assertEqual(boundary["features"][0]["id"], "sample_district")
            finally:
                srv.terminate()
                try:
                    srv.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    srv.kill()
                    srv.wait(timeout=3)
                srv.communicate()

if __name__=="__main__":
    unittest.main()
