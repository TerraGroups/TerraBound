#!/usr/bin/env python3
"""Build target-specific SDKs with source/byte evidence; never substitute a host binary."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[2]
TARGETS = {
    "x86_64-pc-windows-msvc": "desktop",
    "aarch64-pc-windows-msvc": "desktop",
    "x86_64-unknown-linux-gnu": "desktop",
    "aarch64-unknown-linux-gnu": "desktop",
    "armv7-unknown-linux-gnueabihf": "desktop",
    "x86_64-apple-darwin": "desktop",
    "aarch64-apple-darwin": "desktop",
    "aarch64-linux-android": "android",
    "armv7-linux-androideabi": "android",
    "x86_64-linux-android": "android",
    "aarch64-apple-ios": "ios",
    "aarch64-apple-ios-sim": "ios",
    "x86_64-apple-ios": "ios",
}

def sha256(path):
    with Path(path).open("rb") as stream:
        return hashlib.file_digest(stream,"sha256").hexdigest()

def code_digests():
    files=[ROOT/"Cargo.toml",ROOT/"Cargo.lock"]
    files += [p for crate in (ROOT/"crates").iterdir() for p in crate.rglob("*")
              if p.is_file() and (p.suffix in (".rs",".toml",".h"))
              and not any(part in ("tests","examples") for part in p.relative_to(crate).parts)]
    return {p.relative_to(ROOT).as_posix():sha256(p) for p in sorted(files)}

def build(target, output_root, jobs=6):
    kind=TARGETS[target]
    output=Path(output_root).resolve()/target
    output.mkdir(parents=True,exist_ok=True)
    cache=ROOT/"target/sdk-build"/target
    environment=os.environ.copy()
    environment["CARGO_TARGET_DIR"]=str(cache)
    environment["CARGO_BUILD_JOBS"]=str(jobs)
    toolroot=Path(environment.get("TERRABOUND_CROSS_TOOLCHAIN",str(ROOT/"temp/cross-toolchain/python")))
    if toolroot.is_dir():
        environment["PATH"]=os.pathsep.join([str(toolroot/"bin"),str(toolroot/"ziglang"),environment.get("PATH","")])
    target_arg=target
    command=["cargo","build"]
    requirements={}
    if "linux-gnu" in target or target.endswith("linux-gnueabihf") or target.endswith("apple-darwin"):
        zigbuild=toolroot/"bin"/("cargo-zigbuild.exe" if os.name=="nt" else "cargo-zigbuild")
        command=[str(zigbuild) if zigbuild.is_file() else "cargo-zigbuild","zigbuild"]
        if "linux" in target:
            target_arg+=".2.17"
            requirements["glibc_minimum"]="2.17"
        else:
            environment["MACOSX_DEPLOYMENT_TARGET"]="11.0"
            environment["RUSTFLAGS"]=environment.get("RUSTFLAGS","")+" -C link-arg=-Wl,-install_name,@rpath/libterrabound_ffi.dylib"
            requirements["macos_minimum"]="11.0"
    if kind=="android":
        ndk_env=environment.get("ANDROID_NDK_HOME")
        if not ndk_env:
            raise EnvironmentError("ANDROID_NDK_HOME environment variable is required for Android targets")
        ndk=Path(ndk_env)
        prefix={"aarch64-linux-android":"aarch64-linux-android", "armv7-linux-androideabi":"armv7a-linux-androideabi", "x86_64-linux-android":"x86_64-linux-android"}[target]
        host="windows-x86_64" if os.name=="nt" else "linux-x86_64"
        linker=ndk/"toolchains/llvm/prebuilt"/host/"bin"/(prefix+"24-clang"+(".cmd" if os.name=="nt" else ""))
        if not linker.is_file(): raise FileNotFoundError(linker)
        environment["CARGO_TARGET_"+target.upper().replace("-","_")+"_LINKER"]=str(linker)
        requirements["android_api_minimum"]=24
        requirements["ndk"]=ndk.name
    if target=="aarch64-pc-windows-msvc" and os.name=="nt":
        msvc_env=environment.get("MSVC_VC_TOOLS_DIR")
        kit_env=environment.get("WIN_SDK_LIB_DIR")
        if not msvc_env or not kit_env:
            raise EnvironmentError("MSVC_VC_TOOLS_DIR and WIN_SDK_LIB_DIR are required for aarch64-pc-windows-msvc")
        msvc=Path(msvc_env)
        kit=Path(kit_env)
        environment["CARGO_TARGET_AARCH64_PC_WINDOWS_MSVC_LINKER"]=str(msvc/"bin/Hostx64/x64/link.exe")
        crt=Path(environment.get("MSVC_ARM64_LIB",str(ROOT/"temp/cross-toolchain/msvc-arm64/lib")))
        if not (crt/"msvcrt.lib").is_file(): raise FileNotFoundError("ARM64 CRT libraries required: "+str(crt))
        environment["LIB"]=os.pathsep.join(str(p) for p in (crt,kit/"ucrt/arm64",kit/"um/arm64"))
    if kind=="ios":
        command=["cargo","rustc","-p","terrabound-ffi","--lib","--crate-type","staticlib"]
        environment["IPHONEOS_DEPLOYMENT_TARGET"]="13.0"
        requirements["ios_minimum"]="13.0"
    elif kind=="desktop":
        command += ["--workspace"]
    else:
        command += ["-p","terrabound-ffi","--lib"]
    command += ["--release","--target",target_arg,"--locked","--offline"]
    sources=code_digests();started=time.monotonic()
    print(json.dumps({"building":target,"command":command}),flush=True)
    with (output/"build.log").open("w",encoding="utf-8") as log:
        child=subprocess.Popen(command,cwd=ROOT,env=environment,stdout=log,stderr=subprocess.STDOUT,
            creationflags=subprocess.CREATE_NO_WINDOW if os.name=="nt" else 0)
        code=child.wait()
    if code_digests()!=sources: raise RuntimeError("SDK source/lock changed during target build")
    artifacts={}
    directory=cache/target/"release"
    if code==0:
        windows="windows" in target
        names={}
        if kind=="desktop":
            names.update({
                "cli": "terrabound-cli" + (".exe" if windows else ""),
                "server": "terrabound-server" + (".exe" if windows else ""),
                "builder": "terrabound-FGBbuilder" + (".exe" if windows else ""),
            })
        names["ffi_static"]="terrabound_ffi.lib" if windows else "libterrabound_ffi.a"
        if kind!="ios":
            names["ffi"]="terrabound_ffi.dll" if windows else ("libterrabound_ffi.dylib" if "apple" in target else "libterrabound_ffi.so")
        if windows:names["ffi_import"]="terrabound_ffi.dll.lib"
        for role,name in names.items():
            origin=directory/name
            if not origin.is_file():raise FileNotFoundError(origin)
            destination=output/name;shutil.copy2(origin,destination)
            artifacts[role]={"file":name,"size_bytes":destination.stat().st_size,"sha256":sha256(destination)}
    record={"target":target,"kind":kind,"exit_code":code,"seconds":round(time.monotonic()-started,3),
        "command":command,"toolchain":subprocess.check_output(["rustc","-vV"],text=True),
        "source_sha256":sources,"requirements":requirements,"artifacts":artifacts,
        "build_flags":{k:environment[k] for k in ("RUSTFLAGS","MACOSX_DEPLOYMENT_TARGET","IPHONEOS_DEPLOYMENT_TARGET") if k in environment},
        "runtime_validation":"not run"}
    (output/"build.json").write_text(json.dumps(record,ensure_ascii=False,indent=2)+"\n",encoding="utf-8")
    print(json.dumps({"target":target,"exit_code":code,"seconds":record["seconds"],"artifacts":list(artifacts)}),flush=True)
    if code:
        print((output/"build.log").read_text(encoding="utf-8")[-5000:],flush=True)
    return code

if __name__=="__main__":
    parser=argparse.ArgumentParser()
    parser.add_argument("--target",choices=TARGETS,required=True)
    parser.add_argument("--output-root",default="dist/sdk-builds")
    parser.add_argument("--jobs",type=int,default=6)
    args=parser.parse_args()
    raise SystemExit(build(args.target,args.output_root,args.jobs))
