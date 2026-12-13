//! Implement [`ApiInput`] for axum's extractors.
//!
//! Each impl identifies its extractor's rejection. `rejection.rs` documents
//! the responses for those rejections.

use std::convert::Infallible;

use axum::body::Bytes;
use axum::extract::rejection::{
    BytesRejection, ExtensionRejection, FormRejection, JsonRejection, PathRejection,
    QueryRejection, StringRejection,
};
use axum::extract::{Extension, Form, Json, Path, Query, State};
use axum::http::{HeaderMap, Method, Uri};
use schemars::JsonSchema;
use serde_json::{Value, json};

use crate::domain::operation::{ApiInput, Operation, ParameterIn};
use crate::domain::schema::Schemas;

impl<T: JsonSchema> ApiInput for Json<T> {
    type Rejection = JsonRejection;

    fn document_input(schemas: &mut Schemas, operation: &mut Operation) {
        let schema = schemas.input::<T>();
        operation.body("application/json", schema);
    }
}

impl<T: JsonSchema> ApiInput for Query<T> {
    type Rejection = QueryRejection;

    fn document_input(schemas: &mut Schemas, operation: &mut Operation) {
        let schema = schemas.input::<T>();
        operation.parameters_from_object(schemas, ParameterIn::Query, schema);
    }
}

/// Document route parameters read by `Path`.
///
/// `Path<Struct>` reads parameters by name. `Path<(A, B)>` and `Path<A>` read
/// them by position. `Path<HashMap<String, V>>`, `Path<Vec<V>>`, `Path<[V; N]>`
/// and `Path<Vec<(String, V)>>` read every parameter as a `V`.
///
/// A struct can omit route parameters, which axum ignores. Each required field
/// must match a route parameter, or axum returns a 400.
///
/// Spec generation panics when it detects a mismatch between the schema and
/// route parameters. Each parameter must be a single value, such as a string,
/// number or enum of names, rather than a list, map, struct or tuple.
impl<T: JsonSchema> ApiInput for Path<T> {
    type Rejection = PathRejection;

    fn document_input(schemas: &mut Schemas, operation: &mut Operation) {
        let schema = schemas.input::<T>();
        let schema = schemas.resolve_input(schema);
        if schema.get("properties").is_some() {
            document_by_name(schemas, operation, &schema);
            return;
        }
        let names = operation.path_parameters().len();
        let items = if let Some(items) = schema.get("prefixItems").and_then(Value::as_array) {
            Some(items.clone())
        } else {
            match item_of_every_parameter(&schema, names) {
                Every::Item(item) => Some(vec![item; names]),
                Every::Mismatch => None,
                Every::NotACollection => Some(vec![schema.clone()]),
            }
        };
        let items = items.filter(|items| {
            items.len() == names && !items.iter().any(|item| is_composite(schemas, item))
        });
        let Some(items) = items else {
            mismatch(operation);
        };
        let names: Vec<String> = operation
            .path_parameters()
            .into_iter()
            .map(str::to_owned)
            .collect();
        for (name, item) in names.iter().zip(items) {
            operation.parameter(ParameterIn::Path, name, item, true);
        }
    }
}

/// Document struct fields that match route parameters.
///
/// Fields without a matching parameter are never filled or documented.
fn document_by_name(schemas: &Schemas, operation: &mut Operation, schema: &Value) {
    let names: Vec<String> = operation
        .path_parameters()
        .into_iter()
        .map(str::to_owned)
        .collect();
    let is_route = |name: &str| names.iter().any(|route| route == name);
    let required_off_route = schema["required"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .any(|name| !is_route(name));
    let fields: Vec<(&String, &Value)> = schema["properties"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(name, _)| is_route(name))
        .collect();
    if required_off_route || fields.iter().any(|(_, field)| is_composite(schemas, field)) {
        mismatch(operation);
    }
    for (name, field) in fields {
        operation.parameter(ParameterIn::Path, name, field.clone(), true);
    }
}

fn mismatch(operation: &Operation) -> ! {
    panic!(
        "{}: the `Path` extractor does not match the route parameters",
        operation.path()
    );
}

/// Describe the result of [`item_of_every_parameter`].
enum Every {
    /// The schema is a map or a list, and this is the schema of one parameter.
    Item(Value),
    /// The schema is a map or a list that cannot read the route parameters.
    Mismatch,
    /// The schema is one value, for a route with one parameter.
    NotACollection,
}

/// Find the schema for each route parameter in a map or list.
///
/// Use map values, list items, or the second item of `(name, value)` pairs.
/// A fixed-length list such as `[V; 2]` must have `count` items.
/// Axum accepts only pairs as list tuple items and no tuples as map values.
/// On a route without parameters, a map or list is empty and documents nothing.
fn item_of_every_parameter(schema: &Value, count: usize) -> Every {
    let limit = |key: &str| schema.get(key).and_then(Value::as_u64);
    let count = count as u64;
    let fits = limit("minItems").is_none_or(|min| min <= count)
        && limit("maxItems").is_none_or(|max| count <= max);
    let item = match (schema.get("additionalProperties"), schema.get("items")) {
        (Some(Value::Bool(true)), _) => json!({}),
        (Some(values @ Value::Object(_)), _) => values.clone(),
        (_, Some(item)) => match item.get("prefixItems").and_then(Value::as_array) {
            Some(pair) if pair.len() == 2 => pair[1].clone(),
            Some(_) => return Every::Mismatch,
            None => item.clone(),
        },
        _ => return Every::NotACollection,
    };
    if fits {
        Every::Item(item)
    } else {
        Every::Mismatch
    }
}

/// Detect schemas that can describe composite path parameter values.
///
/// Lists, tuples, maps, structs and choices containing them are composite.
/// Unknown schemas, such as one that accepts anything, are not composite.
fn is_composite(schemas: &Schemas, schema: &Value) -> bool {
    composite_outside(schemas, schema, &mut Vec::new())
}

/// Check a schema for composite values while tracking references in `inside`.
///
/// A repeated reference is not checked again because its first visit covers it.
fn composite_outside(schemas: &Schemas, schema: &Value, inside: &mut Vec<String>) -> bool {
    let reference = schema.get("$ref").and_then(Value::as_str);
    if let Some(reference) = reference {
        if inside.iter().any(|name| name == reference) {
            return false;
        }
        inside.push(reference.to_owned());
    }
    let resolved = schemas.resolve_input(schema.clone());
    let is_type = |name: &Value| matches!(name.as_str(), Some("array" | "object"));
    let by_type = match resolved.get("type") {
        Some(Value::Array(types)) => types.iter().any(is_type),
        Some(one) => is_type(one),
        None => false,
    };
    let by_keyword = ["properties", "additionalProperties", "items", "prefixItems"]
        .iter()
        .any(|keyword| resolved.get(keyword).is_some());
    let composite = by_type
        || by_keyword
        || ["anyOf", "oneOf", "allOf"]
            .iter()
            .filter_map(|keyword| resolved.get(keyword)?.as_array())
            .flatten()
            .any(|choice| composite_outside(schemas, choice, inside));
    if reference.is_some() {
        inside.pop();
    }
    composite
}

impl ApiInput for String {
    type Rejection = StringRejection;

    fn document_input(_: &mut Schemas, operation: &mut Operation) {
        operation.body("text/plain", json!({ "type": "string" }));
    }
}

impl ApiInput for Bytes {
    type Rejection = BytesRejection;

    fn document_input(_: &mut Schemas, operation: &mut Operation) {
        operation.body("application/octet-stream", json!({}));
    }
}

// These extractors add no parameters or body to the specification and cannot fail.
impl<T> ApiInput for State<T> {
    type Rejection = Infallible;
}
impl ApiInput for Method {
    type Rejection = Infallible;
}
impl ApiInput for Uri {
    type Rejection = Infallible;
}

/// Document an extension that the client does not send.
///
/// Axum returns a 500 when no layer has set the extension.
impl<T> ApiInput for Extension<T> {
    type Rejection = ExtensionRejection;
}

/// Document untyped access to headers.
///
/// To document a header, write an extractor and implement [`ApiInput`] with
/// [`ParameterIn::Header`].
impl ApiInput for HeaderMap {
    type Rejection = Infallible;
}

/// Spec generation panics for `Form<T>`, although the handler compiles.
impl<T: JsonSchema> ApiInput for Form<T> {
    type Rejection = FormRejection;

    fn document_input(_: &mut Schemas, _: &mut Operation) {
        todo!(
            "`Form<T>`: a GET form is query parameters and any other form is an \
             `application/x-www-form-urlencoded` body, so the method must reach this point"
        )
    }
}
