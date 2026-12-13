use axum::http::{HeaderMap, header};
use axum::response::{IntoResponse, Response};
use flate2::Compression;
use flate2::write::GzEncoder;
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::io::Write;
use std::sync::LazyLock;

const CSS_TYPE: &str = "text/css; charset=utf-8";
const JS_TYPE: &str = "text/javascript; charset=utf-8";
const WOFF2_TYPE: &str = "font/woff2";
const IMMUTABLE: &str = "public, max-age=31536000, immutable";

pub(crate) struct StaticAsset {
    pub href: String,
    content_type: &'static str,
    raw: Cow<'static, [u8]>,
    gzip: Vec<u8>,
}

impl StaticAsset {
    fn from_bytes(
        name: &str,
        ext: &str,
        content_type: &'static str,
        raw: Cow<'static, [u8]>,
    ) -> Self {
        let digest = Sha256::digest(&*raw);
        let mut hash = String::with_capacity(12);
        for byte in &digest[..6] {
            use std::fmt::Write as _;
            let _ = write!(&mut hash, "{byte:02x}");
        }
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        let gzip = if encoder.write_all(&raw).is_ok() {
            encoder.finish().unwrap_or_default()
        } else {
            Vec::new()
        };
        Self {
            href: format!("/assets/{name}-{hash}.{ext}"),
            content_type,
            raw,
            gzip,
        }
    }

    fn new(name: &str, ext: &str, content_type: &'static str, raw: &'static str) -> Self {
        Self::from_bytes(name, ext, content_type, Cow::Borrowed(raw.as_bytes()))
    }

    // Already-compressed binary assets such as WOFF2 fonts are served as-is
    // with no extra gzip pass.
    fn precompressed(
        name: &str,
        ext: &str,
        content_type: &'static str,
        raw: &'static [u8],
    ) -> Self {
        let digest = Sha256::digest(raw);
        let mut hash = String::with_capacity(12);
        for byte in &digest[..6] {
            use std::fmt::Write as _;
            let _ = write!(&mut hash, "{byte:02x}");
        }
        Self {
            href: format!("/assets/{name}-{hash}.{ext}"),
            content_type,
            raw: Cow::Borrowed(raw),
            gzip: Vec::new(),
        }
    }

    fn css_with_assets(name: &str, source: &'static str, assets: &[(&str, &StaticAsset)]) -> Self {
        if assets.is_empty() {
            return Self::new(name, "css", CSS_TYPE, source);
        }
        let mut rewritten = source.to_string();
        for (spec, target) in assets {
            let from = format!("url(\"{spec}\")");
            assert!(
                rewritten.contains(&from),
                "missing asset {spec:?} in static CSS {name}"
            );
            rewritten = rewritten.replace(&from, &format!("url(\"{}\")", target.href));
        }
        Self::from_bytes(name, "css", CSS_TYPE, Cow::Owned(rewritten.into_bytes()))
    }

    // Rewrites relative ES module import specifiers to their content-hashed
    // `/assets/...` URLs before hashing and gzipping, so any change in a child
    // module busts the hash of every importer without inline import maps.
    fn js_module(name: &str, source: &'static str, imports: &[(&str, &StaticAsset)]) -> Self {
        if imports.is_empty() {
            return Self::new(name, "js", JS_TYPE, source);
        }
        let mut matched = vec![false; imports.len()];
        let mut rewritten = String::with_capacity(source.len());
        for line in source.split_inclusive('\n') {
            let trimmed = line.trim_start();
            if is_import_line(trimmed) {
                let mut updated = line.to_string();
                for (i, (spec, target)) in imports.iter().enumerate() {
                    let from = format!("from \"{spec}\"");
                    if updated.contains(&from) {
                        matched[i] = true;
                        updated = updated.replace(&from, &format!("from \"{}\"", target.href));
                    }
                }
                rewritten.push_str(&updated);
            } else {
                rewritten.push_str(line);
            }
        }
        for (ok, (spec, _)) in matched.into_iter().zip(imports) {
            assert!(ok, "missing import {spec:?} in static JS module {name}");
        }
        Self::from_bytes(name, "js", JS_TYPE, Cow::Owned(rewritten.into_bytes()))
    }

    pub(crate) fn serve(&'static self, headers: &HeaderMap) -> Response {
        if !self.gzip.is_empty() && accepts_gzip(headers) {
            (
                [
                    (header::CONTENT_TYPE, self.content_type),
                    (header::CONTENT_ENCODING, "gzip"),
                    (header::VARY, "Accept-Encoding"),
                    (header::CACHE_CONTROL, IMMUTABLE),
                    (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                ],
                self.gzip.as_slice(),
            )
                .into_response()
        } else {
            (
                [
                    (header::CONTENT_TYPE, self.content_type),
                    (header::VARY, "Accept-Encoding"),
                    (header::CACHE_CONTROL, IMMUTABLE),
                    (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                ],
                self.raw.as_ref(),
            )
                .into_response()
        }
    }
}

fn is_import_line(trimmed: &str) -> bool {
    trimmed.starts_with("import ")
        || trimmed.starts_with("import{")
        || trimmed.starts_with("export ")
        || trimmed.starts_with("export{")
        || trimmed.starts_with("} from ")
        || trimmed.starts_with("}from ")
}

pub(crate) fn accepts_gzip(headers: &HeaderMap) -> bool {
    let mut allowed = false;
    for value in headers.get_all(header::ACCEPT_ENCODING) {
        let Ok(text) = value.to_str() else {
            continue;
        };
        for part in text.split(',') {
            let mut segs = part.split(';');
            let enc = segs.next().unwrap_or("").trim();
            if !enc.eq_ignore_ascii_case("gzip") {
                continue;
            }
            let mut q_valid = true;
            for param in segs {
                let trimmed = param.trim();
                if let Some(q) = trimmed
                    .strip_prefix("q=")
                    .or_else(|| trimmed.strip_prefix("Q="))
                {
                    let parsed = q.trim().parse::<f32>().ok();
                    if !parsed.is_some_and(|v| v.is_finite() && v > 0.0) {
                        q_valid = false;
                    }
                }
            }
            if !q_valid {
                return false;
            }
            allowed = true;
        }
    }
    allowed
}

pub(crate) static NOTO_NASKH_ARABIC: LazyLock<StaticAsset> = LazyLock::new(|| {
    StaticAsset::precompressed(
        "noto-naskh-arabic-v44",
        "woff2",
        WOFF2_TYPE,
        include_bytes!("../assets/noto-naskh-arabic-v44.woff2"),
    )
});

pub(crate) static NOTO_SANS_ARABIC: LazyLock<StaticAsset> = LazyLock::new(|| {
    StaticAsset::precompressed(
        "noto-sans-arabic-v33",
        "woff2",
        WOFF2_TYPE,
        include_bytes!("../assets/noto-sans-arabic-v33.woff2"),
    )
});

pub(crate) static STYLE: LazyLock<StaticAsset> = LazyLock::new(|| {
    StaticAsset::css_with_assets(
        "style",
        include_str!("../templates/style.css"),
        &[
            ("./noto-naskh-arabic-v44.woff2", &NOTO_NASKH_ARABIC),
            ("./noto-sans-arabic-v33.woff2", &NOTO_SANS_ARABIC),
        ],
    )
});

pub(crate) static BASE_JS: LazyLock<StaticAsset> =
    LazyLock::new(|| StaticAsset::new("base", "js", JS_TYPE, include_str!("../templates/base.js")));

// Runs before the first paint, so the theme and the sidebar's width are
// right from the start.
pub(crate) static SHELL_JS: LazyLock<StaticAsset> = LazyLock::new(|| {
    StaticAsset::new(
        "shell",
        "js",
        JS_TYPE,
        include_str!("../templates/shell.js"),
    )
});

pub(crate) static UI_FEEDBACK_JS: LazyLock<StaticAsset> = LazyLock::new(|| {
    StaticAsset::new(
        "ui-feedback",
        "js",
        JS_TYPE,
        include_str!("../templates/ui-feedback.js"),
    )
});

pub(crate) static INSPECTOR_JS: LazyLock<StaticAsset> = LazyLock::new(|| {
    StaticAsset::new(
        "inspector",
        "js",
        JS_TYPE,
        include_str!("../templates/inspector.js"),
    )
});

static DOC_SHARED_JS: LazyLock<StaticAsset> = LazyLock::new(|| {
    StaticAsset::js_module(
        "doc-shared",
        include_str!("../templates/doc/shared.js"),
        &[],
    )
});

static DOC_ZOOM_JS: LazyLock<StaticAsset> = LazyLock::new(|| {
    StaticAsset::js_module("doc-zoom", include_str!("../templates/doc/zoom.js"), &[])
});

static DOC_DIFF_JS: LazyLock<StaticAsset> = LazyLock::new(|| {
    StaticAsset::js_module("doc-diff", include_str!("../templates/doc/diff.js"), &[])
});

static DOC_ANCHORS_JS: LazyLock<StaticAsset> = LazyLock::new(|| {
    StaticAsset::js_module(
        "doc-anchors",
        include_str!("../templates/doc/anchors.js"),
        &[("./shared.js", &DOC_SHARED_JS)],
    )
});

static DOC_TOC_JS: LazyLock<StaticAsset> = LazyLock::new(|| {
    StaticAsset::js_module(
        "doc-toc",
        include_str!("../templates/doc/toc.js"),
        &[("./shared.js", &DOC_SHARED_JS)],
    )
});

static DOC_QUESTIONS_JS: LazyLock<StaticAsset> = LazyLock::new(|| {
    StaticAsset::js_module(
        "doc-questions",
        include_str!("../templates/doc/questions.js"),
        &[("./shared.js", &DOC_SHARED_JS)],
    )
});

static DOC_COMMENTS_JS: LazyLock<StaticAsset> = LazyLock::new(|| {
    StaticAsset::js_module(
        "doc-comments",
        include_str!("../templates/doc/comments.js"),
        &[("./shared.js", &DOC_SHARED_JS)],
    )
});

pub(crate) static DOC_JS: LazyLock<StaticAsset> = LazyLock::new(|| {
    StaticAsset::js_module(
        "doc",
        include_str!("../templates/doc.js"),
        &[
            ("./doc/anchors.js", &DOC_ANCHORS_JS),
            ("./doc/comments.js", &DOC_COMMENTS_JS),
            ("./doc/diff.js", &DOC_DIFF_JS),
            ("./doc/questions.js", &DOC_QUESTIONS_JS),
            ("./doc/shared.js", &DOC_SHARED_JS),
            ("./doc/toc.js", &DOC_TOC_JS),
            ("./doc/zoom.js", &DOC_ZOOM_JS),
        ],
    )
});

pub(crate) fn all() -> [&'static StaticAsset; 15] {
    [
        &NOTO_NASKH_ARABIC,
        &NOTO_SANS_ARABIC,
        &STYLE,
        &BASE_JS,
        &SHELL_JS,
        &UI_FEEDBACK_JS,
        &INSPECTOR_JS,
        &DOC_SHARED_JS,
        &DOC_ZOOM_JS,
        &DOC_DIFF_JS,
        &DOC_ANCHORS_JS,
        &DOC_TOC_JS,
        &DOC_QUESTIONS_JS,
        &DOC_COMMENTS_JS,
        &DOC_JS,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn accepts_gzip_respects_q_values_and_repeated_headers() {
        let mut h = HeaderMap::new();
        h.insert(header::ACCEPT_ENCODING, "br, gzip".parse().unwrap());
        assert!(accepts_gzip(&h));

        h.insert(header::ACCEPT_ENCODING, "gzip;q=0.5".parse().unwrap());
        assert!(accepts_gzip(&h));

        for rejected in [
            "gzip;q=0",
            "gzip;q=-1",
            "gzip;q=bad",
            "gzip;q=NaN",
            "br, deflate",
        ] {
            h.insert(header::ACCEPT_ENCODING, rejected.parse().unwrap());
            assert!(!accepts_gzip(&h), "{rejected}");
        }

        h.clear();
        h.append(header::ACCEPT_ENCODING, "br".parse().unwrap());
        h.append(header::ACCEPT_ENCODING, "gzip".parse().unwrap());
        assert!(accepts_gzip(&h));

        h.append(header::ACCEPT_ENCODING, "gzip;q=0".parse().unwrap());
        assert!(!accepts_gzip(&h));
    }

    #[test]
    fn static_assets_have_distinct_content_hashed_urls() {
        let assets = all();
        let mut hrefs = BTreeSet::new();
        for asset in assets {
            assert!(asset.href.starts_with("/assets/"), "{}", asset.href);
            assert!(
                hrefs.insert(asset.href.as_str()),
                "duplicate {}",
                asset.href
            );
            assert!(!asset.raw.is_empty(), "{}", asset.href);
            if asset.content_type == WOFF2_TYPE {
                assert!(asset.gzip.is_empty(), "{}", asset.href);
                assert!(asset.raw.starts_with(b"wOF2"), "{}", asset.href);
            } else {
                assert!(!asset.gzip.is_empty(), "{}", asset.href);
            }
        }

        let style_text = std::str::from_utf8(&STYLE.raw).unwrap();
        for bad in ["url(\"./", "url('./", "url(\"../", "url('../"] {
            assert!(
                !style_text.contains(bad),
                "unrewritten relative url in {}",
                STYLE.href
            );
        }
        assert!(style_text.contains(&format!("url(\"{}\")", NOTO_NASKH_ARABIC.href)));
        assert!(style_text.contains(&format!("url(\"{}\")", NOTO_SANS_ARABIC.href)));

        for asset in assets {
            if asset.content_type != JS_TYPE {
                continue;
            }
            let text = std::str::from_utf8(&asset.raw).unwrap();
            for bad in ["import(\"./", "import('./", "import(\"../", "import('../"] {
                assert!(
                    !text.contains(bad),
                    "unrewritten relative dynamic import in {}",
                    asset.href
                );
            }
            for line in text.lines() {
                let trimmed = line.trim_start();
                if !is_import_line(trimmed) {
                    continue;
                }
                for bad in ["\"./", "'./", "\"../", "'../"] {
                    assert!(
                        !trimmed.contains(bad),
                        "unrewritten relative import in {}: {trimmed}",
                        asset.href
                    );
                }
                let Some((_, rest)) = trimmed.split_once("from \"") else {
                    continue;
                };
                let target = rest.split('"').next().unwrap_or("");
                assert!(
                    hrefs.contains(target),
                    "unknown import target {target:?} in {}",
                    asset.href
                );
            }
        }
    }

    #[test]
    fn js_module_rewrites_multiline_imports_without_touching_comments() {
        let child = StaticAsset::js_module("child", "export var x = 1;\n", &[]);
        let parent = StaticAsset::js_module(
            "parent",
            "// from \"./child.js\"\nimport {\n  x,\n} from \"./child.js\";\n",
            &[("./child.js", &child)],
        );
        let text = std::str::from_utf8(&parent.raw).unwrap();
        assert!(text.contains("// from \"./child.js\"\n"), "{text}");
        assert!(
            text.contains(&format!("}} from \"{}\";\n", child.href)),
            "{text}"
        );
    }
}
