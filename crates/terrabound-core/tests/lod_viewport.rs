use terrabound_core::{
    parse_bbox_str, simplify_features, write_dataset, AdminUnit, BBox, BoundaryQuery,
    FeatureRecord, InMemoryEngine, LocalizedName, LodLevel, MultiLodEngine, MultiPolygon, Point,
    Polygon, Ring, SimplifyOptions, TerraBoundEngine,
};

fn make_feature(
    id: u64,
    stable_id: &str,
    adm1: Option<&str>,
    adm3: Option<&str>,
    ring_pts: Vec<(f64, f64)>,
) -> FeatureRecord {
    let points: Vec<Point> = ring_pts
        .into_iter()
        .map(|(x, y)| Point::new(x, y))
        .collect();
    let geom = MultiPolygon::new(vec![Polygon::new(Ring::new(points), vec![])]);
    FeatureRecord {
        id,
        stable_id: stable_id.into(),
        source_id: stable_id.into(),
        adm0: AdminUnit::new("CN", LocalizedName::new("中国", "China")).with_identity("CN", "iso"),
        adm1: adm1.map(|p| {
            AdminUnit::new(p, LocalizedName::new(p, p)).with_identity(format!("prov:{p}"), "gb")
        }),
        adm2: None,
        adm3: adm3.map(|d| {
            AdminUnit::new(d, LocalizedName::new(d, d)).with_identity(format!("dist:{d}"), "gb")
        }),
        adm4: None,
        adm5: None,
        bbox: geom.bbox(),
        centroid: geom.centroid(),
        geometry: geom,
    }
}

#[test]
fn shared_boundary_simplification_keeps_adjacent_edges_identical() {
    // Two adjacent polygons sharing a zig-zag vertical edge at x ~ 10.0 from y=0.0 to y=4.0
    let left_ring = vec![
        (0.0, 0.0),
        (10.0, 0.0),
        (10.02, 1.0),
        (9.98, 2.0),
        (10.01, 3.0),
        (10.0, 4.0),
        (0.0, 4.0),
        (0.0, 0.0),
    ];
    let right_ring = vec![
        (10.0, 0.0),
        (20.0, 0.0),
        (20.0, 4.0),
        (10.0, 4.0),
        (10.01, 3.0),
        (9.98, 2.0),
        (10.02, 1.0),
        (10.0, 0.0),
    ];

    let f1 = make_feature(1, "left", Some("P1"), None, left_ring);
    let f2 = make_feature(2, "right", Some("P2"), None, right_ring);

    let simplified = simplify_features(
        &[f1, f2],
        &SimplifyOptions {
            tolerance: 0.2,
            max_level: None,
        },
    )
    .unwrap();

    assert_eq!(simplified.len(), 2);
    let engine = InMemoryEngine::from_features(simplified.clone()).unwrap();
    assert_eq!(engine.feature_count(), 2);

    // Extract shared-edge vertices between (10,0) and (10,4) from both polygons
    let left_pts = &simplified[0].geometry.polygons[0].exterior.points;
    let right_pts = &simplified[1].geometry.polygons[0].exterior.points;

    let left_shared: Vec<_> = left_pts
        .iter()
        .filter(|p| p.x > 5.0 && p.x < 15.0)
        .copied()
        .collect();
    let right_shared: Vec<_> = right_pts
        .iter()
        .filter(|p| p.x > 5.0 && p.x < 15.0)
        .copied()
        .collect();

    // Both polygons must have the exact same simplified shared boundary vertices (no gaps/slivers)
    assert!(left_shared.len() < 6);
    assert_eq!(left_shared.len(), right_shared.len());
    for p in &left_shared {
        assert!(
            right_shared.contains(p),
            "Shared vertex {p:?} missing from adjacent polygon: {right_shared:?}"
        );
    }
}

#[test]
fn multi_lod_build_open_dir_and_viewport_bbox_queries() {
    let country = make_feature(
        1,
        "country-cn",
        None,
        None,
        vec![
            (0.0, 0.0),
            (5.0, 0.0),
            (5.01, 2.5),
            (5.0, 5.0),
            (0.0, 5.0),
            (0.0, 0.0),
        ],
    );
    let province = make_feature(
        2,
        "prov-gd",
        Some("440000"),
        None,
        vec![
            (10.0, 10.0),
            (15.0, 10.0),
            (15.0, 15.0),
            (10.0, 15.0),
            (10.0, 10.0),
        ],
    );
    let district = make_feature(
        3,
        "dist-ns",
        Some("440000"),
        Some("440305"),
        vec![
            (20.0, 20.0),
            (22.0, 20.0),
            (22.0, 22.0),
            (20.0, 22.0),
            (20.0, 20.0),
        ],
    );

    let base = vec![country, province, district];
    let dir = tempfile::tempdir().unwrap();
    for level in LodLevel::ALL {
        let simplified = simplify_features(&base, &level.default_simplify_options()).unwrap();
        let eng = InMemoryEngine::from_features(simplified).unwrap();
        write_dataset(&eng, dir.path().join(level.file_name())).unwrap();
    }

    let multi = MultiLodEngine::open_dir(dir.path(), None, true, 16 * 1024 * 1024).unwrap();
    assert_eq!(multi.loaded_lods(), vec!["l0", "l1", "l2", "l3"]);

    // Zoom routing: 2.0 -> L0 (country only), 6.0 -> L1 (country + province), 10.0 -> L2 (all 3), 14.0 -> L3 (all 3)
    assert_eq!(
        multi.engine_for(None, Some(2.0)).unwrap().feature_count(),
        1
    );
    assert_eq!(
        multi.engine_for(None, Some(6.0)).unwrap().feature_count(),
        2
    );
    assert_eq!(
        multi.engine_for(None, Some(10.0)).unwrap().feature_count(),
        3
    );
    assert_eq!(
        multi.engine_for(None, Some(14.0)).unwrap().feature_count(),
        3
    );
    // Explicit lod overrides zoom
    assert_eq!(
        multi
            .engine_for(Some(LodLevel::L0), Some(14.0))
            .unwrap()
            .feature_count(),
        1
    );

    // Viewport bbox query on L3 (mmap)
    let l3: &TerraBoundEngine = multi.engine_for(Some(LodLevel::L3), None).unwrap();
    let q_bbox = BoundaryQuery::default().with_bbox(parse_bbox_str("19.0,19.0,23.0,23.0").unwrap());
    let hits = l3.selected_metadata(Some(&q_bbox)).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].stable_id, "dist-ns");

    // max_level filter query
    let q_lvl = BoundaryQuery::default().with_max_level(1);
    let hits_lvl = l3.selected_metadata(Some(&q_lvl)).unwrap();
    assert_eq!(hits_lvl.len(), 2);

    // Invalid bbox / max_level rejected
    assert!(BoundaryQuery::default()
        .with_bbox(BBox::new(10.0, 0.0, 5.0, 5.0))
        .validate()
        .is_err());
    assert!(BoundaryQuery::default()
        .with_max_level(6)
        .validate()
        .is_err());
    assert!(parse_bbox_str("1,2,3").is_err());
    assert!(parse_bbox_str("-181,0,10,10").is_err());

    // Exact stable_id query round-trips uniquely
    let q_sid = BoundaryQuery::by_stable_id("dist-ns");
    let hits_sid = l3.selected_metadata(Some(&q_sid)).unwrap();
    assert_eq!(hits_sid.len(), 1);
    assert_eq!(hits_sid[0].stable_id, "dist-ns");
    assert_eq!(multi.primary_source(), "l3");

    // Missing l3.fgb without explicit primary or degraded flag must fail open_dir
    let missing_l3 = tempfile::tempdir().unwrap();
    for level in [LodLevel::L0, LodLevel::L1, LodLevel::L2] {
        let simplified = simplify_features(&base, &level.default_simplify_options()).unwrap();
        let eng = InMemoryEngine::from_features(simplified).unwrap();
        write_dataset(&eng, missing_l3.path().join(level.file_name())).unwrap();
    }
    assert!(MultiLodEngine::open_dir(missing_l3.path(), None, true, 16 * 1024 * 1024).is_err());

    // Explicit opt-in to degraded resolution succeeds and exposes degraded primary_source ("l2")
    let degraded = MultiLodEngine::open_dir_with_options(
        missing_l3.path(),
        None,
        true,
        16 * 1024 * 1024,
        true,
        None,
    )
    .unwrap();
    assert_eq!(degraded.primary_source(), "l2");
    assert_eq!(degraded.loaded_lods(), vec!["l0", "l1", "l2"]);
}

#[test]
fn district_only_dataset_dissolves_into_country_and_province_lods() {
    // All 3 input features are district-level (level = 2) sharing internal edges:
    // P1: D1 [0..10, 0..10] + D2 [10..20, 0..10]
    // P2: D3 [0..20, 10..20]
    let d1 = make_feature(
        1,
        "d1",
        Some("P1"),
        Some("D1"),
        vec![
            (0.0, 0.0),
            (10.0, 0.0),
            (10.0, 10.0),
            (0.0, 10.0),
            (0.0, 0.0),
        ],
    );
    let d2 = make_feature(
        2,
        "d2",
        Some("P1"),
        Some("D2"),
        vec![
            (10.0, 0.0),
            (20.0, 0.0),
            (20.0, 10.0),
            (10.0, 10.0),
            (10.0, 0.0),
        ],
    );
    let d3 = make_feature(
        3,
        "d3",
        Some("P2"),
        Some("D3"),
        vec![
            (0.0, 10.0),
            (20.0, 10.0),
            (20.0, 20.0),
            (0.0, 20.0),
            (0.0, 10.0),
        ],
    );
    let districts = vec![d1, d2, d3];

    // L0: dissolves all 3 districts into 1 country polygon [0..20, 0..20]
    let l0 = simplify_features(&districts, &LodLevel::L0.default_simplify_options()).unwrap();
    assert_eq!(l0.len(), 1);
    assert_eq!(l0[0].resolved_level(), 0);
    assert_eq!(l0[0].bbox, BBox::new(0.0, 0.0, 20.0, 20.0));
    assert_eq!(l0[0].geometry.polygons.len(), 1);
    InMemoryEngine::from_features(l0).unwrap();

    // L1: dissolves D1+D2 into P1 [0..20, 0..10] and keeps P2 [0..20, 10..20]
    let l1 = simplify_features(&districts, &LodLevel::L1.default_simplify_options()).unwrap();
    assert_eq!(l1.len(), 2);
    assert!(l1.iter().all(|f| f.resolved_level() == 1));
    let p1 = l1
        .iter()
        .find(|f| f.adm1.as_ref().unwrap().code == "P1")
        .unwrap();
    assert_eq!(p1.bbox, BBox::new(0.0, 0.0, 20.0, 10.0));
    assert_eq!(p1.geometry.polygons.len(), 1);
    InMemoryEngine::from_features(l1).unwrap();
}
