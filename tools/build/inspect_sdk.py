#!/usr/bin/env python3
"""Inspect real object architectures and exported C ABI symbols before packaging."""
import argparse
import json
from pathlib import Path
import re
import struct
import subprocess

ROOT=Path(__file__).resolve().parents[2]
SYSROOT=Path(subprocess.check_output(["rustc","--print","sysroot"],text=True).strip())
HOST=re.search(r"^host: (.+)$",subprocess.check_output(["rustc","-vV"],text=True),re.M)[1]
LLVM=SYSROOT/"lib/rustlib"/HOST/"bin"

def object_arch(raw):
    if raw.startswith(b"\x7fELF"):
        machine=struct.unpack_from("<H",raw,18)[0]
        return {183:"arm64",40:"armv7",62:"x64"}.get(machine),"ELF",[]
    if raw.startswith(b"MZ"):
        offset=struct.unpack_from("<I",raw,60)[0];machine=struct.unpack_from("<H",raw,offset+4)[0]
        return {0xaa64:"arm64",0x8664:"x64"}.get(machine),"PE",[]
    if raw[:4] in (b"\xcf\xfa\xed\xfe",b"\xce\xfa\xed\xfe"):
        cpu=struct.unpack_from("<I",raw,4)[0];n=struct.unpack_from("<I",raw,16)[0]
        pos=32 if raw[0]==0xcf else 28;platforms=[]
        for _ in range(n):
            cmd,size=struct.unpack_from("<II",raw,pos)
            if cmd==0x32:platforms.append(struct.unpack_from("<I",raw,pos+8)[0])
            pos+=size
        return {0x100000c:"arm64",0x1000007:"x64"}.get(cpu),"Mach-O",platforms
    if len(raw)>20 and struct.unpack_from("<H",raw)[0] in (0xaa64,0x8664):
        return {0xaa64:"arm64",0x8664:"x64"}[struct.unpack_from("<H",raw)[0]],"COFF",[]
    return None,None,[]

def inspect(path):
    raw=Path(path).read_bytes()
    if raw.startswith(b"!<arch>\n"):
        pos=8;architectures=set();platforms=set();objects=0
        while pos+60<=len(raw):
            name=raw[pos:pos+16].decode("ascii",errors="replace").strip()
            size=int(raw[pos+48:pos+58]);data=raw[pos+60:pos+60+size]
            if name.startswith("#1/"):data=data[int(name[3:]):]
            arch,_,p=object_arch(data)
            if arch:architectures.add(arch);platforms.update(p);objects+=1
            pos+=60+size+(size%2)
        if not architectures:raise ValueError("No native object architecture found: "+str(path))
        return {"format":"archive","architectures":sorted(architectures),"objects":objects,"apple_platforms":sorted(platforms)}
    arch,kind,platforms=object_arch(raw)
    if not arch:raise ValueError("Unrecognized target object: "+str(path))
    return {"format":kind,"architectures":[arch],"apple_platforms":platforms}

def main(build_root):
    header=(ROOT/"crates/terrabound-ffi/include/terrabound.h").read_text(encoding="utf-8")
    expected=set(re.findall(r"\b(tb_[a-z0-9_]+)\s*\(",header))
    reports=[]
    for p in sorted(Path(build_root).glob("*/build.json")):
        record=json.loads(p.read_text(encoding="utf-8"));target=record["target"]
        if record["exit_code"]:raise ValueError("Failed target: "+target)
        arch="arm64" if target.startswith("aarch64") else "armv7" if target.startswith("armv7") else "x64"
        artifacts={}
        for role,item in record["artifacts"].items():
            if role=="ffi_import":continue
            result=inspect(p.parent/item["file"])
            if result["architectures"]!=[arch]:raise ValueError("Architecture mismatch: "+target+" "+role)
            if "apple" in target:
                platform=1 if target.endswith("darwin") else 2 if target=="aarch64-apple-ios" else 7
                if result["apple_platforms"]!=[platform]:raise ValueError("Apple device/simulator mismatch: "+target)
            if result["format"]=="ELF" and "gnu" in target:
                details=subprocess.check_output([str(LLVM/"llvm-readobj.exe"),"--version-info","--needed-libs",str(p.parent/item["file"])],text=True)
                versions=sorted(set(re.findall(r"GLIBC_(\d+\.\d+)",details)),key=lambda v:tuple(map(int,v.split("."))))
                if versions and tuple(map(int,versions[-1].split(".")))>(2,17):raise ValueError("glibc baseline exceeded: "+target)
                result["glibc_versions"]=versions
                needed=re.search(r"NeededLibraries \[(.*?)\]",details,re.S)
                result["needed_libraries"]=needed[1].split() if needed else []
            if role=="ffi" and target.endswith("apple-darwin"):
                details=subprocess.check_output([str(LLVM/"llvm-objdump.exe"),"--macho","--dylib-id",str(p.parent/item["file"])],text=True)
                if "@rpath/libterrabound_ffi.dylib" not in details:raise ValueError("Non-relocatable macOS library")
                result["install_name"]="@rpath/libterrabound_ffi.dylib"
            artifacts[role]=result
        role="ffi" if "ffi" in record["artifacts"] else "ffi_static"
        library=p.parent/record["artifacts"][role]["file"]
        if library.suffix==".dll":
            output=subprocess.check_output([str(LLVM/"llvm-readobj.exe"),"--coff-exports",str(library)],text=True,encoding="utf-8",errors="replace")
        else:
            flags=["--defined-only","--extern-only"]
            if library.suffix==".so":flags+=["--dynamic"]
            output=subprocess.check_output([str(LLVM/"llvm-nm.exe"),*flags,str(library)],text=True,encoding="utf-8",errors="replace")
        symbols=set(re.findall(r"\b_?(tb_[a-z0-9_]+)\b",output))
        if not expected.issubset(symbols):raise ValueError("Missing ABI exports for "+target+": "+str(expected-symbols))
        entry={"target":target,"artifacts":artifacts,"c_abi_exports":sorted(expected),"result":"passed"}
        (p.parent/"architecture.json").write_text(json.dumps(entry,indent=2)+"\n",encoding="utf-8")
        reports.append(entry);print(target,"architecture and",len(expected),"C symbols passed",flush=True)
    return reports

if __name__=="__main__":
    parser=argparse.ArgumentParser();parser.add_argument("build_root");args=parser.parse_args()
    results=main(args.build_root)
    (Path(args.build_root)/"architecture-matrix.json").write_text(json.dumps(results,indent=2)+"\n",encoding="utf-8")
