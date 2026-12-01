//! Entry pages and page views must read the same path, so every side normalizes with this. Case
//! is kept on purpose: entry pages were never lowercased and stored data must not move. Query
//! strings, fragments and length limits are up to the caller.

pub const NON_PAGE_EXTENSIONS: &[&str] = &[
    // images
    "jpg",
    "jpeg",
    "png",
    "apng",
    "gif",
    "bmp",
    "webp",
    "svg",
    "tif",
    "tiff",
    "avif",
    "ico",
    // documents
    "css",
    "js",
    "js.map",
    "json",
    "pdf",
    "doc",
    "docx",
    "xls",
    "xlsx",
    "ppt",
    "pptx",
    "txt",
    "csv",
    "xml",
    "yaml",
    // media
    "mp3",
    "wav",
    "flac",
    "mp4",
    "avi",
    "mov",
    "mkv",
    "webm",
    "ogg",
    "wmv",
    // archive
    "zip",
    "tar",
    "gz",
    "7z",
    "rar",
    "bak",
    "sql",
    "tgz",
    // server
    "env",
    "ini",
    "sh",
    "inc",
    "exe",
    "settings",
    "back",
    "fileupload",
    "conf",
];

/// Strips one trailing slash (except for `/`). Returns `None` for paths of files that are no
/// pages (images, assets, documents, ...).
pub fn normalize(path: Option<&str>) -> Option<String> {
    let path = path?;
    let path = match path.strip_suffix('/') {
        Some(stripped) if path != "/" => stripped,
        _ => path,
    };

    if has_non_page_extension(path) {
        return None;
    }

    Some(path.to_owned())
}

/// Matches only a dotted extension of the last path segment, so slugs that merely end in those
/// letters (`/accept-json`, `/commit-hash`, `/holding-you-back`) stay pages.
pub fn has_non_page_extension(path: &str) -> bool {
    let last_segment = path.rsplit('/').next().unwrap_or(path).to_lowercase();

    NON_PAGE_EXTENSIONS.iter().any(|extension| {
        last_segment
            .strip_suffix(extension)
            .is_some_and(|rest| rest.ends_with('.'))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_page_paths() {
        let cases: [(Option<&str>, Option<&str>); 18] = [
            (Some("/"), Some("/")),
            (Some("/pricing"), Some("/pricing")),
            (Some("/pricing/"), Some("/pricing")),
            (Some("/pricing//"), Some("/pricing/")),
            (Some("/Blog/Hello"), Some("/Blog/Hello")),
            (None, None),
            (Some("/report.pdf"), None),
            (Some("/IMAGE.PNG"), None),
            (Some("/build/app.js.map"), None),
            (Some("/.env"), None),
            (Some("/assets/feed.xml"), None),
            (Some("/deploy.sh/"), None),
            (Some("logo.svg"), None),
            (Some("/daily/accept-json"), Some("/daily/accept-json")),
            (Some("/daily/pin-to-a-commit-hash"), Some("/daily/pin-to-a-commit-hash")),
            (Some("/daily/holding-you-back"), Some("/daily/holding-you-back")),
            (Some("/events/laracon-conf"), Some("/events/laracon-conf")),
            (Some("/files.zip/overview"), Some("/files.zip/overview")),
        ];

        for (path, expected) in cases {
            assert_eq!(normalize(path).as_deref(), expected, "{path:?}");
        }
    }
}
