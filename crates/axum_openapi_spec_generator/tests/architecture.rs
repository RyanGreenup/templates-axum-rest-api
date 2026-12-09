use std::path::Path;

#[test]
fn layers_point_down() {
    workspace_checks::assert_layers_point_down(Path::new(env!("CARGO_MANIFEST_DIR")).join("src"));
}

/// Whether `name` is a part of a path in `code`, which has no whitespace:
/// the whole of a name, with a `::` before it or after it.
fn in_a_path(code: &str, name: &str) -> bool {
    let is_name = |c: char| c.is_alphanumeric() || c == '_';
    code.match_indices(name).any(|(at, _)| {
        let (before, after) = (&code[..at], &code[at + name.len()..]);
        let whole = !before.ends_with(is_name) && !after.starts_with(is_name);
        whole && (before.ends_with("::") || after.starts_with("::"))
    })
}

/// `line` without its trailing `//` comment. A `//` inside a `"..."` string
/// is code. A raw string that holds a `"` is not read correctly, and the
/// domain has none.
fn code_of(line: &str) -> &str {
    let (mut in_string, mut escaped) = (false, false);
    for (at, c) in line.char_indices() {
        if in_string {
            in_string = escaped || c != '"';
            escaped = !escaped && c == '\\';
        } else if c == '"' {
            in_string = true;
        } else if line[at..].starts_with("//") {
            return &line[..at];
        }
    }
    line
}

#[test]
fn a_trailing_comment_is_not_code_but_a_string_is() {
    assert_eq!(code_of("let x = y; // like axum::Router"), "let x = y; ");
    assert_eq!(
        code_of(r#"let u = "http://axum";"#),
        r#"let u = "http://axum";"#
    );
    assert_eq!(
        code_of(r#"let q = "a\"//"; // axum"#),
        r#"let q = "a\"//"; "#
    );
    assert_eq!(code_of("let c = '/'; // axum"), "let c = '/'; ");
}

/// `domain` is the model of the document. Only `adapter` knows the web
/// framework, so an axum upgrade cannot reach the model.
///
/// The other modules of the crate name axum too, so the domain must not
/// import them either: that would bring axum in by another door.
///
/// The check reads names, not text: `axum` cannot be a name anywhere in the
/// code, and the other modules cannot be a name in a `use` statement or a
/// part of a path (a name beside a `::`). Comments are skipped, but strings
/// are not, so a string that names axum fails too.
#[test]
fn the_domain_names_no_axum() {
    const MODULES: [&str; 3] = ["adapter", "responses", "router"];
    let names = |text: &str| -> Vec<String> {
        text.split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .map(str::to_owned)
            .collect()
    };

    let mut directories = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("src/domain")];
    let mut files = 0;
    while let Some(directory) = directories.pop() {
        for entry in std::fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                directories.push(path);
                continue;
            }
            let source = std::fs::read_to_string(&path).unwrap();
            let mut in_use = false;
            for (index, line) in source.lines().enumerate() {
                let code = code_of(line).trim_start();
                let names = names(code);
                in_use |= names.iter().any(|name| name == "use");
                let compact: String = code.split_whitespace().collect();
                let banned = names.iter().any(|name| name == "axum")
                    || (in_use && names.iter().any(|name| MODULES.contains(&name.as_str())))
                    || MODULES.iter().any(|module| in_a_path(&compact, module));
                assert!(!banned, "{}:{}: {line}", path.display(), index + 1);
                in_use &= !code.contains(';');
            }
            files += 1;
        }
    }
    assert!(files > 0, "there is no file in `src/domain`");
}
