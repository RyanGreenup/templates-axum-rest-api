//! Architecture checks shared by every workspace crate's tests.
//!
//! Each crate calls [`assert_layers_point_down`] from `tests/architecture.rs`,
//! and `tests/workspace.rs` in this crate asserts that every member does.
//!
//! The check reads source text, not the compiled crate. It sees every
//! `crate::` and `super::` path, in a `use` item or inline. It does not see a
//! higher layer that is reached through a re-export in the crate root or
//! through a macro expansion. Split the layers into crates when you need the
//! compiler to enforce the direction.

use std::fs;
use std::path::Path;

use walkdir::WalkDir;

/// Layers from innermost to outermost. A module may import its own layer or a lower one.
///
/// A layer is a module with one of these names, at the crate root or inside a feature module
/// such as `users::domain`.
pub const RANK: &[(&str, u8)] = &[("domain", 0), ("service", 1), ("adapter", 2), ("app", 3)];

/// Panics with every path under `src` that reaches a higher layer.
///
/// # Panics
///
/// Panics when an upward import exists or a source file cannot be read.
pub fn assert_layers_point_down(src: impl AsRef<Path>) {
    let bad = upward_imports(src.as_ref());
    assert!(bad.is_empty(), "upward imports:\n{}", bad.join("\n"));
}

/// Lists every line under `src` with a path that reaches a higher layer.
///
/// Each entry has the form `<file>:<line>: <source line>`.
///
/// # Panics
///
/// Panics when a source file cannot be read.
pub fn upward_imports(src: &Path) -> Vec<String> {
    let mut bad = vec![];
    for entry in WalkDir::new(src).sort_by_file_name().into_iter().flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|ext| ext != "rs") {
            continue;
        }
        let Some(file_module) = module_of(src, path) else {
            continue;
        };
        let Some(from) = layer_of(&file_module) else {
            continue;
        };
        let source = fs::read_to_string(path)
            .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
        let lines: Vec<&str> = source.lines().collect();
        for (line, target) in crate_paths(&tokens(&source), &file_module) {
            if layer_of(&target).is_some_and(|to| from < to) {
                bad.push(format!(
                    "{}:{line}: {}",
                    path.display(),
                    lines[line - 1].trim()
                ));
            }
        }
    }
    bad
}

/// The part of the source text that the check needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Token<'a> {
    Ident(&'a str),
    PathSep,
    Open,
    Close,
    Comma,
    Other,
}

/// Splits `source` into tokens, each with its 1-based line number. Line comments are skipped.
fn tokens(source: &str) -> Vec<(usize, Token<'_>)> {
    let mut found = vec![];
    for (index, line) in source.lines().enumerate() {
        let mut rest = line.split_once("//").map_or(line, |(code, _)| code);
        while let Some(first) = rest.chars().next() {
            let (token, len) = if first.is_alphabetic() || first == '_' {
                let len = rest
                    .find(|c: char| !(c.is_alphanumeric() || c == '_'))
                    .unwrap_or(rest.len());
                (Some(Token::Ident(&rest[..len])), len)
            } else if rest.starts_with("::") {
                (Some(Token::PathSep), 2)
            } else {
                let token = match first {
                    '{' => Some(Token::Open),
                    '}' => Some(Token::Close),
                    ',' => Some(Token::Comma),
                    other if other.is_whitespace() => None,
                    _ => Some(Token::Other),
                };
                (token, first.len_utf8())
            };
            found.extend(token.map(|token| (index + 1, token)));
            rest = &rest[len..];
        }
    }
    found
}

/// A module path from the crate root, such as `["users", "adapter"]`.
type ModulePath<'a> = Vec<&'a str>;

/// Lists every path that starts at `crate::` or `super::`, written from the crate root, each with
/// the line number of its first segment after that start.
///
/// `file_module` is the module that the file defines. A group such as `crate::{a, b::C}` gives
/// `a` and `b::C`.
fn crate_paths<'a>(
    tokens: &[(usize, Token<'a>)],
    file_module: &[&'a str],
) -> Vec<(usize, ModulePath<'a>)> {
    let starts_path = |at: usize, word: &str| {
        matches!(tokens.get(at), Some(&(_, Token::Ident(name))) if name == word)
            && matches!(tokens.get(at + 1), Some((_, Token::PathSep)))
    };
    let mut found = vec![];
    let mut at = 0;
    while at < tokens.len() {
        let mut supers = 0;
        while starts_path(at + 2 * supers, "super") {
            supers += 1;
        }
        let start = if supers > 0 {
            file_module
                .len()
                .checked_sub(supers)
                .map(|kept| &file_module[..kept])
        } else if starts_path(at, "crate") {
            Some(&file_module[..0])
        } else {
            None
        };
        at += (2 * supers).max(1) + usize::from(supers == 0 && start.is_some());
        if let Some(start) = start {
            use_tree(tokens, &mut at, start.to_vec(), &mut found);
        }
    }
    found
}

/// Reads one path or group at `tokens[*at]` and moves `at` past it.
fn use_tree<'a>(
    tokens: &[(usize, Token<'a>)],
    at: &mut usize,
    mut path: ModulePath<'a>,
    found: &mut Vec<(usize, ModulePath<'a>)>,
) {
    match tokens.get(*at) {
        Some(&(line, Token::Ident(name))) => {
            path.push(name);
            *at += 1;
            while matches!(tokens.get(*at), Some((_, Token::PathSep))) {
                match tokens.get(*at + 1) {
                    Some(&(_, Token::Ident(name))) => {
                        path.push(name);
                        *at += 2;
                    }
                    Some((_, Token::Open)) => {
                        *at += 1;
                        return use_tree(tokens, at, path, found);
                    }
                    _ => break,
                }
            }
            found.push((line, path));
        }
        Some((_, Token::Open)) => {
            *at += 1;
            loop {
                match tokens.get(*at) {
                    None => break,
                    Some((_, Token::Close)) => {
                        *at += 1;
                        break;
                    }
                    Some((_, Token::Ident(_) | Token::Open)) => {
                        use_tree(tokens, at, path.clone(), found);
                        // Skips what follows the item, such as `as Alias`.
                        while matches!(
                            tokens.get(*at),
                            Some((_, token)) if !matches!(token, Token::Comma | Token::Close)
                        ) {
                            *at += 1;
                        }
                    }
                    Some(_) => *at += 1,
                }
            }
        }
        _ => {}
    }
}

/// The module that a source file defines: `src/users/domain.rs` gives `["users", "domain"]`.
fn module_of<'a>(src: &Path, file: &'a Path) -> Option<ModulePath<'a>> {
    let relative = file.strip_prefix(src).ok()?;
    let mut modules: ModulePath<'a> = relative
        .iter()
        .filter_map(|part| Path::new(part).file_stem()?.to_str())
        .collect();
    if modules.last() == Some(&"mod") {
        modules.pop();
    }
    Some(modules)
}

/// The rank of the outermost layer on a module path, if the path enters one.
///
/// `users::adapter::tests` is in `adapter`. `domain::app` is in `domain`: a layer owns the
/// modules under it, whatever their names.
fn layer_of(path: &[&str]) -> Option<u8> {
    path.iter().find_map(|name| rank(name))
}

/// The rank of the layer with this module name.
fn rank(name: &str) -> Option<u8> {
    RANK.iter()
        .find(|&&(layer, _)| layer == name)
        .map(|&(_, rank)| rank)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (path, source) in files {
            let path = dir.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, source).unwrap();
        }
        dir
    }

    #[test]
    fn flags_imports_from_a_higher_layer() {
        let src = tree(&[
            ("domain.rs", "use crate::app::Router;\n"),
            ("service/orders.rs", "pub(crate) use crate::adapter;\n"),
        ]);
        let bad = upward_imports(src.path());
        assert_eq!(bad.len(), 2, "{bad:?}");
    }

    #[test]
    fn allows_imports_from_the_same_or_a_lower_layer() {
        let src = tree(&[
            (
                "app/main.rs",
                "use crate::domain::Order;\nuse crate::app::Config;\n",
            ),
            (
                "adapter.rs",
                "pub use crate::service::{Checkout, Refund};\n",
            ),
            ("lib.rs", "use crate::app;\n"),
        ]);
        assert_eq!(upward_imports(src.path()), Vec::<String>::new());
    }

    #[test]
    fn flags_grouped_inline_and_super_paths() {
        let src = tree(&[
            (
                "domain.rs",
                "use crate::{\n    app::Router,\n    domain,\n};\n",
            ),
            ("service.rs", "fn run() {\n    crate::app::start();\n}\n"),
            ("domain/order.rs", "use super::super::adapter::Db;\n"),
            ("service/mod.rs", "use super::app;\n"),
        ]);
        let bad = upward_imports(src.path());
        assert_eq!(bad.len(), 4, "{bad:?}");
        assert!(
            bad.iter()
                .any(|line| line.ends_with("domain.rs:2: app::Router,")),
            "{bad:?}"
        );
    }

    #[test]
    fn flags_upward_imports_between_the_layers_of_a_feature() {
        let src = tree(&[
            ("users/domain.rs", "use super::adapter::routes;\n"),
            (
                "users/service.rs",
                "use crate::users::{domain::User, adapter};\n",
            ),
            (
                "users/domain/name.rs",
                "use super::super::service::Users;\n",
            ),
            (
                "todos/service.rs",
                "use crate::users::adapter::routes as r;\n",
            ),
        ]);
        let bad = upward_imports(src.path());
        assert_eq!(bad.len(), 4, "{bad:?}");
    }

    #[test]
    fn allows_downward_imports_in_and_between_features() {
        let src = tree(&[
            (
                "users/adapter.rs",
                "use super::domain::User;\nuse super::service::Users;\nuse crate::http::ApiError;\n",
            ),
            ("users/service.rs", "use super::domain::{User, UserId};\n"),
            ("todos/adapter.rs", "use crate::users::service::Users;\n"),
            ("users.rs", "pub(crate) use self::adapter::routes;\n"),
            (
                "users/domain.rs",
                "use crate::{http::adapter_free, users::domain::name as adapter};\n",
            ),
        ]);
        assert_eq!(upward_imports(src.path()), Vec::<String>::new());
    }

    #[test]
    fn ignores_comments_and_paths_that_stay_in_the_layer() {
        let src = tree(&[
            (
                "domain.rs",
                "// use crate::app::Router;\n/// See crate::app.\n",
            ),
            ("domain/order.rs", "use super::app;\nuse mycrate::app;\n"),
        ]);
        assert_eq!(upward_imports(src.path()), Vec::<String>::new());
    }
}
