use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;
use terrabound_core::*;

fn box_poly(min_x: f64, min_y: f64, max_x: f64, max_y: f64) -> MultiPolygon {
    MultiPolygon::new(vec![Polygon::new(
        Ring::new(vec![
            Point::new(min_x, min_y),
            Point::new(max_x, min_y),
            Point::new(max_x, max_y),
            Point::new(min_x, max_y),
            Point::new(min_x, min_y),
        ]),
        vec![],
    )])
}

fn make_adm3(sid: &str, code: &str, zh: &str, en: &str, box_coords: [f64; 4]) -> FeatureRecord {
    let geometry = box_poly(box_coords[0], box_coords[1], box_coords[2], box_coords[3]);
    FeatureRecord {
        id: 1,
        stable_id: sid.into(),
        source_id: format!("base:{code}"),
        adm0: AdminUnit::new("CN", LocalizedName::new("中国", "China"))
            .with_identity("COUNTRY_CN", "iso3166-1"),
        adm1: Some(
            AdminUnit::new("440000", LocalizedName::new("广东省", "Guangdong"))
                .with_identity("CN_440000", "gb2260"),
        ),
        adm2: Some(
            AdminUnit::new("440300", LocalizedName::new("深圳市", "Shenzhen"))
                .with_identity("CN_440300", "gb2260"),
        ),
        adm3: Some(AdminUnit::new(code, LocalizedName::new(zh, en)).with_identity(sid, "gb2260")),
        adm4: None,
        adm5: None,
        bbox: geometry.bbox(),
        centroid: geometry.centroid(),
        geometry,
    }
}

fn make_adm4(
    sid: &str,
    code: &str,
    zh: &str,
    en: &str,
    adm3_sid: &str,
    adm3_code: &str,
    box_coords: [f64; 4],
) -> FeatureRecord {
    let mut rec = make_adm3(
        adm3_sid,
        adm3_code,
        "南山区",
        "Nanshan District",
        box_coords,
    );
    let geometry = box_poly(box_coords[0], box_coords[1], box_coords[2], box_coords[3]);
    rec.stable_id = sid.into();
    rec.source_id = format!("adm4:{code}");
    rec.adm4 = Some(
        AdminUnit::new(code, LocalizedName::new(zh, en))
            .with_identity(sid, "gb10114")
            .with_local_type("Subdistrict"),
    );
    rec.bbox = geometry.bbox();
    rec.centroid = geometry.centroid();
    rec.geometry = geometry;
    rec
}

#[allow(clippy::too_many_arguments)]
fn make_adm5(
    sid: &str,
    code: &str,
    zh: &str,
    en: &str,
    adm3_sid: &str,
    adm3_code: &str,
    adm4_sid: &str,
    adm4_code: &str,
    box_coords: [f64; 4],
) -> FeatureRecord {
    let mut rec = make_adm4(
        adm4_sid,
        adm4_code,
        "粤海街道",
        "Yuehai Subdistrict",
        adm3_sid,
        adm3_code,
        box_coords,
    );
    let geometry = box_poly(box_coords[0], box_coords[1], box_coords[2], box_coords[3]);
    rec.stable_id = sid.into();
    rec.source_id = format!("adm5:{code}");
    rec.adm5 = Some(
        AdminUnit::new(code, LocalizedName::new(zh, en))
            .with_identity(sid, "gb10114")
            .with_local_type("Community"),
    );
    rec.bbox = geometry.bbox();
    rec.centroid = geometry.centroid();
    rec.geometry = geometry;
    rec
}

fn sha256_file(path: &Path) -> (String, u64) {
    let bytes = std::fs::read(path).unwrap();
    let hex = format!("{:x}", Sha256::digest(&bytes));
    (hex, bytes.len() as u64)
}

#[test]
fn disk_rtree_query_matches_brute_force_across_tree_sizes() {
    let dir = tempfile::tempdir().unwrap();
    for (run_idx, count) in [1usize, 2, 16, 17, 256, 257, 300].into_iter().enumerate() {
        let mut features = Vec::with_capacity(count);
        for i in 0..count {
            let col = (i % 20) as f64;
            let row = (i / 20) as f64;
            let min_x = 100.0 + col * 0.25;
            let min_y = 20.0 + row * 0.25;
            let sid = format!("CN_440305{:06}", i + 1);
            let code = format!("440305{:06}", i + 1);
            features.push(make_adm4(
                &sid,
                &code,
                &format!("街道{i}"),
                &format!("Subdistrict {i}"),
                "CN_440305",
                "440305",
                [min_x, min_y, min_x + 0.2, min_y + 0.2],
            ));
        }
        let path = dir.path().join(format!("tree_{run_idx}_{count}.fgb"));
        let mem = InMemoryEngine::from_features(features).unwrap();
        write_dataset(&mem, &path).unwrap();

        let cache = Arc::new(SharedGeometryCache::new(64 * 1024 * 1024));
        let extension = DiskIndexedExtension::open(&path, 1, 0, cache).unwrap();

        let all_spans = extension.all_leaf_spans().unwrap();
        assert_eq!(all_spans.len(), count);
        let mut leaves = Vec::with_capacity(count);
        for (off, len) in &all_spans {
            leaves.push((*off, *len, extension.load_at(*off, *len).unwrap().bbox));
        }

        let probe_boxes = [
            BBox::new(100.05, 20.05, 100.05, 20.05),
            BBox::new(100.10, 20.10, 101.60, 21.60),
            BBox::new(102.00, 20.00, 105.50, 24.00),
            BBox::new(90.0, 10.0, 95.0, 15.0),
            BBox::new(99.0, 19.0, 110.0, 30.0),
        ];
        for qbox in &probe_boxes {
            let tree_hits: BTreeSet<(u64, usize)> = extension
                .query_bbox_offsets(qbox)
                .unwrap()
                .into_iter()
                .collect();
            let brute_hits: BTreeSet<(u64, usize)> = leaves
                .iter()
                .filter(|(_, _, b)| b.intersects(qbox))
                .map(|(off, len, _)| (*off, *len))
                .collect();
            assert_eq!(
                tree_hits, brute_hits,
                "R-Tree mismatch at N={count} for bbox {qbox:?}"
            );
        }

        for px in [100.1, 101.35, 103.6, 50.0] {
            for py in [20.1, 20.85, 22.1, 10.0] {
                let p = Point::new(px, py);
                let tree_hits: BTreeSet<(u64, usize)> = extension
                    .query_point_offsets(p)
                    .unwrap()
                    .into_iter()
                    .collect();
                let brute_hits: BTreeSet<(u64, usize)> = leaves
                    .iter()
                    .filter(|(_, _, b)| b.contains_point(p))
                    .map(|(off, len, _)| (*off, *len))
                    .collect();
                assert_eq!(
                    tree_hits, brute_hits,
                    "Point R-Tree mismatch at N={count} for {p:?}"
                );
            }
        }
    }
}

#[test]
fn tbidx_sidecar_build_lookup_and_tamper_detection() {
    let dir = tempfile::tempdir().unwrap();
    let shard_dir = dir.path().join("shards");
    std::fs::create_dir_all(&shard_dir).unwrap();
    let fgb_path = shard_dir.join("44_gd_adm4.fgb");

    let f1 = make_adm4(
        "CN_440305007",
        "440305007",
        "粤海街道",
        "Yuehai Subdistrict",
        "CN_440305",
        "440305",
        [113.90, 22.50, 113.95, 22.55],
    );
    let f2 = make_adm5(
        "CN_440305007001",
        "440305007001",
        "海珠社区居委会",
        "Haizhu Community",
        "CN_440305",
        "440305",
        "CN_440305007",
        "440305007",
        [113.95, 22.50, 114.00, 22.55],
    );
    let base_feat = make_adm3(
        "CN_440305",
        "440305",
        "南山区",
        "Nanshan District",
        [113.85, 22.45, 114.05, 22.60],
    );
    let base_path = dir.path().join("base.fgb");
    write_dataset(
        &InMemoryEngine::from_features(vec![base_feat]).unwrap(),
        &base_path,
    )
    .unwrap();
    write_dataset(
        &InMemoryEngine::from_features(vec![f1, f2]).unwrap(),
        &fgb_path,
    )
    .unwrap();

    let (before_sha, before_size) = sha256_file(&fgb_path);
    let reports = build_sidecar_index_dir(&shard_dir).unwrap();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].features, 2);
    let tbidx_path = fgb_path.with_extension("tbidx");
    assert!(tbidx_path.is_file());
    assert_eq!(sha256_file(&fgb_path), (before_sha, before_size));

    let mut engine = TerraBoundEngine::open(&base_path, true).unwrap();
    let info = engine.attach_extension(&fgb_path).unwrap();
    assert!(info.has_sidecar_index);

    // Query by stable_id, code, and stripped Chinese suffix through sidecar index
    let by_sid = engine
        .boundary_geojson(Some(&BoundaryQuery::by_stable_id("CN_440305007001")))
        .unwrap();
    let v_sid: serde_json::Value = serde_json::from_slice(&by_sid).unwrap();
    assert_eq!(v_sid["features"].as_array().unwrap().len(), 1);
    assert_eq!(v_sid["features"][0]["properties"]["code"], "440305007001");

    let by_code = engine
        .boundary_geojson(Some(&BoundaryQuery::by_code("440305007")))
        .unwrap();
    let v_code: serde_json::Value = serde_json::from_slice(&by_code).unwrap();
    assert_eq!(
        v_code["features"][0]["properties"]["stable_id"],
        "CN_440305007"
    );

    for query_name in ["海珠", "海珠社区居委会"] {
        let by_zh = engine
            .boundary_geojson(Some(&BoundaryQuery::by_name(query_name)))
            .unwrap();
        let v_zh: serde_json::Value = serde_json::from_slice(&by_zh).unwrap();
        assert_eq!(
            v_zh["features"][0]["properties"]["stable_id"],
            "CN_440305007001"
        );
    }

    let miss = engine
        .boundary_geojson(Some(&BoundaryQuery::by_stable_id("DOES_NOT_EXIST")))
        .unwrap();
    let v_miss: serde_json::Value = serde_json::from_slice(&miss).unwrap();
    assert!(v_miss["features"].as_array().unwrap().is_empty());

    // Drop mmap engine before rewriting file on Windows, then mutate FGB header so fingerprint mismatches `.tbidx`
    drop(engine);
    let mut raw = std::fs::read(&fgb_path).unwrap();
    let needle = b"\"extension\":";
    let pos = raw[..512]
        .windows(needle.len())
        .position(|w| w == needle)
        .unwrap();
    raw[pos..pos + needle.len()].copy_from_slice(b"\"legacy___\":");
    std::fs::write(&fgb_path, &raw).unwrap();
    let mut fresh = TerraBoundEngine::open(&base_path, true).unwrap();
    let err = fresh.attach_extension(&fgb_path).err().unwrap();
    assert!(err.to_string().contains("mismatch") || err.to_string().contains("Stale .tbidx"));
}

#[test]
fn three_tier_resolve_priority_two_phase_snap_and_last_wins() {
    let dir = tempfile::tempdir().unwrap();
    let base_path = dir.path().join("base.fgb");
    let adm4_path = dir.path().join("01_adm4.fgb");
    let adm5_a_path = dir.path().join("02_adm5_a.fgb");
    let adm5_b_path = dir.path().join("03_adm5_b.fgb");

    let nanshan = make_adm3(
        "CN_440305",
        "440305",
        "南山区",
        "Nanshan District",
        [113.85, 22.45, 114.05, 22.65],
    );
    let baoan = make_adm3(
        "CN_440306",
        "440306",
        "宝安区",
        "Baoan District",
        [114.05, 22.45, 114.20, 22.65],
    );
    write_dataset(
        &InMemoryEngine::from_features(vec![nanshan, baoan]).unwrap(),
        &base_path,
    )
    .unwrap();

    // ADM4 covers southern + northern Yuehai (lon 113.90..114.05, lat 22.48..22.60)
    let yuehai = make_adm4(
        "CN_440305007",
        "440305007",
        "粤海街道",
        "Yuehai Subdistrict",
        "CN_440305",
        "440305",
        [113.90, 22.48, 114.05, 22.60],
    );
    write_dataset(
        &InMemoryEngine::from_features(vec![yuehai]).unwrap(),
        &adm4_path,
    )
    .unwrap();

    // ADM5 A covers northern Yuehai only, intentionally leaving lat 22.48..22.52 as ADM5 gap
    let haizhu = make_adm5(
        "CN_440305007001",
        "440305007001",
        "海珠社区",
        "Haizhu Community",
        "CN_440305",
        "440305",
        "CN_440305007",
        "440305007",
        [113.92, 22.52, 114.045, 22.58],
    );
    write_dataset(
        &InMemoryEngine::from_features(vec![haizhu]).unwrap(),
        &adm5_a_path,
    )
    .unwrap();

    // ADM5 B overlaps eastern edge of Haizhu to test same-level Last-Wins ordering
    let binhai = make_adm5(
        "CN_440305007099",
        "440305007099",
        "滨海社区",
        "Binhai Community",
        "CN_440305",
        "440305",
        "CN_440305007",
        "440305007",
        [114.00, 22.52, 114.045, 22.58],
    );
    write_dataset(
        &InMemoryEngine::from_features(vec![binhai]).unwrap(),
        &adm5_b_path,
    )
    .unwrap();

    for mmap in [false, true] {
        let mut engine = TerraBoundEngine::open_with_cache_bytes(&base_path, mmap, 128).unwrap();
        engine.attach_extension(&adm4_path).unwrap();
        engine.attach_extension(&adm5_a_path).unwrap();
        engine.attach_extension(&adm5_b_path).unwrap();
        assert!(engine.has_adm5_extensions());
        assert_eq!(engine.extensions().len(), 3);

        let opts = ResolveOptions::default();

        // Depth priority: ADM5 > ADM4 > ADM3
        let r_adm5 = engine.resolve(113.95, 22.55, &opts).unwrap();
        assert_eq!(r_adm5.match_type, MatchType::Exact);
        assert_eq!(r_adm5.resolved_level, Some(5));
        assert_eq!(r_adm5.stable_id.as_deref(), Some("CN_440305007001"));

        // Same-level Last-Wins between adm5_a and adm5_b
        let r_overlap = engine.resolve(114.02, 22.55, &opts).unwrap();
        assert_eq!(r_overlap.match_type, MatchType::Exact);
        assert_eq!(r_overlap.resolved_level, Some(5));
        assert_eq!(r_overlap.stable_id.as_deref(), Some("CN_440305007099"));

        // Micro-gap inside ADM5 falls back to ADM4 Exact
        let r_gap = engine.resolve(113.95, 22.50, &opts).unwrap();
        assert_eq!(r_gap.match_type, MatchType::Exact);
        assert_eq!(r_gap.resolved_level, Some(4));
        assert_eq!(r_gap.stable_id.as_deref(), Some("CN_440305007"));
        assert!(r_gap.adm5.is_none());

        // Two-phase Exact-before-NearestSnap regression:
        // (114.052, 22.55) is inside Baoan ADM3 (~220m east of ADM5 Binhai edge at 114.045)
        let r_neighbor = engine.resolve(114.052, 22.55, &opts).unwrap();
        assert_eq!(r_neighbor.match_type, MatchType::Exact);
        assert_eq!(r_neighbor.resolved_level, Some(3));
        assert_eq!(r_neighbor.stable_id.as_deref(), Some("CN_440306"));

        // Shared weighted LRU cache budget bounded across base + extensions
        let (_entries, weight, budget, decodes) = engine.shared_cache().stats();
        assert_eq!(budget, 128);
        assert!(decodes > 0);
        assert!(weight <= 128);
        engine.set_cache_budget_bytes(64 * 1024);
        assert_eq!(engine.shared_cache().budget_bytes(), 64 * 1024);
    }
}

#[test]
fn viewport_bbox_cascade_parent_suppression() {
    let dir = tempfile::tempdir().unwrap();
    let base_path = dir.path().join("base.fgb");
    let adm4_path = dir.path().join("adm4.fgb");
    let adm5_path = dir.path().join("adm5.fgb");

    let nanshan = make_adm3(
        "CN_440305",
        "440305",
        "南山区",
        "Nanshan District",
        [113.85, 22.45, 114.05, 22.65],
    );
    let baoan = make_adm3(
        "CN_440306",
        "440306",
        "宝安区",
        "Baoan District",
        [114.05, 22.45, 114.20, 22.65],
    );
    write_dataset(
        &InMemoryEngine::from_features(vec![nanshan, baoan]).unwrap(),
        &base_path,
    )
    .unwrap();

    let yuehai = make_adm4(
        "CN_440305007",
        "440305007",
        "粤海街道",
        "Yuehai Subdistrict",
        "CN_440305",
        "440305",
        [113.90, 22.48, 114.04, 22.60],
    );
    write_dataset(
        &InMemoryEngine::from_features(vec![yuehai]).unwrap(),
        &adm4_path,
    )
    .unwrap();

    let haizhu = make_adm5(
        "CN_440305007001",
        "440305007001",
        "海珠社区",
        "Haizhu Community",
        "CN_440305",
        "440305",
        "CN_440305007",
        "440305007",
        [113.92, 22.52, 114.02, 22.58],
    );
    write_dataset(
        &InMemoryEngine::from_features(vec![haizhu]).unwrap(),
        &adm5_path,
    )
    .unwrap();

    let mut engine = TerraBoundEngine::open(&base_path, true).unwrap();
    engine.attach_extension(&adm4_path).unwrap();
    engine.attach_extension(&adm5_path).unwrap();

    let collect_ids = |q: BoundaryQuery| -> BTreeSet<String> {
        let gj = engine.boundary_geojson(Some(&q)).unwrap();
        let val: serde_json::Value = serde_json::from_slice(&gj).unwrap();
        val["features"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["properties"]["stable_id"].as_str().unwrap().to_string())
            .collect()
    };

    let viewport = BBox::new(113.80, 22.40, 114.25, 22.70);
    // max_level=3 skips extensions and returns base districts
    assert_eq!(
        collect_ids(BoundaryQuery {
            bbox: Some(viewport),
            max_level: Some(3),
            ..Default::default()
        }),
        BTreeSet::from(["CN_440305".into(), "CN_440306".into()])
    );
    // max_level=4 suppresses CN_440305 parent covered by ADM4 Yuehai while preserving CN_440306
    assert_eq!(
        collect_ids(BoundaryQuery {
            bbox: Some(viewport),
            max_level: Some(4),
            ..Default::default()
        }),
        BTreeSet::from(["CN_440306".into(), "CN_440305007".into()])
    );
    // max_level=5 cascades: suppresses CN_440305 and CN_440305007 covered by ADM5 Haizhu
    assert_eq!(
        collect_ids(BoundaryQuery {
            bbox: Some(viewport),
            max_level: Some(5),
            ..Default::default()
        }),
        BTreeSet::from(["CN_440306".into(), "CN_440305007001".into()])
    );
    // Explicit ADM3 filter + max_level=3 or stable_id lookup directly inspects Nanshan
    assert_eq!(
        collect_ids(BoundaryQuery {
            adm3: Some("440305".into()),
            max_level: Some(3),
            ..Default::default()
        }),
        BTreeSet::from(["CN_440305".into()])
    );
    assert_eq!(
        collect_ids(BoundaryQuery::by_stable_id("CN_440305")),
        BTreeSet::from(["CN_440305".into()])
    );
    // Attribute query for adm3 without max_level returns both base parent and child extension features
    assert_eq!(
        collect_ids(BoundaryQuery {
            adm3: Some("440305".into()),
            ..Default::default()
        }),
        BTreeSet::from([
            "CN_440305".into(),
            "CN_440305007".into(),
            "CN_440305007001".into()
        ])
    );
}

#[test]
fn legacy_fgb_without_extension_metadata_or_sidecar_loads_and_resolves() {
    let dir = tempfile::tempdir().unwrap();
    let base_path = dir.path().join("base.fgb");
    let legacy_path = dir.path().join("legacy_adm4.fgb");

    let nanshan = make_adm3(
        "CN_440305",
        "440305",
        "南山区",
        "Nanshan District",
        [113.85, 22.45, 114.05, 22.65],
    );
    write_dataset(
        &InMemoryEngine::from_features(vec![nanshan]).unwrap(),
        &base_path,
    )
    .unwrap();

    let yuehai = make_adm4(
        "CN_440305007",
        "440305007",
        "粤海街道",
        "Yuehai Subdistrict",
        "CN_440305",
        "440305",
        [113.90, 22.48, 114.04, 22.60],
    );
    write_dataset(
        &InMemoryEngine::from_features(vec![yuehai]).unwrap(),
        &legacy_path,
    )
    .unwrap();

    // Patch `"extension":` (12 bytes) -> `"legacy___":` (12 bytes) inside the header JSON without
    // changing the FlatBuffer string length to simulate pre-existing FGB files without extension meta.
    let mut bytes = std::fs::read(&legacy_path).unwrap();
    let needle = b"\"extension\":";
    let replacement = b"\"legacy___\":";
    let pos = bytes[..512]
        .windows(needle.len())
        .position(|w| w == needle)
        .expect("expected extension metadata key in header");
    bytes[pos..pos + needle.len()].copy_from_slice(replacement);
    std::fs::write(&legacy_path, &bytes).unwrap();
    assert!(!legacy_path.with_extension("tbidx").exists());

    let mut engine = TerraBoundEngine::open(&base_path, true).unwrap();
    let info = engine.attach_extension(&legacy_path).unwrap();
    assert!(!info.has_sidecar_index);
    assert_eq!(info.min_level, 4);
    assert_eq!(info.max_level, 5);
    assert_eq!(info.features, 1);

    let res = engine
        .resolve(113.95, 22.54, &ResolveOptions::default())
        .unwrap();
    assert_eq!(res.match_type, MatchType::Exact);
    assert_eq!(res.resolved_level, Some(4));
    assert_eq!(res.stable_id.as_deref(), Some("CN_440305007"));

    let by_code = engine
        .boundary_geojson(Some(&BoundaryQuery::by_code("440305007")))
        .unwrap();
    let val: serde_json::Value = serde_json::from_slice(&by_code).unwrap();
    assert_eq!(val["features"].as_array().unwrap().len(), 1);
}

#[test]
fn merge_i18n_dir_preserves_global_languages_and_adds_extension_names() {
    let dir = tempfile::tempdir().unwrap();
    let base_path = dir.path().join("base.fgb");
    let adm4_path = dir.path().join("adm4.fgb");
    let global_i18n = dir.path().join("i18n_global");
    let extension_i18n = dir.path().join("i18n_extension");
    let bad_i18n = dir.path().join("i18n_bad");
    std::fs::create_dir_all(&global_i18n).unwrap();
    std::fs::create_dir_all(&extension_i18n).unwrap();
    std::fs::create_dir_all(&bad_i18n).unwrap();

    let nanshan = make_adm3(
        "CN_440305",
        "440305",
        "南山区",
        "Nanshan District",
        [113.85, 22.45, 114.05, 22.65],
    );
    write_dataset(
        &InMemoryEngine::from_features(vec![nanshan]).unwrap(),
        &base_path,
    )
    .unwrap();
    let yuehai = make_adm4(
        "CN_440305007",
        "440305007",
        "粤海街道",
        "Yuehai Subdistrict",
        "CN_440305",
        "440305",
        [113.90, 22.48, 114.04, 22.60],
    );
    write_dataset(
        &InMemoryEngine::from_features(vec![yuehai]).unwrap(),
        &adm4_path,
    )
    .unwrap();

    std::fs::write(
        global_i18n.join("ja.json"),
        serde_json::to_vec(&json!({
            "schema_version": 1,
            "identity_schema": 1,
            "lang": "ja",
            "adm0": {
                "COUNTRY_CN": {
                    "name": "中華人民共和国",
                    "adm3": { "CN_440305": { "name": "南山区(JA)" } }
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let (ja_sha, ja_len) = sha256_file(&global_i18n.join("ja.json"));
    std::fs::write(
        global_i18n.join("manifest.json"),
        serde_json::to_vec(&json!({
            "schema_version": 1,
            "identity_schema": 1,
            "languages": { "ja": { "file": "ja.json", "sha256": ja_sha, "size_bytes": ja_len } }
        }))
        .unwrap(),
    )
    .unwrap();

    std::fs::write(
        extension_i18n.join("zh.json"),
        serde_json::to_vec(&json!({
            "schema_version": 1,
            "identity_schema": 1,
            "lang": "zh",
            "adm0": {
                "COUNTRY_CN": {
                    "name": "中国（扩展）",
                    "adm4": { "CN_440305007": { "name": "粤海街道（中文包）" } }
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let (zh_sha, zh_len) = sha256_file(&extension_i18n.join("zh.json"));
    std::fs::write(
        extension_i18n.join("manifest.json"),
        serde_json::to_vec(&json!({
            "schema_version": 1,
            "identity_schema": 1,
            "languages": { "zh": { "file": "zh.json", "sha256": zh_sha, "size_bytes": zh_len } }
        }))
        .unwrap(),
    )
    .unwrap();

    // Corrupt manifest in `bad_i18n` must leave existing packs untouched
    std::fs::write(bad_i18n.join("manifest.json"), b"{bad json").unwrap();

    let mut engine = TerraBoundEngine::open(&base_path, true).unwrap();
    engine.attach_extension(&adm4_path).unwrap();
    assert_eq!(engine.merge_i18n_dir(&global_i18n).unwrap(), 2);
    assert_eq!(engine.merge_i18n_dir(&extension_i18n).unwrap(), 2);
    assert!(engine.merge_i18n_dir(&bad_i18n).is_err());
    assert_eq!(engine.loaded_languages(), vec!["ja", "zh"]);

    let res_ja = engine
        .resolve(
            113.87,
            22.50,
            &ResolveOptions {
                lang: Some("ja".into()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(res_ja.display_names["adm0"].name, "中華人民共和国");
    assert_eq!(res_ja.display_names["adm3"].name, "南山区(JA)");

    let res_zh = engine
        .resolve(
            113.95,
            22.54,
            &ResolveOptions {
                lang: Some("zh".into()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(res_zh.display_names["adm4"].name, "粤海街道（中文包）");
}

#[test]
fn extensions_json_manifest_and_release_with_extensions() {
    let dir = tempfile::tempdir().unwrap();
    let base_path = dir.path().join("data/boundaries.fgb");
    let extensions_dir = dir.path().join("data/extensions");
    let i18n_dir = dir.path().join("i18n");
    std::fs::create_dir_all(&extensions_dir).unwrap();
    std::fs::create_dir_all(&i18n_dir).unwrap();

    let nanshan = make_adm3(
        "CN_440305",
        "440305",
        "南山区",
        "Nanshan District",
        [113.85, 22.45, 114.05, 22.65],
    );
    write_dataset(
        &InMemoryEngine::from_features(vec![nanshan]).unwrap(),
        &base_path,
    )
    .unwrap();

    let ov1_path = extensions_dir.join("44_adm4.fgb");
    let yuehai = make_adm4(
        "CN_440305007",
        "440305007",
        "粤海街道",
        "Yuehai Subdistrict",
        "CN_440305",
        "440305",
        [113.90, 22.48, 114.04, 22.60],
    );
    write_dataset(
        &InMemoryEngine::from_features(vec![yuehai]).unwrap(),
        &ov1_path,
    )
    .unwrap();
    build_sidecar_index(&ov1_path, None).unwrap();

    let ov2_path = extensions_dir.join("44_disabled.fgb");
    std::fs::copy(&ov1_path, &ov2_path).unwrap();
    let (ov1_sha, ov1_len) = sha256_file(&ov1_path);
    let (ov1_idx_sha, ov1_idx_len) = sha256_file(&ov1_path.with_extension("tbidx"));

    std::fs::write(
        extensions_dir.join("extensions.json"),
        serde_json::to_vec(&json!({
            "extensions": [
                { "file": "44_adm4.fgb", "enabled": true, "sha256": ov1_sha },
                { "file": "44_disabled.fgb", "enabled": false }
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    let discovered = discover_extensions_in_dir(&extensions_dir).unwrap();
    assert_eq!(discovered, vec![ov1_path.canonicalize().unwrap()]);

    std::fs::write(
        extensions_dir.join("extensions.json"),
        serde_json::to_vec(&json!({
            "extensions": [
                { "file": "44_adm4.fgb", "enabled": true, "sha256": "0000" }
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    assert!(discover_extensions_in_dir(&extensions_dir).is_err());

    let en_path = i18n_dir.join("en.json");
    std::fs::write(
        &en_path,
        serde_json::to_vec(&json!({
            "schema_version": 1,
            "identity_schema": 1,
            "lang": "en",
            "adm0": {
                "COUNTRY_CN": { "name": "China" }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let (base_sha, base_len) = sha256_file(&base_path);
    let (en_sha, en_len) = sha256_file(&en_path);
    let mut manifest = json!({
        "schema_version": 1,
        "identity_schema": 1,
        "abi_version": 1,
        "engine_version": env!("CARGO_PKG_VERSION"),
        "target": env!("TB_TARGET"),
        "toolchain": "rustc",
        "dataset": "data/boundaries.fgb",
        "dictionaries": { "en": "i18n/en.json" },
        "binaries": {},
        "extensions": ["data/extensions/44_adm4.fgb"],
        "files": {
            "data/boundaries.fgb": { "sha256": base_sha, "size_bytes": base_len },
            "data/extensions/44_adm4.fgb": { "sha256": ov1_sha, "size_bytes": ov1_len },
            "data/extensions/44_adm4.tbidx": { "sha256": ov1_idx_sha, "size_bytes": ov1_idx_len },
            "i18n/en.json": { "sha256": en_sha, "size_bytes": en_len }
        }
    });
    let canonical = serde_json::to_vec(&manifest).unwrap();
    let release_id = format!("{:x}", Sha256::digest(&canonical));
    manifest["release_id"] = json!(release_id);

    let release_path = dir.path().join("release.json");
    std::fs::write(&release_path, serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();

    let engine = TerraBoundEngine::open_release(&release_path, true).unwrap();
    assert_eq!(engine.extensions().len(), 1);
    assert!(engine.extensions()[0].has_sidecar_index);
    let res = engine
        .resolve(113.95, 22.54, &ResolveOptions::default())
        .unwrap();
    assert_eq!(res.resolved_level, Some(4));
    assert_eq!(res.stable_id.as_deref(), Some("CN_440305007"));
}
