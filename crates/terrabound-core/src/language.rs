//! Shared dictionary loading, provenance-aware fallback, and transactional directory updates.
use crate::engine::{normalize_locale, IDENTITY_SCHEMA, SCHEMA_VERSION};
use crate::model::DisplayName;
use crate::TerraBoundError;
use std::collections::HashMap;
use std::path::Path;
pub(crate) type LanguagePacks = HashMap<String, HashMap<String, DisplayName>>;

fn insert_dictionary_entry(
    map: &mut HashMap<String, DisplayName>,
    fallback_langs: Option<&serde_json::Map<String, serde_json::Value>>,
    default_locale: &str,
    key: &str,
    name: &str,
) -> Result<(), TerraBoundError> {
    if key.len() > 512 || name.trim().is_empty() || name.len() > 4096 {
        return Err(TerraBoundError::DataFormat(
            "Invalid or oversized dictionary entry".into(),
        ));
    }
    let language = fallback_langs
        .and_then(|langs| langs.get(key))
        .and_then(|v| v.as_str())
        .unwrap_or(default_locale)
        .to_string();
    map.insert(
        key.to_string(),
        DisplayName {
            name: name.to_string(),
            language,
        },
    );
    Ok(())
}

const CHILD_KEYS: [&str; 5] = ["adm1", "adm2", "adm3", "adm4", "adm5"];

fn collect_children(
    map: &mut HashMap<String, DisplayName>,
    fallback_langs: Option<&serde_json::Map<String, serde_json::Value>>,
    default_locale: &str,
    node: &serde_json::Value,
    start_depth: usize,
) -> Result<(), TerraBoundError> {
    for (offset, key) in CHILD_KEYS[start_depth..].iter().enumerate() {
        if let Some(children) = node.get(*key).and_then(|v| v.as_object()) {
            for (child_id, child_obj) in children {
                let name = child_obj["name"].as_str().ok_or_else(|| {
                    TerraBoundError::DataFormat(format!("{key} dictionary node missing name"))
                })?;
                insert_dictionary_entry(map, fallback_langs, default_locale, child_id, name)?;
                collect_children(
                    map,
                    fallback_langs,
                    default_locale,
                    child_obj,
                    start_depth + offset + 1,
                )?;
            }
        }
    }
    Ok(())
}

fn parse_language_pack<P: AsRef<Path>>(
    lang: &str,
    path: P,
) -> Result<(String, HashMap<String, DisplayName>), TerraBoundError> {
    let root: serde_json::Value = serde_json::from_slice(&std::fs::read(path)?)?;
    let locale = normalize_locale(lang);
    if root["schema_version"] != SCHEMA_VERSION
        || root["identity_schema"] != IDENTITY_SCHEMA
        || root["lang"].as_str().map(normalize_locale).as_deref() != Some(&locale)
    {
        return Err(TerraBoundError::DataFormat(
            "Incompatible language pack schema or locale".into(),
        ));
    }
    let adm0_map = root["adm0"].as_object().ok_or_else(|| {
        TerraBoundError::DataFormat("Language pack missing adm0 hierarchy".into())
    })?;
    let fallback_langs = root.get("fallback_langs").and_then(|v| v.as_object());
    let mut map = HashMap::new();
    for (adm0_id, adm0_obj) in adm0_map {
        let name = adm0_obj["name"].as_str().ok_or_else(|| {
            TerraBoundError::DataFormat("adm0 dictionary node missing name".into())
        })?;
        insert_dictionary_entry(&mut map, fallback_langs, &locale, adm0_id, name)?;
        collect_children(&mut map, fallback_langs, &locale, adm0_obj, 0)?;
    }
    if map.is_empty() {
        return Err(TerraBoundError::DataFormat("Empty language pack".into()));
    }
    Ok((locale, map))
}

pub(crate) fn load_language_pack<P: AsRef<Path>>(
    packs: &mut LanguagePacks,
    lang: &str,
    path: P,
) -> Result<usize, TerraBoundError> {
    let (locale, map) = parse_language_pack(lang, path)?;
    let count = map.len();
    packs.insert(locale, map);
    Ok(count)
}

#[allow(dead_code)]
pub(crate) fn merge_language_pack<P: AsRef<Path>>(
    packs: &mut LanguagePacks,
    lang: &str,
    path: P,
) -> Result<usize, TerraBoundError> {
    let (locale, map) = parse_language_pack(lang, path)?;
    let count = map.len();
    packs.entry(locale).or_default().extend(map);
    Ok(count)
}

fn parse_verified_i18n_dir<P: AsRef<Path>>(
    dir: P,
) -> Result<(LanguagePacks, usize), TerraBoundError> {
    use sha2::{Digest, Sha256};
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.as_ref().join("manifest.json"))?)?;
    if manifest["schema_version"] != SCHEMA_VERSION
        || manifest["identity_schema"] != IDENTITY_SCHEMA
    {
        return Err(TerraBoundError::DataFormat(
            "Incompatible dictionary manifest".into(),
        ));
    }
    let languages = manifest["languages"]
        .as_object()
        .ok_or_else(|| TerraBoundError::DataFormat("Missing languages manifest".into()))?;
    let mut staged = LanguagePacks::new();
    let mut total = 0;
    for (locale, entry) in languages {
        let file = entry["file"].as_str().unwrap_or("");
        if file.is_empty()
            || Path::new(file).components().count() != 1
            || !matches!(
                Path::new(file).components().next(),
                Some(std::path::Component::Normal(_))
            )
        {
            return Err(TerraBoundError::DataFormat(
                "Dictionary filename must be local".into(),
            ));
        }
        let full = dir.as_ref().join(file).canonicalize()?;
        if !full.starts_with(dir.as_ref().canonicalize()?) {
            return Err(TerraBoundError::DataFormat(
                "Dictionary escapes its directory".into(),
            ));
        }
        let bytes = std::fs::read(&full)?;
        let digest = format!("{:x}", Sha256::digest(&bytes));
        if entry["sha256"].as_str() != Some(&digest)
            || entry["size_bytes"].as_u64() != Some(bytes.len() as u64)
        {
            return Err(TerraBoundError::DataFormat(format!(
                "Dictionary digest/size mismatch: {file}"
            )));
        }
        let count = load_language_pack(&mut staged, locale, full)?;
        total += count;
    }
    Ok((staged, total))
}

pub(crate) fn load_i18n_dir<P: AsRef<Path>>(
    packs: &mut LanguagePacks,
    dir: P,
) -> Result<usize, TerraBoundError> {
    let (staged, total) = parse_verified_i18n_dir(dir)?;
    *packs = staged;
    Ok(total)
}

pub(crate) fn merge_i18n_dir<P: AsRef<Path>>(
    packs: &mut LanguagePacks,
    dir: P,
) -> Result<usize, TerraBoundError> {
    let (staged, total) = parse_verified_i18n_dir(dir)?;
    for (locale, entries) in staged {
        packs.entry(locale).or_default().extend(entries);
    }
    Ok(total)
}
pub(crate) fn loaded_languages(packs: &LanguagePacks) -> Vec<String> {
    let mut languages: Vec<_> = packs.keys().cloned().collect();
    languages.sort();
    languages
}

pub(crate) fn dictionary<'a>(
    packs: &'a LanguagePacks,
    locale: Option<&str>,
) -> Option<&'a HashMap<String, DisplayName>> {
    let locale = locale?;
    packs
        .get(locale)
        .or_else(|| locale.split_once('-').and_then(|(base, _)| packs.get(base)))
}
