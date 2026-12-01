use crate::{
    BBox, BoundaryQuery, FeatureRecord, InMemoryEngine, LoadDiagnostics, MmapEngine,
    MmapEngineStats, ResolveOptions, ResolveResult, TerraBoundError,
};
use std::borrow::Cow;
use std::path::Path;

/// Unified facade over eager in-memory and memory-mapped FGB engines.
pub enum TerraBoundEngine {
    InMemory(InMemoryEngine),
    Mmap(MmapEngine),
}

impl From<InMemoryEngine> for TerraBoundEngine {
    fn from(engine: InMemoryEngine) -> Self {
        Self::InMemory(engine)
    }
}

impl From<MmapEngine> for TerraBoundEngine {
    fn from(engine: MmapEngine) -> Self {
        Self::Mmap(engine)
    }
}

impl TerraBoundEngine {
    pub fn open(path: impl AsRef<Path>, mmap: bool) -> Result<Self, TerraBoundError> {
        Self::open_with_cache_bytes(path, mmap, crate::mmap_engine::DEFAULT_CACHE_BYTES)
    }

    pub fn open_with_cache_bytes(
        path: impl AsRef<Path>,
        mmap: bool,
        cache_budget_bytes: usize,
    ) -> Result<Self, TerraBoundError> {
        if mmap {
            Ok(Self::Mmap(MmapEngine::open_with_cache_bytes(
                path,
                cache_budget_bytes,
            )?))
        } else {
            Ok(Self::InMemory(InMemoryEngine::open(path)?))
        }
    }

    pub fn open_release(path: impl AsRef<Path>, mmap: bool) -> Result<Self, TerraBoundError> {
        Self::open_release_with_cache_bytes(path, mmap, crate::mmap_engine::DEFAULT_CACHE_BYTES)
    }

    pub fn open_release_with_cache_bytes(
        path: impl AsRef<Path>,
        mmap: bool,
        cache_budget_bytes: usize,
    ) -> Result<Self, TerraBoundError> {
        if mmap {
            Ok(Self::Mmap(MmapEngine::open_release_with_cache_bytes(
                path,
                cache_budget_bytes,
            )?))
        } else {
            Ok(Self::InMemory(InMemoryEngine::open_release(path)?))
        }
    }

    pub fn set_cache_budget_bytes(&self, bytes: usize) -> bool {
        match self {
            Self::InMemory(_) => false,
            Self::Mmap(e) => {
                e.set_cache_budget_bytes(bytes);
                true
            }
        }
    }

    pub fn is_mmap(&self) -> bool {
        matches!(self, Self::Mmap(_))
    }

    pub fn mode_name(&self) -> &'static str {
        if self.is_mmap() {
            "mmap"
        } else {
            "in_memory"
        }
    }

    pub fn feature_count(&self) -> usize {
        match self {
            Self::InMemory(e) => e.feature_count(),
            Self::Mmap(e) => e.feature_count(),
        }
    }

    pub fn bounds(&self) -> Option<BBox> {
        match self {
            Self::InMemory(e) => e.bounds(),
            Self::Mmap(e) => e.bounds(),
        }
    }

    pub fn diagnostics(&self) -> Option<&LoadDiagnostics> {
        match self {
            Self::InMemory(e) => Some(e.diagnostics()),
            Self::Mmap(_) => None,
        }
    }

    pub fn mmap_stats(&self) -> Option<MmapEngineStats> {
        match self {
            Self::InMemory(_) => None,
            Self::Mmap(e) => Some(e.stats()),
        }
    }

    pub fn load_language_pack(
        &mut self,
        lang: &str,
        path: impl AsRef<Path>,
    ) -> Result<usize, TerraBoundError> {
        match self {
            Self::InMemory(e) => e.load_language_pack(lang, path),
            Self::Mmap(e) => e.load_language_pack(lang, path),
        }
    }

    pub fn load_i18n_dir(&mut self, dir: impl AsRef<Path>) -> Result<usize, TerraBoundError> {
        match self {
            Self::InMemory(e) => e.load_i18n_dir(dir),
            Self::Mmap(e) => e.load_i18n_dir(dir),
        }
    }

    pub fn loaded_languages(&self) -> Vec<String> {
        match self {
            Self::InMemory(e) => e.loaded_languages(),
            Self::Mmap(e) => e.loaded_languages(),
        }
    }

    pub fn resolve(
        &self,
        lon: f64,
        lat: f64,
        options: &ResolveOptions,
    ) -> Result<ResolveResult, TerraBoundError> {
        match self {
            Self::InMemory(e) => e.resolve(lon, lat, options),
            Self::Mmap(e) => e.resolve(lon, lat, options),
        }
    }

    pub fn resolve_batch(
        &self,
        coords: &[(f64, f64)],
        options: &ResolveOptions,
    ) -> Vec<Result<ResolveResult, TerraBoundError>> {
        coords
            .iter()
            .map(|&(x, y)| self.resolve(x, y, options))
            .collect()
    }

    pub fn boundary_geojson(
        &self,
        query: Option<&BoundaryQuery>,
    ) -> Result<Vec<u8>, TerraBoundError> {
        match self {
            Self::InMemory(e) => e.boundary_geojson(query),
            Self::Mmap(e) => e.boundary_geojson(query),
        }
    }

    pub fn selected_metadata(
        &self,
        query: Option<&BoundaryQuery>,
    ) -> Result<Vec<&FeatureRecord>, TerraBoundError> {
        match self {
            Self::InMemory(e) => e.boundaries(query),
            Self::Mmap(e) => e.selected_metadata(query),
        }
    }

    pub fn load_feature<'a>(
        &'a self,
        metadata: &'a FeatureRecord,
    ) -> Result<Cow<'a, FeatureRecord>, TerraBoundError> {
        match self {
            Self::InMemory(_) => Ok(Cow::Borrowed(metadata)),
            Self::Mmap(e) => {
                e.load_feature(metadata)
                    .map(|arc| match std::sync::Arc::try_unwrap(arc) {
                        Ok(owned) => Cow::Owned(owned),
                        Err(shared) => Cow::Owned((*shared).clone()),
                    })
            }
        }
    }
}
