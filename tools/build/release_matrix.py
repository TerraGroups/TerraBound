#!/usr/bin/env python3
"""Package built SDK targets with identical data, languages, docs, and byte ledgers."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import sys
import tarfile
import tomllib
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
from build_sdk import TARGETS, code_digests
from release import canonical, sha256, stage_extensions, verify

ROOT=Path(__file__).resolve().parents[2]

def local(root,name):
    relative=Path(name);path=(root/relative).resolve()
    if relative.is_absolute() or ".." in relative.parts or not path.is_relative_to(root.resolve()):raise ValueError("Nonlocal release artifact: "+name)
    return path

def copy(source,destination,link=False):
    destination.parent.mkdir(parents=True,exist_ok=True)
    if link:
        try:os.link(source,destination);return
        except OSError:pass
    shutil.copy2(source,destination)

LOD_FILES = (
    ("l0", "boundaries_l0.fgb"),
    ("l1", "boundaries_l1.fgb"),
    ("l2", "boundaries_l2.fgb"),
)

PLATFORM_SLUGS = {
    "x86_64-pc-windows-msvc": "windows-amd64",
    "aarch64-pc-windows-msvc": "windows-arm64",
    "x86_64-unknown-linux-gnu": "linux-amd64",
    "aarch64-unknown-linux-gnu": "linux-arm64",
    "armv7-unknown-linux-gnueabihf": "linux-arm",
    "x86_64-apple-darwin": "macos-amd64",
    "aarch64-apple-darwin": "macos-arm64",
    "aarch64-linux-android": "android-arm64",
    "armv7-linux-androideabi": "android-arm",
    "x86_64-linux-android": "android-amd64",
    "aarch64-apple-ios": "ios-arm64",
    "aarch64-apple-ios-sim": "ios-sim-arm64",
    "x86_64-apple-ios": "ios-sim-amd64",
}

def package(target,build_root,data,languages,provenance,output_root,lod_dir=None,extensions=None):
    if bool(data) == bool(lod_dir):
        raise ValueError("Provide exactly one of --data or --lod-dir")
    lod_root = Path(lod_dir).resolve() if lod_dir else None
    data_path = (lod_root / "boundaries.fgb") if lod_root else Path(data).resolve()
    build_dir=Path(build_root).resolve()/target
    build=json.loads((build_dir/"build.json").read_text(encoding="utf-8"))
    if build["target"]!=target or build["exit_code"]!=0:raise ValueError("Target did not build: "+target)
    if build["source_sha256"]!=code_digests():raise ValueError("Built SDK source/lock no longer matches: "+target)
    root=Path(output_root).resolve()/target
    if root.exists():raise FileExistsError("Immutable release exists: "+str(root))
    dictionary=json.loads((Path(languages)/"manifest.json").read_text(encoding="utf-8"))
    if (dictionary["schema_version"],dictionary["identity_schema"])!=(1,1):raise ValueError("Language schema mismatch")
    binding=json.loads((Path(languages)/"dataset-binding.json").read_text(encoding="utf-8"))
    if binding.get("dataset_sha256")!=sha256(data_path):raise ValueError("Languages belong to another dataset")
    inspection=json.loads((build_dir/"architecture.json").read_text(encoding="utf-8"))
    if inspection["target"]!=target or inspection["result"]!="passed":raise ValueError("Architecture/ABI inspection required")
    source_provenance=json.loads(Path(provenance).read_text(encoding="utf-8"))
    if source_provenance.get("schema_version")!=1 or not source_provenance.get("sources"):raise ValueError("Source provenance required")
    root.mkdir(parents=True)
    binaries={}
    for role,item in build["artifacts"].items():
        original=local(build_dir,item["file"])
        if sha256(original)!=item["sha256"] or original.stat().st_size!=item["size_bytes"]:raise ValueError("Built artifact changed")
        folder="bin" if role in ("cli","server","builder") or item["file"].endswith(".dll") else "lib"
        name=folder+"/"+item["file"];copy(original,root/name);binaries[role]=name
    copy(ROOT/"crates/terrabound-ffi/include/terrabound.h",root/"include/terrabound.h")
    copy(data_path,root/"data/boundaries.fgb",link=True)
    lods={}
    if lod_root is not None:
        lods["l3"]="data/boundaries.fgb"
        for tier,fname in LOD_FILES:
            src_tier=lod_root/fname
            if src_tier.is_file():
                rel="data/"+fname
                copy(src_tier,root/rel,link=True)
                lods[tier]=rel
    for extra in ["precision-ledger.json.gz","rebuild-manifest.json"]:
        p=data_path.parent/extra
        if p.is_file():copy(p,root/"data"/extra)
    locales={}
    for locale,entry in dictionary["languages"].items():
        original=local(Path(languages),entry["file"])
        if sha256(original)!=entry["sha256"] or original.stat().st_size!=entry["size_bytes"]:raise ValueError("Language digest mismatch")
        name="i18n/"+original.name;copy(original,root/name,link=True);locales[locale]=name
    for name in ["manifest.json","coverage_report.json","dataset-binding.json"]:
        p=Path(languages)/name
        if p.is_file():copy(p,root/"i18n"/name)
    for source in source_provenance["sources"]:
        if any(not source.get(k) for k in ("id","version","acquired_from","sha256","crs","coverage","license_materials")):raise ValueError("Incomplete source record")
        materials=[]
        for name in source["license_materials"]:
            original=local(Path(provenance).resolve().parent,name)
            relative="materials/"+Path(name).as_posix();copy(original,root/relative);materials.append(relative)
        source["license_materials"]=materials
    (root/"provenance.json").write_bytes(canonical(source_provenance)+b"\n")
    copy(ROOT/"LICENSE",root/"LICENSE")
    copy(build_dir/"build.json",root/"build.json")
    copy(build_dir/"architecture.json",root/"architecture.json")
    version=tomllib.loads((ROOT/"Cargo.toml").read_text(encoding="utf-8"))["workspace"]["package"]["version"]
    extension_rels=stage_extensions(extensions,root,copy_fn=lambda src,dst:copy(src,dst,link=True))
    manifest={"schema_version":1,"identity_schema":1,"abi_version":1,"engine_version":version,
        "target":target,"toolchain":build["toolchain"],"dataset":"data/boundaries.fgb","dictionaries":locales,
        "binaries":binaries,"requirements":build["requirements"],"source_sha256":build["source_sha256"],
        "certification":"engineering candidate; see provenance.json and language coverage; runtime validation is separately recorded",
        "files":{p.relative_to(root).as_posix():{"size_bytes":p.stat().st_size,"sha256":sha256(p)} for p in root.rglob("*") if p.is_file()}}
    if lods:
        manifest["lods"]=lods
    if extension_rels:
        manifest["extensions"]=extension_rels
    manifest["release_id"]=hashlib.sha256(canonical(manifest)).hexdigest()
    path=root/"release.json";path.write_bytes(canonical(manifest)+b"\n");verify(path)
    return {"target":target,"release_id":manifest["release_id"],"manifest":str(path),"files":len(manifest["files"])}

def archive(root, output):
    root=Path(root).resolve();output=Path(output).resolve();output.parent.mkdir(parents=True,exist_ok=True)
    if output.exists():raise FileExistsError(output)
    version=tomllib.loads((ROOT/"Cargo.toml").read_text(encoding="utf-8"))["workspace"]["package"]["version"]
    slug=PLATFORM_SLUGS.get(root.name,root.name)
    prefix=f"terrabound-{version}-{slug}"
    files=sorted((p for p in root.rglob("*") if p.is_file()),key=lambda p:(p.relative_to(root).as_posix()=="data/boundaries.fgb",p.relative_to(root).as_posix()))
    if output.suffix==".zip":
        with zipfile.ZipFile(output,"w",compression=zipfile.ZIP_DEFLATED,compresslevel=3,allowZip64=True) as z:
            for p in files:z.write(p,prefix+"/"+p.relative_to(root).as_posix())
    else:
        with tarfile.open(output,"w:gz",compresslevel=3) as tar:
            for p in files:
                relative=p.relative_to(root).as_posix();info=tar.gettarinfo(p,arcname=prefix+"/"+relative)
                info.uid=info.gid=0;info.uname=info.gname="";info.mode=0o755 if relative.startswith("bin/") else 0o644
                with p.open("rb") as stream:tar.addfile(info,stream)
    return {"file":output.name,"bytes":output.stat().st_size,"sha256":sha256(output)}

if __name__=="__main__":
    parser=argparse.ArgumentParser();commands=parser.add_subparsers(dest="command",required=True)
    pack=commands.add_parser("pack");pack.add_argument("--target",choices=TARGETS,required=True);pack.add_argument("--build-root",required=True)
    src_group=pack.add_mutually_exclusive_group(required=True);src_group.add_argument("--data");src_group.add_argument("--lod-dir")
    pack.add_argument("--i18n",required=True);pack.add_argument("--extension",action="append",default=[]);pack.add_argument("--provenance",required=True);pack.add_argument("--output-root",required=True)
    compressed=commands.add_parser("archive");compressed.add_argument("directory");compressed.add_argument("output")
    args=parser.parse_args()
    result=package(args.target,args.build_root,args.data,args.i18n,args.provenance,args.output_root,lod_dir=args.lod_dir,extensions=args.extension) if args.command=="pack" else archive(args.directory,args.output)
    print(json.dumps(result,ensure_ascii=False),flush=True)
