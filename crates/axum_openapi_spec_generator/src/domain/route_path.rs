//! Parse route paths for parameter lookup, nesting, and document paths.

use std::fmt;

/// One part of a route path.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Part {
    /// Text that the request path must match exactly.
    Literal(String),
    /// `{name}`: one segment of the request path.
    Parameter(String),
    /// `{*name}`: the rest of the request path.
    Wildcard(String),
}

/// Describe a router path, such as `/todos/{id}`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RoutePath {
    raw: String,
    parts: Vec<Part>,
}

impl RoutePath {
    /// Parse a path, treating `{{` and `}}` as literal braces.
    ///
    /// # Panics
    ///
    /// Panics for an unmatched `}`, or a `{` not closed before the next `/`
    /// or `{`.
    pub(crate) fn parse(path: &str) -> Self {
        let unbalanced = || -> ! { panic!("{path}: a `{{` or a `}}` of the route has no pair") };
        let mut parts = Vec::new();
        let mut literal = String::new();
        let mut rest = path;
        while let Some(at) = rest.find(['{', '}']) {
            literal.push_str(&rest[..at]);
            let brace = &rest[at..=at];
            let after = &rest[at + 1..];
            if let Some(after) = after.strip_prefix(brace) {
                literal.push_str(brace);
                rest = after;
                continue;
            }
            let Some((name, after)) = after.split_once('}').filter(|_| brace == "{") else {
                unbalanced();
            };
            if name.contains(['{', '/']) {
                unbalanced();
            }
            if !literal.is_empty() {
                parts.push(Part::Literal(std::mem::take(&mut literal)));
            }
            parts.push(match name.strip_prefix('*') {
                Some(name) => Part::Wildcard(name.to_owned()),
                None => Part::Parameter(name.to_owned()),
            });
            rest = after;
        }
        literal.push_str(rest);
        if !literal.is_empty() {
            parts.push(Part::Literal(literal));
        }
        Self {
            raw: path.to_owned(),
            parts,
        }
    }

    /// Return the path as it was given to the router.
    pub(crate) fn as_str(&self) -> &str {
        &self.raw
    }

    /// Return the names of the `{name}` and `{*name}` parts, in order.
    pub(crate) fn parameters(&self) -> Vec<&str> {
        self.parts
            .iter()
            .filter_map(|part| match part {
                Part::Literal(_) => None,
                Part::Parameter(name) | Part::Wildcard(name) => Some(name.as_str()),
            })
            .collect()
    }

    /// Join this path under `prefix` as `axum::Router::nest` does.
    ///
    /// A nested `/` resolves to the prefix. A trailing slash is preserved:
    /// `/` under `/v1/` is `/v1/`, not `/v1`.
    pub(crate) fn nested_under(&self, prefix: &str) -> Self {
        if prefix.ends_with('/') {
            Self::parse(&format!("{prefix}{}", self.raw.trim_start_matches('/')))
        } else if self.raw == "/" {
            Self::parse(prefix)
        } else {
            Self::parse(&format!("{prefix}{}", self.raw))
        }
    }

    /// Return the `paths` key, converting `{*rest}` to `{rest}`.
    ///
    /// # Panics
    ///
    /// Panics if the path contains a literal `{` or `}`. Document paths cannot
    /// escape braces, so `/a/{{b}}` appears to have a `b` parameter.
    pub(crate) fn to_openapi(&self) -> String {
        let mut path = String::new();
        for part in &self.parts {
            match part {
                Part::Literal(text) => {
                    assert!(
                        !text.contains(['{', '}']),
                        "{}: the document cannot describe a route with a literal `{{` or `}}`",
                        self.raw
                    );
                    path.push_str(text);
                }
                Part::Parameter(name) | Part::Wildcard(name) => {
                    path.push('{');
                    path.push_str(name);
                    path.push('}');
                }
            }
        }
        path
    }
}

impl fmt::Display for RoutePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.raw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parameters_are_read_in_order() {
        let path = RoutePath::parse("/orgs/{org}/files/{*rest}");
        assert_eq!(path.parameters(), ["org", "rest"]);
        assert!(RoutePath::parse("/health").parameters().is_empty());
    }

    #[test]
    fn a_wildcard_is_a_plain_parameter_in_the_document() {
        let path = RoutePath::parse("/orgs/{org}/files/{*rest}");
        assert_eq!(path.to_openapi(), "/orgs/{org}/files/{rest}");
        assert_eq!(path.as_str(), "/orgs/{org}/files/{*rest}");
    }

    #[test]
    fn doubled_braces_are_literal_text() {
        let path = RoutePath::parse("/a/{{b}}/{c}");
        assert_eq!(path.parameters(), ["c"]);
    }

    #[test]
    #[should_panic(expected = "/a/{{b}}/{c}: the document cannot describe a route with a literal")]
    fn a_literal_brace_cannot_be_in_the_document() {
        RoutePath::parse("/a/{{b}}/{c}").to_openapi();
    }

    #[test]
    #[should_panic(expected = "/a/{b: a `{` or a `}` of the route has no pair")]
    fn a_brace_that_is_never_closed_panics() {
        RoutePath::parse("/a/{b");
    }

    #[test]
    #[should_panic(expected = "/a/{b/{c}: a `{` or a `}` of the route has no pair")]
    fn a_brace_that_is_not_closed_in_its_segment_panics() {
        RoutePath::parse("/a/{b/{c}");
    }

    #[test]
    #[should_panic(expected = "/a/{b}}: a `{` or a `}` of the route has no pair")]
    fn a_brace_that_closes_nothing_panics() {
        RoutePath::parse("/a/{b}}");
    }

    #[test]
    fn a_nested_path_joins_its_prefix() {
        let users = RoutePath::parse("/users/{id}");
        assert_eq!(users.nested_under("/v1").as_str(), "/v1/users/{id}");
        assert_eq!(users.nested_under("/v1/").as_str(), "/v1/users/{id}");
        assert_eq!(users.nested_under("/{org}").parameters(), ["org", "id"]);
    }

    #[test]
    fn the_root_of_a_nested_router_is_the_prefix() {
        assert_eq!(RoutePath::parse("/").nested_under("/v1").as_str(), "/v1");
    }

    #[test]
    fn a_prefix_keeps_its_trailing_slash_as_axum_serves_it() {
        assert_eq!(RoutePath::parse("/").nested_under("/v1/").as_str(), "/v1/");
    }
}
