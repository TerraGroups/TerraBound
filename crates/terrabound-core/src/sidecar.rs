//! Read-only mmap-backed `.tbidx` sidecar attribute index for large sharded FGB extensions.
use crate::engine::CanonicalProperties;
use crate::index::for_each_feature_key;
use crate::extension::{open_readonly_mmap, read_rtree_node, FgbLayout};
use crate::{BBox, MultiPolygon, TerraBoundError};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

const TBIDX_MAGIC: &[u8; 8] = b"TBIDX\0\0\x01";
const HEADER_BYTES: usize = 128;
const ENTRY_BYTES: usize = 32;
const POSTING_BYTES: usize = 12;

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct ExtensionMetadata {
    pub min_level: u8,
    pub max_level: u8,
    #[serde(default)]
    pub adm0: Vec<String>,
    #[serde(default)]
    pub adm1: Vec<String>,
    #[serde(default)]
    pub adm1_names: Vec<String>,
    #[serde(default)]
    pub covered_parents: BTreeMap<u8, Vec<String>>,
    #[serde(default)]
    pub total_bbox: [f64; 4],
}

#[derive(Debug, Clone, Serialize)]
pub struct SidecarBuildReport {
    pub fgb_path: String,
    pub sidecar_path: String,
    pub features: usize,
    pub stable_id_entries: usize,
    pub code_entries: usize,
    pub name_entries: usize,
    pub sidecar_bytes: u64,
}

fn invalid(msg: impl Into<String>) -> TerraBoundError {
    TerraBoundError::DataFormat(msg.into())
}

fn read_u64(slice: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(slice[at..at + 8].try_into().unwrap())
}

fn read_u32(slice: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(slice[at..at + 4].try_into().unwrap())
}

pub struct SidecarIndex {
    _file: File,
    mapped: memmap2::Mmap,
    metadata: ExtensionMetadata,
    stable_id_offset: usize,
    stable_id_count: usize,
    code_offset: usize,
    code_count: usize,
    name_offset: usize,
    name_count: usize,
}

impl SidecarIndex {
    pub fn open(
        path: impl AsRef<Path>,
        expected_fgb_size: u64,
        expected_fingerprint: [u8; 32],
    ) -> Result<Self, TerraBoundError> {
        let path = path.as_ref();
        let (file, mapped) = open_readonly_mmap(path)?;
        if mapped.len() < HEADER_BYTES || &mapped[..8] != TBIDX_MAGIC {
            return Err(invalid(format!(
                "Invalid .tbidx header in {}",
                path.display()
            )));
        }
        let fgb_size = read_u64(&mapped, 8);
        let fp = &mapped[16..48];
        if fgb_size != expected_fgb_size || fp != expected_fingerprint {
            return Err(invalid(format!(
                "Stale .tbidx sidecar {} does not match parent .fgb; rebuild with --index-fgb",
                path.display()
            )));
        }
        let meta_off = usize::try_from(read_u64(&mapped, 56))
            .map_err(|_| invalid("Sidecar metadata offset overflow"))?;
        let meta_len = usize::try_from(read_u64(&mapped, 64))
            .map_err(|_| invalid("Sidecar metadata len overflow"))?;
        let meta_bytes = mapped
            .get(
                meta_off
                    ..meta_off
                        .checked_add(meta_len)
                        .ok_or_else(|| invalid("Sidecar metadata overflow"))?,
            )
            .ok_or_else(|| invalid("Truncated .tbidx metadata"))?;
        let metadata: ExtensionMetadata = serde_json::from_slice(meta_bytes)?;

        let table_span =
            |off_at: usize, cnt_at: usize| -> Result<(usize, usize), TerraBoundError> {
                let off = usize::try_from(read_u64(&mapped, off_at))
                    .map_err(|_| invalid("Sidecar table offset overflow"))?;
                let cnt = usize::try_from(read_u64(&mapped, cnt_at))
                    .map_err(|_| invalid("Sidecar table count overflow"))?;
                let bytes = cnt
                    .checked_mul(ENTRY_BYTES)
                    .ok_or_else(|| invalid("Sidecar table size overflow"))?;
                let end = off
                    .checked_add(bytes)
                    .ok_or_else(|| invalid("Sidecar table end overflow"))?;
                if end > mapped.len() {
                    return Err(invalid("Truncated .tbidx table"));
                }
                Ok((off, cnt))
            };

        let (stable_id_offset, stable_id_count) = table_span(72, 80)?;
        let (code_offset, code_count) = table_span(88, 96)?;
        let (name_offset, name_count) = table_span(104, 112)?;

        Ok(Self {
            _file: file,
            mapped,
            metadata,
            stable_id_offset,
            stable_id_count,
            code_offset,
            code_count,
            name_offset,
            name_count,
        })
    }

    pub fn metadata(&self) -> &ExtensionMetadata {
        &self.metadata
    }

    fn key_at(&self, table_offset: usize, idx: usize) -> Option<(&[u8], u64, u32)> {
        let base = table_offset + idx * ENTRY_BYTES;
        let entry = self.mapped.get(base..base + ENTRY_BYTES)?;
        let key_off = usize::try_from(read_u64(entry, 0)).ok()?;
        let key_len = read_u32(entry, 8) as usize;
        let val_off = read_u64(entry, 16);
        let val_extra = read_u32(entry, 24);
        let key = self.mapped.get(key_off..key_off.checked_add(key_len)?)?;
        Some((key, val_off, val_extra))
    }

    fn binary_search(
        &self,
        table_offset: usize,
        count: usize,
        needle: &[u8],
    ) -> Option<(u64, u32)> {
        let mut lo = 0usize;
        let mut hi = count;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let (key, val_off, val_extra) = self.key_at(table_offset, mid)?;
            match key.cmp(needle) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => return Some((val_off, val_extra)),
            }
        }
        None
    }

    fn read_postings(&self, posting_off: u64, posting_count: u32) -> Vec<(u64, usize)> {
        let Ok(off) = usize::try_from(posting_off) else {
            return Vec::new();
        };
        let count = posting_count as usize;
        let Some(end) = count
            .checked_mul(POSTING_BYTES)
            .and_then(|n| off.checked_add(n))
        else {
            return Vec::new();
        };
        let Some(slice) = self.mapped.get(off..end) else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity(count);
        for chunk in slice.as_chunks::<POSTING_BYTES>().0 {
            let feat_off = read_u64(chunk, 0);
            let feat_len = read_u32(chunk, 8) as usize;
            out.push((feat_off, feat_len));
        }
        out
    }

    pub fn lookup_stable_id(&self, stable_id: &str) -> Option<(u64, usize)> {
        let (feat_off, feat_len) = self.binary_search(
            self.stable_id_offset,
            self.stable_id_count,
            stable_id.trim().as_bytes(),
        )?;
        Some((feat_off, feat_len as usize))
    }

    pub fn lookup_code(&self, code: &str) -> Vec<(u64, usize)> {
        let needle = code.trim().to_lowercase();
        let Some((off, cnt)) =
            self.binary_search(self.code_offset, self.code_count, needle.as_bytes())
        else {
            return Vec::new();
        };
        self.read_postings(off, cnt)
    }

    pub fn lookup_name(&self, name: &str) -> Vec<(u64, usize)> {
        let trimmed = name.trim();
        if let Some((off, cnt)) =
            self.binary_search(self.name_offset, self.name_count, trimmed.as_bytes())
        {
            return self.read_postings(off, cnt);
        }
        let lower = trimmed.to_lowercase();
        if lower != trimmed {
            if let Some((off, cnt)) =
                self.binary_search(self.name_offset, self.name_count, lower.as_bytes())
            {
                return self.read_postings(off, cnt);
            }
        }
        Vec::new()
    }
}

fn append_posting_table(
    entries: HashMap<String, Vec<(u64, u32)>>,
    key_pool: &mut Vec<u8>,
    postings_pool: &mut Vec<u8>,
    base_key_offset: u64,
    base_posting_offset: u64,
) -> Vec<[u8; ENTRY_BYTES]> {
    let mut sorted: Vec<(String, Vec<(u64, u32)>)> = entries.into_iter().collect();
    sorted.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    let mut table = Vec::with_capacity(sorted.len());
    for (key, list) in sorted {
        let key_off = base_key_offset + key_pool.len() as u64;
        let key_bytes = key.as_bytes();
        key_pool.extend_from_slice(key_bytes);

        let post_off = base_posting_offset + postings_pool.len() as u64;
        for (foff, flen) in &list {
            postings_pool.extend_from_slice(&foff.to_le_bytes());
            postings_pool.extend_from_slice(&flen.to_le_bytes());
        }
        let mut row = [0u8; ENTRY_BYTES];
        row[0..8].copy_from_slice(&key_off.to_le_bytes());
        row[8..12].copy_from_slice(&(key_bytes.len() as u32).to_le_bytes());
        row[16..24].copy_from_slice(&post_off.to_le_bytes());
        row[24..28].copy_from_slice(&(list.len() as u32).to_le_bytes());
        table.push(row);
    }
    table
}

/// Builds a read-only `.tbidx` sidecar index for an existing `.fgb` file without modifying the `.fgb`.
pub fn build_sidecar_index(
    fgb_path: impl AsRef<Path>,
    out_path: Option<&Path>,
) -> Result<SidecarBuildReport, TerraBoundError> {
    let fgb_path = fgb_path.as_ref();
    let sidecar_path = out_path
        .map(PathBuf::from)
        .unwrap_or_else(|| fgb_path.with_extension("tbidx"));

    let (_file, mapped) = open_readonly_mmap(fgb_path)?;
    let layout = FgbLayout::parse(&mapped)?;

    let leaves = layout.leaf_range();
    let mut stable_entries: Vec<(String, u64, u32)> = Vec::with_capacity(layout.count);
    let mut code_map: HashMap<String, Vec<(u64, u32)>> = HashMap::with_capacity(layout.count * 2);
    let mut name_map: HashMap<String, Vec<(u64, u32)>> = HashMap::with_capacity(layout.count * 4);

    let mut min_level = u8::MAX;
    let mut max_level = 0u8;
    let mut adm0_set = HashSet::new();
    let mut adm1_codes = HashSet::new();
    let mut adm1_names = HashSet::new();
    let mut parents_l3 = HashSet::new();
    let mut parents_l4 = HashSet::new();
    let mut total_bbox: Option<BBox> = None;

    for leaf_idx in leaves {
        let (leaf_bbox, rel_offset) = read_rtree_node(&mapped, layout.index_begin, leaf_idx)?;
        let (abs_offset, total_len) = layout.feature_span(&mapped, rel_offset)?;
        let start = abs_offset as usize;
        let raw = &mapped[start..start + total_len];
        let feature = flatgeobuf::size_prefixed_root_as_feature(raw)
            .map_err(|e| TerraBoundError::FlatGeobuf(e.to_string()))?;
        let properties = feature
            .properties()
            .ok_or_else(|| invalid("Missing FGB properties"))?;
        let props = properties.bytes();
        if props.len() < 6
            || props[..2] != [0, 0]
            || u32::from_le_bytes(props[2..6].try_into().unwrap()) as usize != props.len() - 6
        {
            return Err(invalid("Malformed canonical properties string"));
        }
        let canonical: CanonicalProperties = serde_json::from_slice(&props[6..])?;
        let mut record = canonical.into_record(abs_offset, MultiPolygon::new(vec![]))?;
        record.bbox = leaf_bbox;

        let lvl = record.resolved_level();
        min_level = min_level.min(lvl);
        max_level = max_level.max(lvl);
        adm0_set.insert(record.adm0.code.clone());
        if let Some(a1) = &record.adm1 {
            adm1_codes.insert(a1.code.clone());
            adm1_names.insert(a1.name.zh.clone());
            adm1_names.insert(a1.name.en.clone());
        }
        if lvl >= 4 {
            if let Some(a3) = &record.adm3 {
                parents_l3.insert(a3.stable_id.clone());
            }
        }
        if lvl >= 5 {
            if let Some(a4) = &record.adm4 {
                parents_l4.insert(a4.stable_id.clone());
            }
        }
        match &mut total_bbox {
            Some(b) => b.expand_by_bbox(&leaf_bbox),
            None => total_bbox = Some(leaf_bbox),
        }

        let len_u32 = u32::try_from(total_len).map_err(|_| invalid("Feature size exceeds u32"))?;
        stable_entries.push((record.stable_id.clone(), abs_offset, len_u32));

        let mut push_code = |k: &str| {
            let list = code_map.entry(k.to_string()).or_default();
            if list.last().is_none_or(|&(o, _)| o != abs_offset) {
                list.push((abs_offset, len_u32));
            }
        };
        let mut push_name = |k: &str| {
            let list = name_map.entry(k.to_string()).or_default();
            if list.last().is_none_or(|&(o, _)| o != abs_offset) {
                list.push((abs_offset, len_u32));
            }
        };
        for_each_feature_key(&record, &mut push_code, &mut push_name);
    }

    let mut adm0: Vec<_> = adm0_set.into_iter().collect();
    adm0.sort();
    let mut adm1: Vec<_> = adm1_codes.into_iter().collect();
    adm1.sort();
    let mut adm1_names_vec: Vec<_> = adm1_names.into_iter().collect();
    adm1_names_vec.sort();
    let mut covered_parents = BTreeMap::new();
    if !parents_l3.is_empty() {
        let mut v: Vec<_> = parents_l3.into_iter().collect();
        v.sort();
        covered_parents.insert(3, v);
    }
    if !parents_l4.is_empty() {
        let mut v: Vec<_> = parents_l4.into_iter().collect();
        v.sort();
        covered_parents.insert(4, v);
    }
    let metadata = ExtensionMetadata {
        min_level: if min_level == u8::MAX { 0 } else { min_level },
        max_level,
        adm0,
        adm1,
        adm1_names: adm1_names_vec,
        covered_parents,
        total_bbox: total_bbox.map_or(layout.total_bbox.to_geojson_bbox(), |b| b.to_geojson_bbox()),
    };
    let meta_bytes = serde_json::to_vec(&metadata)?;

    stable_entries.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));

    let stable_id_count = stable_entries.len();
    let code_count = code_map.len();
    let name_count = name_map.len();

    let meta_offset = HEADER_BYTES as u64;
    let stable_id_offset = meta_offset + meta_bytes.len() as u64;
    let code_offset = stable_id_offset + (stable_id_count * ENTRY_BYTES) as u64;
    let name_offset = code_offset + (code_count * ENTRY_BYTES) as u64;
    let key_pool_offset = name_offset + (name_count * ENTRY_BYTES) as u64;

    let mut key_pool = Vec::new();
    let mut stable_rows = Vec::with_capacity(stable_id_count);
    for (sid, foff, flen) in stable_entries {
        let key_off = key_pool_offset + key_pool.len() as u64;
        let kb = sid.as_bytes();
        key_pool.extend_from_slice(kb);
        let mut row = [0u8; ENTRY_BYTES];
        row[0..8].copy_from_slice(&key_off.to_le_bytes());
        row[8..12].copy_from_slice(&(kb.len() as u32).to_le_bytes());
        row[16..24].copy_from_slice(&foff.to_le_bytes());
        row[24..28].copy_from_slice(&flen.to_le_bytes());
        stable_rows.push(row);
    }

    // Reserve two-pass posting pool offsets using exact serialized key sizes.
    let code_key_bytes: usize = code_map.keys().map(|k| k.len()).sum();
    let name_key_bytes: usize = name_map.keys().map(|k| k.len()).sum();
    let postings_base_offset =
        key_pool_offset + (key_pool.len() + code_key_bytes + name_key_bytes) as u64;

    let mut postings_pool = Vec::new();
    let code_rows = append_posting_table(
        code_map,
        &mut key_pool,
        &mut postings_pool,
        key_pool_offset,
        postings_base_offset,
    );
    let name_rows = append_posting_table(
        name_map,
        &mut key_pool,
        &mut postings_pool,
        key_pool_offset,
        postings_base_offset,
    );
    debug_assert_eq!(
        key_pool_offset + key_pool.len() as u64,
        postings_base_offset
    );

    let mut header = [0u8; HEADER_BYTES];
    header[0..8].copy_from_slice(TBIDX_MAGIC);
    header[8..16].copy_from_slice(&(mapped.len() as u64).to_le_bytes());
    header[16..48].copy_from_slice(&layout.fingerprint);
    header[48..56].copy_from_slice(&(layout.count as u64).to_le_bytes());
    header[56..64].copy_from_slice(&meta_offset.to_le_bytes());
    header[64..72].copy_from_slice(&(meta_bytes.len() as u64).to_le_bytes());
    header[72..80].copy_from_slice(&stable_id_offset.to_le_bytes());
    header[80..88].copy_from_slice(&(stable_id_count as u64).to_le_bytes());
    header[88..96].copy_from_slice(&code_offset.to_le_bytes());
    header[96..104].copy_from_slice(&(code_count as u64).to_le_bytes());
    header[104..112].copy_from_slice(&name_offset.to_le_bytes());
    header[112..120].copy_from_slice(&(name_count as u64).to_le_bytes());

    if let Some(parent) = sidecar_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let parent_dir = sidecar_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut tmp = tempfile::NamedTempFile::new_in(parent_dir)?;
    {
        let mut out = BufWriter::with_capacity(256 * 1024, tmp.as_file_mut());
        out.write_all(&header)?;
        out.write_all(&meta_bytes)?;
        for row in &stable_rows {
            out.write_all(row)?;
        }
        for row in &code_rows {
            out.write_all(row)?;
        }
        for row in &name_rows {
            out.write_all(row)?;
        }
        out.write_all(&key_pool)?;
        out.write_all(&postings_pool)?;
        out.flush()?;
    }
    tmp.as_file_mut().sync_all()?;
    let bytes = tmp.as_file().metadata()?.len();
    tmp.persist(&sidecar_path).map_err(|e| e.error)?;

    Ok(SidecarBuildReport {
        fgb_path: fgb_path.display().to_string(),
        sidecar_path: sidecar_path.display().to_string(),
        features: layout.count,
        stable_id_entries: stable_id_count,
        code_entries: code_count,
        name_entries: name_count,
        sidecar_bytes: bytes,
    })
}

/// Batch-builds `.tbidx` sidecar indexes for every `*.fgb` file in `dir`.
pub fn build_sidecar_index_dir(
    dir: impl AsRef<Path>,
) -> Result<Vec<SidecarBuildReport>, TerraBoundError> {
    let dir = dir.as_ref();
    if !dir.is_dir() {
        return Err(invalid(format!("Not a directory: {}", dir.display())));
    }
    let mut fgb_files: Vec<PathBuf> = std::fs::read_dir(dir)?
        .filter_map(|e| e.ok().map(|ent| ent.path()))
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("fgb"))
        })
        .collect();
    fgb_files.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    if fgb_files.is_empty() {
        return Err(invalid(format!("No .fgb files found in {}", dir.display())));
    }
    let mut reports = Vec::with_capacity(fgb_files.len());
    for fgb in fgb_files {
        reports.push(build_sidecar_index(&fgb, None)?);
    }
    Ok(reports)
}
