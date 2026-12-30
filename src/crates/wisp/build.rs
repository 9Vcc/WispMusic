use std::collections::hash_map::DefaultHasher;
use std::env;
use std::fs;
use std::hash::Hasher as _;
use std::io::Write;
use std::path::PathBuf;
use std::process::Command;

use flate2::Compression;
use flate2::write::GzEncoder;

fn main() {
    branch();
    fonts();

    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let icon = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/windows/wisp.ico"
        );
        println!("cargo:rerun-if-changed={icon}");
        let mut resource = winresource::WindowsResource::new();
        resource.set_icon(icon);
        resource.set("ProductName", "WispMusic");
        resource.set("FileDescription", "WispMusic");
        resource.compile().expect("cannot embed the windows icon");
        if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
            // The portable executable runs from Downloads, where a file a website saved could pass
            // for one of the system's libraries.
            println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
        }
    }
}

fn fonts() {
    let assets = workspace().join("assets/fonts");
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("cargo sets the output"));

    // Font files are large and compress well; embed gzip copies and inflate them when the app
    // starts, so the binary keeps the same faces at roughly two thirds of their size.
    let mut rows = String::new();
    for item in embed::folder(&assets, "ttf") {
        let bytes = fs::read(&item.file)
            .unwrap_or_else(|error| panic!("cannot read {}: {error}", item.file.display()));
        let compressed = out_dir.join(format!("{}.gz", item.name));
        let stamp_file = out_dir.join(format!("{}.stamp", item.name));
        // The script reruns when HEAD moves as well as when the fonts change; keep the compressed
        // copy while its source bytes still hash the same so best compression is not paid again.
        let mut hasher = DefaultHasher::new();
        hasher.write(&bytes);
        let stamp = format!("{:016x}:{}", hasher.finish(), bytes.len());
        let fresh = compressed.exists()
            && fs::read_to_string(&stamp_file).ok().as_deref() == Some(stamp.as_str());
        if !fresh {
            let mut encoder = GzEncoder::new(Vec::new(), Compression::best());
            encoder
                .write_all(&bytes)
                .unwrap_or_else(|error| panic!("cannot compress {}: {error}", item.file.display()));
            fs::write(
                &compressed,
                encoder.finish().expect("cannot finish the font stream"),
            )
            .expect("cannot write a compressed font");
            fs::write(&stamp_file, stamp).expect("cannot write the font stamp");
        }
        let path = compressed.to_str().expect("a utf-8 output path");
        rows.push_str(&format!(
            "    (\"fonts/{}.ttf\", include_bytes!({path:?}).as_slice()),\n",
            item.name
        ));
    }
    let source = format!("const FONTS: &[(&str, &[u8])] = &[\n{rows}];\n");

    let out = out_dir.join("fonts.rs");
    fs::write(&out, source).expect("cannot write the font registry");
    // 必须监听字体目录：否则新增/更换字体不会触发重跑，新字体永远嵌不进包里。
    println!(
        "cargo:rerun-if-changed={}",
        assets.display()
    );
    println!("cargo:rerun-if-changed=build.rs");
}

/// Compiles the checkout's branch into a debug build as `WISP_BRANCH`, where the title bar's dev
/// badge shows it. The branch comes from `WISP_BRANCH` set for the build, else from
/// `RBUILD_BRANCH`, which rbuild sets on the buildbox where the copy has no `.git`, else from git.
/// Empty values are skipped. A release build, a detached head or a missing git leave it unset.
fn branch() {
    if env::var_os("CARGO_CFG_DEBUG_ASSERTIONS").is_none() {
        return;
    }

    println!("cargo:rerun-if-env-changed=WISP_BRANCH");
    println!("cargo:rerun-if-env-changed=RBUILD_BRANCH");

    // HEAD is rewritten when another branch is checked out, in a worktree as in the main checkout.
    if let Some(head) = git(&["rev-parse", "--path-format=absolute", "--git-path", "HEAD"]) {
        println!("cargo:rerun-if-changed={head}");
    }
    let branch = variable("WISP_BRANCH")
        .or_else(|| variable("RBUILD_BRANCH"))
        .or_else(|| git(&["symbolic-ref", "--quiet", "--short", "HEAD"]));
    if let Some(branch) = branch {
        println!("cargo:rustc-env=WISP_BRANCH={branch}");
    }
}

/// Reads an environment variable the build was given, or `None` when it is unset or empty.
fn variable(name: &str) -> Option<String> {
    env::var(name).ok().filter(|value| !value.is_empty())
}

/// Runs git in the crate's folder and returns its trimmed output, or `None` when git is missing,
/// the source is not a checkout or the command fails.
fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(env::var_os("CARGO_MANIFEST_DIR")?)
        .output()
        .ok()?;
    let text = String::from_utf8(output.stdout).ok()?;
    let text = text.trim();
    (output.status.success() && !text.is_empty()).then(|| text.to_owned())
}

/// The workspace root, taken from the crate's own manifest directory without touching the
/// filesystem, since `canonicalize` fails on a shared drive inside a Windows VM.
fn workspace() -> PathBuf {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("cargo names the crate"));
    manifest
        .ancestors()
        .nth(2)
        .expect("the crate lives two levels under the workspace")
        .to_path_buf()
}
