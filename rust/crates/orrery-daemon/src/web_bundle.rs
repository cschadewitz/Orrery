//! The dashboard's web bundle (#2008): the Rust side of `@orrery/dashboard/embedded`.
//!
//! packages/dashboard/scripts/embed.js folds the built page into one module, `dist/embedded.js`, once
//! the files keep the policy the daemon serves them under. That module's `FILES` table has each file's
//! path, content type, SHA-256 and bytes, and it is JSON, so this reads the table out of the module: the
//! files, content types and ETags are the TypeScript daemon's own.
//!
//! It is looked for where the TypeScript daemon has it:
//!
//! 1. in the checkout that the CLI runs from, as last built;
//! 2. in this program, which carries the copy that its own checkout held when it was compiled
//!    (build.rs), for a release, where the CLI is one file.
//!
//! Neither is needed to compile or to serve: without a bundle the daemon answers 503 under
//! `/dashboard/`.

use std::borrow::Cow;
use std::path::Path;
use std::rc::Rc;

use indexmap::IndexMap;
use orrery_dashboard::dashboard::options::{AssetSource, DashboardAsset};
use orrery_js::{buffer, json};
use orrery_sys::fs::sync as fs;

/// Where a checkout has the module, from its root.
const BUILT: &str = "packages/dashboard/dist/embedded.js";

/// The module this program carries, or nothing.
const CARRIED: &str = include_str!(concat!(env!("OUT_DIR"), "/dashboard-embedded.js"));

/// The files by path, with no leading slash.
#[derive(Debug, PartialEq, Eq)]
pub struct WebBundle(IndexMap<String, DashboardAsset>);

impl AssetSource for WebBundle {
    fn get(&self, path: &str) -> Option<DashboardAsset> {
        self.0.get(path).cloned()
    }
}

impl WebBundle {
    /// The files of a module that embed.js wrote. `None` for any other text.
    pub fn parse(module: &str) -> Option<WebBundle> {
        let table = module
            .lines()
            .find_map(|line| line.strip_prefix("const FILES = new Map(")?.strip_suffix(");"))?;
        let table = json::parse(table).ok()?;
        let files = table.as_array()?.iter().map(|file| {
            let entry = file.get(1)?;
            let text = |at: usize| entry.get(at)?.as_str();
            let asset = DashboardAsset {
                content_type: Cow::Owned(text(0)?.to_owned()),
                hash: Cow::Owned(text(1)?.to_owned()),
                bytes: buffer::from_base64(text(2)?).into(),
            };
            Some((file.get(0)?.as_str()?.to_owned(), asset))
        });
        files.collect::<Option<_>>().map(WebBundle)
    }

    pub fn paths(&self) -> impl Iterator<Item = &str> {
        self.0.keys().map(String::as_str)
    }
}

/// The web bundle for a daemon whose CLI's own files are at `assets`, if it has a CLI.
pub fn find_web_bundle(assets: Option<&str>) -> Option<Rc<dyn AssetSource>> {
    let built = || WebBundle::parse(&fs::read_text(Path::new(assets?).join(BUILT)).ok()?);
    let bundle = built().or_else(|| WebBundle::parse(CARRIED))?;
    Some(Rc::new(bundle))
}

#[cfg(test)]
mod tests {
    use orrery_base::{Json, json};
    use orrery_sys::crypto::sha256_hex;
    use orrery_testkit::TempWorkspace;
    use orrery_vectors::Answer;
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn reads_the_files_as_the_module_gives_them() {
        orrery_vectors::load("dashboard/embedded.files").check(|case| {
            let module: String = case.input();
            let bundle = WebBundle::parse(&module).unwrap();
            let files: Vec<Json> = bundle
                .paths()
                .map(|path| {
                    let asset = bundle.get(path).unwrap();
                    json!({
                        "path": path,
                        "contentType": asset.content_type,
                        "hash": asset.hash,
                        "bytes": buffer::to_base64(&asset.bytes),
                    })
                })
                .collect();
            assert_eq!(bundle.get("assets/none.js"), None);
            Answer::Output(json::stringify(&files))
        });
    }

    #[test]
    fn is_none_for_a_text_that_is_not_the_module() {
        for text in [
            "",
            "export const assets = {};",
            "const FILES = new Map([[\"index.html\"]]);",
            "const FILES = new Map(nonsense);",
        ] {
            assert_eq!(WebBundle::parse(text), None, "{text:?}");
        }
    }

    #[test]
    fn a_checkout_serves_what_it_last_built() {
        let checkout = TempWorkspace::new();
        let assets = checkout.path().to_str().unwrap();
        // Before it is built, there is only what this program carries, which is nothing in a checkout
        // that never built it.
        let carried = find_web_bundle(Some(assets)).is_some();
        assert_eq!(carried, find_web_bundle(None).is_some());
        assert_eq!(carried, !CARRIED.is_empty());
        let module = r#"const FILES = new Map([["index.html",["text/html; charset=utf-8","y","PHA+"]]]);"#;
        checkout.write(BUILT, module);
        let shell = find_web_bundle(Some(assets)).unwrap().get("index.html").unwrap();
        assert_eq!(&*shell.bytes, b"<p>");
        assert_eq!((&*shell.content_type, &*shell.hash), ("text/html; charset=utf-8", "y"));
    }

    /// `is the built bundle's files once packages/dashboard is built`
    #[test]
    fn carries_the_built_page_once_it_is_built() {
        if CARRIED.is_empty() {
            return;
        }
        let bundle = WebBundle::parse(CARRIED).unwrap();
        let shell = bundle.get("index.html").unwrap();
        assert_eq!(shell.content_type, "text/html; charset=utf-8");
        assert!(buffer::to_utf8(&shell.bytes).contains("/dashboard/assets/"));
        for path in bundle.paths() {
            let asset = bundle.get(path).unwrap();
            assert_eq!(asset.hash, sha256_hex(&asset.bytes), "{path}");
        }
    }
}
