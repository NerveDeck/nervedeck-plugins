//! Files: act on the files selected in File Explorer, Finder or Dolphin. Images (convert, resize,
//! rotate, remove metadata), PDFs (merge, split, images to PDF), zip and unzip, copy paths, rename,
//! move or copy to a folder, new file. All work happens in this process, in Rust; outputs go next to
//! the inputs and never overwrite a file.

mod archive;
mod images;
mod paths;
mod pdf;
mod sys;

use nervedeck_sdk::os::{files as manager, placeholders::Escape};
use plugin_kit::{Act, Error, Plugin, Result, Value};
use std::path::{Path, PathBuf};

const ACTIONS: &[&str] = &["convert-image", "resize-image", "rotate-image", "strip-metadata", "images-to-pdf", "merge-pdfs", "split-pdf", "zip", "unzip", "copy-path", "rename", "move-copy", "new-item"];

/// Sort key that orders `page2` before `page10`.
fn natural_key(p: &Path) -> Vec<(u8, u64, String)> {
    let name = paths::name(p).to_lowercase();
    let mut key = vec![];
    let mut chars = name.chars().peekable();
    while let Some(&c) = chars.peek() {
        let digit = c.is_ascii_digit();
        let mut run = String::new();
        while let Some(&c) = chars.peek() {
            if c.is_ascii_digit() != digit {
                break;
            }
            run.push(c);
            chars.next();
        }
        key.push(if digit { (0, run.parse().unwrap_or(u64::MAX), String::new()) } else { (1, 0, run) });
    }
    key
}

fn only(files: Vec<PathBuf>, keep: impl Fn(&Path) -> bool, what: &str) -> Result<Vec<PathBuf>> {
    let v: Vec<PathBuf> = files.into_iter().filter(|p| keep(p)).collect();
    if v.is_empty() {
        return Err(Error::msg(format!("Select {what} first")));
    }
    Ok(v)
}

fn is_pdf(p: &Path) -> bool {
    paths::ext(p) == "pdf"
}

fn is_zip(p: &Path) -> bool {
    paths::ext(p) == "zip"
}

/// New names for `files` from a pattern: `{name}` (without extension), `{ext}`, `{n}` (a counter
/// from `start`; `{n:3}` pads to 3 digits). The extension is kept unless the pattern has `{ext}`.
fn rename_targets(files: &[PathBuf], pattern: &str, start: u64) -> Result<Vec<PathBuf>> {
    if pattern.trim().is_empty() {
        return Err(Error::msg("Enter a name pattern"));
    }
    let mut out = vec![];
    for (i, p) in files.iter().enumerate() {
        let n = start + i as u64;
        let mut name = pattern.replace("{name}", &paths::stem(p)).replace("{ext}", &paths::ext(p));
        while let Some(at) = name.find("{n") {
            let Some(len) = name[at..].find('}') else { break };
            let spec = &name[at + 2..at + len];
            let width: usize = spec.strip_prefix(':').and_then(|w| w.parse().ok()).unwrap_or(0);
            if !spec.is_empty() && !spec.starts_with(':') {
                break; // not ours ({name} is gone already; leave other text)
            }
            name.replace_range(at..at + len + 1, &format!("{n:0width$}"));
        }
        if !pattern.contains("{ext}") && !p.is_dir() {
            let ext = p.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
            if !ext.is_empty() {
                name = format!("{name}.{ext}");
            }
        }
        if name.contains(['/', '\\']) || name.trim().is_empty() || name == "." || name == ".." {
            return Err(Error::msg(format!("\"{name}\" isn't a valid file name")));
        }
        out.push(paths::parent(p)?.join(name));
    }
    let mut seen = std::collections::HashSet::new();
    for t in &out {
        if !seen.insert(t.clone()) {
            return Err(Error::msg(format!("Two files would both be named {}; add {{n}} to the pattern", paths::name(t))));
        }
        if t.exists() && !files.contains(t) {
            return Err(Error::msg(format!("{} already exists", paths::name(t))));
        }
    }
    Ok(out)
}

fn rename(files: &[PathBuf], targets: &[PathBuf]) -> Result {
    // Through temporary names when a new name is another selected file's current one.
    let swaps = targets.iter().zip(files).any(|(t, f)| t != f && files.contains(t));
    let mut from: Vec<PathBuf> = files.to_vec();
    if swaps {
        for (i, f) in files.iter().enumerate() {
            let tmp = paths::parent(f)?.join(format!(".nervedeck-rename-{}-{i}", std::process::id()));
            std::fs::rename(f, &tmp).map_err(paths::io)?;
            from[i] = tmp;
        }
    }
    for (f, t) in from.iter().zip(targets) {
        if f != t {
            std::fs::rename(f, t).map_err(|e| Error::msg(format!("{}: {e}", paths::name(t))))?;
        }
    }
    Ok(())
}

fn text<'a>(s: &'a Value, key: &str) -> &'a str {
    s[key].as_str().unwrap_or("")
}

fn number(s: &Value, key: &str) -> Option<f64> {
    s[key].as_f64().or_else(|| text(s, key).trim().parse().ok())
}

/// A setting's text with its placeholders filled in.
fn expanded(s: &Value, key: &str) -> Result<String> {
    nervedeck_sdk::os::expand(text(s, key), Escape::Raw).map_err(|e| Error::msg(e.to_string()))
}

fn read_selection() -> Result<Vec<PathBuf>> {
    manager::selected().map_err(|e| Error::msg(e.to_string()))
}

/// The selection, sorted by name, or the reason there is none.
fn selected() -> Result<Vec<PathBuf>> {
    let mut f = read_selection()?;
    if f.is_empty() {
        return Err(Error::msg("Select files first"));
    }
    f.sort_by_cached_key(|p| natural_key(p));
    Ok(f)
}

/// The folder an action that makes something should use: a single selected folder, else the
/// folder the window shows, else the selection's folder.
fn work_folder() -> Result<PathBuf> {
    let files = read_selection().unwrap_or_default();
    if let [one] = files.as_slice() {
        if one.is_dir() {
            return Ok(one.clone());
        }
    }
    if let Some(f) = manager::current_folder().map_err(|e| Error::msg(e.to_string()))? {
        return Ok(f);
    }
    match files.first() {
        Some(f) => Ok(paths::parent(f)?.to_path_buf()),
        None => Err(Error::msg("Open a folder in your file manager first")),
    }
}

fn copy_text(files: &[PathBuf], what: &str) -> Result {
    let text = match what {
        "name" => files.iter().map(|p| paths::name(p)).collect::<Vec<_>>().join("\n"),
        "folder" => work_folder()?.display().to_string(),
        _ => files.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join("\n"),
    };
    sys::set_clipboard(&text)
}

fn to_folder(s: &Value, files: &[PathBuf]) -> Result {
    let raw = expanded(s, "folder")?;
    if raw.trim().is_empty() {
        return Err(Error::msg("Choose a folder in the action's settings"));
    }
    let dest = paths::expand_home(&raw);
    std::fs::create_dir_all(&dest).map_err(|e| Error::msg(format!("{}: {e}", dest.display())))?;
    let copy = text(s, "mode") == "copy";
    paths::each(files, |p| {
        if dest.starts_with(p) {
            return Err(Error::msg("can't go into itself"));
        }
        let ext = if p.is_dir() { String::new() } else { p.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default() };
        let stem = if p.is_dir() { paths::name(p) } else { paths::stem(p) };
        let to = paths::free_path(&dest, &stem, &ext);
        if copy { paths::copy_any(p, &to) } else { paths::move_any(p, &to) }.map_err(paths::io)
    })
    .map(|_| ())
}

fn new_item(s: &Value) -> Result {
    let dir = work_folder()?;
    let folder = text(s, "kind") == "folder";
    let raw = expanded(s, "name")?;
    let name = if raw.trim().is_empty() { if folder { "New folder".to_string() } else { "New file.txt".to_string() } } else { raw.trim().to_string() };
    if name.contains(['/', '\\']) {
        return Err(Error::msg("The name can't contain / or \\"));
    }
    let p = Path::new(&name);
    let (stem, ext) = if folder { (name.clone(), String::new()) } else { (paths::stem(p), p.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default()) };
    let target = paths::free_path(&dir, &stem, &ext);
    if folder {
        std::fs::create_dir(&target).map_err(paths::io)?;
    } else {
        std::fs::OpenOptions::new().write(true).create_new(true).open(&target).map_err(paths::io)?;
    }
    Ok(())
}

/// One operation on the selection, by action id.
fn run(op: &str, s: &Value) -> Result {
    let files = selected();
    match op {
        "convert-image" => {
            let to = images::Format::parse(text(s, "format"));
            paths::each(&only(files?, images::is_image, "images")?, |p| images::convert(p, to)).map(|_| ())
        }
        "resize-image" => {
            let n = number(s, "size");
            let size = match text(s, "mode") {
                "percent" => images::Size::Percent(n.unwrap_or(50.0)),
                _ => images::Size::MaxEdge(n.unwrap_or(1920.0) as u32),
            };
            if matches!(size, images::Size::Percent(p) if p <= 0.0 || p > 1000.0) || matches!(size, images::Size::MaxEdge(0)) {
                return Err(Error::msg("Enter a size above 0"));
            }
            paths::each(&only(files?, images::is_image, "images")?, |p| images::resize(p, size)).map(|_| ())
        }
        "rotate-image" => {
            let deg = text(s, "angle").parse().unwrap_or(90);
            paths::each(&only(files?, images::is_image, "images")?, |p| images::rotate(p, deg)).map(|_| ())
        }
        "strip-metadata" => paths::each(&only(files?, images::is_image, "images")?, images::strip).map(|_| ()),
        "merge-pdfs" => pdf::merge(&only(files?, is_pdf, "two or more PDFs")?).map(|_| ()),
        "split-pdf" => paths::each(&only(files?, is_pdf, "a PDF")?, pdf::split).map(|_| ()),
        "images-to-pdf" => pdf::from_images(&only(files?, images::is_image, "images")?).map(|_| ()),
        "zip" => archive::zip(&files?).map(|_| ()),
        "unzip" => paths::each(&only(files?, is_zip, "a zip file")?, archive::unzip).map(|_| ()),
        "copy-path" => copy_text(&files?, text(s, "what")),
        "rename" => {
            let files = files?;
            let pattern = expanded(s, "pattern")?;
            let start = number(s, "start").map_or(1, |s| s.max(0.0) as u64);
            let targets = rename_targets(&files, &pattern, start)?;
            rename(&files, &targets)
        }
        "move-copy" => to_folder(s, &files?),
        "new-item" => new_item(s),
        _ => Err(Error::msg(format!("Unknown file action {op}"))),
    }
}

fn main() -> Result {
    let mut plugin = Plugin::new("com.nervedeck.files", include_str!("../defaults.json"));
    for &name in ACTIONS {
        plugin = plugin.action(name, Act::default().press(move |s| run(name, s)));
    }
    plugin.run()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn natural_order() {
        let mut v = vec![p("/a/page10.pdf"), p("/a/page2.pdf"), p("/a/Page1.pdf")];
        v.sort_by_cached_key(|p| natural_key(p));
        assert_eq!(v, vec![p("/a/Page1.pdf"), p("/a/page2.pdf"), p("/a/page10.pdf")]);
    }

    #[test]
    fn rename_patterns() {
        let files = vec![p("/nowhere/a.jpg"), p("/nowhere/b.png")];
        assert_eq!(rename_targets(&files, "trip-{n:3}", 1).unwrap(), vec![p("/nowhere/trip-001.jpg"), p("/nowhere/trip-002.png")]);
        assert_eq!(rename_targets(&files, "{name} copy.{ext}", 1).unwrap(), vec![p("/nowhere/a copy.jpg"), p("/nowhere/b copy.png")]);
        assert!(rename_targets(&files, "same", 1).is_ok()); // same.jpg, same.png
        assert!(rename_targets(&[p("/nowhere/a.jpg"), p("/nowhere/c.jpg")], "same", 1).is_err());
        assert!(rename_targets(&files, "x/{n}", 1).is_err());
    }

    #[test]
    fn rename_swaps_through_temp_names() {
        let d = std::env::temp_dir().join(format!("nd-files-ren-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let (a, b) = (d.join("1.txt"), d.join("2.txt"));
        std::fs::write(&a, "a").unwrap();
        std::fs::write(&b, "b").unwrap();
        let files = vec![b.clone(), a.clone()];
        let t = rename_targets(&files, "{n}", 1).unwrap();
        rename(&files, &t).unwrap();
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "b");
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "a");
        std::fs::remove_dir_all(&d).unwrap();
    }
}
