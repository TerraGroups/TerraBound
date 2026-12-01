//! Actual SDK calls against the same FGB, in separate eager/on-demand processes.
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Instant;
use terrabound_core::*;

enum Backend {
    Memory(InMemoryEngine),
    Lazy(MmapEngine),
}
impl Backend {
    fn boundary(&self, q: &BoundaryQuery) -> Vec<u8> {
        match self {
            Self::Memory(e) => e.boundary_geojson(Some(q)).unwrap(),
            Self::Lazy(e) => e.boundary_geojson(Some(q)).unwrap(),
        }
    }
    fn resolve(&self, lon: f64, lat: f64, options: &ResolveOptions) -> Value {
        let mut value = match self {
            Self::Memory(e) => e.resolve(lon, lat, options).unwrap(),
            Self::Lazy(e) => e.resolve(lon, lat, options).unwrap(),
        };
        value.latency_us = 0;
        serde_json::to_value(value).unwrap()
    }
    fn clear(&self) {
        if let Self::Lazy(e) = self {
            e.clear_geometry_cache();
        }
    }
    fn stats(&self) -> Value {
        match self {
            Self::Memory(e) => {
                json!({"features":e.feature_count(),"geometries_resident":e.feature_count()})
            }
            Self::Lazy(e) => serde_json::to_value(e.stats()).unwrap(),
        }
    }
}
fn phase(label: &str) {
    println!("{}", json!({"phase":label}));
}
fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn percentile(v: &[f64], q: f64) -> f64 {
    let position = (v.len() - 1) as f64 * q;
    let lo = position.floor() as usize;
    let hi = position.ceil() as usize;
    v[lo] + (v[hi] - v[lo]) * (position - lo as f64)
}
fn stats(mut v: Vec<f64>) -> Value {
    v.sort_by(f64::total_cmp);
    json!({"count":v.len(),"mean":v.iter().sum::<f64>()/v.len() as f64,
        "p50":percentile(&v,0.5),"p95":percentile(&v,0.95),"p99":percentile(&v,0.99),"max":v.last()})
}
fn prepare(e: &InMemoryEngine, corpus: &Value) -> Value {
    let mut ids: Vec<String> = corpus["exact"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["source_stable_id"].as_str().unwrap().into())
        .collect();
    ids.extend([
        corpus["largest_feature"].as_str().unwrap().into(),
        corpus["largest_components_feature"]
            .as_str()
            .unwrap()
            .into(),
    ]);
    ids.extend(
        e.features()
            .iter()
            .filter(|f| {
                ["南山区", "朝阳区", "东城区", "静安区"].contains(&f.primary_name().zh.as_str())
            })
            .map(|f| f.stable_id.clone()),
    );
    let mut seen = HashSet::new();
    ids.retain(|id| seen.insert(id.clone()));
    let mut names = Vec::new();
    for id in ids {
        let f = e.get_boundary_by_code(&id).unwrap();
        let name = if f.adm0.code == "CN" {
            &f.primary_name().zh
        } else {
            &f.primary_name().en
        };
        let query = BoundaryQuery {
            name: Some(name.clone()),
            adm0: Some(f.adm0.code.clone()),
            code_scheme: Some(f.primary_scheme().into()),
            adm1: f.adm1.as_ref().map(|p| p.code.clone()),
            adm2: f.adm2.as_ref().map(|p| p.code.clone()),
            ..Default::default()
        };
        names.push(json!({"label":id,"query":query}));
    }
    let mut groups: HashMap<(String, String), usize> = HashMap::new();
    for f in e.features() {
        *groups
            .entry((f.adm0.code.clone(), f.primary_name().en.clone()))
            .or_default() += 1;
    }
    let mut groups: Vec<_> = groups.into_iter().filter(|(_, n)| *n > 1).collect();
    groups.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    for ((country, name), _) in groups.into_iter().take(3) {
        names.push(json!({"label":format!("ambiguous:{country}:{name}"),"query":BoundaryQuery {adm0:Some(country),name:Some(name),..Default::default()}}));
    }
    names.push(json!({"label":"missing_name","query":{"name":"__terrabound_missing_region_20261111__","adm0":"CN"}}));
    for case in &mut names {
        let query: BoundaryQuery = serde_json::from_value(case["query"].clone()).unwrap();
        let bytes = e.boundary_geojson(Some(&query)).unwrap();
        case["expected_sha256"] = hash(&bytes).into();
        case["expected_bytes"] = bytes.len().into();
        case["expected_ids"] = json!(e
            .boundaries(Some(&query))
            .unwrap()
            .iter()
            .map(|f| f.stable_id.clone())
            .collect::<Vec<_>>());
    }
    let mut points = Vec::new();
    for group in ["exact", "snap", "unmatched"] {
        for c in corpus[group].as_array().unwrap() {
            let options = ResolveOptions {
                allow_snap: c["allow_snap"].as_bool().unwrap(),
                snap_threshold_meters: 1000.,
                ..Default::default()
            };
            let mut result = e
                .resolve(
                    c["longitude"].as_f64().unwrap(),
                    c["latitude"].as_f64().unwrap(),
                    &options,
                )
                .unwrap();
            assert_eq!(
                serde_json::to_value(result.match_type).unwrap(),
                c["expected_kind"]
            );
            if let Some(id) = c.get("expected_stable_id") {
                assert_eq!(json!(result.stable_id), *id);
            }
            result.latency_us = 0;
            points.push(json!({"longitude":c["longitude"],"latitude":c["latitude"],"group":group,"options":options,"expected":result}));
        }
    }
    json!({"names":names,"points":points,"oracle":"same-file eager SDK, also checked against existing independent GEOS point expectations"})
}
fn main() {
    let args: Vec<_> = std::env::args().collect();
    assert_eq!(
        args.len(),
        6,
        "mode data.fgb corpus.json cases.json report.json"
    );
    let mode = &args[1];
    phase("open");
    let started = Instant::now();
    let engine = if mode == "memory" {
        Backend::Memory(InMemoryEngine::from_fgb_file(&args[2]).unwrap())
    } else {
        assert_eq!(mode, "on-demand");
        Backend::Lazy(MmapEngine::open(&args[2]).unwrap())
    };
    let open_seconds = started.elapsed().as_secs_f64();
    let open_stats = engine.stats();
    if mode == "on-demand" {
        assert_eq!(open_stats["geometry_decodes"], 0);
    }
    phase("ready");
    println!(
        "{}",
        json!({"open_seconds":open_seconds,"stats":open_stats})
    );
    let cases: Value = if let Backend::Memory(e) = &engine {
        phase("prepare_oracle");
        let corpus: Value = serde_json::from_slice(&std::fs::read(&args[3]).unwrap()).unwrap();
        let value = prepare(e, &corpus);
        std::fs::write(&args[4], serde_json::to_vec_pretty(&value).unwrap()).unwrap();
        value
    } else {
        serde_json::from_slice(&std::fs::read(&args[4]).unwrap()).unwrap()
    };
    let mut name_rows = Vec::new();
    phase("name_queries");
    for case in cases["names"].as_array().unwrap() {
        let query: BoundaryQuery = serde_json::from_value(case["query"].clone()).unwrap();
        engine.clear();
        let before = engine.stats();
        let start = Instant::now();
        let bytes = engine.boundary(&query);
        let first_us = start.elapsed().as_secs_f64() * 1e6;
        assert_eq!(hash(&bytes), case["expected_sha256"].as_str().unwrap());
        assert_eq!(json!(bytes.len()), case["expected_bytes"]);
        let after_first = engine.stats();
        let mut warm = Vec::new();
        for _ in 0..5 {
            let start = Instant::now();
            let repeated = engine.boundary(&query);
            warm.push(start.elapsed().as_secs_f64() * 1e6);
            assert_eq!(hash(&repeated), case["expected_sha256"].as_str().unwrap());
        }
        if mode == "on-demand" {
            assert_eq!(
                engine.stats()["geometry_decodes"],
                after_first["geometry_decodes"]
            );
        }
        name_rows.push(json!({"label":case["label"],"query":query,"result_features":case["expected_ids"].as_array().unwrap().len(),"bytes":bytes.len(),"first_us":first_us,"warm_us":warm,"stats_before":before,"stats_after_first":after_first}));
        if name_rows.len() % 50 == 0 {
            println!("{}", json!({"name_cases_checked":name_rows.len()}));
        }
    }
    let mut point_rows = Vec::new();
    phase("point_queries");
    for case in cases["points"].as_array().unwrap() {
        let options: ResolveOptions = serde_json::from_value(case["options"].clone()).unwrap();
        engine.clear();
        let before = engine.stats();
        let start = Instant::now();
        let value = engine.resolve(
            case["longitude"].as_f64().unwrap(),
            case["latitude"].as_f64().unwrap(),
            &options,
        );
        let first_us = start.elapsed().as_secs_f64() * 1e6;
        assert_eq!(value, case["expected"]);
        let after_first = engine.stats();
        let mut warm = Vec::new();
        for _ in 0..5 {
            let start = Instant::now();
            let repeated = engine.resolve(
                case["longitude"].as_f64().unwrap(),
                case["latitude"].as_f64().unwrap(),
                &options,
            );
            warm.push(start.elapsed().as_secs_f64() * 1e6);
            assert_eq!(repeated, case["expected"]);
        }
        if mode == "on-demand" {
            assert_eq!(
                engine.stats()["geometry_decodes"],
                after_first["geometry_decodes"]
            );
        }
        point_rows.push(json!({"group":case["group"],"stable_id":value["stable_id"],"longitude":case["longitude"],"latitude":case["latitude"],"first_us":first_us,"warm_us":warm,"stats_before":before,"stats_after_first":after_first}));
        if point_rows.len() % 50 == 0 {
            println!("{}", json!({"point_cases_checked":point_rows.len()}));
        }
    }
    let summaries = |rows: &[Value]| {
        json!({"first_us":stats(rows.iter().map(|r|r["first_us"].as_f64().unwrap()).collect()),
        "warm_us":stats(rows.iter().flat_map(|r|r["warm_us"].as_array().unwrap().iter().map(|x|x.as_f64().unwrap())).collect())})
    };
    let groups: serde_json::Map<String, Value> = ["exact", "snap", "unmatched"]
        .into_iter()
        .map(|group| {
            let rows: Vec<_> = point_rows
                .iter()
                .filter(|r| r["group"] == group)
                .cloned()
                .collect();
            (group.into(), summaries(&rows))
        })
        .collect();
    let report = json!({"mode":mode,"dataset":args[2],"open_seconds":open_seconds,"stats_at_open":open_stats,
        "name_summary":summaries(&name_rows),"point_summary":summaries(&point_rows),"point_by_group":groups,
        "correctness_failures":0,"name_cases":name_rows.len(),"point_cases":point_rows.len(),"warm_repeats_per_case":5,
        "name_rows":name_rows,"point_rows":point_rows,"stats_at_end":engine.stats(),
        "scope":"real release Rust SDK; name timing includes complete boundary serialization; point timing includes result JSON conversion; cache emptied before every first case, OS cache not cleared; builder-validated FGB, no query-time geometric revalidation; binary structure and read bounds checked"});
    phase("complete");
    std::fs::write(
        Path::new(&args[5]),
        serde_json::to_vec_pretty(&report).unwrap(),
    )
    .unwrap();
    println!(
        "{}",
        json!({"completed":mode,"report":args[5],"name_cases":report["name_cases"],"point_cases":report["point_cases"]})
    );
}
