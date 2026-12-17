//! Generates a minimal provider plugin crate. `wisp-plugin-pack new` writes these files into an
//! empty directory; the result builds to `wasm32-wasip1`, packs with this CLI and answers
//! `search` with an empty result until the stub is replaced.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, ensure};
use semver::Version;
use wisp_plugin_api::Manifest;

/// Inputs of [`scaffold`].
pub struct ScaffoldOptions {
    /// Manifest `id` and `slug`; also names the crate `<id>-plugin`.
    pub id: String,
    /// Manifest display name.
    pub name: String,
    /// Manifest and crate version.
    pub version: String,
    /// Directory holding the host's `wisp-plugin-api` crate (the manifest's path dependency).
    pub api_path: PathBuf,
}

impl ScaffoldOptions {
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        version: impl Into<String>,
        api_path: PathBuf,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            version: version.into(),
            api_path,
        }
    }
}

/// Writes the plugin crate under `dir`, which must not exist or must be empty. Returns the
/// files it wrote.
pub fn scaffold(dir: &Path, options: &ScaffoldOptions) -> Result<Vec<PathBuf>> {
    let id = options.id.trim();
    crate::validate_token("id", id)?;
    ensure!(
        !options.name.trim().is_empty(),
        "the plugin name must not be empty"
    );
    Version::parse(options.version.trim())
        .with_context(|| format!("`{}` is not a semantic version", options.version))?;
    let api = fs::canonicalize(&options.api_path).with_context(|| {
        format!(
            "cannot find the wisp-plugin-api crate at {} (pass --api-path)",
            options.api_path.display()
        )
    })?;
    ensure!(
        api.join("Cargo.toml").is_file(),
        "{} does not contain Cargo.toml; pass --api-path pointing at the host's wisp-plugin-api",
        api.display()
    );
    if dir.exists() {
        ensure!(
            dir.is_dir(),
            "`{}` exists and is not a directory",
            dir.display()
        );
        ensure!(
            fs::read_dir(dir)?.next().is_none(),
            "`{}` is not empty; pass a new or empty directory",
            dir.display()
        );
    } else {
        fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    }

    let version = options.version.trim();
    let name = options.name.trim();
    let crate_name = format!("{id}-plugin");
    let crate_wasm = crate_name.replace('-', "_");
    // Windows canonicalize returns a verbatim `\\?\` path; Cargo paths stay plain forward-slash
    // absolute paths without that prefix.
    let api_display = api.to_string_lossy().replace('\\', "/");
    let api_path = api_display
        .strip_prefix("//?/")
        .unwrap_or(&api_display)
        .to_owned();
    let manifest_json = serde_json::to_string_pretty(&serde_json::json!({
        "id": id,
        "slug": id,
        "name": { "default": name },
        "version": version,
        "abi": { "major": wisp_plugin_api::ABI_MAJOR, "minor": 0 },
        "min_app_version": "0.2.0",
        "entry": "lib.wasm",
        "publisher": { "id": id, "name": name },
        "license": "AGPL-3.0-or-later",
        "declares": {
            "kind": ["provider"],
            "ops": ["search"],
            "sign_in": [],
            "capabilities": {}
        },
        "network": { "hosts": ["api.example.com"], "schemes": ["https"] },
        "secrets": [],
        "storage": { "private_dir": true, "max_bytes": 16777216 },
        "assets": {}
    }))?;
    // The manifest is the same one `wisp_describe` answers, so make sure it passes the checks
    // the host applies before writing anything else.
    let manifest: Manifest =
        serde_json::from_str(&manifest_json).context("the generated manifest is invalid")?;
    crate::validate_manifest(&manifest)?;

    let files = [
        (".gitignore", "/target\n/dist\n/package\n".to_owned()),
        (
            "Cargo.toml",
            CARGO_TOML
                .replace("@CRATE@", &crate_name)
                .replace("@VERSION@", version)
                .replace("@API@", &api_path),
        ),
        ("wisp.json", format!("{manifest_json}\n")),
        (
            "src/lib.rs",
            LIB_RS.replace("@ID@", id).replace("@CRATE@", &crate_name),
        ),
        (
            "README.md",
            README
                .replace("@ID@", id)
                .replace("@NAME@", name)
                .replace("@CRATE@", &crate_name)
                .replace("@CRATE_WASM@", &crate_wasm)
                .replace("@VERSION@", version),
        ),
    ];
    let mut written = Vec::with_capacity(files.len());
    for (relative, contents) in files {
        let path = dir.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("cannot create {}", parent.display()))?;
        }
        fs::write(&path, contents).with_context(|| format!("cannot write {}", path.display()))?;
        written.push(path);
    }
    Ok(written)
}

const CARGO_TOML: &str = r#"[package]
name = "@CRATE@"
version = "@VERSION@"
edition = "2024"
license = "AGPL-3.0-or-later"

[lib]
crate-type = ["cdylib"]
test = false
doctest = false

[dependencies]
wisp-plugin-api = { path = "@API@" }
serde = { version = "1", features = ["derive"] }
serde_json = "1"

[profile.release]
opt-level = "s"
lto = true

[workspace]
"#;

const README: &str = r#"# @NAME@

A WispMusic provider plugin generated by `wisp-plugin-pack new` from `@ID@`.

## Build and pack

`wisp-plugin-pack` lives in the host checkout (`../WispMusic` by default; adjust the paths
below if your checkout is elsewhere).

```sh
rustup target add wasm32-wasip1
cargo build --release --target wasm32-wasip1

# Stage only the files that belong in the package; the wasm entry is lib.wasm.
rm -rf package && mkdir package
cp wisp.json package/
cp target/wasm32-wasip1/release/@CRATE_WASM@.wasm package/lib.wasm

cargo run -q --manifest-path ../WispMusic/Cargo.toml -p wisp-plugin-pack -- \
  pack package -o dist/@ID@-@VERSION@.wisp --unsigned
cargo run -q --manifest-path ../WispMusic/Cargo.toml -p wisp-plugin-pack -- \
  verify dist/@ID@-@VERSION@.wisp --dev
```

PowerShell: replace the shell lines with `New-Item -ItemType Directory package`, `Copy-Item
wisp.json, target\wasm32-wasip1\release\@CRATE_WASM@.wasm package` (rename the wasm to `lib.wasm`) and
the same `cargo run ...` commands.

## Iterate without packing

The host can read `wisp.json` and the wasm entry straight from a directory. Build, put the wasm
beside the manifest, and point an `@ID@.dev` sidecar in the plugin folder at this crate:

```sh
rustup target add wasm32-wasip1
cargo build --release --target wasm32-wasip1
cp target/wasm32-wasip1/release/@CRATE_WASM@.wasm lib.wasm
mkdir -p ../WispMusic/wisp/plugins
printf '%s\n' "$(pwd)" > ../WispMusic/wisp/plugins/@ID@.dev
```

A running WispMusic watches the manifest and `lib.wasm` of linked development folders (and the
`@ID@.dev` sidecar itself) and hot-swaps a second or two after they change, so each iteration is
`cargo build ... && cp ... lib.wasm`. No `.wisp` packing, `.current` or signature is involved.
Remove `@ID@.dev` (or click Uninstall in **Settings → Provider plugins**; only the sidecar and
its disabled marker are removed) to stop; this source directory is left alone. The sidecar holds
one path per file, absolute or relative to the plugin folder, and lines starting with `#` are
comments.

## Call ops without the app

```sh
cargo run -q --manifest-path ../WispMusic/Cargo.toml -p wisp-plugin-pack -- \
  call dist/@ID@-@VERSION@.wisp search --arg '{"query":"hello"}'
```

`call` runs the packaged wasm with a development host: it enforces `wisp.json`'s network policy,
keeps secrets/config in memory (seed them with `--secret key=value` / `--config key=value`) and
prints the reply. A plugin error reply (`{"code": …, "message": …}`) exits non-zero.

## Install into the running host

Copy `dist/@ID@-@VERSION@.wisp` into `../WispMusic/wisp/plugins/`, point `@ID@.current` at its
file name, and a running WispMusic reloads the folder on its own (or use **Settings → Provider
plugins → Reload**):

```sh
cp dist/@ID@-@VERSION@.wisp ../WispMusic/wisp/plugins/
printf '@ID@-@VERSION@.wisp\n' > ../WispMusic/wisp/plugins/@ID@.current
```

## Where to look next

- `wisp.json` is both the package manifest and what `wisp_describe` returns; edit it here.
- `src/lib.rs` holds `call` (replace the `search` stub) and `WasmHost`, the bindings to the
  host imports (`http`, secrets, config, storage, logs, clock, randomness).
- Op numbers and DTOs: `../WispMusic/src/crates/wisp-plugin-api/src/ops.rs` and `dto.rs`.
- Manifest schema: `wisp-plugin-pack schema -o manifest.schema.json`, then add
  `"$schema": "./manifest.schema.json"` to `wisp.json` for editor validation.
- Full guide: `Wispplugin/docs/plugin-development.md` and `docs/plugin-abi-1.0.md`.
"#;

const LIB_RS: &str = r#"//! @ID@ provider data plane and the wasm entry points the host calls.
//! Generated by `wisp-plugin-pack new`; see README.md for the build steps.

use std::alloc::{Layout, alloc, dealloc};

use wisp_plugin_api::{
    ErrorCode, Host, HttpRequest, HttpResponse, LogLevel, PluginError, SearchArgs, SearchReply,
    ops,
};

/// The manifest is embedded from `wisp.json`, so the host sees exactly what the package declares.
const MANIFEST: &str = include_str!("../wisp.json");

// Host imports (the `env` module). Calls are synchronous and no pointer outlives one call.
#[link(wasm_import_module = "env")]
unsafe extern "C" {
    fn wisp_log(level: u32, ptr: u32, len: u32);
    fn wisp_now_ms() -> i64;
    fn wisp_random_bytes(ptr: u32, len: u32) -> i32;
    fn wisp_secret_get(key_ptr: u32, key_len: u32, out_ptr: u32, out_cap: u32) -> i32;
    fn wisp_secret_set(key_ptr: u32, key_len: u32, value_ptr: u32, value_len: u32) -> i32;
    fn wisp_config_get(key_ptr: u32, key_len: u32, out_ptr: u32, out_cap: u32) -> i32;
    fn wisp_config_set(key_ptr: u32, key_len: u32, value_ptr: u32, value_len: u32) -> i32;
    fn wisp_storage_get(key_ptr: u32, key_len: u32, out_ptr: u32, out_cap: u32) -> i32;
    fn wisp_storage_set(key_ptr: u32, key_len: u32, value_ptr: u32, value_len: u32) -> i32;
    fn wisp_storage_delete(key_ptr: u32, key_len: u32) -> i32;
    fn wisp_http(req_ptr: u32, req_len: u32, out_ptr: u32, out_cap: u32) -> i64;
}

struct WasmHost;

impl Host for WasmHost {
    fn http(&self, request: HttpRequest) -> Result<HttpResponse, PluginError> {
        let request = serde_json::to_vec(&request).map_err(|error| {
            PluginError::new(
                ErrorCode::Internal,
                format!("cannot encode the host request: {error}"),
            )
        })?;
        let mut capacity = 1024 * 1024;
        loop {
            let mut out = vec![0u8; capacity];
            let rc = unsafe {
                wisp_http(
                    request.as_ptr() as u32,
                    request.len() as u32,
                    out.as_mut_ptr() as u32,
                    out.len() as u32,
                )
            };
            if rc >= 0 {
                out.truncate(rc as usize);
                return serde_json::from_slice(&out).map_err(|error| {
                    PluginError::new(
                        ErrorCode::Internal,
                        format!("cannot decode the host response: {error}"),
                    )
                });
            }
            if rc == -3 && capacity < 16 * 1024 * 1024 {
                capacity *= 2;
                continue;
            }
            let code = match rc {
                -1 => ErrorCode::BadRequest,
                _ => ErrorCode::Network,
            };
            return Err(PluginError::new(code, format!("host http failed ({rc})")));
        }
    }

    fn secret_get(&self, key: &str) -> Option<String> {
        fetch(|out, cap| unsafe {
            wisp_secret_get(key.as_ptr() as u32, key.len() as u32, out as u32, cap)
        })
        .and_then(|bytes| String::from_utf8(bytes).ok())
    }

    fn secret_set(&self, key: &str, value: &str) -> Result<(), PluginError> {
        let rc = unsafe {
            wisp_secret_set(
                key.as_ptr() as u32,
                key.len() as u32,
                value.as_ptr() as u32,
                value.len() as u32,
            )
        };
        status("wisp_secret_set", rc)
    }

    fn config_get(&self, key: &str) -> Option<String> {
        fetch(|out, cap| unsafe {
            wisp_config_get(key.as_ptr() as u32, key.len() as u32, out as u32, cap)
        })
        .and_then(|bytes| String::from_utf8(bytes).ok())
    }

    fn config_set(&self, key: &str, value: &str) -> Result<(), PluginError> {
        let rc = unsafe {
            wisp_config_set(
                key.as_ptr() as u32,
                key.len() as u32,
                value.as_ptr() as u32,
                value.len() as u32,
            )
        };
        status("wisp_config_set", rc)
    }

    fn storage_read(&self, key: &str) -> Option<Vec<u8>> {
        fetch(|out, cap| unsafe {
            wisp_storage_get(key.as_ptr() as u32, key.len() as u32, out as u32, cap)
        })
    }

    fn storage_write(&self, key: &str, bytes: &[u8]) -> Result<(), PluginError> {
        let rc = unsafe {
            wisp_storage_set(
                key.as_ptr() as u32,
                key.len() as u32,
                bytes.as_ptr() as u32,
                bytes.len() as u32,
            )
        };
        status("wisp_storage_set", rc)
    }

    fn storage_delete(&self, key: &str) -> Result<(), PluginError> {
        let rc = unsafe { wisp_storage_delete(key.as_ptr() as u32, key.len() as u32) };
        status("wisp_storage_delete", rc)
    }

    fn now_ms(&self) -> u64 {
        let millis = unsafe { wisp_now_ms() };
        if millis < 0 { 0 } else { millis as u64 }
    }

    fn random_bytes(&self, len: usize) -> Vec<u8> {
        if len == 0 {
            return Vec::new();
        }
        let mut bytes = vec![0u8; len];
        let rc = unsafe { wisp_random_bytes(bytes.as_mut_ptr() as u32, len as u32) };
        match rc {
            0 => bytes,
            _ => Vec::new(),
        }
    }

    fn log(&self, level: LogLevel, message: &str) {
        let level = match level {
            LogLevel::Error => 0,
            LogLevel::Warn => 1,
            LogLevel::Info => 2,
            LogLevel::Debug => 3,
            LogLevel::Trace => 4,
        };
        unsafe { wisp_log(level, message.as_ptr() as u32, message.len() as u32) };
    }
}

/// Reads a variable-length host value into a growing buffer: `-3` asks for a bigger buffer,
/// `-2` means the key is absent and `-4` is a host failure.
fn fetch(mut call: impl FnMut(*mut u8, u32) -> i32) -> Option<Vec<u8>> {
    let mut capacity = 4096;
    loop {
        let mut out = vec![0u8; capacity];
        let rc = call(out.as_mut_ptr(), out.len() as u32);
        if rc >= 0 {
            out.truncate(rc as usize);
            return Some(out);
        }
        if rc == -3 && capacity < 4 * 1024 * 1024 {
            capacity *= 2;
            continue;
        }
        return None;
    }
}

fn status(op: &str, rc: i32) -> Result<(), PluginError> {
    if rc == 0 {
        return Ok(());
    }
    let code = match rc {
        -1 | -2 => ErrorCode::BadRequest,
        -3 => ErrorCode::TooLarge,
        _ => ErrorCode::Internal,
    };
    Err(PluginError::new(code, format!("{op} failed ({rc})")))
}

/// Dispatches one op. Replace the stub below with the service's real API calls through `host`.
fn call(host: &dyn Host, op: u32, arg: &[u8]) -> Vec<u8> {
    match op {
        ops::music_api::SEARCH => match serde_json::from_slice::<SearchArgs>(arg) {
            Ok(args) => reply(search(host, &args)),
            Err(error) => reply::<SearchReply>(Err(PluginError::new(
                ErrorCode::BadRequest,
                format!("bad search arguments: {error}"),
            ))),
        },
        _ => reply::<serde_json::Value>(Err(PluginError::unsupported(format!(
            "op {op:#06x} is not implemented"
        )))),
    }
}

fn search(host: &dyn Host, args: &SearchArgs) -> Result<SearchReply, PluginError> {
    // Example of a real request; replace with your provider's endpoint and parsing:
    //
    // let response = host.http(HttpRequest {
    //     method: wisp_plugin_api::HttpMethod::Get,
    //     url: format!("https://api.example.com/search?q={}", args.query),
    //     headers: Vec::new(),
    //     body: None,
    //     timeout_ms: Some(10_000),
    // })?;
    // if response.status != 200 { return Err(PluginError::new(ErrorCode::Network, ...)); }
    let _ = (host, args);
    Ok(SearchReply::default())
}

fn reply<T: serde::Serialize>(result: Result<T, PluginError>) -> Vec<u8> {
    match result {
        Ok(value) => serde_json::to_vec(&value),
        Err(error) => serde_json::to_vec(&error),
    }
    .expect("a reply is serializable")
}

fn layout(total: usize) -> Layout {
    Layout::from_size_align(total, 4).expect("the allocation layout is valid")
}

fn alloc_with_header(len: u32) -> u32 {
    let total = match usize::try_from(len).ok().and_then(|len| len.checked_add(4)) {
        Some(total) => total,
        None => return 0,
    };
    let pointer = unsafe { alloc(layout(total)) };
    if pointer.is_null() {
        return 0;
    }
    unsafe { std::ptr::write(pointer as *mut u32, total as u32) };
    (pointer as u32) + 4
}

#[unsafe(no_mangle)]
pub extern "C" fn wisp_alloc(len: u32) -> u32 {
    alloc_with_header(len)
}

#[unsafe(no_mangle)]
pub extern "C" fn wisp_free(ptr: u32) {
    if ptr < 4 {
        return;
    }
    let header = (ptr - 4) as *mut u8;
    let total = unsafe { std::ptr::read(header as *const u32) } as usize;
    if total < 4 {
        return;
    }
    unsafe { dealloc(header, layout(total)) };
}

fn reply_bytes(bytes: &[u8]) -> u32 {
    let len = bytes.len() as u32;
    let pointer = alloc_with_header(len + 4);
    if pointer == 0 {
        return 0;
    }
    unsafe {
        std::ptr::write(pointer as *mut u32, len);
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), (pointer + 4) as *mut u8, bytes.len());
    }
    pointer
}

#[unsafe(no_mangle)]
pub extern "C" fn wisp_describe() -> u32 {
    reply_bytes(MANIFEST.as_bytes())
}

#[unsafe(no_mangle)]
pub extern "C" fn wisp_call(op: u32, arg_ptr: u32, arg_len: u32) -> u32 {
    let arg = if arg_len == 0 {
        &[][..]
    } else {
        unsafe { std::slice::from_raw_parts(arg_ptr as *const u8, arg_len as usize) }
    };
    reply_bytes(&call(&WasmHost, op, arg))
}
"#;
