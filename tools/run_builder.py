#!/usr/bin/env python3
"""One root-aware entry point. Packaged binaries require a byte-digest sidecar."""
import hashlib
import json
import os
from pathlib import Path
import platform
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
PLATFORMS = {
    ("windows","amd64"):("windows-x64","terrabound-FGBbuilder.exe"),
    ("windows","x86_64"):("windows-x64","terrabound-FGBbuilder.exe"),
    ("linux","x86_64"):("linux-x64","terrabound-FGBbuilder"),
    ("linux","aarch64"):("linux-arm64","terrabound-FGBbuilder"),
    ("darwin","arm64"):("darwin-arm64","terrabound-FGBbuilder"),
    ("darwin","x86_64"):("darwin-x64","terrabound-FGBbuilder"),
}

def find_builder_binary(tools_dir):
    key = platform.system().lower(),platform.machine().lower()
    if key not in PLATFORMS:
        raise RuntimeError(f"Unsupported platform: {key}")
    tag,name = PLATFORMS[key]
    binary = Path(tools_dir)/"bin"/tag/name
    sidecar = binary.with_suffix(binary.suffix+".json")
    if not binary.is_file() or not sidecar.is_file():
        return None
    manifest = json.loads(sidecar.read_text(encoding="utf-8"))
    if manifest.get("schema_version")!=1 or manifest.get("platform")!=tag:
        raise RuntimeError("Incompatible packaged builder")
    if manifest.get("sha256")!=hashlib.sha256(binary.read_bytes()).hexdigest():
        raise RuntimeError("Packaged builder digest mismatch")
    return str(binary)

def main():
    args = sys.argv[1:] or ["--input",str(ROOT/"data/stitched_global_l2.geojson"),
                              "--lod-dir",str(ROOT/"data/lods")]
    binary = find_builder_binary(ROOT/"tools")
    command = [binary,*args] if binary else [
        "cargo","run","--release","--locked","--manifest-path",str(ROOT/"Cargo.toml"),
        "--bin","terrabound-FGBbuilder","--",*args]
    try:
        return subprocess.run(command,cwd=Path.cwd()).returncode
    except FileNotFoundError:
        print("No verified packaged builder or Cargo toolchain available.",file=sys.stderr)
        return 1

if __name__=="__main__":
    raise SystemExit(main())
