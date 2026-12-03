use crate::{InMemoryEngine, MmapEngine, TerraBoundError};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Component, Path};

pub(crate) fn verify_release(path: &Path) -> Result<serde_json::Value, TerraBoundError> {
    let root = path.parent().unwrap_or(Path::new("."));
    let mut manifest: serde_json::Value = serde_json::from_slice(&std::fs::read(path)?)?;
    let error = |reason: &str| TerraBoundError::DataFormat(format!("Invalid release: {reason}"));
    if manifest["schema_version"] != 1
        || manifest["identity_schema"] != 1
        || manifest["abi_version"] != 1
        || manifest["engine_version"] != env!("CARGO_PKG_VERSION")
        || manifest["target"] != env!("TB_TARGET")
    {
        return Err(error("incompatible engine, target, ABI or schema"));
    }
    let identity = manifest
        .as_object_mut()
        .ok_or_else(|| error("manifest must be an object"))?
        .remove("release_id");
    let digest = format!("{:x}", Sha256::digest(serde_json::to_vec(&manifest)?));
    if identity.as_ref().and_then(|v| v.as_str()) != Some(&digest) {
        return Err(error("release_id mismatch"));
    }
    let files = manifest["files"]
        .as_object()
        .ok_or_else(|| error("missing file ledger"))?;
    for (name, entry) in files {
        if Path::new(name)
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
        {
            return Err(error("nonlocal artifact path"));
        }
        let full = root.join(name).canonicalize()?;
        if !full.starts_with(root.canonicalize()?) {
            return Err(error("artifact escapes release directory"));
        }
        let mut file = std::fs::File::open(&full)?;
        let mut hash = Sha256::new();
        let mut size = 0u64;
        let mut buffer = [0u8; 64 * 1024];
        loop {
            let read = file.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            hash.update(&buffer[..read]);
            size += read as u64;
        }
        if entry["size_bytes"].as_u64() != Some(size)
            || entry["sha256"].as_str() != Some(&format!("{:x}", hash.finalize()))
        {
            return Err(error(&format!("artifact hash/size mismatch: {name}")));
        }
    }
    let dataset = manifest["dataset"]
        .as_str()
        .ok_or_else(|| error("missing dataset"))?;
    if !files.contains_key(dataset) {
        return Err(error("dataset not in ledger"));
    }
    let dictionaries = manifest["dictionaries"]
        .as_object()
        .ok_or_else(|| error("missing dictionaries"))?;
    for file in dictionaries.values() {
        let name = file
            .as_str()
            .ok_or_else(|| error("invalid dictionary path"))?;
        if !files.contains_key(name) {
            return Err(error("dictionary not in ledger"));
        }
    }
    if let Some(lods_val) = manifest.get("lods") {
        if !lods_val.is_null() {
            let lods = lods_val
                .as_object()
                .ok_or_else(|| error("lods must be an object"))?;
            for (tier, file) in lods {
                if !matches!(tier.as_str(), "l0" | "l1" | "l2" | "l3") {
                    return Err(error("unknown LOD tier in manifest"));
                }
                let name = file.as_str().ok_or_else(|| error("invalid LOD path"))?;
                if !files.contains_key(name) {
                    return Err(error("LOD file not in ledger"));
                }
            }
        }
    }
    if let Some(extensions_val) = manifest.get("extensions") {
        if !extensions_val.is_null() {
            let extensions = extensions_val
                .as_array()
                .ok_or_else(|| error("extensions must be an array"))?;
            for entry in extensions {
                let name = entry
                    .as_str()
                    .ok_or_else(|| error("invalid extension path"))?;
                if !files.contains_key(name) {
                    return Err(error("extension file not in ledger"));
                }
            }
        }
    }
    Ok(manifest)
}

impl InMemoryEngine {
    pub fn open_release(path: impl AsRef<Path>) -> Result<Self, TerraBoundError> {
        let path = path.as_ref();
        let manifest = verify_release(path)?;
        let root = path.parent().unwrap_or(Path::new("."));
        let mut engine = Self::open(root.join(manifest["dataset"].as_str().unwrap()))?;
        for (locale, file) in manifest["dictionaries"].as_object().unwrap() {
            engine.load_language_pack(locale, root.join(file.as_str().unwrap()))?;
        }
        Ok(engine)
    }
}
impl MmapEngine {
    pub fn open_release(path: impl AsRef<Path>) -> Result<Self, TerraBoundError> {
        Self::open_release_with_cache_bytes(path, crate::mmap_engine::DEFAULT_CACHE_BYTES)
    }

    pub fn open_release_with_cache_bytes(
        path: impl AsRef<Path>,
        cache_budget_bytes: usize,
    ) -> Result<Self, TerraBoundError> {
        let path = path.as_ref();
        let manifest = verify_release(path)?;
        let root = path.parent().unwrap_or(Path::new("."));
        let mut engine = Self::open_with_cache_bytes(
            root.join(manifest["dataset"].as_str().unwrap()),
            cache_budget_bytes,
        )?;
        for (locale, file) in manifest["dictionaries"].as_object().unwrap() {
            engine.load_language_pack(locale, root.join(file.as_str().unwrap()))?;
        }
        Ok(engine)
    }
}
