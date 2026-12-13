//! Generate request and response JSON Schemas and merge their definitions into
//! one `components/schemas` map.

use std::collections::{BTreeMap, BTreeSet};

use schemars::generate::SchemaSettings;
use schemars::{JsonSchema, SchemaGenerator};
use serde_json::{Map, Value, json};

/// Where every named schema lives in the document.
const REF_PREFIX: &str = "#/components/schemas/";

/// Suffix of a response-side schema that differs from the request-side schema
/// of the same type.
const OUTPUT_SUFFIX: &str = "Output";

/// Generate JSON Schemas for `OpenAPI` 3.1's 2020-12 dialect with schemars.
///
/// Serde can represent a type differently in each direction. For example, an
/// `Option` field without serialization attributes is optional on input but
/// present on output. Use [`Schemas::input`] for requests and
/// [`Schemas::output`] for responses.
#[derive(Debug)]
pub struct Schemas {
    input: SchemaGenerator,
    output: SchemaGenerator,
}

impl Schemas {
    pub(crate) fn new() -> Self {
        let settings = SchemaSettings::draft2020_12().with(|s| {
            s.definitions_path = "/components/schemas".into();
            s.meta_schema = None;
        });
        Self {
            input: settings.clone().for_deserialize().into_generator(),
            output: settings.for_serialize().into_generator(),
        }
    }

    /// Generate the schema of a type the server deserializes in a request.
    pub fn input<T: JsonSchema + ?Sized>(&mut self) -> Value {
        self.input.subschema_for::<T>().to_value()
    }

    /// Generate the schema of a type the server serializes in a response.
    pub fn output<T: JsonSchema + ?Sized>(&mut self) -> Value {
        self.output.subschema_for::<T>().to_value()
    }

    /// Follow a top-level `$ref` into the request-side definitions.
    pub(crate) fn resolve_input(&self, schema: Value) -> Value {
        match ref_name(&schema).and_then(|name| self.input.definitions().get(name)) {
            Some(definition) => definition.clone(),
            None => schema,
        }
    }

    /// Merge request and response definitions into one map.
    ///
    /// Apply the returned response-side renames to every response schema with
    /// [`rename_refs`].
    ///
    /// # Panics
    ///
    /// Panics if a differing response schema needs an `<Name>Output` name
    /// that already exists in either set of definitions.
    pub(crate) fn into_components(mut self) -> (Map<String, Value>, Renames) {
        merge_definitions(
            self.input.take_definitions(true),
            self.output.take_definitions(true),
        )
    }
}

/// Old name to new name, for response-side schemas.
pub(crate) type Renames = BTreeMap<String, String>;

/// The component name that a `{"$ref": "#/components/schemas/<name>"}` points to.
fn ref_name(schema: &Value) -> Option<&str> {
    schema.get("$ref")?.as_str()?.strip_prefix(REF_PREFIX)
}

/// Merge request and response definitions, renaming differing responses.
///
/// Identical definitions share one name. Differing responses use `<Name>Output`.
/// Renames can change referring schemas, so comparisons repeat until no new
/// names differ.
fn merge_definitions(
    mut input: Map<String, Value>,
    output: Map<String, Value>,
) -> (Map<String, Value>, Renames) {
    let mut renames = Renames::new();
    loop {
        let before = renames.len();
        for (name, schema) in &output {
            if renames.contains_key(name) {
                continue;
            }
            let mut candidate = schema.clone();
            rename_refs(&mut candidate, &renames);
            if input.get(name).is_some_and(|other| *other != candidate) {
                let new_name = format!("{name}{OUTPUT_SUFFIX}");
                assert!(
                    !input.contains_key(&new_name) && !output.contains_key(&new_name),
                    "`{name}` differs between request and response, but the name `{new_name}` \
                     is taken; rename one type with `#[schemars(rename = \"...\")]`"
                );
                renames.insert(name.clone(), new_name);
            }
        }
        if renames.len() == before {
            break;
        }
    }
    for (name, mut schema) in output {
        rename_refs(&mut schema, &renames);
        input.insert(renames.get(&name).cloned().unwrap_or(name), schema);
    }
    (input, renames)
}

/// Rewrite every `$ref` in `value` that points to a renamed schema.
pub(crate) fn rename_refs(value: &mut Value, renames: &Renames) {
    match value {
        Value::Object(map) => {
            if let Some(Value::String(reference)) = map.get_mut("$ref")
                && let Some(new_name) = reference
                    .strip_prefix(REF_PREFIX)
                    .and_then(|name| renames.get(name))
            {
                *reference = format!("{REF_PREFIX}{new_name}");
            }
            for child in map.values_mut() {
                rename_refs(child, renames);
            }
        }
        Value::Array(items) => {
            for child in items {
                rename_refs(child, renames);
            }
        }
        _ => {}
    }
}

/// Remove schemas that `document` cannot reach, directly or through another schema.
///
/// # Panics
///
/// Panics if a component `$ref` names a nonexistent schema.
pub(crate) fn remove_unreferenced(schemas: &mut Map<String, Value>, document: &Value) {
    let mut pending = Vec::new();
    collect_refs(document, &mut pending);
    let mut live = BTreeSet::new();
    while let Some(name) = pending.pop() {
        let schema = schemas
            .get(&name)
            .unwrap_or_else(|| panic!("`$ref` to the unknown schema `{name}`"));
        if live.insert(name) {
            collect_refs(schema, &mut pending);
        }
    }
    schemas.retain(|name, _| live.contains(name));
}

fn collect_refs(value: &Value, found: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            found.extend(ref_name(value).map(str::to_owned));
            for child in map.values() {
                collect_refs(child, found);
            }
        }
        Value::Array(items) => {
            for child in items {
                collect_refs(child, found);
            }
        }
        _ => {}
    }
}

/// Remove `null` from a schema, as a top-level type and as an `anyOf` alternative.
///
/// Path and query parameters can be absent but cannot be `null`.
/// For these parameters, `Option<T>` means "not required".
pub(crate) fn remove_null(schema: &mut Value) {
    let Some(object) = schema.as_object_mut() else {
        return;
    };
    if let Some(Value::Array(types)) = object.get_mut("type") {
        types.retain(|name| name != "null");
        if types.len() == 1 {
            let only = types.remove(0);
            object.insert("type".to_owned(), only);
        }
    }
    if let Some(Value::Array(options)) = object.get_mut("anyOf") {
        options.retain(|option| *option != json!({ "type": "null" }));
        if options.len() == 1
            && let Value::Object(only) = options.remove(0)
        {
            object.remove("anyOf");
            object.extend(only);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(value: Value) -> Map<String, Value> {
        match value {
            Value::Object(map) => map,
            other => panic!("not an object: {other}"),
        }
    }

    #[test]
    fn equal_definitions_are_stored_once() {
        let defs = object(json!({ "A": { "type": "string" } }));
        let (merged, renames) = merge_definitions(defs.clone(), defs.clone());
        assert_eq!(merged, defs);
        assert!(renames.is_empty());
    }

    #[test]
    fn a_rename_spreads_to_the_schemas_that_refer_to_it() {
        let input = object(json!({
            "Inner": { "required": [] },
            "Outer": { "$ref": "#/components/schemas/Inner" },
        }));
        let output = object(json!({
            "Inner": { "required": ["x"] },
            "Outer": { "$ref": "#/components/schemas/Inner" },
        }));
        let (merged, renames) = merge_definitions(input, output);
        assert_eq!(renames.len(), 2, "{renames:?}");
        assert_eq!(
            merged["OuterOutput"],
            json!({ "$ref": "#/components/schemas/InnerOutput" })
        );
        assert_eq!(
            merged["Outer"],
            json!({ "$ref": "#/components/schemas/Inner" })
        );
    }

    #[test]
    #[should_panic(expected = "is taken")]
    fn a_rename_onto_an_existing_name_panics() {
        let input = object(json!({ "A": { "required": [] }, "AOutput": {} }));
        let output = object(json!({ "A": { "required": ["x"] } }));
        merge_definitions(input, output);
    }

    #[test]
    fn unreferenced_schemas_are_removed() {
        let mut schemas = object(json!({
            "Used": { "$ref": "#/components/schemas/Nested" },
            "Nested": {},
            "Unused": {},
        }));
        remove_unreferenced(
            &mut schemas,
            &json!({ "x": [{ "$ref": "#/components/schemas/Used" }] }),
        );
        assert_eq!(schemas.keys().collect::<Vec<_>>(), ["Nested", "Used"]);
    }

    #[test]
    #[should_panic(expected = "unknown schema `Missing`")]
    fn a_dangling_ref_panics() {
        remove_unreferenced(
            &mut Map::new(),
            &json!({ "$ref": "#/components/schemas/Missing" }),
        );
    }

    #[test]
    fn null_is_removed_from_type_lists_and_any_of() {
        let mut list = json!({ "type": ["integer", "null"], "format": "uint32" });
        remove_null(&mut list);
        assert_eq!(list, json!({ "type": "integer", "format": "uint32" }));

        let mut any_of = json!({ "anyOf": [{ "$ref": "#/x" }, { "type": "null" }] });
        remove_null(&mut any_of);
        assert_eq!(any_of, json!({ "$ref": "#/x" }));
    }
}
