#!/usr/bin/env python3
"""Build and verify an immutable host-platform release. Hashes cover actual file bytes."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parents[2]

def sha256(path):
    with Path(path).open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()

def canonical(value):
    return json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(",", ":")).encode()

def source_digests():
    files = [p for folder in ("crates","tools") for p in (ROOT/folder).rglob("*") if p.suffix in (".rs",".py",".toml",".h",".c",".cpp",".sh",".bat")]
    files += [ROOT/"Cargo.toml",ROOT/"Cargo.lock"]
    return {p.relative_to(ROOT).as_posix():sha256(p) for p in sorted(files)}

def verify(path):
    path = Path(path).resolve()
    manifest = json.loads(path.read_text(encoding="utf-8"))
    identity = manifest.pop("release_id")
    if hashlib.sha256(canonical(manifest)).hexdigest() != identity:
        raise ValueError("release_id mismatch")
    if (manifest["schema_version"],manifest["identity_schema"],manifest["abi_version"]) != (1,1,1):
        raise ValueError("Unsupported release schema/ABI")
    for name, entry in manifest["files"].items():
        relative = Path(name)
        artifact = (path.parent/relative).resolve()
        if relative.is_absolute() or ".." in relative.parts or not artifact.is_relative_to(path.parent):
            raise ValueError("Artifact escapes release")
        if artifact.stat().st_size != entry["size_bytes"] or sha256(artifact) != entry["sha256"]:
            raise ValueError(f"Artifact digest/size mismatch: {name}")
    for name in [manifest["dataset"],*manifest["dictionaries"].values(),*manifest["binaries"].values(),*(manifest.get("lods") or {}).values(),*(manifest.get("extensions") or [])]:
        if name not in manifest["files"]:
            raise ValueError(f"Unbound artifact: {name}")
    manifest["release_id"] = identity
    return manifest

LOD_FILES = (
    ("l0", "boundaries_l0.fgb"),
    ("l1", "boundaries_l1.fgb"),
    ("l2", "boundaries_l2.fgb"),
)

def stage_extensions(extensions, staged_dir, copy_fn=shutil.copy2):
    extension_rels = []
    seen = set()
    for raw in extensions or ():
        src = Path(raw).resolve()
        if not src.is_file() or src.suffix.lower() != ".fgb":
            raise ValueError(f"Invalid extension FGB file: {src}")
        if src.name in seen:
            raise ValueError(f"Duplicate extension filename: {src.name}")
        seen.add(src.name)
        rel = "data/extensions/" + src.name
        dst = staged_dir / rel
        dst.parent.mkdir(parents=True, exist_ok=True)
        copy_fn(src, dst)
        extension_rels.append(rel)
        tbidx = src.with_suffix(".tbidx")
        if tbidx.is_file():
            copy_fn(tbidx, staged_dir / ("data/extensions/" + tbidx.name))
    return extension_rels

def package(data, dictionaries, provenance, output, lod_dir=None, extensions=None):
    if bool(data) == bool(lod_dir):
        raise ValueError("Provide exactly one of --data or --lod-dir")
    output = Path(output).resolve()
    if output.exists():
        raise FileExistsError("Release destinations are immutable; choose a new directory")
    provenance = Path(provenance).resolve()
    if lod_dir is not None:
        lod_root = Path(lod_dir).resolve()
        data = lod_root / "boundaries.fgb"
    else:
        lod_root = None
        data = Path(data).resolve()
    if not data.is_file() or not provenance.is_file():
        raise FileNotFoundError("Dataset (or lod_dir/boundaries.fgb) and provenance materials are required")
    source_provenance = json.loads(provenance.read_text(encoding="utf-8"))
    if source_provenance.get("schema_version") != 1 or not source_provenance.get("sources"):
        raise ValueError("Provenance requires schema_version=1 and nonempty sources")
    for source in source_provenance["sources"]:
        if any(not source.get(key) for key in ("id","version","acquired_from","sha256","crs","coverage","license_materials")):
            raise ValueError("Each source requires version, acquisition, digest, CRS, coverage and license materials")
        if len(source["sha256"]) != 64 or any(c not in "0123456789abcdefABCDEF" for c in source["sha256"]):
            raise ValueError("Invalid source SHA-256")
    sources_before = source_digests()
    # Fresh binaries, source and lockfile are captured in the same operation.
    subprocess.run(["cargo","build","--workspace","--release","--locked"],cwd=ROOT,check=True)
    if source_digests() != sources_before:
        raise ValueError("Source or lockfile changed during build")
    rustc = subprocess.check_output(["rustc","-vV"],text=True)
    target = next(line.split(": ",1)[1] for line in rustc.splitlines() if line.startswith("host: "))
    windows = os.name == "nt"
    names = {
        "cli": "terrabound-cli" + (".exe" if windows else ""),
        "server": "terrabound-server" + (".exe" if windows else ""),
        "builder": "terrabound-FGBbuilder" + (".exe" if windows else ""),
    }
    names["ffi"] = "terrabound_ffi.dll" if windows else ("libterrabound_ffi.dylib" if "apple" in target else "libterrabound_ffi.so")
    if windows:
        names["ffi_import"] = "terrabound_ffi.dll.lib"
    cli = ROOT/"target/release"/names["cli"]
    subprocess.run([str(cli),"info","--data",str(data)],check=True)
    version = tomllib.loads((ROOT/"Cargo.toml").read_text(encoding="utf-8"))["workspace"]["package"]["version"]
    output.parent.mkdir(parents=True,exist_ok=True)
    with tempfile.TemporaryDirectory(dir=output.parent) as temporary:
        staged = Path(temporary)/"release"
        (staged/"bin").mkdir(parents=True)
        (staged/"data").mkdir()
        for name in names.values():
            shutil.copy2(ROOT/"target/release"/name,staged/"bin"/name)
        suffix = data.suffix.lower()
        dataset = "data/boundaries"+suffix
        shutil.copy2(data,staged/dataset)
        lods = {}
        if lod_root is not None:
            lods["l3"] = dataset
            for tier, fname in LOD_FILES:
                src_tier = lod_root / fname
                if src_tier.is_file():
                    rel = "data/" + fname
                    shutil.copy2(src_tier, staged / rel)
                    lods[tier] = rel
        (staged/"materials").mkdir()
        for source in source_provenance["sources"]:
            materials=[]
            for name in source["license_materials"]:
                relative=Path(name)
                original=(provenance.parent/relative).resolve()
                if relative.is_absolute() or ".." in relative.parts or not original.is_relative_to(provenance.parent):
                    raise ValueError("License material must be inside the provenance directory")
                destination=staged/"materials"/relative
                destination.parent.mkdir(parents=True,exist_ok=True)
                shutil.copy2(original,destination)
                materials.append("materials/"+relative.as_posix())
            source["license_materials"]=materials
        (staged/"provenance.json").write_bytes(canonical(source_provenance)+b"\n")
        shutil.copy2(ROOT/"Cargo.lock",staged/"Cargo.lock")
        shutil.copy2(ROOT/"LICENSE",staged/"LICENSE")
        shutil.copy2(ROOT/"crates/terrabound-ffi/include/terrabound.h",staged/"terrabound.h")
        locales = {}
        if dictionaries:
            source = Path(dictionaries).resolve()
            dictionary_manifest = json.loads((source/"manifest.json").read_text(encoding="utf-8"))
            if (dictionary_manifest.get("schema_version"),dictionary_manifest.get("identity_schema")) != (1,1):
                raise ValueError("Incompatible dictionaries")
            (staged/"i18n").mkdir()
            for locale, entry in dictionary_manifest["languages"].items():
                file = source/entry["file"]
                if file.parent != source or sha256(file)!=entry["sha256"] or file.stat().st_size!=entry["size_bytes"]:
                    raise ValueError("Dictionary manifest mismatch")
                name = "i18n/"+file.name
                shutil.copy2(file,staged/name)
                locales[locale] = name
        extension_rels = stage_extensions(extensions, staged)
        manifest = {"schema_version":1,"identity_schema":1,"abi_version":1,"engine_version":version,
            "target":target,"toolchain":rustc,"dataset":dataset,"dictionaries":locales,
            "binaries":{key:"bin/"+name for key,name in names.items()},
            "source_sha256":sources_before,
            "files":{p.relative_to(staged).as_posix():{"sha256":sha256(p),"size_bytes":p.stat().st_size} for p in staged.rglob("*") if p.is_file()},
            "certification":"engineering candidate; performance, coverage and source review require separate evidence"}
        if lods:
            manifest["lods"] = lods
        if extension_rels:
            manifest["extensions"] = extension_rels
        manifest["release_id"] = hashlib.sha256(canonical(manifest)).hexdigest()
        path = staged/"release.json"
        path.write_bytes(canonical(manifest)+b"\n")
        verify(path)
        subprocess.run([str(staged/"bin"/names["cli"]),"info","--release",str(path)],check=True)
        if source_digests() != sources_before:
            raise ValueError("Source changed before release publication")
        os.rename(staged,output)
    return output/"release.json"

def main():
    parser = argparse.ArgumentParser()
    commands = parser.add_subparsers(dest="command",required=True)
    pack = commands.add_parser("pack")
    src_group = pack.add_mutually_exclusive_group(required=True)
    src_group.add_argument("--data")
    src_group.add_argument("--lod-dir")
    pack.add_argument("--i18n")
    pack.add_argument("--extension",action="append",default=[])
    pack.add_argument("--provenance",required=True)
    pack.add_argument("--output",required=True)
    check = commands.add_parser("verify")
    check.add_argument("manifest")
    args = parser.parse_args()
    if args.command == "pack":
        print(package(args.data,args.i18n,args.provenance,args.output,lod_dir=args.lod_dir,extensions=args.extension))
    else:
        print(verify(args.manifest)["release_id"])

if __name__ == "__main__":
    main()
