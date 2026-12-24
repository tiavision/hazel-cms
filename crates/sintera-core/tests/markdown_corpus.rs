//! The shared Markdown corpus (`tests/markdown/*.md`): the tree built in Rust must equal the
//! committed `*.json`, which the example site's tests compare with sinter-markdown's `md.parse`.
//! Regenerate the JSON with `SINTERA_UPDATE_CORPUS=1 cargo test -p sintera-core --test markdown_corpus`.

use std::path::PathBuf;

#[test]
fn corpus_trees_are_current() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/markdown");
    let update = std::env::var_os("SINTERA_UPDATE_CORPUS").is_some();
    let mut stale = Vec::new();
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "md"))
        .collect();
    files.sort();
    assert!(!files.is_empty());
    for md in files {
        let source = std::fs::read_to_string(&md).unwrap();
        let tree = sintera_core::markdown::tree(&source);
        let json_path = md.with_extension("json");
        let text = serde_json::to_string_pretty(&tree).unwrap() + "\n";
        if update {
            std::fs::write(&json_path, &text).unwrap();
        } else if std::fs::read_to_string(&json_path).ok().as_deref() != Some(text.as_str()) {
            stale.push(json_path.display().to_string());
        }
    }
    assert!(stale.is_empty(), "out of date (set SINTERA_UPDATE_CORPUS=1): {stale:?}");
}
