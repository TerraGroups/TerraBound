use terrabound_core::*;

#[test]
fn streaming_geojson_preserves_large_single_geometry_holes_and_f64_bits() {
    let engine =
        InMemoryEngine::from_geojson_str(include_str!("../../../data/sample/sample.geojson"))
            .unwrap();
    let mut record = engine.features()[0].clone();
    let mut points: Vec<_> = (0..60_000)
        .map(|i| {
            let angle = i as f64 * std::f64::consts::TAU / 60_000.0;
            Point::new(
                10.123456789012345 + angle.cos(),
                30.234567890123456 + angle.sin(),
            )
        })
        .collect();
    points.push(points[0]);
    record.geometry.polygons[0].exterior = Ring::new(points);
    record.geometry.polygons[0].interiors = vec![Ring::new(vec![
        Point::new(10.123456789012345, 30.234567890123456),
        Point::new(10.123456789012347, 30.234567890123456),
        Point::new(10.123456789012345, 30.23456789012346),
        Point::new(10.123456789012345, 30.234567890123456),
    ])];
    record.geometry.polygons.push(Polygon::new(
        Ring::new(vec![
            Point::new(-0.0, 0.0),
            Point::new(0.0000000123456789012345, 0.0),
            Point::new(0.0, 0.0000000123456789012345),
            Point::new(-0.0, 0.0),
        ]),
        vec![],
    ));
    let mut output = Vec::new();
    geojson::write_feature_collection(&mut output, &[&record]).unwrap();
    let value: serde_json::Value = serde_json::from_slice(&output).unwrap();
    let polys = value["features"][0]["geometry"]["coordinates"]
        .as_array()
        .unwrap();
    assert_eq!(polys.len(), 2);
    let mut vertices = 0;
    for (expected, actual) in record.geometry.polygons.iter().zip(polys) {
        let rings = actual.as_array().unwrap();
        assert_eq!(rings.len(), 1 + expected.interiors.len());
        for (expected, actual) in std::iter::once(&expected.exterior)
            .chain(&expected.interiors)
            .zip(rings)
        {
            let points = actual.as_array().unwrap();
            assert_eq!(points.len(), expected.points.len());
            for (p, q) in expected.points.iter().zip(points) {
                assert_eq!(p.x.to_bits(), q[0].as_f64().unwrap().to_bits());
                assert_eq!(p.y.to_bits(), q[1].as_f64().unwrap().to_bits());
                vertices += 1;
            }
        }
    }
    assert_eq!(vertices, 60_009);
    assert_eq!(
        value["features"][0]["properties"],
        record.to_geojson_feature()["properties"]
    );
}

#[test]
fn json_roundtrip_keeps_source_f64_bits() {
    let mut seed = 0x123456789abcdef0u64;
    for _ in 0..20_000 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let number = (seed as f64 / u64::MAX as f64) * 360.0 - 180.0;
        let text = serde_json::to_string(&number).unwrap();
        let decoded: f64 = serde_json::from_str(&text).unwrap();
        assert_eq!(number.to_bits(), decoded.to_bits(), "{text}");
    }
}

#[test]
fn sdk_returns_one_complete_owned_collection_with_strict_selection() {
    let engine =
        InMemoryEngine::from_geojson_str(include_str!("../../../data/sample/sample.geojson"))
            .unwrap();
    let complete = engine.boundary_geojson(None).unwrap();
    let mut streamed = Vec::new();
    geojson::write_feature_collection(&mut streamed, &engine.boundaries(None).unwrap()).unwrap();
    assert_eq!(complete, streamed);
    assert_eq!(
        complete,
        engine
            .boundary_geojson(Some(&BoundaryQuery::default()))
            .unwrap()
    );
    let query = BoundaryQuery {
        adm0: Some("US".into()),
        ..Default::default()
    };
    let empty = engine.boundary_geojson(Some(&query)).unwrap();
    let value: serde_json::Value = serde_json::from_slice(&empty).unwrap();
    assert_eq!(value["numberReturned"], 0);
    assert_eq!(value["features"].as_array().unwrap().len(), 0);
    let query = BoundaryQuery {
        adm0: Some(" ".into()),
        ..Default::default()
    };
    assert!(engine.boundary_geojson(Some(&query)).is_err());
    assert!(serde_json::from_str::<BoundaryQuery>(r#"{"contry":"FR"}"#).is_err());
    drop(engine);
    let value: serde_json::Value = serde_json::from_slice(&complete).unwrap();
    assert_eq!(value["numberReturned"], 1);
}
