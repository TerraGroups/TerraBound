use clap::Parser;
use serde::Deserialize;
use std::collections::HashMap;
use std::path::PathBuf;
use terrabound_core::{
    simplify_features, write_dataset, AdminUnit, InMemoryEngine, LodLevel, SimplifyOptions,
};

#[derive(Parser, Debug)]
#[command(
    name = "terrabound-FGBbuilder",
    version,
    about = "Compile validated TerraBound Schema 1 GeoJSON/FGB into indexed FGB or multi-LOD tiers"
)]
struct Args {
    #[arg(short, long, required_unless_present = "refresh_names")]
    input: Option<PathBuf>,
    #[arg(short, long, required_unless_present = "lod_dir")]
    output: Option<PathBuf>,
    /// Shared-boundary-preserving simplification tolerance in degrees (0.0 disables simplification)
    #[arg(short, long, default_value_t = 0.0)]
    simplify: f64,
    /// Optional maximum administrative level to retain (0 = ADM0, 1 = ADM1, 2 = ADM2, 3 = ADM3, 4 = ADM4)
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
) -> Result<(usize, usize), Box<dyn std::error::Error>> {
    let engine = InMemoryEngine::open(fgb_path)?;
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
        ] {
            if let Some(u) = slot.as_mut() {
                if apply_unit_name_refresh(u, maps) {
                    updated_units += 1;
                }
            }
        }
    }
    let rebuilt = InMemoryEngine::from_validated_features(features)?;
    write_dataset(&rebuilt, out_path)?;
    Ok((rebuilt.feature_count(), updated_units))
}

fn build_and_write(
    base_features: &[terrabound_core::FeatureRecord],
    options: SimplifyOptions,
    output: &std::path::Path,
) -> Result<usize, Box<dyn std::error::Error>> {
    let simplified = simplify_features(base_features, &options)?;
    let engine = InMemoryEngine::from_validated_features(simplified)?;
    write_dataset(&engine, output)?;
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
        write_dataset(base_engine, &staged_l3)?;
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
        write_dataset(&eng, &staged_out)?;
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
                let (count, updates) = refresh_fgb_names(&src_path, &staged_out, &maps)?;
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
        let (count, updates) = refresh_fgb_names(src, &staged_out, &maps)?;
        std::fs::rename(&staged_out, dst)?;
        println!(
            "Refreshed {count} features ({updates} unit updates) -> {}",
            dst.display()
        );
        return Ok(());
    }

    let input_path = args.input.as_ref().ok_or("Missing --input")?;
    let t0 = std::time::Instant::now();
    eprintln!("Loading {} ...", input_path.display());
    let base_engine = InMemoryEngine::open(input_path)?;
    eprintln!(
        "Loaded {} features in {:.2}s",
        base_engine.feature_count(),
        t0.elapsed().as_secs_f64()
    );

    if let Some(lod_dir) = args.lod_dir {
        return build_lod_dir(&base_engine, &lod_dir, args.skip_l3);
    }

    let output = args
        .output
        .as_deref()
        .ok_or("Missing --output when --lod-dir is not specified")?;
    let opts = SimplifyOptions {
        tolerance: args.simplify,
        max_level: args.max_level,
    };
    let count = build_and_write(base_engine.features(), opts, output)?;
    println!(
        "Validated and wrote {count} features to {}",
        output.display()
    );
    Ok(())
}
