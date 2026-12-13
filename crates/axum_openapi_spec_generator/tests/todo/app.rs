//! Define an in-memory todo API whose routes and `OpenAPI` document share the
//! `ApiRouter` in [`app`].

use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use axum::error_handling::HandleErrorLayer;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::NoContent;
use axum::{Json, Router};
use axum_openapi_spec_generator::{ApiRouter, Problem, ProblemJson, Status, get, patch};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tower::{BoxError, ServiceBuilder};
use tower_http::trace::TraceLayer;
use uuid::Uuid;

type Db = Arc<RwLock<HashMap<Uuid, Todo>>>;

/// A task. The list route returns an array of them, the create and update
/// routes return one, and no route takes one as its request body.
#[derive(Debug, Serialize, Clone, JsonSchema)]
struct Todo {
    id: Uuid,
    text: String,
    completed: bool,
    /// Always present in a response, and `null` when the todo has no note.
    note: Option<String>,
}

/// The query parameters of the todo list.
#[derive(Debug, Deserialize, Default, JsonSchema)]
struct Pagination {
    /// How many todos to skip.
    offset: Option<usize>,
    /// The largest number of todos to return.
    limit: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct CreateTodo {
    text: String,
    note: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct UpdateTodo {
    text: Option<String>,
    completed: Option<bool>,
}

/// What a handler can fail with.
#[derive(Debug)]
enum TodoError {
    NotFound(Uuid),
}

/// Convert each error to a declared status.
///
/// If the conversion uses a status outside the handler's `Problem` type,
/// the build fails.
impl<const A: u16, const B: u16, const C: u16, const D: u16> From<TodoError>
    for Problem<A, B, C, D>
{
    fn from(error: TodoError) -> Self {
        match error {
            TodoError::NotFound(id) => Self::with::<404>(format!("no todo has the id {id}")),
        }
    }
}

async fn todos_index(pagination: Query<Pagination>, State(db): State<Db>) -> Json<Vec<Todo>> {
    let todos = db.read().unwrap();
    let todos = todos
        .values()
        .skip(pagination.offset.unwrap_or(0))
        .take(pagination.limit.unwrap_or(usize::MAX))
        .cloned()
        .collect();
    Json(todos)
}

async fn todos_create(
    State(db): State<Db>,
    ProblemJson(input): ProblemJson<CreateTodo>,
) -> Status<201, Json<Todo>> {
    let todo = Todo {
        id: Uuid::new_v4(),
        text: input.text,
        completed: false,
        note: input.note,
    };
    db.write().unwrap().insert(todo.id, todo.clone());
    Status(Json(todo))
}

async fn todos_update(
    Path(id): Path<Uuid>,
    State(db): State<Db>,
    ProblemJson(input): ProblemJson<UpdateTodo>,
) -> Result<Json<Todo>, Problem<404>> {
    let mut todos = db.write().unwrap();
    let todo = todos.get_mut(&id).ok_or(TodoError::NotFound(id))?;
    if let Some(text) = input.text {
        todo.text = text;
    }
    if let Some(completed) = input.completed {
        todo.completed = completed;
    }
    Ok(Json(todo.clone()))
}

async fn todos_delete(
    Path(id): Path<Uuid>,
    State(db): State<Db>,
) -> Result<NoContent, Problem<404>> {
    match db.write().unwrap().remove(&id) {
        Some(_) => Ok(NoContent),
        None => Err(TodoError::NotFound(id).into()),
    }
}

/// Build the todo router with a fresh in-memory store and its `OpenAPI` document.
///
/// `servers` lists API base URLs in preference order. If empty, the document
/// omits `servers`, and clients resolve paths against the document URL.
///
/// The router serves the document at `/openapi.json`. The document excludes
/// that route and the timeout layer's 408 and 500 responses because they are
/// outside the handler types.
pub(crate) fn app(servers: &[String]) -> (Router, Value) {
    let (router, spec) = ApiRouter::new()
        .route(
            "/todos",
            get(todos_index)
                .summary("List the todos")
                .tag("todos")
                .post(todos_create)
                .summary("Create a todo")
                .tag("todos"),
        )
        .route(
            "/todos/{id}",
            patch(todos_update)
                .summary("Change a todo")
                .tag("todos")
                .delete(todos_delete)
                .summary("Delete a todo")
                .tag("todos"),
        )
        .finish(base(servers));

    let served = spec.clone();
    let router = router
        .route(
            "/openapi.json",
            axum::routing::get(move || async move { Json(served) }),
        )
        .layer(
            ServiceBuilder::new()
                .layer(HandleErrorLayer::new(|error: BoxError| async move {
                    if error.is::<tower::timeout::error::Elapsed>() {
                        Ok(StatusCode::REQUEST_TIMEOUT)
                    } else {
                        Err((
                            StatusCode::INTERNAL_SERVER_ERROR,
                            format!("Unhandled internal error: {error}"),
                        ))
                    }
                }))
                .timeout(Duration::from_secs(10))
                .layer(TraceLayer::new_for_http())
                .into_inner(),
        )
        .with_state(Db::default());
    (router, spec)
}

/// Return the todo API's `OpenAPI` document. See [`app`] for `servers`.
pub(crate) fn spec(servers: &[String]) -> Value {
    app(servers).1
}

/// Build the document fields that do not come from the routes.
fn base(servers: &[String]) -> Value {
    let mut base = json!({ "info": { "title": "Todo API", "version": "0.1.0" } });
    if !servers.is_empty() {
        let servers: Vec<Value> = servers.iter().map(|url| json!({ "url": url })).collect();
        base["servers"] = servers.into();
    }
    base
}
