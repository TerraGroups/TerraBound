use terrabound_core::*;

fn feature(id: &str, adm0: &str, code: &str, x: f64, y: f64) -> FeatureRecord {
    let geometry = MultiPolygon::new(vec![Polygon::new(
        Ring::new(vec![
            Point::new(x, y),
            Point::new(x + 0.1, y),
            Point::new(x + 0.1, y + 0.1),
            Point::new(x, y + 0.1),
            Point::new(x, y),
        ]),
        vec![],
    )]);
    FeatureRecord {
        source_id: "test".into(),
        id: 1,
        stable_id: id.into(),
        adm0: AdminUnit::new(adm0, LocalizedName::new(adm0, adm0)),
        adm1: None,
        adm2: None,
        adm3: Some(AdminUnit::new(code, LocalizedName::new(id, id)).with_identity(id, "local")),
        adm4: None,
        adm5: None,
        bbox: geometry.bbox(),
        centroid: geometry.centroid(),
        geometry,
    }
}

#[test]
fn high_latitude_snap_is_not_rejected_by_coverage_precheck() {
    let engine =
        InMemoryEngine::from_features(vec![feature("island", "NO", "1", 10.0, 60.0)]).unwrap();
    let result = engine
        .resolve(9.2, 60.05, &ResolveOptions::default())
        .unwrap();
    assert_eq!(result.match_type, MatchType::NearestSnap);
}

#[test]
fn fgb_roundtrip_preserves_every_record_and_property() {
    let dir = tempfile::tempdir().unwrap();
    for count in [1, 2, 3, 4, 100] {
        let features = (0..count)
            .map(|i| {
                let mut f = feature(&format!("wof_{i}"), "FR", &i.to_string(), i as f64, 0.0);
                f.adm3.as_mut().unwrap().name.local = Some("Nom officiel 🗺️".into());
                f
            })
            .collect();
        let engine = InMemoryEngine::from_features(features).unwrap();
        let path = dir.path().join("roundtrip.fgb");
        write_dataset(&engine, &path).unwrap();
        let loaded = InMemoryEngine::open(&path).unwrap();
        assert_eq!(loaded.feature_count(), count);
        assert_eq!(loaded.diagnostics().total_features, count);
        for original in engine.features() {
            let actual = loaded.get_boundary_by_code(&original.stable_id).unwrap();
            assert_eq!(actual.source_id, original.source_id);
            assert_eq!(actual.adm3, original.adm3);
            assert_eq!(actual.geometry, original.geometry);
        }
    }
}

#[test]
fn same_code_in_two_countries_is_not_overwritten() {
    let engine = InMemoryEngine::from_features(vec![
        feature("us", "US", "123456", 0.0, 0.0),
        feature("ca", "CA", "123456", 1.0, 0.0),
    ])
    .unwrap();
    assert_eq!(
        engine
            .query_boundary(&BoundaryQuery::by_code("123456"))
            .len(),
        2
    );
}

#[test]
fn country_export_reload_does_not_invent_district() {
    let mut f = feature("country", "FR", "1", 0.0, 0.0);
    f.adm3 = None;
    let exported = features_to_geojson_collection([&f]);
    let engine = InMemoryEngine::from_geojson_str(&exported.to_string()).unwrap();
    let result = engine
        .resolve(0.05, 0.05, &ResolveOptions::default())
        .unwrap();
    assert!(result.adm3.is_none());
}

#[test]
fn county_exact_wins_over_parent_exact() {
    let mut parent = feature("parent", "FR", "1", 0.0, 0.0);
    parent.adm3 = None;
    let child = feature("child", "FR", "2", 0.0, 0.0);
    let engine = InMemoryEngine::from_features(vec![parent, child]).unwrap();
    let result = engine
        .resolve(0.05, 0.05, &ResolveOptions::default())
        .unwrap();
    assert!(result.adm3.is_some());
}

#[test]
fn malformed_and_antimeridian_rings_are_rejected() {
    for coords in [
        serde_json::json!([[0, 0], [1, 1], [0, 1], [1, 0], [0, 0]]),
        serde_json::json!([[0, 0], [0, 0], [0, 0], [0, 0]]),
        serde_json::json!([[179, 0], [-179, 0], [-179, 1], [179, 1], [179, 0]]),
        serde_json::json!([[0, 0], [1, 0], [1, 1], [0, 1]]),
    ] {
        let mut f = feature("invalid", "FR", "1", 0.0, 0.0).to_geojson_feature();
        f["geometry"] = serde_json::json!({"type":"Polygon", "coordinates":[coords]});
        let input = serde_json::json!({"type":"FeatureCollection", "features":[f]});
        assert!(InMemoryEngine::from_geojson_str(&input.to_string()).is_err());
    }
}

#[test]
fn translations_change_display_only_and_keep_official_names() {
    let mut record = feature("wof_1", "FR", "1", 0.0, 0.0);
    record.adm0.stable_id = "COUNTRY_FR".into();
    record.adm3.as_mut().unwrap().name.local = Some("Official".into());
    let mut engine = InMemoryEngine::from_features(vec![record]).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fr.json");
    std::fs::write(
        &path,
        serde_json::json!({"schema_version":1,"identity_schema":1,"lang":"fr",
        "adm0":{"COUNTRY_FR":{"name":"France","adm3":{"wof_1":{"name":"Département"}}}}})
        .to_string(),
    )
    .unwrap();
    engine.load_language_pack("FR", &path).unwrap();
    let before = engine
        .resolve(0.05, 0.05, &ResolveOptions::default())
        .unwrap();
    let translated = engine
        .resolve(
            0.05,
            0.05,
            &ResolveOptions {
                lang: Some("FR_fr".into()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(before.adm3, translated.adm3);
    assert_eq!(before.stable_id, translated.stable_id);
    assert_eq!(before.resolved_level, translated.resolved_level);
    assert_eq!(translated.display_names["adm3"].name, "Département");
    assert_eq!(translated.display_names["adm0"].name, "France");
    assert_eq!(
        translated.adm3.unwrap().name.local.as_deref(),
        Some("Official")
    );
}

#[test]
fn real_levels_and_nulls_survive_both_formats() {
    let dir = tempfile::tempdir().unwrap();
    for kind in 0..4 {
        let mut record = feature("entity", "FR", "D", 0.0, 0.0);
        record.adm3 = None;
        if kind == 1 {
            record.adm1 = Some(AdminUnit::new(
                "P",
                LocalizedName::new("Province", "Province"),
            ));
        }
        if kind == 2 {
            record.adm2 = Some(AdminUnit::new("C", LocalizedName::new("City", "City")));
        }
        if kind == 3 {
            record.adm3 = Some(AdminUnit::new(
                "D",
                LocalizedName::new("District", "District"),
            ));
        }
        let engine = InMemoryEngine::from_features(vec![record.clone()]).unwrap();
        for suffix in ["geojson", "fgb"] {
            let path = dir.path().join(format!("level.{suffix}"));
            write_dataset(&engine, &path).unwrap();
            let loaded = InMemoryEngine::open(path).unwrap();
            let actual = &loaded.features()[0];
            assert_eq!(actual.resolved_level(), record.resolved_level());
            assert_eq!(actual.adm1, record.adm1);
            assert_eq!(actual.adm2, record.adm2);
            assert_eq!(actual.adm3, record.adm3);
        }
    }
}

#[test]
fn antimeridian_snap_and_equivalent_longitudes_work_for_split_faces() {
    let record = feature("date-island", "FR", "date", -180.0, 0.0);
    let engine = InMemoryEngine::from_features(vec![record]).unwrap();
    let snap = engine
        .resolve(179.9, 0.05, &ResolveOptions::default())
        .unwrap();
    assert_eq!(snap.match_type, MatchType::NearestSnap);
    assert!((snap.snap_distance_meters.unwrap() - 11_119.5).abs() < 5.0);
    let west = engine
        .resolve(-180.0, 0.05, &ResolveOptions::default())
        .unwrap();
    let east = engine
        .resolve(180.0, 0.05, &ResolveOptions::default())
        .unwrap();
    assert_eq!(west.stable_id, east.stable_id);
    assert_eq!(west.match_type, MatchType::Exact);
    assert_eq!(east.match_type, MatchType::Exact);
}

#[test]
fn equal_distance_snap_is_independent_of_input_order() {
    let a = feature("a", "FR", "a", -0.2, 0.0);
    let b = feature("b", "FR", "b", 0.1, 0.0);
    for records in [vec![a.clone(), b.clone()], vec![b.clone(), a.clone()]] {
        let engine = InMemoryEngine::from_features(records).unwrap();
        assert_eq!(
            engine
                .resolve(0.0, 0.05, &ResolveOptions::default())
                .unwrap()
                .stable_id
                .as_deref(),
            Some("a")
        );
    }
}

#[test]
fn release_rejects_wrong_bytes_target_and_schema_before_activation() {
    use sha2::{Digest, Sha256};
    let dir = tempfile::tempdir().unwrap();
    let dataset = dir.path().join("dataset.fgb");
    let engine =
        InMemoryEngine::from_features(vec![feature("sample", "FR", "1", 0.0, 0.0)]).unwrap();
    write_dataset(&engine, &dataset).unwrap();
    let bytes = std::fs::read(&dataset).unwrap();
    let mut manifest = serde_json::json!({"schema_version":1,"identity_schema":1,"abi_version":1,
        "engine_version":env!("CARGO_PKG_VERSION"),"target":env!("TB_TARGET"),
        "dataset":"dataset.fgb","dictionaries":{},
        "files":{"dataset.fgb":{"size_bytes":bytes.len(),"sha256":format!("{:x}",Sha256::digest(&bytes))}}});
    let path = dir.path().join("release.json");
    let save = |manifest: &mut serde_json::Value| {
        manifest.as_object_mut().unwrap().remove("release_id");
        manifest["release_id"] = format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(manifest).unwrap())
        )
        .into();
        std::fs::write(&path, serde_json::to_vec(manifest).unwrap()).unwrap();
    };
    save(&mut manifest);
    assert_eq!(
        InMemoryEngine::open_release(&path).unwrap().feature_count(),
        1
    );
    std::fs::write(&dataset, b"damaged").unwrap();
    assert!(InMemoryEngine::open_release(&path).is_err());
    std::fs::write(&dataset, &bytes).unwrap();
    manifest["target"] = "wrong-target".into();
    save(&mut manifest);
    assert!(InMemoryEngine::open_release(&path).is_err());
    manifest["target"] = env!("TB_TARGET").into();
    manifest["identity_schema"] = 999.into();
    save(&mut manifest);
    assert!(InMemoryEngine::open_release(&path).is_err());
}

#[test]
fn trailing_or_truncated_fgb_is_never_silently_accepted() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bad.fgb");
    let engine =
        InMemoryEngine::from_features(vec![feature("sample", "FR", "1", 0.0, 0.0)]).unwrap();
    write_dataset(&engine, &path).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    let mut extra = bytes.clone();
    extra.extend_from_slice(b"extra");
    std::fs::write(&path, extra).unwrap();
    assert!(InMemoryEngine::open(&path).is_err());
    std::fs::write(&path, &bytes[..bytes.len() - 1]).unwrap();
    assert!(InMemoryEngine::open(&path).is_err());
}

#[test]
fn custom_adm4_roundtrip_resolve_query_dissolve_and_i18n() {
    let dir = tempfile::tempdir().unwrap();
    let fgb_path = dir.path().join("adm4.fgb");

    let make_subdistrict = |sid: &str, code: &str, zh: &str, en: &str, x0: f64| {
        let geometry = MultiPolygon::new(vec![Polygon::new(
            Ring::new(vec![
                Point::new(x0, 22.5),
                Point::new(x0 + 0.05, 22.5),
                Point::new(x0 + 0.05, 22.55),
                Point::new(x0, 22.55),
                Point::new(x0, 22.5),
            ]),
            vec![],
        )]);
        FeatureRecord {
            id: 1,
            stable_id: sid.into(),
            source_id: format!("custom:{code}"),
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
            adm3: Some(
                AdminUnit::new("440305", LocalizedName::new("南山区", "Nanshan District"))
                    .with_identity("CN_440305", "gb2260"),
            ),
            adm4: Some(
                AdminUnit::new(code, LocalizedName::new(zh, en))
                    .with_identity(sid, "gb10114")
                    .with_local_type("Subdistrict"),
            ),
            adm5: None,
            bbox: geometry.bbox(),
            centroid: geometry.centroid(),
            geometry,
        }
    };

    let f1 = make_subdistrict(
        "CN_440305007",
        "440305007",
        "粤海街道",
        "Yuehai Subdistrict",
        113.90,
    );
    let f2 = make_subdistrict(
        "CN_440305001",
        "440305001",
        "南头街道",
        "Nantou Subdistrict",
        113.95,
    );
    let engine = InMemoryEngine::from_features(vec![f1, f2]).unwrap();
    write_dataset(&engine, &fgb_path).unwrap();

    // Load via mmap and attach an adm4 language pack
    let mut mmap_engine = TerraBoundEngine::open(&fgb_path, true).unwrap();
    let ja_pack = dir.path().join("ja.json");
    std::fs::write(
        &ja_pack,
        serde_json::to_vec(&serde_json::json!({
            "schema_version": 1,
            "identity_schema": 1,
            "lang": "ja",
            "adm0": {
                "COUNTRY_CN": {
                    "name": "中国",
                    "adm1": {
                        "CN_440000": {
                            "name": "広東省",
                            "adm2": {
                                "CN_440300": {
                                    "name": "深圳市",
                                    "adm3": {
                                        "CN_440305": {
                                            "name": "南山区",
                                            "adm4": {
                                                "CN_440305007": { "name": "粤海街道(JA)" },
                                                "CN_440305001": { "name": "南頭街道(JA)" }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    mmap_engine.load_language_pack("ja", &ja_pack).unwrap();

    let res = mmap_engine
        .resolve(
            113.92,
            22.52,
            &ResolveOptions {
                lang: Some("ja".into()),
                ..ResolveOptions::default()
            },
        )
        .unwrap();
    assert_eq!(res.match_type, MatchType::Exact);
    assert_eq!(res.resolved_level, Some(4));
    assert_eq!(res.stable_id.as_deref(), Some("CN_440305007"));
    assert_eq!(res.adm4.as_ref().unwrap().code, "440305007");
    assert_eq!(res.display_names["adm4"].name, "粤海街道(JA)");
    assert_eq!(
        res.hierarchy_codes,
        vec!["CN", "440000", "440300", "440305", "440305007"]
    );

    // Short name ("粤海" / "Yuehai") and combined hierarchy name ("南山区粤海街道") lookup
    for q in [
        BoundaryQuery::by_name("粤海"),
        BoundaryQuery::by_name("Yuehai"),
        BoundaryQuery::by_name("南山区粤海街道"),
        BoundaryQuery::default().with_adm4("440305007"),
    ] {
        let fc: serde_json::Value =
            serde_json::from_slice(&mmap_engine.boundary_geojson(Some(&q)).unwrap()).unwrap();
        let arr = fc["features"].as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["properties"]["stable_id"], "CN_440305007");
    }

    // Dissolving max_level=3 merges the two adjacent adm4 subdistricts into a single adm3 district
    let dissolved = simplify_features(
        engine.features(),
        &SimplifyOptions {
            tolerance: 0.0,
            max_level: Some(3),
        },
    )
    .unwrap();
    assert_eq!(dissolved.len(), 1);
    assert_eq!(dissolved[0].resolved_level(), 3);
    assert!(dissolved[0].adm4.is_none());
    assert_eq!(dissolved[0].adm3.as_ref().unwrap().code, "440305");
}

#[test]
fn strict_no_snap_in_cross_border_micro_seam_returns_disputed_area() {
    let dir = tempfile::tempdir().unwrap();
    let fgb_path = dir.path().join("seam.fgb");

    // Authoritative CN feature: lon 91.70..91.80, lat 27.50..27.60
    let cn_geom = MultiPolygon::new(vec![Polygon::new(
        Ring::new(vec![
            Point::new(91.70, 27.50),
            Point::new(91.80, 27.50),
            Point::new(91.80, 27.60),
            Point::new(91.70, 27.60),
            Point::new(91.70, 27.50),
        ]),
        vec![],
    )]);
    let cn_feat = FeatureRecord {
        id: 1,
        stable_id: "CN_540530".into(),
        source_id: "tianditu:540530".into(),
        adm0: AdminUnit::new("CN", LocalizedName::new("中国", "China"))
            .with_identity("COUNTRY_CN", "iso3166-1"),
        adm1: Some(
            AdminUnit::new("540000", LocalizedName::new("西藏自治区", "Tibet"))
                .with_identity("CN_540000", "gb2260"),
        ),
        adm2: Some(
            AdminUnit::new("540500", LocalizedName::new("山南市", "Lhoka"))
                .with_identity("CN_540500", "gb2260"),
        ),
        adm3: Some(
            AdminUnit::new("540530", LocalizedName::new("错那市", "Tsona City"))
                .with_identity("CN_540530", "gb2260"),
        ),
        adm4: None,
        adm5: None,
        bbox: cn_geom.bbox(),
        centroid: cn_geom.centroid(),
        geometry: cn_geom,
    };

    // Neighboring IN WOF feature separated by a ~500m micro-seam (lon 91.805..91.90)
    let in_geom = MultiPolygon::new(vec![Polygon::new(
        Ring::new(vec![
            Point::new(91.805, 27.50),
            Point::new(91.90, 27.50),
            Point::new(91.90, 27.60),
            Point::new(91.805, 27.60),
            Point::new(91.805, 27.50),
        ]),
        vec![],
    )]);
    let in_feat = FeatureRecord {
        id: 2,
        stable_id: "wof_890506121".into(),
        source_id: "wof:890506121".into(),
        adm0: AdminUnit::new("IN", LocalizedName::new("印度", "India"))
            .with_identity("COUNTRY_IN", "iso3166-1"),
        adm1: None,
        adm2: None,
        adm3: Some(
            AdminUnit::new("890506121", LocalizedName::new("西卡门县", "West Kameng"))
                .with_identity("wof_890506121", "wof"),
        ),
        adm4: None,
        adm5: None,
        bbox: in_geom.bbox(),
        centroid: in_geom.centroid(),
        geometry: in_geom,
    };

    let mem_engine = InMemoryEngine::from_features(vec![cn_feat, in_feat]).unwrap();
    write_dataset(&mem_engine, &fgb_path).unwrap();
    let mmap_engine = TerraBoundEngine::open(&fgb_path, true).unwrap();

    let strict_opts = ResolveOptions {
        allow_snap: false,
        ..ResolveOptions::default()
    };

    // Point (91.803, 27.55) lies inside the ~500m seam (closer to WOF IN at 91.805 than CN at 91.80,
    // yet authoritative Tianditu CN is preferred as the "xx" reference!)
    for res in [
        mem_engine.resolve(91.803, 27.55, &strict_opts).unwrap(),
        mmap_engine.resolve(91.803, 27.55, &strict_opts).unwrap(),
    ] {
        assert_eq!(res.match_type, MatchType::DisputedArea);
        assert!(res.stable_id.is_none());
        assert!(res.resolved_level.is_none());
        assert_eq!(res.adm0.code, "ZZ");
        assert_eq!(
            res.formatted_address,
            "中国西藏自治区山南市错那市附近，争议地区"
        );
        assert_eq!(
            res.formatted_address_en,
            "Near Tsona City, Lhoka, Tibet, China, Disputed Area"
        );
        assert!(res.snap_distance_meters.unwrap() > 0.0);
    }

    // Coastal / single-country nearby point (91.698, 27.55 — only CN within 2 km, >10 km from IN)
    // must still return normal NoMatch when allow_snap = false!
    let single_side = mmap_engine.resolve(91.65, 27.55, &strict_opts).unwrap();
    assert_eq!(single_side.match_type, MatchType::NoMatch);
    assert_eq!(single_side.formatted_address, "未匹配到行政区划");
}

#[test]
fn custom_adm5_roundtrip_resolve_query_dissolve_and_i18n() {
    let dir = tempfile::tempdir().unwrap();
    let geojson_path = dir.path().join("adm5.geojson");
    let fgb_path = dir.path().join("adm5.fgb");

    let make_village = |sid: &str, code: &str, zh: &str, en: &str, x0: f64| {
        let geometry = MultiPolygon::new(vec![Polygon::new(
            Ring::new(vec![
                Point::new(x0, 22.5),
                Point::new(x0 + 0.05, 22.5),
                Point::new(x0 + 0.05, 22.55),
                Point::new(x0, 22.55),
                Point::new(x0, 22.5),
            ]),
            vec![],
        )]);
        FeatureRecord {
            id: 1,
            stable_id: sid.into(),
            source_id: format!("cvb:{code}"),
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
            adm3: Some(
                AdminUnit::new("440305", LocalizedName::new("南山区", "Nanshan District"))
                    .with_identity("CN_440305", "gb2260"),
            ),
            adm4: Some(
                AdminUnit::new(
                    "440305007",
                    LocalizedName::new("粤海街道", "Yuehai Subdistrict"),
                )
                .with_identity("CN_440305007", "gb10114")
                .with_local_type("Subdistrict"),
            ),
            adm5: Some(
                AdminUnit::new(code, LocalizedName::new(zh, en))
                    .with_identity(sid, "gb10114")
                    .with_local_type("Community"),
            ),
            bbox: geometry.bbox(),
            centroid: geometry.centroid(),
            geometry,
        }
    };

    let f1 = make_village(
        "CN_440305007001",
        "440305007001",
        "海珠社区居委会",
        "Haizhu Community",
        113.90,
    );
    let f2 = make_village(
        "CN_440305007002",
        "440305007002",
        "蔚蓝海岸社区居委会",
        "Weilan Haian Community",
        113.95,
    );
    let mem = InMemoryEngine::from_features(vec![f1, f2]).unwrap();
    let gj_bytes = mem.boundary_geojson(None).unwrap();
    std::fs::write(&geojson_path, &gj_bytes).unwrap();

    // Streaming GeoJSON load roundtrip -> FGB write -> mmap open
    let streamed = InMemoryEngine::open(&geojson_path).unwrap();
    assert_eq!(streamed.feature_count(), 2);
    write_dataset(&streamed, &fgb_path).unwrap();

    let mut mmap_engine = TerraBoundEngine::open(&fgb_path, true).unwrap();
    let zh_pack = dir.path().join("zh.json");
    std::fs::write(
        &zh_pack,
        serde_json::to_vec(&serde_json::json!({
            "schema_version": 1,
            "identity_schema": 1,
            "lang": "zh",
            "adm0": {
                "COUNTRY_CN": {
                    "name": "中国",
                    "adm1": {
                        "CN_440000": {
                            "name": "广东省",
                            "adm2": {
                                "CN_440300": {
                                    "name": "深圳市",
                                    "adm3": {
                                        "CN_440305": {
                                            "name": "南山区",
                                            "adm4": {
                                                "CN_440305007": {
                                                    "name": "粤海街道",
                                                    "adm5": {
                                                        "CN_440305007001": { "name": "海珠社区居委会(ZH)" },
                                                        "CN_440305007002": { "name": "蔚蓝海岸社区居委会(ZH)" }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    mmap_engine.load_language_pack("zh", &zh_pack).unwrap();

    let res = mmap_engine
        .resolve(
            113.92,
            22.52,
            &ResolveOptions {
                lang: Some("zh".into()),
                ..ResolveOptions::default()
            },
        )
        .unwrap();
    assert_eq!(res.match_type, MatchType::Exact);
    assert_eq!(res.resolved_level, Some(5));
    assert_eq!(res.stable_id.as_deref(), Some("CN_440305007001"));
    assert_eq!(res.adm5.as_ref().unwrap().code, "440305007001");
    assert_eq!(res.display_names["adm5"].name, "海珠社区居委会(ZH)");
    assert_eq!(
        res.hierarchy_codes,
        vec![
            "CN",
            "440000",
            "440300",
            "440305",
            "440305007",
            "440305007001"
        ]
    );

    for q in [
        BoundaryQuery::by_name("海珠"),
        BoundaryQuery::by_name("粤海街道海珠社区居委会"),
        BoundaryQuery::default().with_adm5("440305007001"),
    ] {
        let fc: serde_json::Value =
            serde_json::from_slice(&mmap_engine.boundary_geojson(Some(&q)).unwrap()).unwrap();
        let arr = fc["features"].as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["properties"]["stable_id"], "CN_440305007001");
        assert_eq!(arr[0]["properties"]["level"], 5);
    }

    // Dissolving max_level=4 merges the two adjacent adm5 villages into a single adm4 township
    let dissolved = simplify_features(
        streamed.features(),
        &SimplifyOptions {
            tolerance: 0.0,
            max_level: Some(4),
        },
    )
    .unwrap();
    assert_eq!(dissolved.len(), 1);
    assert_eq!(dissolved[0].resolved_level(), 4);
    assert!(dissolved[0].adm5.is_none());
    assert_eq!(dissolved[0].adm4.as_ref().unwrap().code, "440305007");

    // Low-memory streaming FGB compilation produces an identical Schema 1 FGB without building an R-tree
    let low_mem_fgb = dir.path().join("adm5_lowmem.fgb");
    let compiled_count =
        terrabound_core::compile_fgb_low_memory(&geojson_path, &low_mem_fgb).unwrap();
    assert_eq!(compiled_count, 2);
    let low_mem_engine = TerraBoundEngine::open(&low_mem_fgb, true).unwrap();
    let res_low = low_mem_engine
        .resolve(113.92, 22.52, &ResolveOptions::default())
        .unwrap();
    assert_eq!(res_low.resolved_level, Some(5));
    assert_eq!(res_low.stable_id.as_deref(), Some("CN_440305007001"));
    assert_eq!(res_low.adm5.as_ref().unwrap().code, "440305007001");
}
