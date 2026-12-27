use std::collections::BTreeMap;
use std::path::Path;
use syn::buffer::{Cursor, TokenBuffer};

type Calls = BTreeMap<String, usize>;

fn inspect(mut cursor: Cursor<'_>, path: &str, scope: &str, calls: &mut Calls) {
    let mut function = scope.to_owned();
    while let Some((_, next)) = cursor.token_tree() {
        if let Some((group, _, _, _)) = cursor.any_group() {
            inspect(group, path, &function, calls);
        } else if let Some((name, _)) = next.ident() {
            if cursor.ident().is_some_and(|(ident, _)| ident == "fn") {
                function = format!("{path} {name}");
            } else if cursor
                .punct()
                .is_some_and(|(punct, _)| matches!(punct.as_char(), '.' | ':'))
            {
                let name = name.to_string();
                let method = name.trim_start_matches("r#");
                if matches!(
                    method,
                    "put_track" | "record_provider_error" | "record_success_for" | "record_success"
                ) {
                    *calls.entry(format!("{function} {method}")).or_default() += 1;
                }
            }
        }
        cursor = next;
    }
}

fn collect(dir: &Path, calls: &mut Calls) {
    for entry in dir.read_dir().expect("read source directory") {
        let path = entry.expect("read source entry").path();
        if path.is_dir() {
            collect(&path, calls);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            let source = std::fs::read_to_string(&path).expect("read Rust source");
            let tokens = TokenBuffer::new2(source.parse().expect("tokenize Rust source"));
            inspect(tokens.begin(), &path.display().to_string(), "", calls);
        }
    }
}

#[test]
fn legacy_writes_only_shrink() {
    const FIX: &str = "Use ContentCache::put_track_at for a play, Pool::record_provider_error_for for a failure or Pool::record_success_for_if_epoch_matches for a success";
    let mut calls = Calls::new();
    for dir in ["src", "tests"] {
        collect(Path::new(dir), &mut calls);
    }
    for line in include_str!("legacy_writes.txt").lines() {
        let (key, count) = line.rsplit_once(' ').unwrap();
        let actual = calls.remove(key).unwrap_or_default();
        assert_eq!(
            actual,
            count.parse::<usize>().unwrap(),
            "{key} changed. Remove retired entries from legacy_writes.txt. {FIX}"
        );
    }
    assert!(calls.is_empty(), "{calls:?} lack a generation. {FIX}");
}
