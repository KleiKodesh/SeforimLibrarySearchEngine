//! The tests of `seforim_engine::index::schema`, over the public API.

use seforim_engine::index::schema::*;
use seforim_engine::*;

fn spec(json: &str) -> Result<SchemaSpec> {
    SchemaSpec::from_json(json)
}

#[test]
fn a_spec_round_trips_and_builds() {
    let s = spec(
        r#"{"fields":[
            {"name":"id","type":"u64","indexed":true,"fast":true},
            {"name":"ord","type":"u64","fast":true},
            {"name":"body","type":"text","indexed":true,"positions":true,"tokenizer":"default"},
            {"name":"where","type":"facet"},
            {"name":"blob","type":"bytes","stored":true}],
           "roles":{"key":"id","sort":"ord","text":"body"}}"#,
    )
    .unwrap();
    assert_eq!(SchemaSpec::from_json(&s.to_json()).unwrap(), s);
    let (schema, settings) = s.build().unwrap();
    assert_eq!(settings.sort_by_field.unwrap().field, "ord");
    let resolved = ResolvedSchema::new(s, &schema).unwrap();
    assert_eq!(resolved.role(Role::Text), Some(schema.get_field("body").unwrap()));
    assert_eq!(resolved.role(Role::Group), None);
    assert!(resolved.field("nope").is_err());
}

#[test]
fn bad_specs_are_refused() {
    for json in [
        r#"{"fields":[]}"#,
        r#"{"fields":[{"name":"a","type":"u64","fast":true},{"name":"a","type":"u64","fast":true}]}"#,
        r#"{"fields":[{"name":"a","type":"u64"}]}"#,
        r#"{"fields":[{"name":"a","type":"u64","fast":true,"positions":true}]}"#,
        r#"{"fields":[{"name":"a","type":"text","positions":true,"stored":true}]}"#,
        r#"{"fields":[{"name":"a","type":"u64","fast":true}],"roles":{"key":"a"}}"#,
        r#"{"fields":[{"name":"a","type":"u64","fast":true}],"roles":{"sort":"b"}}"#,
        r#"{"fields":[{"name":"a","type":"text","indexed":true}],"roles":{"group":"a"}}"#,
    ] {
        assert!(spec(json).is_err(), "{json}");
    }
}

/// The spec is written through a temp file and a rename: saving over an
/// existing spec leaves the new one and no temp file.
#[test]
fn save_replaces_the_spec_atomically() {
    let dir = tempfile::tempdir().unwrap();
    let a = sample_line_spec(true, false);
    let b = sample_line_spec(false, false);
    a.save(dir.path()).unwrap();
    assert_eq!(SchemaSpec::load(dir.path()).unwrap().as_ref(), Some(&a));
    b.save(dir.path()).unwrap();
    assert_eq!(SchemaSpec::load(dir.path()).unwrap().as_ref(), Some(&b));
    let names: Vec<String> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(names.len(), 1, "{names:?}");
}
