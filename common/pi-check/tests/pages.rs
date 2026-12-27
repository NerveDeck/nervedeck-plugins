//! Every settings page of every plugin is read the way the host reads it (`nervedeck-pi`), with the shared
//! `common/ui/pi.js` that packaging puts beside it. A page that doesn't convert would open in the browser instead
//! of in NerveDeck's window, so it fails here.

use std::path::{Path, PathBuf};

use serde_json::Value;

/// The pages a manifest names, the plugin's own and its actions'.
fn pages(manifest: &Value, out: &mut Vec<String>) {
    match manifest {
        Value::Object(fields) => {
            for (key, value) in fields {
                match (key.as_str(), value) {
                    ("PropertyInspectorPath", Value::String(page)) => out.push(page.clone()),
                    _ => pages(value, out),
                }
            }
        }
        Value::Array(all) => all.iter().for_each(|value| pages(value, out)),
        _ => {}
    }
}

#[test]
fn every_settings_page_is_a_native_form() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let script = std::fs::read(root.join("common/ui/pi.js")).unwrap();
    let mut checked = 0;
    let mut failed = Vec::new();
    let mut plugins: Vec<PathBuf> = std::fs::read_dir(&root).unwrap().filter_map(|entry| Some(entry.ok()?.path())).filter(|dir| dir.join("manifest.json").is_file()).collect();
    plugins.sort();
    for plugin in plugins {
        let manifest: Value = serde_json::from_str(&std::fs::read_to_string(plugin.join("manifest.json")).unwrap()).unwrap();
        let mut named = Vec::new();
        pages(&manifest, &mut named);
        named.sort();
        named.dedup();
        for page in named {
            let path = plugin.join(&page);
            let Ok(text) = std::fs::read_to_string(&path) else {
                failed.push(format!("{}: {page} isn't there", plugin.display()));
                continue;
            };
            checked += 1;
            let script = |src: &str| (src == "pi.js").then(|| script.clone());
            if let Err(why) = nervedeck_pi::read(&text, script) {
                failed.push(format!("{}/{page}: {why}", plugin.file_name().unwrap().to_string_lossy()));
            }
        }
    }
    assert!(failed.is_empty(), "{} of {checked} pages don't convert:\n{}", failed.len(), failed.join("\n"));
    assert!(checked > 100, "only {checked} pages were found");
}
