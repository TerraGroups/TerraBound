use crate::coords::CoordType;
use crate::error::TerraBoundError;
use crate::geom::{BBox, MultiPolygon, Point};
use serde::{Deserialize, Serialize};

/// Type of boundary resolution match
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchType {
    /// Exact match inside administrative polygon or on boundary (Ray Casting PIP)
    Exact,
    /// Nearest coastline / island dynamic snap within configured threshold (e.g. <= 50km)
    NearestSnap,
    /// Point fell inside a narrow cross-border micro-seam / disputed border gap when allow_snap=false
    DisputedArea,
    /// No polygon or allowed snap matched; coverage and marine classification are unknown
    NoMatch,
}

/// Localized names in Chinese, English, and local official language
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct LocalizedName {
    pub zh: String,
    pub en: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local: Option<String>,
}

impl LocalizedName {
    pub fn new(zh: impl Into<String>, en: impl Into<String>) -> Self {
        Self {
            zh: zh.into(),
            en: en.into(),
            local: None,
        }
    }

    pub fn with_local(mut self, local: impl Into<String>) -> Self {
        self.local = Some(local.into());
        self
    }
}

/// Administrative division unit (ADM0–ADM4)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminUnit {
    pub stable_id: String,
    pub code_scheme: String,
    /// Standard administrative code (e.g. 6-digit Adcode / 9-digit GB/T 10114 for China, FIPS code for US, ISO 3166-1/2)
    pub code: String,
    /// Multi-language localized name
    pub name: LocalizedName,
    /// Optional native/local administrative designation (e.g. "Province", "Prefecture-level city", "County", "Département", "Township")
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_type: Option<String>,
}

impl AdminUnit {
    pub fn new(code: impl Into<String>, name: LocalizedName) -> Self {
        let code = code.into();
        Self {
            stable_id: format!("code:{code}"),
            code_scheme: "local".into(),
            code,
            name,
            local_type: None,
        }
    }

    pub fn with_identity(
        mut self,
        stable_id: impl Into<String>,
        scheme: impl Into<String>,
    ) -> Self {
        self.stable_id = stable_id.into();
        self.code_scheme = scheme.into();
        self
    }

    pub fn with_local_type(mut self, local_type: impl Into<String>) -> Self {
        self.local_type = Some(local_type.into());
        self
    }

    pub fn display_name(&self, lang: Option<&str>) -> &str {
        match lang {
            Some("en") => &self.name.en,
            Some("zh") => &self.name.zh,
            Some(_) if self.name.local.is_some() => self.name.local.as_deref().unwrap(),
            _ => &self.name.zh,
        }
    }
}

/// Options to customize point resolution behavior
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolveOptions {
    /// Coordinate system of input point
    #[serde(default)]
    pub coord_type: CoordType,
    /// Whether to enable dynamic snapping for points near coastlines/islands
    #[serde(default = "default_true")]
    pub allow_snap: bool,
    /// Maximum snap distance threshold in meters (default 50,000 meters / 50km, max 100,000 meters)
    #[serde(default = "default_snap_threshold")]
    pub snap_threshold_meters: f64,
    /// Optional target language code (e.g. "zh", "en", "ja", "fr", "es", "de", "ru", "ar").
    /// If specified, formatted_address and target names prioritize this language with fallback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lang: Option<String>,
}

fn default_true() -> bool {
    true
}
fn default_snap_threshold() -> f64 {
    50_000.0
}

impl Default for ResolveOptions {
    fn default() -> Self {
        Self {
            coord_type: CoordType::Wgs84,
            allow_snap: true,
            snap_threshold_meters: 50_000.0,
            lang: None,
        }
    }
}

impl ResolveOptions {
    /// Validates option parameters against computation budgets
    pub fn validate(&self) -> Result<(), TerraBoundError> {
        if self.snap_threshold_meters.is_nan()
            || self.snap_threshold_meters.is_infinite()
            || self.snap_threshold_meters <= 0.0
        {
            return Err(TerraBoundError::InvalidOption(format!(
                "snap_threshold_meters must be a positive finite number, got {}",
                self.snap_threshold_meters
            )));
        }
        if self.snap_threshold_meters > 100_000.0 {
            return Err(TerraBoundError::InvalidOption(format!(
                "snap_threshold_meters exceeds maximum limit of 100km (100000m), got {}",
                self.snap_threshold_meters
            )));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayName {
    pub name: String,
    /// Actual language used, including fallback.
    pub language: String,
}

/// The final resolved administrative boundary result
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolveResult {
    pub stable_id: Option<String>,
    pub display_names: std::collections::BTreeMap<String, DisplayName>,
    /// Match type classification
    pub match_type: MatchType,
    /// Depth of administrative resolution: 0 (ADM0), 1 (ADM1), 2 (ADM2), 3 (ADM3), 4 (ADM4)
    pub resolved_level: Option<u8>,
    /// Standardized full formatted address in Chinese (e.g. "中国广东省深圳市南山区")
    pub formatted_address: String,
    /// Standardized full formatted address in English (e.g. "Nanshan District, Shenzhen, Guangdong, China")
    pub formatted_address_en: String,
    /// Admin Level 0 (Country / Sovereign / Territory)
    pub adm0: AdminUnit,
    /// Admin Level 1 (First-order division: Province, State, Region)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub adm1: Option<AdminUnit>,
    /// Admin Level 2 (Second-order division: Prefecture-level City, WOF macrocounty)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub adm2: Option<AdminUnit>,
    /// Admin Level 3 (Third-order division: County, District, Département)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub adm3: Option<AdminUnit>,
    /// Admin Level 4 (Fourth-order division: Township, Subdistrict, Localadmin, Commune)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub adm4: Option<AdminUnit>,
    /// Admin Level 5 (Fifth-order division: Village, Community, Neighborhood)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adm5: Option<AdminUnit>,
    /// Full hierarchy administrative codes chain (e.g. ["CN", "440000", "440300", "440305"])
    pub hierarchy_codes: Vec<String>,
    /// Distance snapped in meters (if match_type is NearestSnap)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snap_distance_meters: Option<f64>,
    /// Execution latency in microseconds
    pub latency_us: u64,
}

impl ResolveResult {
    /// Creates a no-match response when coordinate is within coverage but no polygon is matched
    pub fn no_match(latency_us: u64) -> Self {
        Self {
            stable_id: None,
            display_names: Default::default(),
            match_type: MatchType::NoMatch,
            resolved_level: None,
            formatted_address: "未匹配到行政区划".to_string(),
            formatted_address_en: "No Administrative Boundary Matched".to_string(),
            adm0: AdminUnit::new("ZZ", LocalizedName::new("未知区域", "Unknown Region")),
            adm1: None,
            adm2: None,
            adm3: None,
            adm4: None,
            adm5: None,
            hierarchy_codes: vec![],
            snap_distance_meters: None,
            latency_us,
        }
    }
}

/// Query parameters for reverse administrative boundary resolution
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoundaryQuery {
    /// Exact administrative entity identity (`ResolveResult.stable_id`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stable_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adm0: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_scheme: Option<String>,
    /// Administrative code (e.g. 6-digit Adcode "440305", 9-digit GB/T 10114 code, or ISO code)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,

    /// Administrative division name (e.g. "南山区", "朝阳区", "Nanshan District")
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,

    /// Optional ADM1 filter for disambiguation (e.g. "广东省", "广东", "440000")
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adm1: Option<String>,

    /// Optional ADM2 filter for disambiguation (e.g. "深圳市", "深圳", "440300")
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adm2: Option<String>,

    /// Optional ADM3 filter for disambiguation
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adm3: Option<String>,

    /// Optional ADM4 filter for disambiguation
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adm4: Option<String>,

    /// Optional ADM5 filter for disambiguation
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adm5: Option<String>,

    /// Optional viewport bounding box filter (`[min_lon, min_lat, max_lon, max_lat]`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bbox: Option<BBox>,

    /// Optional maximum administrative level filter (`0` = ADM0 .. `5` = ADM5)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_level: Option<u8>,

    /// Coordinate system of input `bbox` filter (defaults to `wgs84`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coord_type: Option<CoordType>,

    /// Target coordinate system for exported geometry/bbox/centroid (defaults to `wgs84`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_coord_type: Option<CoordType>,
}

impl BoundaryQuery {
    pub fn is_empty(&self) -> bool {
        [
            &self.stable_id,
            &self.code,
            &self.name,
            &self.adm0,
            &self.code_scheme,
            &self.adm1,
            &self.adm2,
            &self.adm3,
            &self.adm4,
            &self.adm5,
        ]
        .iter()
        .all(|field| field.is_none())
            && self.bbox.is_none()
            && self.max_level.is_none()
    }

    pub fn validate(&self) -> Result<(), TerraBoundError> {
        let fields = [
            &self.stable_id,
            &self.code,
            &self.name,
            &self.adm1,
            &self.adm2,
            &self.adm3,
            &self.adm4,
            &self.adm5,
            &self.adm0,
            &self.code_scheme,
        ];
        if (fields.iter().all(|v| v.is_none()) && self.bbox.is_none() && self.max_level.is_none())
            || fields
                .iter()
                .any(|v| v.as_ref().is_some_and(|s| s.trim().is_empty()))
        {
            return Err(TerraBoundError::InvalidOption(
                "Boundary query needs a nonblank criterion; supplied filters cannot be blank"
                    .into(),
            ));
        }
        self.normalized_bbox()?;
        if let Some(max_level) = self.max_level {
            if max_level > 5 {
                return Err(TerraBoundError::InvalidOption(format!(
                    "Invalid max_level {max_level}: expected 0..=5"
                )));
            }
        }
        Ok(())
    }
    pub fn by_stable_id(stable_id: impl Into<String>) -> Self {
        Self {
            stable_id: Some(stable_id.into()),
            ..Default::default()
        }
    }

    pub fn by_code(code: impl Into<String>) -> Self {
        Self {
            code: Some(code.into()),
            ..Default::default()
        }
    }

    pub fn by_name(name: impl Into<String>) -> Self {
        Self {
            name: Some(name.into()),
            ..Default::default()
        }
    }

    pub fn with_adm1(mut self, adm1: impl Into<String>) -> Self {
        self.adm1 = Some(adm1.into());
        self
    }

    pub fn with_adm2(mut self, adm2: impl Into<String>) -> Self {
        self.adm2 = Some(adm2.into());
        self
    }

    pub fn with_adm3(mut self, adm3: impl Into<String>) -> Self {
        self.adm3 = Some(adm3.into());
        self
    }

    pub fn with_adm4(mut self, adm4: impl Into<String>) -> Self {
        self.adm4 = Some(adm4.into());
        self
    }

    pub fn with_adm5(mut self, adm5: impl Into<String>) -> Self {
        self.adm5 = Some(adm5.into());
        self
    }

    pub fn with_bbox(mut self, bbox: BBox) -> Self {
        self.bbox = Some(bbox);
        self
    }

    pub fn with_max_level(mut self, max_level: u8) -> Self {
        self.max_level = Some(max_level);
        self
    }

    pub fn with_coord_type(mut self, coord_type: CoordType) -> Self {
        self.coord_type = Some(coord_type);
        self
    }

    pub fn with_output_coord_type(mut self, coord_type: CoordType) -> Self {
        self.output_coord_type = Some(coord_type);
        self
    }

    pub fn effective_input_coord_type(&self) -> CoordType {
        self.coord_type.unwrap_or_default()
    }

    pub fn effective_output_coord_type(&self) -> CoordType {
        self.output_coord_type.unwrap_or_default()
    }

    pub fn normalized_bbox(&self) -> Result<Option<BBox>, TerraBoundError> {
        self.bbox
            .map(|bbox| {
                crate::coords::normalize_bbox_to_wgs84(bbox, self.effective_input_coord_type())
                    .map_err(|e| TerraBoundError::InvalidOption(e.to_string()))
            })
            .transpose()
    }
}

/// In-memory administrative boundary record with geometry and attributes
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FeatureRecord {
    pub id: u64,
    pub stable_id: String,
    pub source_id: String,
    pub adm0: AdminUnit,
    pub adm1: Option<AdminUnit>,
    pub adm2: Option<AdminUnit>,
    pub adm3: Option<AdminUnit>,
    pub adm4: Option<AdminUnit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adm5: Option<AdminUnit>,
    pub bbox: BBox,
    pub geometry: MultiPolygon,
    pub centroid: Point,
}

impl FeatureRecord {
    pub fn contains_point(&self, p: Point) -> bool {
        if !self.bbox.contains_point(p) {
            return false;
        }
        self.geometry.contains_point(p)
    }

    pub fn resolved_level(&self) -> u8 {
        if self.adm5.is_some() {
            5
        } else if self.adm4.is_some() {
            4
        } else if self.adm3.is_some() {
            3
        } else if self.adm2.is_some() {
            2
        } else if self.adm1.is_some() {
            1
        } else {
            0
        }
    }

    pub fn formatted_address_zh(&self) -> String {
        format_address_zh(
            &self.adm0,
            self.adm1.as_ref(),
            self.adm2.as_ref(),
            self.adm3.as_ref(),
            self.adm4.as_ref(),
            self.adm5.as_ref(),
        )
    }

    pub fn formatted_address_en(&self) -> String {
        format_address_en(
            &self.adm0,
            self.adm1.as_ref(),
            self.adm2.as_ref(),
            self.adm3.as_ref(),
            self.adm4.as_ref(),
            self.adm5.as_ref(),
        )
    }

    pub fn primary_code(&self) -> &str {
        if let Some(u) = &self.adm5 {
            &u.code
        } else if let Some(u) = &self.adm4 {
            &u.code
        } else if let Some(u) = &self.adm3 {
            &u.code
        } else if let Some(u) = &self.adm2 {
            &u.code
        } else if let Some(u) = &self.adm1 {
            &u.code
        } else if !self.adm0.code.is_empty() {
            &self.adm0.code
        } else {
            &self.stable_id
        }
    }

    pub fn primary_scheme(&self) -> &str {
        &self
            .adm5
            .as_ref()
            .or(self.adm4.as_ref())
            .or(self.adm3.as_ref())
            .or(self.adm2.as_ref())
            .or(self.adm1.as_ref())
            .unwrap_or(&self.adm0)
            .code_scheme
    }

    pub fn primary_name(&self) -> &LocalizedName {
        if let Some(u) = &self.adm5 {
            &u.name
        } else if let Some(u) = &self.adm4 {
            &u.name
        } else if let Some(u) = &self.adm3 {
            &u.name
        } else if let Some(u) = &self.adm2 {
            &u.name
        } else if let Some(u) = &self.adm1 {
            &u.name
        } else {
            &self.adm0.name
        }
    }

    /// Serializes this feature to a standard GeoJSON Feature (RFC 7946)
    pub fn to_geojson_feature(&self) -> serde_json::Value {
        self.to_geojson_feature_with_coord(CoordType::Wgs84)
    }

    /// Serializes this feature to a GeoJSON Feature in the requested coordinate system.
    /// Emits `"crs": {"type": "name", "properties": {"name": "EPSG:4490"}}` only for CGCS2000.
    pub fn to_geojson_feature_with_coord(&self, coord_type: CoordType) -> serde_json::Value {
        serde_json::to_value(
            crate::geojson::Feature::with_coord_type(self, coord_type)
                .with_top_level_crs(coord_type),
        )
        .expect("Feature serialization must succeed")
    }

    /// Serializes this feature geometry directly to a GeoJSON Geometry
    pub fn to_geojson_geometry(&self) -> serde_json::Value {
        self.to_geojson_geometry_with_coord(CoordType::Wgs84)
    }

    /// Serializes this feature geometry directly to a GeoJSON Geometry in the requested coordinate system
    pub fn to_geojson_geometry_with_coord(&self, coord_type: CoordType) -> serde_json::Value {
        crate::geojson::geometry_to_geojson_value(&self.geometry, coord_type)
    }

    pub fn to_resolve_result(
        &self,
        match_type: MatchType,
        snap_dist: Option<f64>,
        latency_us: u64,
    ) -> ResolveResult {
        self.to_resolve_result_with_lang(match_type, snap_dist, latency_us, None, None)
    }

    pub fn to_resolve_result_with_lang(
        &self,
        match_type: MatchType,
        snap_dist: Option<f64>,
        latency_us: u64,
        target_lang: Option<&str>,
        lang_pack: Option<&std::collections::HashMap<String, DisplayName>>,
    ) -> ResolveResult {
        let units = [
            ("adm0", Some(&self.adm0)),
            ("adm1", self.adm1.as_ref()),
            ("adm2", self.adm2.as_ref()),
            ("adm3", self.adm3.as_ref()),
            ("adm4", self.adm4.as_ref()),
            ("adm5", self.adm5.as_ref()),
        ];
        let lang = target_lang.unwrap_or("zh");
        let mut display_names = std::collections::BTreeMap::new();
        let mut parts = Vec::new();
        let mut hierarchy_codes = Vec::new();
        for (level, unit) in units {
            if let Some(unit) = unit {
                hierarchy_codes.push(unit.code.clone());
                let translated = lang_pack.and_then(|dict| dict.get(&unit.stable_id));
                let (name, language) = if let Some(display) = translated {
                    (display.name.clone(), display.language.clone())
                } else if lang == "zh" {
                    if !unit.name.zh.trim().is_empty() {
                        (unit.name.zh.clone(), "zh".into())
                    } else if !unit.name.en.trim().is_empty() {
                        (unit.name.en.clone(), "en".into())
                    } else if let Some(local) =
                        unit.name.local.as_ref().filter(|s| !s.trim().is_empty())
                    {
                        (local.clone(), "local".into())
                    } else {
                        (unit.name.zh.clone(), "zh".into())
                    }
                } else if !unit.name.en.trim().is_empty() {
                    (unit.name.en.clone(), "en".into())
                } else if let Some(local) =
                    unit.name.local.as_ref().filter(|s| !s.trim().is_empty())
                {
                    (local.clone(), "local".into())
                } else {
                    (unit.name.en.clone(), "en".into())
                };
                parts.push(name.clone());
                display_names.insert(level.to_string(), DisplayName { name, language });
            }
        }
        let formatted_address = if lang == "zh" && lang_pack.is_none() {
            self.formatted_address_zh()
        } else if lang == "en" && lang_pack.is_none() {
            self.formatted_address_en()
        } else if lang.starts_with("zh") || lang == "ja" {
            parts.join(" ")
        } else {
            parts.reverse();
            parts.join(", ")
        };
        ResolveResult {
            stable_id: Some(self.stable_id.clone()),
            display_names,
            match_type,
            resolved_level: Some(self.resolved_level()),
            formatted_address,
            formatted_address_en: self.formatted_address_en(),
            adm0: self.adm0.clone(),
            adm1: self.adm1.clone(),
            adm2: self.adm2.clone(),
            adm3: self.adm3.clone(),
            adm4: self.adm4.clone(),
            adm5: self.adm5.clone(),
            hierarchy_codes,
            snap_distance_meters: snap_dist,
            latency_us,
        }
    }

    pub fn to_disputed_seam_result_with_lang(
        &self,
        dist_meters: f64,
        latency_us: u64,
        target_lang: Option<&str>,
        lang_pack: Option<&std::collections::HashMap<String, DisplayName>>,
    ) -> ResolveResult {
        let ref_res = self.to_resolve_result_with_lang(
            MatchType::DisputedArea,
            Some(dist_meters),
            latency_us,
            target_lang,
            lang_pack,
        );
        let lang = target_lang.unwrap_or("zh");
        let (formatted_address, adm0_display) = if lang.starts_with("zh") {
            (
                format!("{}附近，争议地区", ref_res.formatted_address),
                DisplayName {
                    name: "争议地区".into(),
                    language: "zh".into(),
                },
            )
        } else if lang == "ja" {
            (
                format!("{}付近、係争地域", ref_res.formatted_address),
                DisplayName {
                    name: "係争地域".into(),
                    language: "ja".into(),
                },
            )
        } else {
            (
                format!("Near {}, Disputed Area", ref_res.formatted_address),
                DisplayName {
                    name: "Disputed Area".into(),
                    language: "en".into(),
                },
            )
        };
        let mut display_names = std::collections::BTreeMap::new();
        display_names.insert("adm0".into(), adm0_display);
        ResolveResult {
            stable_id: None,
            display_names,
            match_type: MatchType::DisputedArea,
            resolved_level: None,
            formatted_address,
            formatted_address_en: format!("Near {}, Disputed Area", ref_res.formatted_address_en),
            adm0: AdminUnit::new("ZZ", LocalizedName::new("争议地区", "Disputed Area"))
                .with_identity("DISPUTED_AREA", "synthetic"),
            adm1: None,
            adm2: None,
            adm3: None,
            adm4: None,
            adm5: None,
            hierarchy_codes: vec![],
            snap_distance_meters: Some(dist_meters),
            latency_us,
        }
    }
}

fn format_address_zh(
    adm0: &AdminUnit,
    adm1: Option<&AdminUnit>,
    adm2: Option<&AdminUnit>,
    adm3: Option<&AdminUnit>,
    adm4: Option<&AdminUnit>,
    adm5: Option<&AdminUnit>,
) -> String {
    let mut parts = Vec::new();
    if adm0.code == "CN" {
        if let Some(u) = adm1 {
            parts.push(u.name.zh.as_str());
        }
        if let Some(u) = adm2 {
            if adm1.map(|p| p.name.zh.as_str()) != Some(u.name.zh.as_str()) {
                parts.push(u.name.zh.as_str());
            }
        }
        if let Some(u) = adm3 {
            parts.push(u.name.zh.as_str());
        }
        if let Some(u) = adm4 {
            parts.push(u.name.zh.as_str());
        }
        if let Some(u) = adm5 {
            parts.push(u.name.zh.as_str());
        }
        format!("中国{}", parts.join(""))
    } else {
        parts.push(adm0.name.zh.as_str());
        for u in [adm1, adm2, adm3, adm4, adm5].into_iter().flatten() {
            parts.push(u.name.zh.as_str());
        }
        parts.join(" ")
    }
}

fn format_address_en(
    adm0: &AdminUnit,
    adm1: Option<&AdminUnit>,
    adm2: Option<&AdminUnit>,
    adm3: Option<&AdminUnit>,
    adm4: Option<&AdminUnit>,
    adm5: Option<&AdminUnit>,
) -> String {
    let mut parts = Vec::new();
    if let Some(u) = adm5 {
        parts.push(u.name.en.as_str());
    }
    if let Some(u) = adm4 {
        parts.push(u.name.en.as_str());
    }
    if let Some(u) = adm3 {
        parts.push(u.name.en.as_str());
    }
    if let Some(u) = adm2 {
        if adm1.map(|p| p.name.en.as_str()) != Some(u.name.en.as_str()) {
            parts.push(u.name.en.as_str());
        }
    }
    if let Some(u) = adm1 {
        parts.push(u.name.en.as_str());
    }
    parts.push(adm0.name.en.as_str());
    parts.join(", ")
}

/// Statistics collected during dataset loading
#[derive(Debug, Clone, Default)]
pub struct LoadDiagnostics {
    pub total_features: usize,
    pub loaded_administrative_faces: usize,
    pub skipped_boundary_lines: usize,
    pub rejected_corrupt_features: usize,
}

/// Serializes an iterator of FeatureRecord references into a standard GeoJSON FeatureCollection
pub fn features_to_geojson_collection<'a>(
    features: impl IntoIterator<Item = &'a FeatureRecord>,
) -> serde_json::Value {
    features_to_geojson_collection_with_coord(features, CoordType::Wgs84)
}

/// Serializes an iterator of FeatureRecord references into a GeoJSON FeatureCollection
/// in the requested coordinate system. Emits `"crs"` only for CGCS2000 (`EPSG:4490`).
pub fn features_to_geojson_collection_with_coord<'a>(
    features: impl IntoIterator<Item = &'a FeatureRecord>,
    coord_type: CoordType,
) -> serde_json::Value {
    let feat_values: Vec<serde_json::Value> = features
        .into_iter()
        .map(|f| {
            serde_json::to_value(crate::geojson::Feature::with_coord_type(f, coord_type))
                .expect("Feature serialization must succeed")
        })
        .collect();
    if let Some(crs_name) = coord_type.geojson_crs_name() {
        serde_json::json!({
            "type": "FeatureCollection",
            "crs": {
                "type": "name",
                "properties": { "name": crs_name }
            },
            "features": feat_values
        })
    } else {
        serde_json::json!({
            "type": "FeatureCollection",
            "features": feat_values
        })
    }
}
