//! Differential oracle: `beacon_core::validate_schema` under `Dialect::Draft2020_12`
//! against `boon` (an independent Rust implementation of JSON Schema 2020-12).
//!
//! The same 30 schemas as `tests/test_schema_oracle.py` are taken from the vendored
//! JSON-Schema-Test-Suite. For each suite instance of those groups, and for every other
//! instance in the same suite file (cross-product, so each schema also sees values written for
//! other keywords), the two verdicts must agree and must match the suite's expected result where
//! one exists. `format` is an annotation on both sides.

// A test file: its helper functions panic on bad fixtures (clippy's llow-*-in-tests only covers #[test] fns).
#![allow(clippy::expect_used, clippy::panic)]

use beacon_core::json::parse_document;
use beacon_core::validate_schema::{CompiledSchema, Dialect, Options};
use serde_json::Value as Json;

/// (file, group description). Keep in step with `tests/test_schema_oracle.py`.
const SCHEMAS: [(&str, &str); 30] = [
    ("additionalProperties.json", "additionalProperties being false does not allow other properties"),
    ("additionalProperties.json", "additionalProperties with schema"),
    ("allOf.json", "allOf with base schema"),
    ("allOf.json", "allOf combined with anyOf, oneOf"),
    ("anyOf.json", "anyOf complex types"),
    ("const.json", "const with object"),
    ("const.json", "const with 0 does not match other zero-like types"),
    ("contains.json", "contains keyword validation"),
    ("contains.json", "items + contains"),
    ("dependentRequired.json", "multiple dependents required"),
    ("dependentSchemas.json", "single dependency"),
    ("enum.json", "heterogeneous enum validation"),
    ("enum.json", "enums in properties"),
    ("if-then-else.json", "validate against correct branch, then vs else"),
    ("items.json", "items and subitems"),
    ("items.json", "prefixItems with no additional items allowed"),
    ("maxLength.json", "maxLength validation"),
    ("minimum.json", "minimum validation with signed integer"),
    ("multipleOf.json", "by number"),
    ("not.json", "not more complex schema"),
    ("oneOf.json", "oneOf complex types"),
    ("pattern.json", "pattern validation"),
    ("patternProperties.json", "multiple simultaneous patternProperties are validated"),
    ("properties.json", "properties, patternProperties, additionalProperties interaction"),
    ("propertyNames.json", "propertyNames validation with pattern"),
    ("ref.json", "nested refs"),
    ("required.json", "required validation"),
    ("type.json", "multiple types can be specified in an array"),
    ("uniqueItems.json", "uniqueItems validation"),
    ("unevaluatedProperties.json", "unevaluatedProperties with nested properties"),
];

fn suite_file(name: &str) -> Vec<Json> {
    let path =
        format!("{}/../../tests/vendor/JSON-Schema-Test-Suite/tests/draft2020-12/{name}", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    match serde_json::from_str(&text).unwrap_or_else(|e| panic!("{path}: {e}")) {
        Json::Array(groups) => groups,
        other => panic!("{path}: expected an array of groups, got {other}"),
    }
}

fn beacon_valid(schema: &CompiledSchema, instance: &Json) -> bool {
    let value = parse_document(&instance.to_string()).expect("instance parses");
    schema.validate(&value).expect("validation runs").is_empty()
}

#[test]
fn beacon_agrees_with_boon_on_the_suite_instances() {
    let mut compared = 0;
    for (file, description) in SCHEMAS {
        let groups = suite_file(file);
        let matching: Vec<&Json> = groups.iter().filter(|g| g["description"] == description).collect();
        assert_eq!(matching.len(), 1, "{file}: {description:?} matched {} groups", matching.len());
        let schema_json = &matching[0]["schema"];

        let mut boon_schemas = boon::Schemas::new();
        let mut compiler = boon::Compiler::new();
        compiler.add_resource("schema.json", schema_json.clone()).expect("boon accepts the schema");
        let index = compiler.compile("schema.json", &mut boon_schemas).expect("boon compiles the schema");

        let options = Options { dialect: Dialect::Draft2020_12, assert_formats: false };
        let beacon_schema =
            CompiledSchema::with_options(parse_document(&schema_json.to_string()).expect("schema parses"), options)
                .expect("beacon compiles the schema");

        // Own tests first (they carry the expected verdict), then every other group's instances in the file.
        let own = matching[0]["tests"].as_array().expect("tests array");
        let others = groups
            .iter()
            .filter(|g| g["description"] != description)
            .flat_map(|g| g["tests"].as_array().cloned().unwrap_or_default());
        for (n, test) in own.iter().cloned().chain(others).enumerate() {
            let instance = &test["data"];
            let boon_says = boon_schemas.validate(instance, index).is_ok();
            let beacon_says = beacon_valid(&beacon_schema, instance);
            let label = format!("{file}::{description}: instance {instance}");
            assert_eq!(beacon_says, boon_says, "beacon and boon disagree on {label}");
            if n < own.len() {
                assert_eq!(beacon_says, test["valid"].as_bool().expect("valid flag"), "suite expectation: {label}");
            }
            compared += 1;
        }
    }
    assert!(compared > 500, "only {compared} verdicts compared");
}
