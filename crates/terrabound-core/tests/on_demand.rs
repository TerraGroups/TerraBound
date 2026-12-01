use terrabound_core::*;

#[test]
fn bundled_language_loading_matches_eager_results_and_does_not_decode_at_open() {
    let template =
        InMemoryEngine::from_geojson_str(include_str!("../../../data/sample/sample.geojson"))
            .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("data.fgb");
    write_dataset(&template, &path).unwrap();
    let pack = directory.path().join("fr.json");
    std::fs::write(
        &pack,
        serde_json::to_vec(&serde_json::json!({
            "schema_version":1,"identity_schema":1,"lang":"fr",
            "adm0":{"COUNTRY_FR":{"name":"France","adm3":{"sample_district":{"name":"Secteur de test"}}}}
        }))
        .unwrap(),
    )
    .unwrap();
    let mut eager = InMemoryEngine::from_fgb_file(&path).unwrap();
    let mut lazy = MmapEngine::open(&path).unwrap();
    eager.load_language_pack("fr", &pack).unwrap();
    lazy.load_language_pack("fr", &pack).unwrap();
    assert_eq!(lazy.loaded_languages(), vec!["fr"]);
    assert_eq!(lazy.stats().geometry_decodes, 0);
    let options = ResolveOptions {
        lang: Some("fr-CA".into()),
        allow_snap: false,
        ..Default::default()
    };
    let mut expected = eager.resolve(0.5, 0.5, &options).unwrap();
    let mut actual = lazy.resolve(0.5, 0.5, &options).unwrap();
    expected.latency_us = 0;
    actual.latency_us = 0;
    assert_eq!(actual, expected);
    assert_eq!(actual.display_names["adm3"].name, "Secteur de test");
    assert_eq!(actual.display_names["adm3"].language, "fr");
    assert_eq!(
        actual.adm3.unwrap().name.local.as_deref(),
        Some("Nom officiel")
    );
}

#[test]
fn geometry_is_loaded_only_for_candidates_and_results_match_memory_engine() {
    let source =
        InMemoryEngine::from_geojson_str(include_str!("../../../data/sample/sample.geojson"))
            .unwrap();
    let first = source.features()[0].clone();
    let mut second = first.clone();
    second.stable_id = "another_region".into();
    second.adm3.as_mut().unwrap().stable_id = second.stable_id.clone();
    second.adm3.as_mut().unwrap().code = "other-2".into();
    second.adm3.as_mut().unwrap().name.en = "Another Region".into();
    for poly in &mut second.geometry.polygons {
        for ring in std::iter::once(&mut poly.exterior).chain(&mut poly.interiors) {
            for point in &mut ring.points {
                point.x += 10.;
            }
        }
    }
    let memory = InMemoryEngine::from_features(vec![first, second]).unwrap();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("data.fgb");
    write_dataset(&memory, &path).unwrap();
    let eager = InMemoryEngine::from_fgb_file(&path).unwrap();
    let lazy = MmapEngine::open(&path).unwrap();
    assert_eq!(lazy.stats().geometry_decodes, 0);
    assert_eq!(lazy.stats().cache_entries, 0);
    let query = BoundaryQuery::by_name("Another Region");
    let result = lazy.boundary_geojson(Some(&query)).unwrap();
    assert_eq!(result, eager.boundary_geojson(Some(&query)).unwrap());
    assert_eq!(lazy.stats().geometry_decodes, 1);
    assert_eq!(lazy.boundary_geojson(Some(&query)).unwrap(), result);
    assert_eq!(lazy.stats().geometry_decodes, 1);
    let options = ResolveOptions {
        allow_snap: false,
        ..Default::default()
    };
    for (lon, lat) in [(0.5, 0.5), (10.5, 0.5), (50., 50.)] {
        let mut actual = lazy.resolve(lon, lat, &options).unwrap();
        let mut expected = eager.resolve(lon, lat, &options).unwrap();
        actual.latency_us = 0;
        expected.latency_us = 0;
        assert_eq!(actual, expected);
    }
    assert_eq!(lazy.stats().geometry_decodes, 2);
    lazy.clear_geometry_cache();
    assert_eq!(lazy.stats().cache_entries, 0);
    lazy.boundary_geojson(Some(&query)).unwrap();
    assert_eq!(lazy.stats().geometry_decodes, 3);
    lazy.clear_geometry_cache();
    std::thread::scope(|scope| {
        for thread in 0..8 {
            let lazy = &lazy;
            let eager = &eager;
            let options = &options;
            scope.spawn(move || {
                for _ in 0..25 {
                    let lon = if thread % 2 == 0 { 0.5 } else { 10.5 };
                    let mut actual = lazy.resolve(lon, 0.5, options).unwrap();
                    let mut expected = eager.resolve(lon, 0.5, options).unwrap();
                    actual.latency_us = 0;
                    expected.latency_us = 0;
                    assert_eq!(actual, expected);
                }
            });
        }
    });
    drop(lazy);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&result).unwrap()["numberReturned"],
        1
    );
}

#[test]
fn truncated_files_and_blank_queries_fail_without_partial_success() {
    let source =
        InMemoryEngine::from_geojson_str(include_str!("../../../data/sample/sample.geojson"))
            .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("data.fgb");
    write_dataset(&source, &path).unwrap();
    let lazy = MmapEngine::open(&path).unwrap();
    assert!(lazy
        .boundary_geojson(Some(&BoundaryQuery::by_name(" ")))
        .is_err());
    assert_eq!(lazy.stats().geometry_decodes, 0);
    drop(lazy);
    let mut bytes = std::fs::read(&path).unwrap();
    bytes.pop();
    std::fs::write(&path, bytes).unwrap();
    assert!(MmapEngine::open(&path).is_err());
}

#[test]
fn queries_do_not_repeat_build_time_geometry_validation() {
    let template =
        InMemoryEngine::from_geojson_str(include_str!("../../../data/sample/sample.geojson"))
            .unwrap();
    let mut record = template.features()[0].clone();
    record.geometry = MultiPolygon::new(vec![Polygon::new(
        Ring::new(vec![
            Point::new(0., 0.),
            Point::new(2., 0.),
            Point::new(2., 2.),
            Point::new(1., 1.5),
            Point::new(0., 2.),
            Point::new(0., 0.),
        ]),
        vec![],
    )]);
    let query = BoundaryQuery::by_name(record.primary_name().en.clone());
    let source = InMemoryEngine::from_features(vec![record.clone()]).unwrap();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("data.fgb");
    write_dataset(&source, &path).unwrap();
    let mut bytes = std::fs::read(&path).unwrap();
    let header_size = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
    // A one-feature packed tree contains a root and a leaf, 40 bytes each.
    let offset = 12 + header_size + 80;
    let coordinate_offset = {
        let feature = flatgeobuf::size_prefixed_root_as_feature(&bytes[offset..]).unwrap();
        let geometry = feature.geometry().unwrap().parts().unwrap().get(0);
        geometry.xy().unwrap().bytes().as_ptr() as usize - bytes.as_ptr() as usize
    };
    // An intentionally self-intersecting test mutation acts as a tripwire for
    // repeated runtime validation. Production input is the immutable builder output.
    record.geometry.polygons[0].exterior.points.swap(1, 3);
    assert!(record.geometry.validate().is_err());
    for (i, point) in record.geometry.polygons[0]
        .exterior
        .points
        .iter()
        .enumerate()
    {
        let offset = coordinate_offset + i * 16;
        bytes[offset..offset + 8].copy_from_slice(&point.x.to_le_bytes());
        bytes[offset + 8..offset + 16].copy_from_slice(&point.y.to_le_bytes());
    }
    std::fs::write(&path, bytes).unwrap();
    let lazy = MmapEngine::open(&path).unwrap();
    assert_eq!(lazy.stats().geometry_decodes, 0);
    let bytes = lazy.boundary_geojson(Some(&query)).unwrap();
    let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(value["numberReturned"], 1);
    assert_eq!(
        value["features"][0]["geometry"]["coordinates"][0][0][1],
        serde_json::json!([1., 1.5])
    );
    assert_eq!(lazy.stats().geometry_decodes, 1);
}

#[test]
fn cache_budget_can_be_configured_and_dynamically_adjusted() {
    let source =
        InMemoryEngine::from_geojson_str(include_str!("../../../data/sample/sample.geojson"))
            .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("data.fgb");
    write_dataset(&source, &path).unwrap();

    let custom_budget = 1024 * 1024;
    let engine = MmapEngine::open_with_cache_bytes(&path, custom_budget).unwrap();
    assert_eq!(engine.cache_budget_bytes(), custom_budget);
    assert_eq!(engine.stats().cache_budget_bytes, custom_budget);

    let opts = ResolveOptions {
        allow_snap: false,
        ..Default::default()
    };
    engine.resolve(0.5, 0.5, &opts).unwrap();
    assert_eq!(engine.stats().cache_entries, 1);
    assert!(engine.stats().cache_weight_bytes > 0);

    // Shrinking to 0 disables caching and immediately evicts existing entries.
    engine.set_cache_budget_bytes(0);
    assert_eq!(engine.stats().cache_budget_bytes, 0);
    assert_eq!(engine.stats().cache_entries, 0);
    assert_eq!(engine.stats().cache_weight_bytes, 0);

    // Subsequent queries decode without populating cache while budget is 0.
    engine.resolve(0.5, 0.5, &opts).unwrap();
    assert_eq!(engine.stats().cache_entries, 0);
    assert_eq!(engine.stats().geometry_decodes, 2);

    // Restoring budget re-enables caching.
    engine.set_cache_budget_bytes(custom_budget);
    engine.resolve(0.5, 0.5, &opts).unwrap();
    assert_eq!(engine.stats().cache_entries, 1);
    engine.resolve(0.5, 0.5, &opts).unwrap();
    assert_eq!(engine.stats().geometry_decodes, 3);
}
