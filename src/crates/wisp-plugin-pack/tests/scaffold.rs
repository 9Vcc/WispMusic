use std::fs;
use std::path::PathBuf;

use tempfile::TempDir;
use wisp_plugin_pack::{ScaffoldOptions, scaffold};

fn api_path() -> PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../wisp-plugin-api")
}

#[test]
fn the_scaffold_writes_a_plugin_crate_that_packs() -> anyhow::Result<()> {
    let temp = TempDir::new()?;
    let dir = temp.path().join("my-provider");
    let files = scaffold(
        &dir,
        &ScaffoldOptions::new("myprovider", "My Provider", "0.1.0", api_path()),
    )?;
    assert_eq!(files.len(), 5);
    for name in [
        ".gitignore",
        "Cargo.toml",
        "wisp.json",
        "src/lib.rs",
        "README.md",
    ] {
        assert!(dir.join(name).is_file(), "{name} is missing");
    }
    let manifest: wisp_plugin_api::Manifest =
        serde_json::from_slice(&fs::read(dir.join("wisp.json"))?)?;
    assert_eq!(manifest.id, "myprovider");
    assert_eq!(manifest.slug, "myprovider");
    assert_eq!(manifest.name.default, "My Provider");
    assert_eq!(manifest.version, "0.1.0");
    assert_eq!(manifest.entry, "lib.wasm");
    assert_eq!(manifest.declares.ops, ["search"]);

    let cargo = fs::read_to_string(dir.join("Cargo.toml"))?;
    assert!(cargo.contains("name = \"myprovider-plugin\""), "{cargo}");
    assert!(cargo.contains("crate-type = [\"cdylib\"]"), "{cargo}");
    assert!(cargo.contains("wisp-plugin-api = { path = "), "{cargo}");
    let lib = fs::read_to_string(dir.join("src/lib.rs"))?;
    for symbol in [
        "fn wisp_describe",
        "fn wisp_call",
        "fn wisp_alloc",
        "fn wisp_free",
        "music_api::SEARCH",
    ] {
        assert!(lib.contains(symbol), "the scaffold misses `{symbol}`");
    }
    let readme = fs::read_to_string(dir.join("README.md"))?;
    assert!(readme.contains("myprovider-0.1.0.wisp"), "{readme}");
    assert!(readme.contains("myprovider.dev"), "{readme}");
    assert!(readme.contains("wisp-plugin-pack"), "{readme}");
    Ok(())
}

#[test]
fn the_scaffold_refuses_occupied_directories_and_bad_inputs() -> anyhow::Result<()> {
    let temp = TempDir::new()?;
    let dir = temp.path().join("busy");
    fs::create_dir_all(&dir)?;
    fs::write(dir.join("notes.txt"), "keep me")?;
    let error = scaffold(
        &dir,
        &ScaffoldOptions::new("demo", "Demo", "0.1.0", api_path()),
    )
    .expect_err("a non-empty directory is refused");
    assert!(format!("{error:#}").contains("not empty"), "{error:#}");
    assert_eq!(fs::read_to_string(dir.join("notes.txt"))?, "keep me");

    let other = temp.path().join("bad");
    let error = scaffold(
        &other,
        &ScaffoldOptions::new("bad id", "Bad", "0.1.0", api_path()),
    )
    .expect_err("invalid ids are refused");
    assert!(
        format!("{error:#}").contains("invalid character"),
        "{error:#}"
    );
    assert!(
        !other.exists(),
        "nothing is written for a rejected scaffold"
    );

    let error = scaffold(
        &other,
        &ScaffoldOptions::new("demo", "Demo", "not-a-version", api_path()),
    )
    .expect_err("bad versions are refused");
    assert!(format!("{error:#}").contains("semantic"), "{error:#}");

    let error = scaffold(
        &other,
        &ScaffoldOptions::new("demo", "Demo", "0.1.0", temp.path().join("missing-api")),
    )
    .expect_err("a missing api path is refused");
    assert!(
        format!("{error:#}").contains("wisp-plugin-api"),
        "{error:#}"
    );
    Ok(())
}
