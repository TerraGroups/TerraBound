use terrabound_core::*;

#[test]
fn test_coordinate_validation_and_conversion() {
    assert!(validate_coord(116.4074, 39.9042).is_ok());
    assert!(validate_coord(200.0, 0.0).is_err());
    assert!(validate_coord(0.0, 95.0).is_err());
    assert!(validate_coord(f64::NAN, 39.9).is_err());
    assert!(validate_coord(116.4, f64::INFINITY).is_err());

    // Beijing Tiananmen GCJ-02 to WGS-84 conversion
    let (gcj_lon, gcj_lat) = (116.4074, 39.9042);
    let (wgs_lon, wgs_lat) = coords::gcj02_to_wgs84(gcj_lon, gcj_lat);
    assert!((wgs_lon - 116.401).abs() < 0.01);
    assert!((wgs_lat - 39.902).abs() < 0.01);
}

#[test]
fn test_ray_casting_pip_boundary_and_holes() {
    // 10x10 square from (0,0) to (10,10)
    let exterior = Ring::new(vec![
        Point::new(0.0, 0.0),
        Point::new(10.0, 0.0),
        Point::new(10.0, 10.0),
        Point::new(0.0, 10.0),
        Point::new(0.0, 0.0),
    ]);

    // Hole from (3,3) to (7,7)
    let hole = Ring::new(vec![
        Point::new(3.0, 3.0),
        Point::new(7.0, 3.0),
        Point::new(7.0, 7.0),
        Point::new(3.0, 7.0),
        Point::new(3.0, 3.0),
    ]);

    let poly = Polygon::new(exterior, vec![hole]);

    // 1. Point strictly inside solid part
    assert!(poly.contains_point(Point::new(1.0, 1.0)));
    assert!(poly.contains_point(Point::new(8.0, 8.0)));

    // 2. Point strictly inside hole
    assert!(!poly.contains_point(Point::new(5.0, 5.0)));

    // 3. Point directly on exterior boundary (Audit A05 fix)
    assert!(poly.contains_point(Point::new(0.0, 5.0)));
    assert!(poly.contains_point(Point::new(10.0, 5.0)));

    // 4. Hole boundary distance accounting (Audit A05 fix)
    let p_in_hole = Point::new(5.0, 5.0); // center of hole (3..7, 3..7)
    let dist_to_boundary = poly.distance_to_point_meters(p_in_hole);
    // Closest hole edge is 2 degrees away (approx 222km)
    // Distance to exterior is 5 degrees away (approx 555km)
    // Distance MUST be closer to hole than exterior!
    assert!(dist_to_boundary < 300_000.0);
}

#[test]
fn test_engine_resolution_hierarchy_and_address() {
    // Shenzhen Nanshan District Polygon
    let nanshan_poly = Polygon::new(
        Ring::new(vec![
            Point::new(113.85, 22.45),
            Point::new(114.00, 22.45),
            Point::new(114.00, 22.60),
            Point::new(113.85, 22.60),
            Point::new(113.85, 22.45),
        ]),
        vec![],
    );

    let feat = FeatureRecord {
        id: 1,
        source_id: "test".into(),
        stable_id: "440305".to_string(),
        adm0: AdminUnit::new("CN", LocalizedName::new("中国", "China")),
        adm1: Some(AdminUnit::new(
            "440000",
            LocalizedName::new("广东省", "Guangdong"),
        )),
        adm2: Some(AdminUnit::new(
            "440300",
            LocalizedName::new("深圳市", "Shenzhen"),
        )),
        adm3: Some(AdminUnit::new(
            "440305",
            LocalizedName::new("南山区", "Nanshan District"),
        )),
        adm4: None,
        adm5: None,
        bbox: nanshan_poly.bbox(),
        centroid: nanshan_poly.centroid(),
        geometry: MultiPolygon::new(vec![nanshan_poly]),
    };

    let engine = InMemoryEngine::from_features(vec![feat]).unwrap();
    assert_eq!(engine.feature_count(), 1);

    // 1. Exact Hit in Nanshan District
    let opts = ResolveOptions::default();
    let res = engine.resolve(113.93, 22.54, &opts).unwrap();
    assert_eq!(res.match_type, MatchType::Exact);
    assert_eq!(res.resolved_level, Some(3));
    assert_eq!(res.adm0.code, "CN");
    assert_eq!(res.adm1.as_ref().unwrap().name.zh, "广东省");
    assert_eq!(res.adm2.as_ref().unwrap().name.zh, "深圳市");
    assert_eq!(res.adm3.as_ref().unwrap().name.zh, "南山区");
    assert_eq!(res.formatted_address, "中国广东省深圳市南山区");
    assert_eq!(
        res.formatted_address_en,
        "Nanshan District, Shenzhen, Guangdong, China"
    );
    assert_eq!(
        res.hierarchy_codes,
        vec!["CN", "440000", "440300", "440305"]
    );
    assert!(res.latency_us > 0);

    // 2. Coastal offshore point 2km away (dynamic snap within 50km)
    let offshore_lon = 113.83;
    let res_snap = engine.resolve(offshore_lon, 22.50, &opts).unwrap();
    assert_eq!(res_snap.match_type, MatchType::NearestSnap);
    assert_eq!(res_snap.adm2.as_ref().unwrap().name.zh, "深圳市");
    assert!(res_snap.snap_distance_meters.unwrap() > 0.0);
    assert!(res_snap.snap_distance_meters.unwrap() < 50_000.0);

    // 3. Far-away miss: extent alone cannot establish coverage or marine classification.
    let paris_res = engine.resolve(2.35, 48.85, &opts).unwrap();
    assert_eq!(paris_res.match_type, MatchType::NoMatch);
    assert_ne!(paris_res.adm0.code, "XAA");
}

#[test]
fn test_computation_budget_and_option_validation() {
    let mut bad_opts = ResolveOptions {
        snap_threshold_meters: -10.0,
        ..Default::default()
    };
    assert!(bad_opts.validate().is_err());

    bad_opts.snap_threshold_meters = 200_000.0; // > 100km
    assert!(bad_opts.validate().is_err());

    bad_opts.snap_threshold_meters = f64::NAN;
    assert!(bad_opts.validate().is_err());
}

#[test]
fn test_green_theorem_centroid_invariance() {
    // Square [0,0] to [10,10]
    let ring1 = Ring::new(vec![
        Point::new(0.0, 0.0),
        Point::new(10.0, 0.0),
        Point::new(10.0, 10.0),
        Point::new(0.0, 10.0),
        Point::new(0.0, 0.0),
    ]);
    let c1 = ring1.true_centroid();
    assert!((c1.x - 5.0).abs() < 1e-6);
    assert!((c1.y - 5.0).abs() < 1e-6);

    // Same square with 100 densified vertices along one edge
    let mut densified_pts = Vec::new();
    densified_pts.push(Point::new(0.0, 0.0));
    for i in 1..=100 {
        densified_pts.push(Point::new(i as f64 * 0.1, 0.0));
    }
    densified_pts.push(Point::new(10.0, 10.0));
    densified_pts.push(Point::new(0.0, 10.0));
    densified_pts.push(Point::new(0.0, 0.0));
    let ring2 = Ring::new(densified_pts);
    let c2 = ring2.true_centroid();

    // Centroid MUST remain (5.0, 5.0) despite 100 extra vertices on bottom edge! (Audit A15 fix)
    assert!((c2.x - 5.0).abs() < 1e-4);
    assert!((c2.y - 5.0).abs() < 1e-4);
}

#[test]
fn test_reverse_boundary_resolution_by_code() {
    let nanshan_poly = Polygon::new(
        Ring::new(vec![
            Point::new(113.85, 22.45),
            Point::new(114.00, 22.45),
            Point::new(114.00, 22.60),
            Point::new(113.85, 22.60),
            Point::new(113.85, 22.45),
        ]),
        vec![],
    );

    let feat = FeatureRecord {
        id: 1,
        source_id: "test".into(),
        stable_id: "156440305".to_string(),
        adm0: AdminUnit::new("CN", LocalizedName::new("中国", "China")),
        adm1: Some(AdminUnit::new(
            "440000",
            LocalizedName::new("广东省", "Guangdong"),
        )),
        adm2: Some(AdminUnit::new(
            "440300",
            LocalizedName::new("深圳市", "Shenzhen"),
        )),
        adm3: Some(AdminUnit::new(
            "440305",
            LocalizedName::new("南山区", "Nanshan District"),
        )),
        adm4: None,
        adm5: None,
        bbox: nanshan_poly.bbox(),
        centroid: nanshan_poly.centroid(),
        geometry: MultiPolygon::new(vec![nanshan_poly]),
    };

    let engine = InMemoryEngine::from_features(vec![feat]).unwrap();

    // 1. Query by 6-digit code "440305"
    let res_6 = engine.get_boundary_by_code("440305");
    assert!(res_6.is_some());
    let f6 = res_6.unwrap();
    assert_eq!(f6.adm3.as_ref().unwrap().name.zh, "南山区");
    assert_eq!(f6.geometry.polygons.len(), 1);

    // 2. Query by 9-digit GB code "156440305"
    let res_9 = engine.get_boundary_by_code("156440305");
    assert!(res_9.is_some());
    assert_eq!(res_9.unwrap().primary_code(), "440305");

    // 3. Query non-existent code
    assert!(engine.get_boundary_by_code("999999").is_none());
}

#[test]
fn test_reverse_boundary_resolution_by_name_and_disambiguation() {
    let poly_beijing = Polygon::new(
        Ring::new(vec![
            Point::new(116.35, 39.80),
            Point::new(116.65, 39.80),
            Point::new(116.65, 40.10),
            Point::new(116.35, 40.10),
            Point::new(116.35, 39.80),
        ]),
        vec![],
    );

    let feat_beijing = FeatureRecord {
        id: 1,
        source_id: "test".into(),
        stable_id: "110105".to_string(),
        adm0: AdminUnit::new("CN", LocalizedName::new("中国", "China")),
        adm1: Some(AdminUnit::new(
            "110000",
            LocalizedName::new("北京市", "Beijing"),
        )),
        adm2: Some(AdminUnit::new(
            "110000",
            LocalizedName::new("北京市", "Beijing"),
        )),
        adm3: Some(AdminUnit::new(
            "110105",
            LocalizedName::new("朝阳区", "Chaoyang District"),
        )),
        adm4: None,
        adm5: None,
        bbox: poly_beijing.bbox(),
        centroid: poly_beijing.centroid(),
        geometry: MultiPolygon::new(vec![poly_beijing]),
    };

    let poly_changchun = Polygon::new(
        Ring::new(vec![
            Point::new(125.10, 43.50),
            Point::new(125.40, 43.50),
            Point::new(125.40, 43.90),
            Point::new(125.10, 43.90),
            Point::new(125.10, 43.50),
        ]),
        vec![],
    );

    let feat_changchun = FeatureRecord {
        id: 2,
        source_id: "test".into(),
        stable_id: "220104".to_string(),
        adm0: AdminUnit::new("CN", LocalizedName::new("中国", "China")),
        adm1: Some(AdminUnit::new(
            "220000",
            LocalizedName::new("吉林省", "Jilin"),
        )),
        adm2: Some(AdminUnit::new(
            "220100",
            LocalizedName::new("长春市", "Changchun"),
        )),
        adm3: Some(AdminUnit::new(
            "220104",
            LocalizedName::new("朝阳区", "Chaoyang District"),
        )),
        adm4: None,
        adm5: None,
        bbox: poly_changchun.bbox(),
        centroid: poly_changchun.centroid(),
        geometry: MultiPolygon::new(vec![poly_changchun]),
    };

    let engine = InMemoryEngine::from_features(vec![feat_beijing, feat_changchun]).unwrap();

    // 1. Query "朝阳区" returns 2 homonym matches
    let res_homonyms = engine.get_boundaries_by_name("朝阳区");
    assert_eq!(res_homonyms.len(), 2);

    // 2. Query shortened name "朝阳" also returns 2 matches
    let res_short = engine.get_boundaries_by_name("朝阳");
    assert_eq!(res_short.len(), 2);

    // 3. Disambiguation with province "北京"
    let q_beijing = BoundaryQuery::by_name("朝阳区").with_adm1("北京");
    let res_beijing = engine.query_boundary(&q_beijing);
    assert_eq!(res_beijing.len(), 1);
    assert_eq!(res_beijing[0].stable_id, "110105");

    // 4. Disambiguation with city "长春市"
    let q_cc = BoundaryQuery::by_name("朝阳区").with_adm2("长春市");
    let res_cc = engine.query_boundary(&q_cc);
    assert_eq!(res_cc.len(), 1);
    assert_eq!(res_cc[0].stable_id, "220104");

    // 5. Query combined full name "北京市朝阳区"
    let res_full = engine.get_boundaries_by_name("北京市朝阳区");
    assert_eq!(res_full.len(), 1);
    assert_eq!(res_full[0].stable_id, "110105");
}

#[test]
fn test_geojson_serialization_compliance() {
    let poly = Polygon::new(
        Ring::new(vec![
            Point::new(100.0, 0.0),
            Point::new(101.0, 0.0),
            Point::new(101.0, 1.0),
            Point::new(100.0, 1.0),
            Point::new(100.0, 0.0),
        ]),
        vec![],
    );

    let feat = FeatureRecord {
        id: 10,
        source_id: "test".into(),
        stable_id: "440305".to_string(),
        adm0: AdminUnit::new("CN", LocalizedName::new("中国", "China")),
        adm1: Some(AdminUnit::new(
            "440000",
            LocalizedName::new("广东省", "Guangdong"),
        )),
        adm2: Some(AdminUnit::new(
            "440300",
            LocalizedName::new("深圳市", "Shenzhen"),
        )),
        adm3: Some(AdminUnit::new(
            "440305",
            LocalizedName::new("南山区", "Nanshan District"),
        )),
        adm4: None,
        adm5: None,
        bbox: poly.bbox(),
        centroid: poly.centroid(),
        geometry: MultiPolygon::new(vec![poly]),
    };

    // 1. Single Feature RFC 7946 GeoJSON
    let val = feat.to_geojson_feature();
    assert_eq!(val["type"], "Feature");
    assert_eq!(val["id"], "440305");
    assert_eq!(val["geometry"]["type"], "MultiPolygon");
    assert!(val["geometry"]["coordinates"].is_array());
    assert_eq!(val["properties"]["code"], "440305");
    assert_eq!(
        val["properties"]["formatted_address"],
        "中国广东省深圳市南山区"
    );

    // 2. FeatureCollection RFC 7946 GeoJSON
    let coll = features_to_geojson_collection(std::iter::once(&feat));
    assert_eq!(coll["type"], "FeatureCollection");
    assert!(coll.get("crs").is_none());
    assert_eq!(coll["features"].as_array().unwrap().len(), 1);
}

#[test]
fn test_cgcs2000_conversions_and_roundtrips() {
    assert_eq!(
        serde_json::from_str::<CoordType>(r#""cgcs2000""#).unwrap(),
        CoordType::Cgcs2000
    );
    assert_eq!(
        serde_json::to_string(&CoordType::Cgcs2000).unwrap(),
        r#""cgcs2000""#
    );
    assert_eq!(CoordType::parse("CGCS2000").unwrap(), CoordType::Cgcs2000);
    assert_eq!(CoordType::Cgcs2000.epsg_code(), Some(4490));
    assert_eq!(CoordType::Wgs84.epsg_code(), Some(4326));
    assert_eq!(CoordType::Gcj02.epsg_code(), None);

    let (lon, lat) = (116.4074, 39.9042);
    assert_eq!(wgs84_to_cgcs2000(lon, lat), (lon, lat));
    assert_eq!(cgcs2000_to_wgs84(lon, lat), (lon, lat));
    assert_eq!(
        normalize_to_wgs84(lon, lat, CoordType::Cgcs2000).unwrap(),
        (lon, lat)
    );
    assert_eq!(
        from_wgs84(lon, lat, CoordType::Cgcs2000).unwrap(),
        (lon, lat)
    );
    assert_eq!(
        convert_coord(lon, lat, CoordType::Wgs84, CoordType::Cgcs2000).unwrap(),
        (lon, lat)
    );
    assert_eq!(
        convert_coord(lon, lat, CoordType::Cgcs2000, CoordType::Wgs84).unwrap(),
        (lon, lat)
    );

    // Full round-trip between CGCS2000 -> GCJ-02 -> BD-09 -> CGCS2000
    let (gcj_lon, gcj_lat) =
        convert_coord(lon, lat, CoordType::Cgcs2000, CoordType::Gcj02).unwrap();
    assert!((gcj_lon - lon).abs() > 0.001);
    let (bd_lon, bd_lat) =
        convert_coord(gcj_lon, gcj_lat, CoordType::Gcj02, CoordType::Bd09).unwrap();
    assert!((bd_lon - gcj_lon).abs() > 0.001);
    let (back_lon, back_lat) =
        convert_coord(bd_lon, bd_lat, CoordType::Bd09, CoordType::Cgcs2000).unwrap();
    assert!(
        (back_lon - lon).abs() < 1e-5,
        "back_lon={back_lon} lon={lon}"
    );
    assert!(
        (back_lat - lat).abs() < 1e-5,
        "back_lat={back_lat} lat={lat}"
    );

    let (direct_bd_lon, direct_bd_lat) =
        convert_coord(lon, lat, CoordType::Cgcs2000, CoordType::Bd09).unwrap();
    assert!((direct_bd_lon - bd_lon).abs() < 1e-10);
    assert!((direct_bd_lat - bd_lat).abs() < 1e-10);
}

#[test]
fn test_cgcs2000_dataset_io_and_boundary_output_coords() {
    let dir = tempfile::tempdir().unwrap();
    let poly = Polygon::new(
        Ring::new(vec![
            Point::new(116.30, 39.85),
            Point::new(116.50, 39.85),
            Point::new(116.50, 40.00),
            Point::new(116.30, 40.00),
            Point::new(116.30, 39.85),
        ]),
        vec![],
    );
    let feat = FeatureRecord {
        id: 1,
        source_id: "test".into(),
        stable_id: "CN_110101".to_string(),
        adm0: AdminUnit::new("CN", LocalizedName::new("中国", "China")),
        adm1: Some(AdminUnit::new(
            "110000",
            LocalizedName::new("北京市", "Beijing"),
        )),
        adm2: Some(AdminUnit::new(
            "110000",
            LocalizedName::new("北京市", "Beijing"),
        )),
        adm3: Some(AdminUnit::new(
            "110101",
            LocalizedName::new("东城区", "Dongcheng District"),
        )),
        adm4: None,
        adm5: None,
        bbox: poly.bbox(),
        centroid: poly.centroid(),
        geometry: MultiPolygon::new(vec![poly]),
    };

    let base_engine = InMemoryEngine::from_features(vec![feat.clone()]).unwrap();
    assert_eq!(base_engine.crs(), CoordType::Wgs84);

    // Unsupported GCJ02/BD09 dataset export must fail
    assert!(
        write_dataset_with_coord(&base_engine, dir.path().join("bad.fgb"), CoordType::Gcj02)
            .is_err()
    );

    // Write CGCS2000 GeoJSON and FGB and reload in both InMemory and Mmap engines
    let cgcs_geojson = dir.path().join("cgcs2000.geojson");
    let cgcs_fgb = dir.path().join("cgcs2000.fgb");
    write_dataset_with_coord(&base_engine, &cgcs_geojson, CoordType::Cgcs2000).unwrap();
    write_dataset_with_coord(&base_engine, &cgcs_fgb, CoordType::Cgcs2000).unwrap();

    let gj_val: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&cgcs_geojson).unwrap()).unwrap();
    assert_eq!(gj_val["crs"]["properties"]["name"], "EPSG:4490");

    let mem_from_gj = InMemoryEngine::open(&cgcs_geojson).unwrap();
    assert_eq!(mem_from_gj.crs(), CoordType::Cgcs2000);
    let mem_from_fgb = InMemoryEngine::open(&cgcs_fgb).unwrap();
    assert_eq!(mem_from_fgb.crs(), CoordType::Cgcs2000);
    let mmap_from_fgb = MmapEngine::open(&cgcs_fgb).unwrap();
    assert_eq!(mmap_from_fgb.crs(), CoordType::Cgcs2000);

    // Also accept urn:ogc:def:crs:EPSG::4490 on GeoJSON input, while still rejecting EPSG:3857
    let mut urn_gj = gj_val.clone();
    urn_gj["crs"]["properties"]["name"] = serde_json::json!("urn:ogc:def:crs:EPSG::4490");
    assert_eq!(
        InMemoryEngine::from_geojson_str(&urn_gj.to_string())
            .unwrap()
            .crs(),
        CoordType::Cgcs2000
    );
    let mut bad_crs = gj_val;
    bad_crs["crs"]["properties"]["name"] = serde_json::json!("EPSG:3857");
    assert!(InMemoryEngine::from_geojson_str(&bad_crs.to_string()).is_err());

    // Resolve with CoordType::Cgcs2000 input
    let cgcs_opts = ResolveOptions {
        coord_type: CoordType::Cgcs2000,
        allow_snap: false,
        ..Default::default()
    };
    let resolved = mmap_from_fgb.resolve(116.40, 39.92, &cgcs_opts).unwrap();
    assert_eq!(resolved.match_type, MatchType::Exact);
    assert_eq!(resolved.stable_id.as_deref(), Some("CN_110101"));

    // Boundary export with output_coord_type = cgcs2000 emits top-level EPSG:4490 crs and bit-exact coordinates
    let q_cgcs = BoundaryQuery::default().with_output_coord_type(CoordType::Cgcs2000);
    for raw_bytes in [
        mem_from_fgb.boundary_geojson(Some(&q_cgcs)).unwrap(),
        mmap_from_fgb.boundary_geojson(Some(&q_cgcs)).unwrap(),
    ] {
        let out: serde_json::Value = serde_json::from_slice(&raw_bytes).unwrap();
        assert_eq!(out["crs"]["properties"]["name"], "EPSG:4490");
        assert_eq!(out["numberReturned"], 1);
        assert!(out["features"][0].get("crs").is_none());
        assert_eq!(
            out["features"][0]["geometry"]["coordinates"][0][0][0],
            serde_json::json!([116.3, 39.85])
        );
    }

    // Boundary export with output_coord_type = gcj02/bd09 transforms coordinates and omits crs
    for target in [CoordType::Gcj02, CoordType::Bd09] {
        let q = BoundaryQuery::by_code("110101").with_output_coord_type(target);
        let out: serde_json::Value =
            serde_json::from_slice(&mmap_from_fgb.boundary_geojson(Some(&q)).unwrap()).unwrap();
        assert!(out.get("crs").is_none());
        let first_pt = &out["features"][0]["geometry"]["coordinates"][0][0][0];
        let (exp_x, exp_y) = convert_coord(116.30, 39.85, CoordType::Wgs84, target).unwrap();
        assert!((first_pt[0].as_f64().unwrap() - exp_x).abs() < 1e-12);
        assert!((first_pt[1].as_f64().unwrap() - exp_y).abs() < 1e-12);
    }

    // Boundary bbox filter with GCJ-02 input coordinates
    let (gcj_min_x, gcj_min_y) =
        convert_coord(116.35, 39.88, CoordType::Wgs84, CoordType::Gcj02).unwrap();
    let (gcj_max_x, gcj_max_y) =
        convert_coord(116.45, 39.95, CoordType::Wgs84, CoordType::Gcj02).unwrap();
    let q_gcj_bbox = BoundaryQuery::default()
        .with_bbox(BBox::new(gcj_min_x, gcj_min_y, gcj_max_x, gcj_max_y))
        .with_coord_type(CoordType::Gcj02)
        .with_output_coord_type(CoordType::Cgcs2000);
    let out_bbox: serde_json::Value =
        serde_json::from_slice(&mem_from_fgb.boundary_geojson(Some(&q_gcj_bbox)).unwrap()).unwrap();
    assert_eq!(out_bbox["numberReturned"], 1);
    assert_eq!(out_bbox["crs"]["properties"]["name"], "EPSG:4490");
}
