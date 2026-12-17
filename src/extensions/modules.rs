//! WebKit's isolated worlds cannot import extension URLs, even when a file is public.
//! Link literal runtime.getURL imports on the package worker. Only read package files,
//! never fetch code via the page (which could supply its own service worker response).
use super::package;
use anyhow::{Context, Result, ensure};
use regex::Regex;
use serde_json::json;
use std::{collections::BTreeSet, path::Path, sync::LazyLock};

pub(super) fn link(dir: &Path, source: String) -> Result<String> {
    if !source.contains("import(") || !source.contains("runtime.getURL") {
        return Ok(source);
    }
    static ENTRY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"\bimport\(\s*(?:browser|chrome)\.runtime\.getURL\(\s*["']([/\w.\-]+)["']\s*\)\s*\)"#).unwrap()
    });
    let mut pending = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut budget = 16 * 1024 * 1024;
    let mut result = String::new();
    let mut pos = 0;
    for cap in ENTRY.captures_iter(&source) {
        let path = package::relative(&cap[1]);
        ensure!(package::safe(path), "Invalid module path");
        let span = cap.get(0).unwrap();
        result.push_str(&source[pos..span.start()]);
        result.push_str(&format!("Promise.resolve().then(()=>__load({}))", json!(path)));
        pos = span.end();
        pending.insert(path.to_owned());
        ensure!(pending.len() <= 1024, "Too many modules");
    }
    if pos == 0 {
        return Ok(source);
    }
    result.push_str(&source[pos..]);
    let mut bundle = String::from(
        r#"(()=>{"use strict";
const __cache = new Map(), __files = new Map();
function __load(path) {
    if (__cache.has(path)) return __cache.get(path);
    const exports = Object.create(null);
    __cache.set(path, exports);
    const factory = __files.get(path);
    factory(exports, browser.runtime.getURL(path));
    return exports;
}
"#,
    );
    while let Some(path) = pending.pop_first() {
        seen.insert(path.clone());
        let code = package::text(dir, &path)?;
        ensure!(code.len() <= budget, "Module graph too large");
        budget -= code.len();
        let body = module(&path, &code, |dependency| {
            if !seen.contains(&dependency) {
                pending.insert(dependency);
            }
            ensure!(seen.len() + pending.len() <= 1024, "Too many modules");
            Ok(())
        })?;
        bundle.push_str(&format!("__files.set({},function(__exports,__url){{\n{body}\n}});\n", json!(path)));
        ensure!(bundle.len() <= 16 * 1024 * 1024, "Module bundle too large");
    }
    Ok(format!("{bundle}\n{result}\n}})()"))
}

// Packagers typically emit one import/export declaration per line. Leave other
// syntax alone so unsupported declarations fail to compile in the isolated world.
fn module(path: &str, source: &str, mut include: impl FnMut(String) -> Result<()>) -> Result<String> {
    static IMPORT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"^(?:import|export)\s+(?:(.*?)\s+from\s+)?["'](\.{1,2}/[^"']+)["'];?\s*$"#).unwrap()
    });
    static DECL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^export ((?:const|let|var|class|(?:async )?function) ([$\w]+))").unwrap());
    let base = url::Url::parse("r3dext://package/")?.join(path)?;
    let mut body = String::new();
    for line in source.lines() {
        ensure!(body.len() <= 16 * 1024 * 1024, "Module too large");
        let line = line.trim_end();
        if let Some(cap) = IMPORT.captures(line) {
            let url = base.join(&cap[2])?;
            let name = url.path().strip_prefix('/').context("Invalid module")?;
            ensure!(package::safe(name), "Invalid module");
            include(name.to_owned())?;
            let load = format!("__load({})", json!(name));
            let spec = cap.get(1).map(|s| s.as_str()).unwrap_or("");
            if line.starts_with("export ") {
                body.push_str(&format!("{{const dep={load};"));
                for pair in spec.trim_matches(['{', '}']).split(',').map(str::trim) {
                    let (local, alias) = pair.split_once(" as ").unwrap_or((pair, pair));
                    ensure!(body.len() <= 16 * 1024 * 1024, "Module too large");
                    body.push_str(&format!("__exports[{}]=dep[{}];", json!(alias), json!(local)));
                }
                body.push('}');
                continue;
            }
            if spec.is_empty() {
                body.push_str(&format!("{load};"));
            }
            if let Some(default) = spec.split(',').next().filter(|s| !s.is_empty() && !s.starts_with(['{', '*'])) {
                body.push_str(&format!("const {default}={load}.default;"));
            }
            if let Some((_, named)) = spec.split_once('{') {
                body.push_str(&format!("const {{{}={load};", named.replace(" as ", ":")));
            }
            if let Some((_, alias)) = spec.split_once("* as ") {
                body.push_str(&format!("const {alias}={load};"));
            }
        } else if let Some(exports) =
            line.strip_prefix("export {").and_then(|s| s.trim_end_matches(';').strip_suffix('}'))
        {
            for pair in exports.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                ensure!(body.len() <= 16 * 1024 * 1024, "Module too large");
                let (local, name) = pair.split_once(" as ").unwrap_or((pair, pair));
                body.push_str(&format!(
                    "Object.defineProperty(__exports,{},{{enumerable:true,get:()=>{local}}});",
                    json!(name)
                ));
            }
        } else if let Some(value) = line.strip_prefix("export default ") {
            body.push_str(&format!("__exports.default={value}"));
        } else if let Some(c) = DECL.captures(line) {
            body.push_str(&format!(
                "Object.defineProperty(__exports,{},{{enumerable:true,get:()=>{}}});{}",
                json!(&c[2]),
                &c[2],
                &line[7..]
            ));
        } else {
            body.push_str(line);
        }
        body.push('\n');
    }
    Ok(body.replace("import.meta.url", "__url"))
}

#[test]
fn package_modules_cannot_load_arbitrary_files() {
    let dir = tempfile::tempdir().unwrap();
    let import = |path: &str| link(dir.path(), format!("import(chrome.runtime.getURL({}))", json!(path)));
    assert!(import("../outside.js").is_err());
    assert!(import("missing.js").is_err());
    std::fs::write(dir.path().join("a.js"), "import './a.js';\nexport const one = 1;").unwrap();
    assert_eq!(import("a.js").unwrap().matches("__files.set(").count(), 1);
}
