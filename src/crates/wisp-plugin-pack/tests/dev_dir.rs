use std::fs;
use std::path::Path;

use tempfile::TempDir;
use wisp_plugin_pack::{
    VerifyOptions, load, load_dir, read_dir_entry, read_dir_manifest, write_wisp,
};

fn source(dir: &Path, entry: &str) -> anyhow::Result<()> {
    fs::create_dir_all(dir.join("icons"))?;
    fs::write(
        dir.join("wisp.json"),
        format!(
            r##"{{
  "id": "demo",
  "slug": "demo",
  "name": {{ "default": "Demo" }},
  "version": "1.0.0",
  "abi": {{ "major": 1, "minor": 0 }},
  "min_app_version": "0.2.0",
  "entry": "{entry}",
  "publisher": {{ "id": "wisp-official", "name": "WispMusic" }},
  "license": "MIT",
  "declares": {{ "kind": ["provider"], "ops": ["search"] }},
  "network": {{ "hosts": ["api.example.com"], "schemes": ["https"] }},
  "storage": {{ "private_dir": true, "max_bytes": 16777216 }},
  "assets": {{ "icon": "icons/demo.svg" }}
}}"##
        ),
    )?;
    fs::write(dir.join("lib.wasm"), b"wasm bytes")?;
    fs::write(dir.join("icons/demo.svg"), b"<svg/>")?;
    Ok(())
}

#[test]
fn a_source_directory_loads_without_packing() -> anyhow::Result<()> {
    let temp = TempDir::new()?;
    let root = temp.path().join("dev");
    source(&root, "lib.wasm")?;

    let (manifest, bytes) = read_dir_manifest(&root)?;
    assert_eq!(manifest.id, "demo");
    assert_eq!(bytes, fs::read(root.join("wisp.json"))?);
    assert_eq!(
        read_dir_entry(&root, "icons/demo.svg")?,
        Some(b"<svg/>".to_vec())
    );
    assert_eq!(read_dir_entry(&root, "missing.txt")?, None);

    let package = load_dir(&root)?;
    assert_eq!(package.manifest.id, "demo");
    assert!(!package.signed);
    assert_eq!(package.entries.len(), 2);
    assert_eq!(
        package.entry("lib.wasm").expect("the entry").raw,
        b"wasm bytes"
    );
    // A directory-loaded package still packs like any other if a container is needed.
    let out = temp.path().join("demo.wisp");
    write_wisp(&package, &out)?;
    let round = load(
        &out,
        &VerifyOptions {
            allow_unsigned: true,
            ..VerifyOptions::default()
        },
    )?;
    assert_eq!(round.manifest, package.manifest);
    Ok(())
}

#[test]
fn a_missing_or_rejected_entry_never_leaves_the_directory() -> anyhow::Result<()> {
    let temp = TempDir::new()?;
    let root = temp.path().join("dev");
    source(&root, "lib.wasm")?;
    fs::remove_file(root.join("lib.wasm"))?;
    let error = load_dir(&root).expect_err("a missing wasm entry is refused");
    assert!(format!("{error:#}").contains("lib.wasm"), "{error:#}");
    let error = read_dir_manifest(&root).expect_err("a missing wasm entry is refused");
    assert!(format!("{error:#}").contains("lib.wasm"), "{error:#}");

    let escaped = temp.path().join("escaped");
    source(&escaped, "../outside.wasm")?;
    let error = read_dir_manifest(&escaped).expect_err("`..` entries are refused");
    assert!(format!("{error:#}").contains(".."), "{error:#}");
    let error = read_dir_entry(&escaped, "../outside.wasm").expect_err("`..` entries are refused");
    assert!(format!("{error:#}").contains(".."), "{error:#}");

    let missing_root = temp.path().join("not-there");
    assert!(read_dir_manifest(&missing_root).is_err());
    let not_a_dir = temp.path().join("file.txt");
    fs::write(&not_a_dir, b"x")?;
    assert!(read_dir_manifest(&not_a_dir).is_err());
    Ok(())
}
