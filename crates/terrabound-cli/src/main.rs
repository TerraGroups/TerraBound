use clap::{Args, Parser, Subcommand, ValueEnum};
use std::path::PathBuf;
use std::time::Instant;
use terrabound_core::{
    features_to_geojson_collection, parse_bbox_str, BoundaryQuery, CoordType, FeatureRecord,
    ResolveOptions, TerraBoundEngine,
};

#[derive(Parser, Debug)]
#[command(
    name = "terrabound",
    version,
    about = "TerraBound: Global Offline Administrative Boundary Resolution CLI",
    long_about = "Lightweight, Offline-First, Global Administrative Boundary (Admin Level 2) Resolution Engine & CLI"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, ValueEnum, Debug)]
enum CoordTypeArg {
    Wgs84,
    Gcj02,
    Bd09,
}

impl From<CoordTypeArg> for CoordType {
    fn from(c: CoordTypeArg) -> Self {
        match c {
            CoordTypeArg::Wgs84 => CoordType::Wgs84,
            CoordTypeArg::Gcj02 => CoordType::Gcj02,
            CoordTypeArg::Bd09 => CoordType::Bd09,
        }
    }
}

#[derive(Copy, Clone, PartialEq, Eq, ValueEnum, Debug)]
enum EngineModeArg {
    InMemory,
    Mmap,
}

#[derive(Args, Debug)]
struct DatasetArgs {
    /// Path to the offline dataset (GeoJSON or FGB)
    #[arg(short, long, default_value = "data/sample/sample.geojson")]
    data: PathBuf,

    /// Load a complete, verified immutable release instead of a standalone dataset.
    #[arg(long)]
    release: Option<PathBuf>,

    /// Engine execution mode: in-memory (eager R*-Tree) or mmap (lazy FGB decoding)
    #[arg(long, value_enum, default_value_t = EngineModeArg::InMemory)]
    mode: EngineModeArg,

    /// LRU geometry cache budget in MiB for mmap mode (0 disables caching)
    #[arg(long, default_value_t = 64)]
    cache_mb: usize,

    /// Optional directory containing i18n language packs and manifest.json
    #[arg(long)]
    i18n: Option<PathBuf>,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Resolve a GPS coordinate to its administrative district/county
    Resolve {
        #[command(flatten)]
        source: DatasetArgs,

        /// Longitude (-180.0 to 180.0)
        #[arg(long, allow_negative_numbers = true)]
        lon: f64,

        /// Latitude (-90.0 to 90.0)
        #[arg(long, allow_negative_numbers = true)]
        lat: f64,

        /// Input coordinate system
        #[arg(long, value_enum, default_value_t = CoordTypeArg::Wgs84)]
        coord: CoordTypeArg,

        /// Enable dynamic coastal and island snap (default: true)
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        snap: bool,

        /// Coastal snap threshold in meters (default: 50,000m / 50km)
        #[arg(long, default_value_t = 50000.0)]
        snap_threshold: f64,

        /// Target return language (e.g. zh, en, ja, fr, de, ru, ar)
        #[arg(long)]
        lang: Option<String>,

        /// Format output as JSON
        #[arg(long, default_value_t = false)]
        json: bool,
    },

    /// Run micro-benchmark on resolution latency percentiles (P50, P90, P99) and QPS
    Bench {
        #[command(flatten)]
        source: DatasetArgs,

        /// Number of query iterations
        #[arg(short, long, default_value_t = 5000, value_parser = positive_iterations)]
        iterations: usize,
    },

    /// Display dataset metadata and spatial extent
    Info {
        #[command(flatten)]
        source: DatasetArgs,
    },

    /// Reverse-lookup administrative boundary geometry by stable_id, code, name, or bbox
    Boundary(Box<BoundaryArgs>),
}

#[derive(Args, Debug)]
struct BoundaryArgs {
    #[command(flatten)]
    source: DatasetArgs,

    /// Exact entity identity returned by resolve (`stable_id`)
    #[arg(long)]
    stable_id: Option<String>,

    /// Administrative division code (e.g. 440305, 156440305)
    #[arg(long)]
    code: Option<String>,

    #[arg(long)]
    adm0: Option<String>,

    #[arg(long)]
    code_scheme: Option<String>,

    /// Administrative division name (e.g. "南山区", "朝阳区")
    #[arg(long)]
    name: Option<String>,

    /// Optional ADM1 filter for disambiguation (e.g. "广东省", "440000")
    #[arg(long)]
    adm1: Option<String>,

    /// Optional ADM2 filter for disambiguation (e.g. "深圳市", "440300")
    #[arg(long)]
    adm2: Option<String>,

    /// Optional ADM3 filter for disambiguation
    #[arg(long)]
    adm3: Option<String>,

    /// Optional ADM4 filter for disambiguation
    #[arg(long)]
    adm4: Option<String>,

    /// Optional viewport bbox filter (`min_lon,min_lat,max_lon,max_lat`)
    #[arg(long, allow_negative_numbers = true)]
    bbox: Option<String>,

    /// Optional maximum administrative level (`0..=4`)
    #[arg(long)]
    max_level: Option<u8>,

    /// Output full GeoJSON (Feature or FeatureCollection)
    #[arg(long, default_value_t = false)]
    geojson: bool,

    /// Output geometry coordinates only (GeoJSON Geometry)
    #[arg(long, default_value_t = false)]
    geom_only: bool,

    /// Save output to file instead of stdout
    #[arg(short, long)]
    output: Option<PathBuf>,
}

fn open_dataset(args: &DatasetArgs) -> Result<TerraBoundEngine, terrabound_core::TerraBoundError> {
    let mmap = matches!(args.mode, EngineModeArg::Mmap);
    let cache_bytes = args.cache_mb.saturating_mul(1024 * 1024);
    let mut engine = if let Some(release) = &args.release {
        TerraBoundEngine::open_release_with_cache_bytes(release, mmap, cache_bytes)?
    } else {
        TerraBoundEngine::open_with_cache_bytes(&args.data, mmap, cache_bytes)?
    };
    if let Some(i18n_dir) = &args.i18n {
        engine.load_i18n_dir(i18n_dir)?;
    }
    Ok(engine)
}

fn positive_iterations(value: &str) -> Result<usize, String> {
    value
        .parse::<usize>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| "iterations must be a positive integer".into())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Resolve {
            source,
            lon,
            lat,
            coord,
            snap,
            snap_threshold,
            lang,
            json,
        } => {
            let load_start = Instant::now();
            let engine = open_dataset(&source)?;
            let load_elapsed = load_start.elapsed();

            let opts = ResolveOptions {
                coord_type: coord.into(),
                allow_snap: snap,
                snap_threshold_meters: snap_threshold,
                lang: lang.clone(),
            };

            let res = engine.resolve(lon, lat, &opts)?;

            if json {
                println!("{}", serde_json::to_string_pretty(&res)?);
            } else {
                let lang_opt = lang.as_deref();
                println!("=== TerraBound Resolution Result ===");
                println!(
                    "Input:            lon = {:.6}, lat = {:.6} ({:?})",
                    lon, lat, coord
                );
                println!(
                    "Match Type:       {:?} (Level {:?})",
                    res.match_type, res.resolved_level
                );
                println!("Full Address:     {}", res.formatted_address);
                if lang_opt != Some("en") {
                    println!("Full Address EN:  {}", res.formatted_address_en);
                }
                println!(
                    "ADM0:             {} ({})",
                    res.display_names
                        .get("adm0")
                        .map_or(res.adm0.display_name(lang_opt), |d| d.name.as_str()),
                    res.adm0.code
                );
                if let Some(a1) = &res.adm1 {
                    println!(
                        "ADM1:             {} [Code: {}]",
                        res.display_names
                            .get("adm1")
                            .map_or(a1.display_name(lang_opt), |d| d.name.as_str()),
                        a1.code
                    );
                }
                if let Some(a2) = &res.adm2 {
                    println!(
                        "ADM2:             {} [Code: {}]",
                        res.display_names
                            .get("adm2")
                            .map_or(a2.display_name(lang_opt), |d| d.name.as_str()),
                        a2.code
                    );
                }
                if let Some(a3) = &res.adm3 {
                    println!(
                        "ADM3:             {} [Code: {}]",
                        res.display_names
                            .get("adm3")
                            .map_or(a3.display_name(lang_opt), |d| d.name.as_str()),
                        a3.code
                    );
                }
                if let Some(a4) = &res.adm4 {
                    println!(
                        "ADM4:             {} [Code: {}]",
                        res.display_names
                            .get("adm4")
                            .map_or(a4.display_name(lang_opt), |d| d.name.as_str()),
                        a4.code
                    );
                }
                println!("Hierarchy:        {}", res.hierarchy_codes.join(" -> "));
                if let Some(snap_m) = res.snap_distance_meters {
                    println!("Snap Distance:    {:.1} meters", snap_m);
                }
                println!(
                    "Query Latency:    {} us ({:.3} ms)",
                    res.latency_us,
                    res.latency_us as f64 / 1000.0
                );
                println!("Engine Load Time: {:.2?}", load_elapsed);
            }
        }

        Commands::Bench { source, iterations } => {
            let source_path = source.release.as_deref().unwrap_or(source.data.as_path());
            println!(
                "Loading dataset or release from {}...",
                source_path.display()
            );
            let load_start = Instant::now();
            let engine = open_dataset(&source)?;
            let skipped = engine.diagnostics().map_or(0, |d| d.skipped_boundary_lines);
            println!(
                "Loaded {} features in {:.2?} (mode={}, skipped {} lines)",
                engine.feature_count(),
                load_start.elapsed(),
                engine.mode_name(),
                skipped
            );

            println!(
                "Running benchmark with {} queries across diverse cities...",
                iterations
            );
            let test_coords = [
                (116.4074, 39.9042), // Beijing
                (121.4737, 31.2304), // Shanghai
                (113.2644, 23.1291), // Guangzhou
                (114.0579, 22.5431), // Shenzhen
                (104.0665, 30.5723), // Chengdu
                (108.9398, 34.3416), // Xi'an
                (114.3055, 30.5928), // Wuhan
                (120.1551, 30.2741), // Hangzhou
            ];

            let opts = ResolveOptions::default();
            let mut latencies_us = Vec::with_capacity(iterations);
            let bench_start = Instant::now();

            for i in 0..iterations {
                let (lon, lat) = test_coords[i % test_coords.len()];
                let query_start = Instant::now();
                let _ = engine.resolve(lon, lat, &opts)?;
                latencies_us.push(query_start.elapsed().as_micros() as u64);
            }

            let total_wall_time = bench_start.elapsed();
            latencies_us.sort_unstable();

            let p50 = latencies_us[(iterations as f64 * 0.50) as usize];
            let p90 = latencies_us[(iterations as f64 * 0.90) as usize];
            let p99 = latencies_us[(iterations as f64 * 0.99) as usize];
            let avg_us = latencies_us.iter().sum::<u64>() as f64 / iterations as f64;
            let qps = (iterations as f64) / total_wall_time.as_secs_f64();

            println!("=== Benchmark Results (Accurate Latency Accounting) ===");
            println!("Iterations:       {}", iterations);
            println!("Total Wall Time:  {:.2?}", total_wall_time);
            println!("Throughput:       {:.1} QPS", qps);
            println!(
                "Avg Latency:      {:.2} us ({:.4} ms)",
                avg_us,
                avg_us / 1000.0
            );
            println!(
                "P50 Latency:      {} us ({:.4} ms)",
                p50,
                p50 as f64 / 1000.0
            );
            println!(
                "P90 Latency:      {} us ({:.4} ms)",
                p90,
                p90 as f64 / 1000.0
            );
            println!(
                "P99 Latency:      {} us ({:.4} ms)",
                p99,
                p99 as f64 / 1000.0
            );
        }

        Commands::Info { source } => {
            let source_path = source.release.as_deref().unwrap_or(source.data.as_path());
            println!(
                "Loading dataset or release info from {}...",
                source_path.display()
            );
            let start = Instant::now();
            let engine = open_dataset(&source)?;
            println!("=== Dataset Information ===");
            println!("Source:           {}", source_path.display());
            println!("Engine Mode:      {}", engine.mode_name());
            println!("Admin Polygons:   {}", engine.feature_count());
            println!(
                "Boundary Lines:   {} (skipped non-polygon layers)",
                engine.diagnostics().map_or(0, |d| d.skipped_boundary_lines)
            );
            let langs = engine.loaded_languages();
            println!(
                "Languages:        {}",
                if langs.is_empty() {
                    "(none; built-in zh/en only)".to_string()
                } else {
                    langs.join(", ")
                }
            );
            if let Some(b) = engine.bounds() {
                println!(
                    "Bounding Box:     Min Lon: {:.4}, Min Lat: {:.4}",
                    b.min_x, b.min_y
                );
                println!(
                    "                  Max Lon: {:.4}, Max Lat: {:.4}",
                    b.max_x, b.max_y
                );
            }
            println!("Load Time:        {:.2?}", start.elapsed());
        }

        Commands::Boundary(b) => {
            let BoundaryArgs {
                source,
                stable_id,
                code,
                adm0,
                code_scheme,
                name,
                adm1,
                adm2,
                adm3,
                adm4,
                bbox,
                max_level,
                geojson,
                geom_only,
                output,
            } = *b;
            let start = Instant::now();
            let parsed_bbox = bbox.as_deref().map(parse_bbox_str).transpose()?;
            let query = BoundaryQuery {
                stable_id,
                code,
                name,
                adm0,
                code_scheme,
                adm1,
                adm2,
                adm3,
                adm4,
                bbox: parsed_bbox,
                max_level,
            };

            query.validate()?;
            let engine = open_dataset(&source)?;
            let query_start = Instant::now();
            let selected = engine.selected_metadata(Some(&query))?;
            let results: Vec<FeatureRecord> = selected
                .into_iter()
                .map(|m| engine.load_feature(m).map(|c| c.into_owned()))
                .collect::<Result<_, _>>()?;
            let query_elapsed = query_start.elapsed();

            if results.is_empty() {
                println!("No matching administrative boundaries found.");
                return Ok(());
            }

            let json_text = if geom_only {
                if results.len() == 1 {
                    serde_json::to_string_pretty(&results[0].to_geojson_geometry())?
                } else {
                    let geoms: Vec<_> = results.iter().map(|f| f.to_geojson_geometry()).collect();
                    serde_json::to_string_pretty(&geoms)?
                }
            } else if geojson || output.is_some() {
                if results.len() == 1 {
                    serde_json::to_string_pretty(&results[0].to_geojson_feature())?
                } else {
                    serde_json::to_string_pretty(&features_to_geojson_collection(results.iter()))?
                }
            } else {
                println!("=== TerraBound Boundary Resolution Result ===");
                println!("Matches Found:    {}", results.len());
                println!("Query Time:       {:.2?}", query_elapsed);
                println!("Engine Load Time: {:.2?}", start.elapsed() - query_elapsed);
                println!();

                for (i, feat) in results.iter().enumerate() {
                    let total_pts: usize = feat
                        .geometry
                        .polygons
                        .iter()
                        .map(|p| {
                            p.exterior.points.len()
                                + p.interiors.iter().map(|h| h.points.len()).sum::<usize>()
                        })
                        .sum();

                    println!(
                        "[#{}] {} ({})",
                        i + 1,
                        feat.formatted_address_zh(),
                        feat.primary_code()
                    );
                    println!("  English:        {}", feat.formatted_address_en());
                    println!("  Level:          Admin Level {}", feat.resolved_level());
                    println!(
                        "  Centroid:       lon = {:.6}, lat = {:.6}",
                        feat.centroid.x, feat.centroid.y
                    );
                    println!(
                        "  Bounding Box:   [{:.4}, {:.4}, {:.4}, {:.4}]",
                        feat.bbox.min_x, feat.bbox.min_y, feat.bbox.max_x, feat.bbox.max_y
                    );
                    println!(
                        "  Geometry:       MultiPolygon with {} polygon(s), {} total vertices",
                        feat.geometry.polygons.len(),
                        total_pts
                    );
                    println!();
                }

                println!("(Tip: Use --geojson to output standard RFC 7946 GeoJSON, or -o/--output to save to file)");
                return Ok(());
            };

            if let Some(out_path) = output {
                std::fs::write(&out_path, &json_text)?;
                println!(
                    "Saved {} feature(s) boundary GeoJSON to {}",
                    results.len(),
                    out_path.display()
                );
            } else {
                println!("{}", json_text);
            }
        }
    }

    Ok(())
}
