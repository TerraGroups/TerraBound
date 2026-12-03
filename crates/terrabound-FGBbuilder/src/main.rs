use clap::{Parser, ValueEnum};
use serde::Deserialize;
use std::collections::HashMap;
use std::path::PathBuf;
use terrabound_core::{
    build_sidecar_index, build_sidecar_index_dir, compile_fgb_low_memory_with_coord,
    simplify_features, write_dataset_with_coord, AdminUnit, CoordType, InMemoryEngine, LodLevel,
    SimplifyOptions,
};

#[derive(Copy, Clone, PartialEq, Eq, ValueEnum, Debug)]
enum DatasetCrsArg {
    #[value(alias = "epsg:4326", alias = "4326")]
    Wgs84,
    #[value(alias = "epsg:4490", alias = "4490")]
    Cgcs2000,
}

impl From<DatasetCrsArg> for CoordType {
    fn from(value: DatasetCrsArg) -> Self {
        match value {
            DatasetCrsArg::Wgs84 => CoordType::Wgs84,
            DatasetCrsArg::Cgcs2000 => CoordType::Cgcs2000,
        }
    }
}

#[derive(Parser, Debug)]
#[command(
    name = "terrabound-FGBbuilder",
    version,
    about = "Compile validated TerraBound Schema 1 GeoJSON/FGB into indexed FGB or multi-LOD tiers"
)]
struct Args {
    #[arg(short, long, required_unless_present_any = ["refresh_names", "index_fgb", "index_fgb_dir"])]
    input: Option<PathBuf>,
    #[arg(short, long, required_unless_present_any = ["lod_dir", "index_fgb", "index_fgb_dir"])]
    output: Option<PathBuf>,
    /// Shared-boundary-preserving simplification tolerance in degrees (0.0 disables simplification)
    #[arg(short, long, default_value_t = 0.0)]
    simplify: f64,
    /// Optional maximum administrative level to retain (0 = ADM0, 1 = ADM1, 2 = ADM2, 3 = ADM3, 4 = ADM4, 5 = ADM5)
    #[arg(long)]
    max_level: Option<u8>,
    /// Build full-precision boundaries.fgb and simplified boundaries_l0.fgb..boundaries_l2.fgb into the given directory
    #[arg(long)]
    lod_dir: Option<PathBuf>,
    /// Skip writing boundaries.fgb when using --lod-dir (useful when reusing an existing full-precision FGB)
    #[arg(long, default_value_t = false)]
    skip_l3: bool,
    /// Fast in-place name refresh JSON (`{"zh": {"sid": "..."}, "en": {"sid": "..."}}`) without re-simplifying geometry
    #[arg(long)]
    refresh_names: Option<PathBuf>,
    /// Also build a read-only `.tbidx` sidecar attribute index alongside output `.fgb` files
    #[arg(long, default_value_t = false)]
    build_sidecar_index: bool,
    /// Build a `.tbidx` sidecar index for an existing `.fgb` file without modifying it
    #[arg(long)]
    index_fgb: Option<PathBuf>,
    /// Batch-build `.tbidx` sidecar indexes for all `*.fgb` files in an existing directory
    #[arg(long)]
    index_fgb_dir: Option<PathBuf>,
    /// Output dataset CRS (defaults to preserving the input dataset CRS: wgs84 or cgcs2000)
    #[arg(long, value_enum)]
    crs: Option<DatasetCrsArg>,
}

#[derive(Deserialize, Default)]
struct NameRefreshMap {
    #[serde(default)]
    zh: HashMap<String, String>,
    #[serde(default)]
    en: HashMap<String, String>,
}

fn apply_unit_name_refresh(unit: &mut AdminUnit, maps: &NameRefreshMap) -> bool {
    let mut changed = false;
    if let Some(zh) = maps.zh.get(&unit.stable_id) {
        if !zh.is_empty() && &unit.name.zh != zh {
            unit.name.zh = zh.clone();
            changed = true;
        }
    }
    if let Some(en) = maps.en.get(&unit.stable_id) {
        if !en.is_empty() && &unit.name.en != en {
            unit.name.en = en.clone();
            changed = true;
        }
    }
    changed
}

fn refresh_fgb_names(
    fgb_path: &std::path::Path,
    out_path: &std::path::Path,
    maps: &NameRefreshMap,
    crs_override: Option<CoordType>,
) -> Result<(usize, usize), Box<dyn std::error::Error>> {
    let engine = InMemoryEngine::open(fgb_path)?;
    let target_crs = crs_override.unwrap_or_else(|| engine.crs());
    let mut features = engine.features().to_vec();
    let mut updated_units = 0usize;
    for feat in &mut features {
        if apply_unit_name_refresh(&mut feat.adm0, maps) {
            updated_units += 1;
        }
        for slot in [
            &mut feat.adm1,
            &mut feat.adm2,
            &mut feat.adm3,
            &mut feat.adm4,
            &mut feat.adm5,
        ] {
            if let Some(u) = slot.as_mut() {
                if apply_unit_name_refresh(u, maps) {
                    updated_units += 1;
                }
            }
        }
    }
    let rebuilt = InMemoryEngine::from_validated_features(features)?;
    write_dataset_with_coord(&rebuilt, out_path, target_crs)?;
    Ok((rebuilt.feature_count(), updated_units))
}

fn build_and_write(
    base_features: &[terrabound_core::FeatureRecord],
    options: SimplifyOptions,
    output: &std::path::Path,
    target_crs: CoordType,
) -> Result<usize, Box<dyn std::error::Error>> {
    let simplified = simplify_features(base_features, &options)?;
    let engine = InMemoryEngine::from_validated_features(simplified)?;
    write_dataset_with_coord(&engine, output, target_crs)?;
    Ok(engine.feature_count())
}

struct StagingDir(PathBuf);

impl StagingDir {
    fn new_in(parent: &std::path::Path) -> std::io::Result<Self> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = parent.join(format!(".lod-staging-{}-{nanos}", std::process::id()));
        std::fs::create_dir(&dir)?;
        Ok(Self(dir))
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for StagingDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn build_lod_dir(
    base_engine: &InMemoryEngine,
    lod_dir: &std::path::Path,
    skip_l3: bool,
    target_crs: CoordType,
) -> Result<(), Box<dyn std::error::Error>> {
    std::fs::create_dir_all(lod_dir)?;
    let staging = StagingDir::new_in(lod_dir)?;
    let mut built_tiers: Vec<(LodLevel, usize, f64, PathBuf)> = Vec::new();

    // Build bottom-up L3 -> L2 -> L1 -> L0 in a temporary staging directory first,
    // so a failure in any tier never leaves partial or stale mixed files in lod_dir.
    if !skip_l3 {
        let step_t = std::time::Instant::now();
        let staged_l3 = staging.path().join(LodLevel::L3.file_name());
        eprintln!("Building l3 (full precision)...");
        write_dataset_with_coord(base_engine, &staged_l3, target_crs)?;
        let elapsed = step_t.elapsed().as_secs_f64();
        eprintln!(
            "  -> staged l3 ({} features, {elapsed:.2}s)",
            base_engine.feature_count()
        );
        built_tiers.push((
            LodLevel::L3,
            base_engine.feature_count(),
            elapsed,
            staged_l3,
        ));
    }

    let mut current_features = base_engine.features().to_vec();
    for level in [LodLevel::L2, LodLevel::L1, LodLevel::L0] {
        let step_t = std::time::Instant::now();
        let staged_out = staging.path().join(level.file_name());
        let opts = level.default_simplify_options();
        eprintln!(
            "Building {} (input_features={}, tolerance={}, max_level={:?})...",
            level.name(),
            current_features.len(),
            opts.tolerance,
            opts.max_level
        );
        let next_features = simplify_features(&current_features, &opts)
            .map_err(|err| format!("Failed to build {}: {err}", level.name()))?;
        let eng = InMemoryEngine::from_validated_features(next_features)?;
        write_dataset_with_coord(&eng, &staged_out, target_crs)?;
        let count = eng.feature_count();
        let elapsed = step_t.elapsed().as_secs_f64();
        eprintln!(
            "  -> staged {} ({count} features, {elapsed:.2}s)",
            level.name()
        );
        if level != LodLevel::L0 {
            current_features = eng.into_features();
        }
        built_tiers.push((level, count, elapsed, staged_out));
    }

    for (level, count, elapsed, staged_path) in built_tiers {
        let final_path = lod_dir.join(level.file_name());
        std::fs::rename(&staged_path, &final_path)?;
        println!(
            "Built {} ({count} features, {elapsed:.2}s) -> {}",
            level.name(),
            final_path.display()
        );
    }
    if skip_l3 && !lod_dir.join(LodLevel::L3.file_name()).is_file() {
        eprintln!(
            "Note: boundaries.fgb was skipped; supply an explicit full-precision --data or --release when starting terrabound-server."
        );
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    if let Some(fgb_path) = args.index_fgb {
        let t0 = std::time::Instant::now();
        let report = build_sidecar_index(&fgb_path, None)?;
        println!(
            "Indexed {} ({} features, {:.2}s, {} bytes) -> {}",
            report.fgb_path,
            report.features,
            t0.elapsed().as_secs_f64(),
            report.sidecar_bytes,
            report.sidecar_path
        );
        return Ok(());
    }
    if let Some(fgb_dir) = args.index_fgb_dir {
        let t0 = std::time::Instant::now();
        let reports = build_sidecar_index_dir(&fgb_dir)?;
        let total_features: usize = reports.iter().map(|r| r.features).sum();
        for r in &reports {
            println!(
                "Indexed {} ({} features, {} bytes) -> {}",
                r.fgb_path, r.features, r.sidecar_bytes, r.sidecar_path
            );
        }
        println!(
            "Batch indexed {} files ({total_features} features) in {:.2}s",
            reports.len(),
            t0.elapsed().as_secs_f64()
        );
        return Ok(());
    }
    let crs_override = args.crs.map(CoordType::from);
    if let Some(names_path) = args.refresh_names {
        let raw = std::fs::read_to_string(&names_path)?;
        let maps: NameRefreshMap = serde_json::from_str(&raw)?;
        if let Some(lod_dir) = args.lod_dir {
            let staging = StagingDir::new_in(&lod_dir)?;
            let mut staged_files = Vec::new();
            for level in [LodLevel::L3, LodLevel::L2, LodLevel::L1, LodLevel::L0] {
                let src_path = lod_dir.join(level.file_name());
                if !src_path.is_file() {
                    continue;
                }
                let step_t = std::time::Instant::now();
                let staged_out = staging.path().join(level.file_name());
                let (count, updates) =
                    refresh_fgb_names(&src_path, &staged_out, &maps, crs_override)?;
                staged_files.push((
                    level,
                    count,
                    updates,
                    step_t.elapsed().as_secs_f64(),
                    staged_out,
                ));
            }
            for (level, count, updates, elapsed, staged_out) in staged_files {
                let final_path = lod_dir.join(level.file_name());
                std::fs::rename(&staged_out, &final_path)?;
                println!(
                    "Refreshed {} ({count} features, {updates} unit updates, {elapsed:.2}s) -> {}",
                    level.name(),
                    final_path.display()
                );
            }
            return Ok(());
        }
        let src = args
            .input
            .as_deref()
            .or(args.output.as_deref())
            .ok_or("Provide --input/--output or --lod-dir with --refresh-names")?;
        let dst = args.output.as_deref().unwrap_or(src);
        let parent = dst.parent().unwrap_or_else(|| std::path::Path::new("."));
        let staging = StagingDir::new_in(parent)?;
        let staged_out = staging.path().join("refreshed.fgb");
        let (count, updates) = refresh_fgb_names(src, &staged_out, &maps, crs_override)?;
        std::fs::rename(&staged_out, dst)?;
        println!(
            "Refreshed {count} features ({updates} unit updates) -> {}",
            dst.display()
        );
        return Ok(());
    }

    let input_path = args.input.as_ref().ok_or("Missing --input")?;
    if args.lod_dir.is_none() && args.simplify == 0.0 && args.max_level.is_none() {
        if let Some(output) = args.output.as_deref() {
            if output
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("fgb"))
            {
                let t0 = std::time::Instant::now();
                eprintln!(
                    "Compiling {} (low-memory streaming mode) ...",
                    input_path.display()
                );
                let count = compile_fgb_low_memory_with_coord(input_path, output, crs_override)?;
                println!(
                    "Validated and wrote {count} features in {:.2}s to {}",
                    t0.elapsed().as_secs_f64(),
                    output.display()
                );
                if args.build_sidecar_index {
                    let report = build_sidecar_index(output, None)?;
                    println!("Built sidecar index -> {}", report.sidecar_path);
                }
                return Ok(());
            }
        }
    }

    let t0 = std::time::Instant::now();
    eprintln!("Loading {} ...", input_path.display());
    let base_engine = InMemoryEngine::open(input_path)?;
    let target_crs = crs_override.unwrap_or_else(|| base_engine.crs());
    eprintln!(
        "Loaded {} features in {:.2}s (input_crs={}, target_crs={})",
        base_engine.feature_count(),
        t0.elapsed().as_secs_f64(),
        base_engine.crs().as_str(),
        target_crs.as_str()
    );

    if let Some(lod_dir) = args.lod_dir {
        build_lod_dir(&base_engine, &lod_dir, args.skip_l3, target_crs)?;
        if args.build_sidecar_index {
            let primary_fgb = lod_dir.join(LodLevel::L3.file_name());
            if primary_fgb.is_file() {
                let report = build_sidecar_index(&primary_fgb, None)?;
                println!("Built sidecar index -> {}", report.sidecar_path);
            }
        }
        return Ok(());
    }

    let output = args
        .output
        .as_deref()
        .ok_or("Missing --output when --lod-dir is not specified")?;
    let opts = SimplifyOptions {
        tolerance: args.simplify,
        max_level: args.max_level,
    };
    let count = build_and_write(base_engine.features(), opts, output, target_crs)?;
    println!(
        "Validated and wrote {count} features ({}) to {}",
        target_crs.as_str(),
        output.display()
    );
    if args.build_sidecar_index
        && output
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("fgb"))
    {
        let report = build_sidecar_index(output, None)?;
        println!("Built sidecar index -> {}", report.sidecar_path);
    }
    Ok(())
}
