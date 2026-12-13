//! Check architecture rules shared by workspace crate tests.
//!
//! Each crate calls [`assert_layers_point_down`] from `tests/architecture.rs`.
//! This crate's `tests/workspace.rs` checks each member's test for the function name.
//!
//! The check reads source text rather than compiled crates.
//! It scans `crate::` and `super::` paths in `use` items and inline code.
//! It cannot resolve higher layers through crate-root re-exports or macro expansions.
//! Split layers into crates to have the compiler enforce their direction.

use std::fs;
use std::path::Path;

use walkdir::WalkDir;

/// The layer ranks, from innermost to outermost.
///
/// A layer may reference its own layer or a lower one. A layer sits at the crate root or
/// inside another module, such as `users::domain`, and owns every module under it,
/// whatever its name.
pub const RANK: &[(&str, u8)] = &[("domain", 0), ("service", 1), ("adapter", 2), ("app", 3)];

/// Assert that paths from layers under `src` do not reach a higher layer.
///
/// # Panics
///
/// Panics if the check finds an upward path, cannot walk a directory under `src` (also when
/// `src` does not exist), or cannot read a source file in a layer.
pub fn assert_layers_point_down(src: impl AsRef<Path>) {
    let bad = upward_imports(src.as_ref());
    assert!(bad.is_empty(), "upward imports:\n{}", bad.join("\n"));
}

/// List the source lines under `src` whose paths reach a higher layer.
///
/// Each entry has the form `<file>:<line>: <source line>`.
/// It skips files outside a layer.
///
/// # Panics
///
/// Panics if the check cannot walk a directory under `src` or read a source file in a layer.
/// A directory that it skipped could hide an upward import.
pub fn upward_imports(src: &Path) -> Vec<String> {
    let mut bad = vec![];
    for entry in WalkDir::new(src).sort_by_file_name() {
        let entry = entry.unwrap_or_else(|error| panic!("walk {}: {error}", src.display()));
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

/// Describe a token used by the source check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Token<'a> {
    Ident(&'a str),
    PathSep,
    Open,
    Close,
    Comma,
    Other,
}

/// Split `source` into tokens with 1-based line numbers.
///
/// Skip comments. Turn each string and character literal into one [`Token::Other`], so that
/// a path or a `//` inside one is not read as code.
fn tokens(source: &str) -> Vec<(usize, Token<'_>)> {
    let mut found = vec![];
    let mut line = 1;
    let mut rest = source;
    while let Some(first) = rest.chars().next() {
        let (token, len) = if rest.starts_with("//") {
            (None, rest.find('\n').unwrap_or(rest.len()))
        } else if rest.starts_with("/*") {
            (None, block_comment_len(rest))
        } else if let Some(len) = raw_string_len(rest) {
            (Some(Token::Other), len)
        } else if first == '"' {
            (Some(Token::Other), string_len(rest))
        } else if let Some(len) = char_literal_len(rest) {
            (Some(Token::Other), len)
        } else if first.is_alphabetic() || first == '_' {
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
        found.extend(token.map(|token| (line, token)));
        line += rest[..len].matches('\n').count();
        rest = &rest[len..];
    }
    found
}

/// The length of the block comment at the start of `rest`. Block comments nest.
fn block_comment_len(rest: &str) -> usize {
    let mut depth = 0_usize;
    let mut index = 0;
    while index < rest.len() {
        let here = &rest[index..];
        if here.starts_with("/*") {
            depth += 1;
            index += 2;
        } else if here.starts_with("*/") {
            depth -= 1;
            index += 2;
            if depth == 0 {
                return index;
            }
        } else {
            index += here.chars().next().map_or(1, char::len_utf8);
        }
    }
    rest.len()
}

/// The length of the string literal at the start of `rest`, which starts with `"`.
fn string_len(rest: &str) -> usize {
    let mut chars = rest.char_indices().skip(1);
    while let Some((index, c)) = chars.next() {
        match c {
            '\\' => {
                chars.next();
            }
            '"' => return index + 1,
            _ => {}
        }
    }
    rest.len()
}

/// The length of the raw string literal, such as `r#"..."#`, at the start of `rest`, if any.
fn raw_string_len(rest: &str) -> Option<usize> {
    let after_prefix = ["r", "br", "cr"]
        .iter()
        .find_map(|prefix| rest.strip_prefix(prefix))?;
    let hashes = after_prefix.len() - after_prefix.trim_start_matches('#').len();
    let body = after_prefix[hashes..].strip_prefix('"')?;
    let close = format!("\"{}", "#".repeat(hashes));
    let start = rest.len() - body.len();
    Some(
        body.find(&close)
            .map_or(rest.len(), |end| start + end + close.len()),
    )
}

/// The length of the character literal at the start of `rest`, if any. A lifetime such as
/// `'a` is not one.
fn char_literal_len(rest: &str) -> Option<usize> {
    let body = rest.strip_prefix('\'')?;
    let mut chars = body.char_indices();
    let (_, first) = chars.next()?;
    if first == '\\' {
        // An escape: the literal ends at the next quote after the escaped character.
        chars.next()?;
        let (end, _) = chars.find(|&(_, c)| c == '\'')?;
        return Some(1 + end + 1);
    }
    let (end, after) = chars.next()?;
    (after == '\'').then_some(1 + end + 1)
}

/// A module path from the crate root, such as `["users", "adapter"]`.
type ModulePath<'a> = Vec<&'a str>;

/// List `crate::` and `super::` paths relative to the crate root.
///
/// Each path includes the line number of its first segment after `crate::` or `super::`.
/// `file_module` identifies the module that the file defines.
/// A group such as `crate::{a, b::C}` gives `a` and `b::C`.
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

/// Read one path or group at `tokens[*at]` and move `at` past it.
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

/// Find the module that a source file defines.
///
/// `src/users/domain.rs` gives `["users", "domain"]`.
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

/// Find the rank of the first layer on a module path, the one that encloses the rest.
///
/// A layer owns every module under it, regardless of their names.
/// For example, `users::adapter::tests` is in `adapter`, and `domain::app` is in `domain`.
fn layer_of(path: &[&str]) -> Option<u8> {
    path.iter().find_map(|name| rank(name))
}

/// Find the rank of the layer with this module name.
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
    fn reads_code_after_a_string_with_slashes_and_ignores_paths_in_literals_and_comments() {
        let src = tree(&[(
            "domain.rs",
            concat!(
                "const URL: &str = \"http://x\"; use crate::app::Router;\n",
                "/* use crate::app::A; /* nested */ use crate::app::B; */\n",
                "const S: &str = \"crate::app::C\";\n",
                "const R: &str = r#\"say \"crate::app::D\" \"#;\n",
                "const Q: char = '\"'; fn f<'a>(x: &'a str) {}\n",
                "use crate::app::Late;\n",
            ),
        )]);
        let found = upward_imports(src.path());
        assert_eq!(found.len(), 2, "{found:#?}");
        assert!(found[0].ends_with(":1: const URL: &str = \"http://x\"; use crate::app::Router;"));
        assert!(found[1].contains(":6: use crate::app::Late;"), "{found:#?}");
    }

    #[test]
    #[should_panic(expected = "walk")]
    fn a_source_tree_that_cannot_be_walked_fails_the_check() {
        // Before, the check skipped what it could not walk and reported no import.
        let dir = tempfile::tempdir().unwrap();
        upward_imports(&dir.path().join("missing"));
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
