//! [`ApiInput`] for axum's extractors.
//!
//! Each impl documents what the extractor reads, and names the rejection
//! that axum returns when the extractor fails. The responses of each
//! rejection are in `rejection.rs`.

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

/// `Path<Struct>` reads the route parameters by name. `Path<(A, B)>` and
/// `Path<A>` read them by position. `Path<HashMap<String, V>>`, `Path<Vec<V>>`,
/// `Path<[V; N]>` and `Path<Vec<(String, V)>>` read every route parameter as
/// a `V`.
///
/// A struct may leave out route parameters: axum reads its fields by name
/// and ignores the rest. Each of its required fields must be a route
/// parameter, or axum answers every request with a 400.
///
/// It panics when the type cannot read the parameters of the route, because
/// axum answers every such request with an error. One parameter is one
/// segment of the request path, so its type must be one value, such as a
/// string, a number or an enum of names: not a list, a map, a struct or a
/// tuple.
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

/// Documents the fields of a `Path<Struct>` that are route parameters. A
/// field that is not one is never filled, so it is not documented.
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

/// What [`item_of_every_parameter`] finds.
enum Every {
    /// The schema is a map or a list, and this is the schema of one parameter.
    Item(Value),
    /// The schema is a map or a list that cannot read the route parameters.
    Mismatch,
    /// The schema is one value, for a route with one parameter.
    NotACollection,
}

/// The schema of one route parameter, when `schema` is a map or a list that
/// takes each of the `count` route parameters: the values of a map, the items
/// of a list, or the second half of the items of a list of `(name, value)`
/// pairs.
///
/// A list with a fixed length, such as `[V; 2]`, must have `count` items. An
/// item of a list that is a tuple must be a pair: axum reads no other tuple
/// there, and no tuple as the value of a map. On a route without parameters
/// a map or a list is empty, and documents nothing.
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

/// Whether a value of this schema is surely more than one segment of a path
/// can hold: a list, a tuple, a map or a struct, or a choice with one of them.
///
/// It names only what is surely wrong. A schema that it does not know, such
/// as one that accepts anything, is not composite.
fn is_composite(schemas: &Schemas, schema: &Value) -> bool {
    composite_outside(schemas, schema, &mut Vec::new())
}

/// [`is_composite`], for a schema inside the named schemas of `inside`. A type
/// can hold itself, so a name that is met again says nothing new: the first
/// visit gives the answer.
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

// These read nothing that the client must know about, and cannot fail.
impl<T> ApiInput for State<T> {
    type Rejection = Infallible;
}
impl ApiInput for Method {
    type Rejection = Infallible;
}
impl ApiInput for Uri {
    type Rejection = Infallible;
}

/// The client sends nothing for an extension. Axum rejects with a 500 when no
/// layer has set it.
impl<T> ApiInput for Extension<T> {
    type Rejection = ExtensionRejection;
}

/// Untyped access to the headers. To document a header, write an extractor
/// for it and implement [`ApiInput`] with [`ParameterIn::Header`].
impl ApiInput for HeaderMap {
    type Rejection = Infallible;
}

/// Not implemented yet. The handler compiles, and the spec generation stops here.
impl<T: JsonSchema> ApiInput for Form<T> {
    type Rejection = FormRejection;

    fn document_input(_: &mut Schemas, _: &mut Operation) {
        todo!(
            "`Form<T>`: a GET form is query parameters and any other form is an \
             `application/x-www-form-urlencoded` body, so the method must reach this point"
        )
    }
}
