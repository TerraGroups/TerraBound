use crate::coords::{normalize_to_wgs84, parse_fgb_crs, parse_geojson_crs_name, CoordType};
use crate::error::TerraBoundError;
use crate::geom::{BBox, MultiPolygon, Point, Polygon, Ring};
use crate::index::MemorySpatialIndex;
use crate::model::{
    AdminUnit, BoundaryQuery, FeatureRecord, LoadDiagnostics, MatchType, ResolveOptions,
    ResolveResult,
};
use crate::snap::find_nearest_boundary;
use flatgeobuf::FallibleStreamingIterator;
use geozero::FeatureProperties;
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Instant;

pub const SCHEMA_VERSION: u32 = 1;
pub const IDENTITY_SCHEMA: u32 = 1;

#[derive(Deserialize)]
pub(crate) struct CanonicalProperties {
    schema_version: u32,
    stable_id: String,
    source_id: String,
    adm0: AdminUnit,
    adm1: Option<AdminUnit>,
    adm2: Option<AdminUnit>,
    adm3: Option<AdminUnit>,
    adm4: Option<AdminUnit>,
    #[serde(default)]
    adm5: Option<AdminUnit>,
    code: Option<String>,
    level: Option<u8>,
}
impl CanonicalProperties {
    pub(crate) fn into_record(
        self,
        id: u64,
        geometry: MultiPolygon,
    ) -> Result<FeatureRecord, TerraBoundError> {
        if self.schema_version != SCHEMA_VERSION {
            return Err(TerraBoundError::DataFormat(format!(
                "Unsupported schema_version {}",
                self.schema_version
            )));
        }
        let record = FeatureRecord {
            id,
            stable_id: self.stable_id,
            source_id: self.source_id,
            adm0: self.adm0,
            adm1: self.adm1,
            adm2: self.adm2,
            adm3: self.adm3,
            adm4: self.adm4,
            adm5: self.adm5,
            bbox: geometry.bbox(),
            centroid: geometry.centroid(),
            geometry,
        };
        if self
            .code
            .as_ref()
            .is_some_and(|code| code != record.primary_code())
            || self
                .level
                .is_some_and(|level| level != record.resolved_level())
        {
            return Err(TerraBoundError::DataFormat(format!(
                "Conflicting primary code or level: {}",
                record.stable_id
            )));
        }
        Ok(record)
    }
}

/// Eagerly decodes records and constructs an in-memory R-tree; no query-time paging.
pub struct InMemoryEngine {
    index: MemorySpatialIndex,
    diagnostics: LoadDiagnostics,
    language_packs: HashMap<String, HashMap<String, crate::model::DisplayName>>,
    crs: CoordType,
}
impl InMemoryEngine {
    pub fn from_features(mut features: Vec<FeatureRecord>) -> Result<Self, TerraBoundError> {
        if features.is_empty() {
            return Err(TerraBoundError::EmptyDataset);
        }
        let mut ids = HashSet::with_capacity(features.len());
        let mut units = HashMap::with_capacity(features.len());
        if features.len() < 64 {
            for feature in &mut features {
                validate_record_metadata(feature, &mut ids, &mut units)?;
                feature
                    .geometry
                    .validate()
                    .map_err(|e| TerraBoundError::CorruptedFeature {
                        id: feature.stable_id.clone(),
                        reason: e.to_string(),
                    })?;
                feature.bbox = feature.geometry.bbox();
                feature.centroid = feature.geometry.centroid();
            }
        } else {
            for feature in &features {
                validate_record_metadata(feature, &mut ids, &mut units)?;
            }
            validate_geometries_parallel(&mut features)?;
        }
        let count = features.len();
        Ok(Self {
            index: MemorySpatialIndex::new(features),
            diagnostics: LoadDiagnostics {
                total_features: count,
                loaded_administrative_faces: count,
                ..Default::default()
            },
            language_packs: HashMap::new(),
            crs: CoordType::Wgs84,
        })
    }

    /// Constructs an engine from features whose geometries, `bbox`, and `centroid` were already validated.
    pub fn from_validated_features(features: Vec<FeatureRecord>) -> Result<Self, TerraBoundError> {
        if features.is_empty() {
            return Err(TerraBoundError::EmptyDataset);
        }
        let mut ids = HashSet::with_capacity(features.len());
        let mut units = HashMap::with_capacity(features.len());
        for feature in &features {
            validate_record_metadata(feature, &mut ids, &mut units)?;
        }
        let count = features.len();
        Ok(Self {
            index: MemorySpatialIndex::new(features),
            diagnostics: LoadDiagnostics {
                total_features: count,
                loaded_administrative_faces: count,
                ..Default::default()
            },
            language_packs: HashMap::new(),
            crs: CoordType::Wgs84,
        })
    }

    pub fn from_geojson_file<P: AsRef<Path>>(path: P) -> Result<Self, TerraBoundError> {
        let (records, crs) = Self::decode_geojson_records_raw_with_crs(path)?;
        let mut engine = Self::from_features(records)?;
        engine.crs = crs;
        Ok(engine)
    }
    pub fn from_geojson_str(content: &str) -> Result<Self, TerraBoundError> {
        let (records, crs) = Self::decode_geojson_str_raw_with_crs(content)?;
        let mut engine = Self::from_features(records)?;
        engine.crs = crs;
        Ok(engine)
    }
    pub(crate) fn decode_geojson_records_raw_with_crs<P: AsRef<Path>>(
        path: P,
    ) -> Result<(Vec<FeatureRecord>, CoordType), TerraBoundError> {
        let reader = std::io::BufReader::with_capacity(256 * 1024, std::fs::File::open(path)?);
        let root: StreamingFeatureCollection = serde_json::from_reader(reader)?;
        root.into_records_with_crs()
    }
    pub(crate) fn decode_geojson_str_raw_with_crs(
        content: &str,
    ) -> Result<(Vec<FeatureRecord>, CoordType), TerraBoundError> {
        let root: StreamingFeatureCollection = serde_json::from_str(content)?;
        root.into_records_with_crs()
    }
    pub fn from_fgb_file<P: AsRef<Path>>(path: P) -> Result<Self, TerraBoundError> {
        let (records, crs) = Self::decode_fgb_records_raw_with_crs(path)?;
        let mut engine = Self::from_features(records)?;
        engine.crs = crs;
        Ok(engine)
    }
    pub(crate) fn decode_fgb_records_raw_with_crs<P: AsRef<Path>>(
        path: P,
    ) -> Result<(Vec<FeatureRecord>, CoordType), TerraBoundError> {
        let mut reader = std::io::BufReader::with_capacity(256 * 1024, std::fs::File::open(path)?);
        let fgb = flatgeobuf::FgbReader::open(&mut reader).map_err(fgb_error)?;
        let header = fgb.header();
        let geometry_type = header.geometry_type();
        if header.has_z() || header.has_m() || header.has_t() || header.has_tm() {
            return Err(TerraBoundError::DataFormat(
                "Only XY administrative geometry is supported".into(),
            ));
        }
        let crs = parse_fgb_crs(header.crs()).ok_or_else(|| {
            TerraBoundError::DataFormat("FGB requires EPSG:4326 or EPSG:4490".into())
        })?;
        let metadata: serde_json::Value = serde_json::from_str(header.metadata().unwrap_or("{}"))?;
        if metadata["schema_version"] != SCHEMA_VERSION
            || metadata["identity_schema"] != IDENTITY_SCHEMA
        {
            return Err(TerraBoundError::DataFormat(
                "Unsupported FGB schema/identity schema".into(),
            ));
        }
        let expected = header.features_count();
        let mut iter = fgb.select_all().map_err(fgb_error)?;
        let mut records = Vec::with_capacity(expected as usize);
        while let Some(feature) = iter.next().map_err(fgb_error)? {
            let properties: String = feature.property("properties").map_err(fgb_error)?;
            let properties: CanonicalProperties = serde_json::from_str(&properties)?;
            let geometry = feature
                .geometry()
                .ok_or_else(|| TerraBoundError::DataFormat("Missing FGB geometry".into()))?;
            records.push(properties.into_record(
                records.len() as u64 + 1,
                decode_fgb_geometry(geometry, geometry_type)?,
            )?);
        }
        drop(iter);
        use std::io::Read;
        if reader.read(&mut [0u8; 1])? != 0 {
            return Err(TerraBoundError::DataFormat(
                "Trailing FGB data beyond declared feature count".into(),
            ));
        }
        if records.len() as u64 != expected {
            return Err(TerraBoundError::DataFormat(format!(
                "FGB count mismatch: expected {expected}, decoded {}",
                records.len()
            )));
        }
        Ok((records, crs))
    }
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self, TerraBoundError> {
        if path
            .as_ref()
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("fgb"))
        {
            Self::from_fgb_file(path)
        } else {
            Self::from_geojson_file(path)
        }
    }
    pub fn features(&self) -> &[FeatureRecord] {
        self.index.all_features()
    }
    pub fn into_features(self) -> Vec<FeatureRecord> {
        self.index.into_features()
    }
    pub fn feature_count(&self) -> usize {
        self.index.feature_count()
    }
    pub fn crs(&self) -> CoordType {
        self.crs
    }
    pub fn bounds(&self) -> Option<BBox> {
        self.index.bounds()
    }
    pub fn diagnostics(&self) -> &LoadDiagnostics {
        &self.diagnostics
    }
    pub fn load_language_pack<P: AsRef<Path>>(
        &mut self,
        lang: &str,
        path: P,
    ) -> Result<usize, TerraBoundError> {
        crate::language::load_language_pack(&mut self.language_packs, lang, path)
    }
    pub fn load_i18n_dir<P: AsRef<Path>>(&mut self, dir: P) -> Result<usize, TerraBoundError> {
        crate::language::load_i18n_dir(&mut self.language_packs, dir)
    }
    pub fn merge_i18n_dir<P: AsRef<Path>>(&mut self, dir: P) -> Result<usize, TerraBoundError> {
        crate::language::merge_i18n_dir(&mut self.language_packs, dir)
    }
    pub fn loaded_languages(&self) -> Vec<String> {
        crate::language::loaded_languages(&self.language_packs)
    }
    pub(crate) fn language_packs(&self) -> &crate::language::LanguagePacks {
        &self.language_packs
    }
    pub(crate) fn resolve_exact_feature(&self, p: Point) -> Option<&FeatureRecord> {
        let mut candidates = self.index.query_point(p);
        if p.x == -180.0 {
            candidates.extend(self.index.query_point(Point::new(180.0, p.y)));
        }
        candidates
            .into_iter()
            .filter(|f| {
                f.contains_point(p) || (p.x == -180.0 && f.contains_point(Point::new(180.0, p.y)))
            })
            .min_by(|a, b| {
                b.resolved_level()
                    .cmp(&a.resolved_level())
                    .then_with(|| a.stable_id.cmp(&b.stable_id))
            })
    }
    pub(crate) fn resolve_snap_feature(
        &self,
        p: Point,
        threshold_meters: f64,
    ) -> Option<(&FeatureRecord, f64)> {
        let boxes = BBox::from_point(p).expand_conservatively_meters(threshold_meters);
        find_nearest_boundary(p, self.index.query_bboxes(&boxes), threshold_meters)
    }
    /// Returns None on ambiguity. Use query_boundary to retrieve all matching entities.
    pub fn get_boundary_by_code(&self, code: &str) -> Option<&FeatureRecord> {
        self.index.get_by_code(code)
    }
    pub fn get_boundaries_by_name(&self, name: &str) -> Vec<&FeatureRecord> {
        self.index.get_by_name(name)
    }
    pub fn query_boundary(&self, query: &BoundaryQuery) -> Vec<&FeatureRecord> {
        self.index.query_boundary(query)
    }
    /// Returns every matching record in one call. None or an empty query selects all records.
    pub fn boundaries(
        &self,
        query: Option<&BoundaryQuery>,
    ) -> Result<Vec<&FeatureRecord>, TerraBoundError> {
        match query {
            Some(query) if !query.is_empty() => {
                query.validate()?;
                Ok(self.query_boundary(query))
            }
            _ => {
                let mut records: Vec<_> = self.features().iter().collect();
                records.sort_by(|a, b| a.stable_id.cmp(&b.stable_id));
                Ok(records)
            }
        }
    }
    /// Synchronous SDK export: one complete, owned, original-precision FeatureCollection.
    pub fn boundary_geojson(
        &self,
        query: Option<&BoundaryQuery>,
    ) -> Result<Vec<u8>, TerraBoundError> {
        let out_coord = query.map_or(CoordType::Wgs84, BoundaryQuery::effective_output_coord_type);
        crate::geojson::feature_collection_bytes_with_coord(&self.boundaries(query)?, out_coord)
    }
    pub fn resolve(
        &self,
        lon: f64,
        lat: f64,
        options: &ResolveOptions,
    ) -> Result<ResolveResult, TerraBoundError> {
        let start = Instant::now();
        options.validate()?;
        let (lon, lat) = normalize_to_wgs84(lon, lat, options.coord_type)?;
        let p = Point::new(if lon == 180.0 { -180.0 } else { lon }, lat);
        let mut candidates = self.index.query_point(p);
        if p.x == -180.0 {
            candidates.extend(self.index.query_point(Point::new(180.0, lat)));
        }
        // Most specific real level, then stable entity identity. Independent of centroid sampling.
        let best = candidates
            .into_iter()
            .filter(|f| {
                f.contains_point(p) || (p.x == -180.0 && f.contains_point(Point::new(180.0, lat)))
            })
            .min_by(|a, b| {
                b.resolved_level()
                    .cmp(&a.resolved_level())
                    .then_with(|| a.stable_id.cmp(&b.stable_id))
            });
        let matched = if let Some(feature) = best {
            Some((feature, MatchType::Exact, None))
        } else if options.allow_snap {
            let boxes =
                BBox::from_point(p).expand_conservatively_meters(options.snap_threshold_meters);
            find_nearest_boundary(
                p,
                self.index.query_bboxes(&boxes),
                options.snap_threshold_meters,
            )
            .map(|(f, d)| (f, MatchType::NearestSnap, Some(d)))
        } else {
            None
        };
        let locale = options.lang.as_deref().map(normalize_locale);
        let dictionary = crate::language::dictionary(&self.language_packs, locale.as_deref());
        let mut result = if let Some((feature, kind, distance)) = matched {
            feature.to_resolve_result_with_lang(kind, distance, 0, locale.as_deref(), dictionary)
        } else if !options.allow_snap {
            let seam_boxes = BBox::from_point(p)
                .expand_conservatively_meters(crate::snap::DISPUTED_SEAM_MAX_METERS);
            let seam_candidates = self.index.query_bboxes(&seam_boxes);
            let distinct_adm0: HashSet<&str> = seam_candidates
                .iter()
                .map(|f| f.adm0.code.as_str())
                .collect();
            if distinct_adm0.len() >= 2 {
                if let Some((ref_feat, dist)) =
                    crate::snap::find_disputed_seam_reference(p, seam_candidates)
                {
                    ref_feat.to_disputed_seam_result_with_lang(
                        dist,
                        0,
                        locale.as_deref(),
                        dictionary,
                    )
                } else {
                    ResolveResult::no_match(0)
                }
            } else {
                ResolveResult::no_match(0)
            }
        } else {
            // Extent cannot prove coverage between faces or classify international waters.
            ResolveResult::no_match(0)
        };
        result.latency_us = start.elapsed().as_micros() as u64;
        Ok(result)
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
}
pub(crate) fn validate_record_metadata(
    feature: &FeatureRecord,
    ids: &mut HashSet<String>,
    units: &mut HashMap<String, (String, AdminUnit)>,
) -> Result<(), TerraBoundError> {
    if feature.stable_id.trim().is_empty()
        || feature.source_id.trim().is_empty()
        || !ids.insert(feature.stable_id.clone())
    {
        return Err(TerraBoundError::DataFormat(
            "Empty or duplicate entity/source identity".into(),
        ));
    }
    let adm0_code = &feature.adm0.code;
    if feature.stable_id.len() > 512 || feature.source_id.len() > 512 {
        return Err(TerraBoundError::DataFormat(
            "Entity/source identity exceeds 512 UTF-8 bytes".into(),
        ));
    }
    if adm0_code.len() != 2 || !adm0_code.bytes().all(|c| c.is_ascii_uppercase()) {
        return Err(TerraBoundError::InvalidCode {
            code: adm0_code.clone(),
            reason: "adm0 code must be ISO alpha-2 uppercase".into(),
        });
    }
    for unit in std::iter::once(&feature.adm0)
        .chain(feature.adm1.iter())
        .chain(feature.adm2.iter())
        .chain(feature.adm3.iter())
        .chain(feature.adm4.iter())
        .chain(feature.adm5.iter())
    {
        if unit.code.trim().is_empty()
            || !unit.code.is_ascii()
            || unit.code != unit.code.trim()
            || unit.stable_id.trim().is_empty()
            || unit.code_scheme.trim().is_empty()
        {
            return Err(TerraBoundError::InvalidCode {
                code: unit.code.clone(),
                reason: "Each unit requires identity, scheme, and a nonempty ASCII code".into(),
            });
        }
        if unit.name.zh.trim().is_empty() || unit.name.en.trim().is_empty() {
            return Err(TerraBoundError::DataFormat(format!(
                "Missing name for {}",
                unit.stable_id
            )));
        }
        if unit.code.len() > 256
            || unit.stable_id.len() > 512
            || unit.code_scheme.len() > 64
            || [&unit.name.zh, &unit.name.en]
                .iter()
                .any(|s| s.len() > 4096)
            || unit.name.local.as_ref().is_some_and(|s| s.len() > 4096)
        {
            return Err(TerraBoundError::DataFormat(format!(
                "Administrative text exceeds Schema limits: {}",
                unit.stable_id
            )));
        }
        if let Some((prev_adm0, prev_unit)) = units.get(&unit.stable_id) {
            if prev_adm0 != adm0_code || prev_unit != unit {
                return Err(TerraBoundError::DataFormat(format!(
                    "Conflicting unit {}",
                    unit.stable_id
                )));
            }
        } else {
            units.insert(unit.stable_id.clone(), (adm0_code.clone(), unit.clone()));
        }
    }
    Ok(())
}

pub(crate) fn configured_workers(max_cap: Option<usize>) -> usize {
    let default_workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    let capped = std::env::var("TERRABOUND_THREADS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|&n| n >= 1)
        .map_or(default_workers, |env_n| default_workers.min(env_n));
    match max_cap {
        Some(cap) => capped.clamp(1, cap),
        None => capped.max(1),
    }
}

pub(crate) fn validate_geometries_parallel(
    features: &mut [FeatureRecord],
) -> Result<(), TerraBoundError> {
    let workers = configured_workers(None).min(features.len());
    if workers <= 1 {
        for feature in features {
            feature
                .geometry
                .validate()
                .map_err(|e| TerraBoundError::CorruptedFeature {
                    id: feature.stable_id.clone(),
                    reason: e.to_string(),
                })?;
            feature.bbox = feature.geometry.bbox();
            feature.centroid = feature.geometry.centroid();
        }
        return Ok(());
    }
    let chunk_size = features.len().div_ceil(workers);
    let mut results: Vec<Result<(), TerraBoundError>> = Vec::with_capacity(workers);
    std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers);
        for chunk in features.chunks_mut(chunk_size) {
            handles.push(scope.spawn(move || -> Result<(), TerraBoundError> {
                for feature in chunk {
                    feature
                        .geometry
                        .validate()
                        .map_err(|e| TerraBoundError::CorruptedFeature {
                            id: feature.stable_id.clone(),
                            reason: e.to_string(),
                        })?;
                    feature.bbox = feature.geometry.bbox();
                    feature.centroid = feature.geometry.centroid();
                }
                Ok(())
            }));
        }
        for handle in handles {
            results.push(handle.join().expect("geometry validation thread panicked"));
        }
    });
    for res in results {
        res?;
    }
    Ok(())
}

pub fn normalize_locale(locale: &str) -> String {
    locale.trim().replace('_', "-").to_ascii_lowercase()
}
pub(crate) fn fgb_error(error: impl std::fmt::Display) -> TerraBoundError {
    TerraBoundError::FlatGeobuf(error.to_string())
}
pub(crate) fn decode_fgb_geometry(
    geometry: flatgeobuf::Geometry<'_>,
    kind: flatgeobuf::GeometryType,
) -> Result<MultiPolygon, TerraBoundError> {
    fn polygon(geometry: flatgeobuf::Geometry<'_>) -> Result<Polygon, TerraBoundError> {
        let error =
            || TerraBoundError::DataFormat("Malformed FGB polygon coordinates or ring ends".into());
        let xy = geometry.xy().ok_or_else(error)?;
        if xy.len() % 2 != 0 {
            return Err(error());
        }
        let points: Vec<_> = (0..xy.len())
            .step_by(2)
            .map(|i| Point::new(xy.get(i), xy.get(i + 1)))
            .collect();
        let ends: Vec<_> = geometry
            .ends()
            .map(|v| v.iter().map(|n| n as usize).collect())
            .unwrap_or_else(|| vec![points.len()]);
        let mut start = 0;
        let mut rings = Vec::new();
        for end in ends {
            if end <= start || end > points.len() {
                return Err(error());
            }
            rings.push(Ring::new(points[start..end].to_vec()));
            start = end;
        }
        if rings.is_empty() || start != points.len() {
            return Err(error());
        }
        Ok(Polygon::new(rings.remove(0), rings))
    }
    match kind {
        flatgeobuf::GeometryType::Polygon => Ok(MultiPolygon::new(vec![polygon(geometry)?])),
        flatgeobuf::GeometryType::MultiPolygon => {
            let parts = geometry.parts().ok_or_else(|| {
                TerraBoundError::DataFormat("Missing FGB polygon components".into())
            })?;
            Ok(MultiPolygon::new(
                parts.iter().map(polygon).collect::<Result<Vec<_>, _>>()?,
            ))
        }
        _ => Err(TerraBoundError::DataFormat(
            "Only Polygon/MultiPolygon FGB layers are supported".into(),
        )),
    }
}
fn deserialize_present_option<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

struct StreamingFeatureCollection {
    kind: Option<String>,
    crs: Option<serde_json::Value>,
    records: Option<Result<Vec<FeatureRecord>, TerraBoundError>>,
}

impl StreamingFeatureCollection {
    fn into_records_with_crs(self) -> Result<(Vec<FeatureRecord>, CoordType), TerraBoundError> {
        if self.kind.as_deref() != Some("FeatureCollection") {
            return Err(TerraBoundError::DataFormat(
                "Expected FeatureCollection".into(),
            ));
        }
        let crs = if let Some(crs) = self.crs {
            let name = crs["properties"]["name"].as_str().unwrap_or("");
            parse_geojson_crs_name(name).ok_or_else(|| {
                TerraBoundError::DataFormat(format!(
                    "Source CRS {name} requires explicit normalization to WGS84/CGCS2000"
                ))
            })?
        } else {
            CoordType::Wgs84
        };
        let records = self
            .records
            .ok_or_else(|| TerraBoundError::DataFormat("Missing features array".into()))??;
        Ok((records, crs))
    }
}

impl<'de> Deserialize<'de> for StreamingFeatureCollection {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct FeaturesSeed;
        impl<'de> serde::de::DeserializeSeed<'de> for FeaturesSeed {
            type Value = Result<Vec<FeatureRecord>, TerraBoundError>;
            fn deserialize<D: serde::Deserializer<'de>>(
                self,
                deserializer: D,
            ) -> Result<Self::Value, D::Error> {
                struct SeqVisitor;
                impl<'de> serde::de::Visitor<'de> for SeqVisitor {
                    type Value = Result<Vec<FeatureRecord>, TerraBoundError>;
                    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                        f.write_str("a GeoJSON features array")
                    }
                    fn visit_seq<A: serde::de::SeqAccess<'de>>(
                        self,
                        mut seq: A,
                    ) -> Result<Self::Value, A::Error> {
                        let mut records = Vec::with_capacity(seq.size_hint().unwrap_or(0));
                        let mut i = 0usize;
                        let mut deferred_err: Option<TerraBoundError> = None;
                        while let Some(feat) = seq.next_element::<RawFeature>()? {
                            if deferred_err.is_none() {
                                let converted = (|| {
                                    if feat.kind.as_deref() != Some("Feature") {
                                        return Err(TerraBoundError::DataFormat(format!(
                                            "Invalid Feature at {i}"
                                        )));
                                    }
                                    let properties = feat.properties.ok_or_else(|| {
                                        TerraBoundError::DataFormat(format!(
                                            "Missing properties at {i}"
                                        ))
                                    })?;
                                    let geometry = feat
                                        .geometry
                                        .ok_or_else(|| {
                                            TerraBoundError::DataFormat(
                                                "Expected administrative polygon".into(),
                                            )
                                        })?
                                        .into_multipolygon()?;
                                    properties.into_record(i as u64 + 1, geometry)
                                })();
                                match converted {
                                    Ok(rec) => records.push(rec),
                                    Err(e) => deferred_err = Some(e),
                                }
                            }
                            i += 1;
                        }
                        Ok(match deferred_err {
                            Some(e) => Err(e),
                            None => Ok(records),
                        })
                    }
                }
                deserializer.deserialize_seq(SeqVisitor)
            }
        }

        struct RootVisitor;
        impl<'de> serde::de::Visitor<'de> for RootVisitor {
            type Value = StreamingFeatureCollection;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a GeoJSON FeatureCollection object")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                let mut kind: Option<String> = None;
                let mut crs: Option<serde_json::Value> = None;
                let mut records: Option<Result<Vec<FeatureRecord>, TerraBoundError>> = None;
                while let Some(key) = map.next_key::<std::borrow::Cow<'de, str>>()? {
                    match key.as_ref() {
                        "type" => kind = map.next_value()?,
                        "crs" => crs = Some(map.next_value()?),
                        "features" => records = Some(map.next_value_seed(FeaturesSeed)?),
                        _ => {
                            let _: serde::de::IgnoredAny = map.next_value()?;
                        }
                    }
                }
                Ok(StreamingFeatureCollection { kind, crs, records })
            }
        }
        deserializer.deserialize_map(RootVisitor)
    }
}

#[derive(Deserialize)]
struct RawFeature {
    #[serde(rename = "type")]
    kind: Option<String>,
    properties: Option<CanonicalProperties>,
    #[serde(default, deserialize_with = "deserialize_present_option")]
    geometry: Option<RawGeometry>,
}

enum RawGeometry {
    Polygon(Vec<Vec<[f64; 2]>>),
    MultiPolygon(Vec<Vec<Vec<[f64; 2]>>>),
    InvalidType,
}

impl RawGeometry {
    fn into_multipolygon(self) -> Result<MultiPolygon, TerraBoundError> {
        fn build_poly(rings: Vec<Vec<[f64; 2]>>) -> Result<Polygon, TerraBoundError> {
            if rings.is_empty() {
                return Err(TerraBoundError::DataFormat("Empty polygon".into()));
            }
            let mut iter = rings.into_iter().map(|coords| {
                Ring::new(coords.into_iter().map(|p| Point::new(p[0], p[1])).collect())
            });
            let exterior = iter.next().unwrap();
            Ok(Polygon::new(exterior, iter.collect()))
        }
        match self {
            Self::Polygon(rings) => Ok(MultiPolygon::new(vec![build_poly(rings)?])),
            Self::MultiPolygon(polys) => Ok(MultiPolygon::new(
                polys
                    .into_iter()
                    .map(build_poly)
                    .collect::<Result<Vec<_>, _>>()?,
            )),
            Self::InvalidType => Err(TerraBoundError::DataFormat(
                "Expected administrative polygon".into(),
            )),
        }
    }
}

impl<'de> Deserialize<'de> for RawGeometry {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct GeoVisitor;
        impl<'de> serde::de::Visitor<'de> for GeoVisitor {
            type Value = RawGeometry;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a GeoJSON geometry object")
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(RawGeometry::InvalidType)
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(RawGeometry::InvalidType)
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                let mut kind: Option<String> = None;
                let mut parsed: Option<RawGeometry> = None;
                let mut deferred_coords: Option<serde_json::Value> = None;
                while let Some(key) = map.next_key::<std::borrow::Cow<'de, str>>()? {
                    match key.as_ref() {
                        "type" => {
                            let k: serde_json::Value = map.next_value()?;
                            kind = k.as_str().map(str::to_owned);
                        }
                        "coordinates" => match kind.as_deref() {
                            Some("Polygon") => {
                                parsed = Some(RawGeometry::Polygon(map.next_value()?));
                            }
                            Some("MultiPolygon") => {
                                parsed = Some(RawGeometry::MultiPolygon(map.next_value()?));
                            }
                            Some(_) => {
                                let _: serde::de::IgnoredAny = map.next_value()?;
                                parsed = Some(RawGeometry::InvalidType);
                            }
                            None => {
                                deferred_coords = Some(map.next_value()?);
                            }
                        },
                        _ => {
                            let _: serde::de::IgnoredAny = map.next_value()?;
                        }
                    }
                }
                if let Some(geom) = parsed {
                    return Ok(geom);
                }
                match (kind.as_deref(), deferred_coords) {
                    (Some("Polygon"), Some(val)) => {
                        let rings: Vec<Vec<[f64; 2]>> =
                            serde_json::from_value(val).map_err(serde::de::Error::custom)?;
                        Ok(RawGeometry::Polygon(rings))
                    }
                    (Some("MultiPolygon"), Some(val)) => {
                        let polys: Vec<Vec<Vec<[f64; 2]>>> =
                            serde_json::from_value(val).map_err(serde::de::Error::custom)?;
                        Ok(RawGeometry::MultiPolygon(polys))
                    }
                    _ => Ok(RawGeometry::InvalidType),
                }
            }
        }
        deserializer.deserialize_any(GeoVisitor)
    }
}
