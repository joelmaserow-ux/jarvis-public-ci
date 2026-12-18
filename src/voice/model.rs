//! Where the speech model lives: a ggml file next to the exe. Never committed, never downloaded at
//! runtime (the zip build and CI fetch it).

use std::path::{Path, PathBuf};

/// Preferred first. base.en is the accurate default, tiny.en the fast fallback.
pub const MODEL_FILES: &[&str] = &["ggml-base.en.bin", "ggml-tiny.en.bin", "ggml-small.en.bin"];

/// Folders searched, relative to the exe's folder.
pub const MODEL_DIRS: &[&str] = &["", "models"];

/// Find the first model present. `exists` is injected so the search is testable.
pub fn find_model(exe_dir: &Path, override_path: Option<&Path>, exists: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    if let Some(path) = override_path
        && exists(path)
    {
        return Some(path.to_path_buf());
    }
    for dir in MODEL_DIRS {
        for file in MODEL_FILES {
            let candidate = exe_dir.join(dir).join(file);
            if exists(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

/// Human line for the settings window and error messages.
pub fn describe(found: Option<&Path>) -> String {
    match found {
        Some(path) => path.file_name().map_or_else(|| "model".into(), |n| n.to_string_lossy().into_owned()),
        None => format!("missing: put {} next to jarvis.exe", MODEL_FILES[0]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_base_over_tiny_and_exe_folder_over_models() {
        let dir = Path::new("/app");
        let has = |set: &'static [&'static str]| move |p: &Path| set.iter().any(|s| p == Path::new(s));
        assert_eq!(
            find_model(dir, None, has(&["/app/ggml-tiny.en.bin", "/app/ggml-base.en.bin"])).unwrap(),
            Path::new("/app/ggml-base.en.bin")
        );
        assert_eq!(
            find_model(dir, None, has(&["/app/models/ggml-base.en.bin", "/app/ggml-tiny.en.bin"])).unwrap(),
            Path::new("/app/ggml-tiny.en.bin"),
            "exe folder is searched per file order within each folder"
        );
        assert!(find_model(dir, None, has(&[])).is_none());
    }

    #[test]
    fn an_existing_override_wins() {
        let dir = Path::new("/app");
        let over = Path::new("/elsewhere/custom.bin");
        let found = find_model(dir, Some(over), |_| true).unwrap();
        assert_eq!(found, over);
        assert_eq!(find_model(dir, Some(over), |p| p == Path::new("/app/ggml-base.en.bin")).unwrap(), Path::new("/app/ggml-base.en.bin"));
    }

    #[test]
    fn describe_names_the_file_or_the_fix() {
        assert_eq!(describe(Some(Path::new("/a/ggml-base.en.bin"))), "ggml-base.en.bin");
        assert!(describe(None).contains("ggml-base.en.bin"));
    }
}
