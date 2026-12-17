use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{Ed25519KeyPair, KeyPair};
use wisp_plugin_api::{
    ErrorCode, Host, HttpMethod, HttpRequest, HttpResponse, LogLevel, PluginError,
};
use wisp_plugin_host::{PolicyHost, Runtime};
use wisp_plugin_pack::{
    InstallOptions, Method, ScaffoldOptions, VerifyOptions, install, list, load, pack_dir,
    rollback, scaffold, write_wisp,
};

#[derive(Parser)]
#[command(
    name = "wisp-plugin-pack",
    version,
    about = "Pack, verify and install WispMusic provider plugins"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Generate an Ed25519 signing key pair for a plugin package.
    Keygen {
        /// Directory that receives plugin-key.bin and plugin-key.pub.
        #[arg(long)]
        out: PathBuf,
        /// Replace the files when they already exist.
        #[arg(long)]
        force: bool,
    },
    /// Create a minimal provider plugin crate from the built-in scaffold.
    New {
        /// Directory to create the plugin in; must not exist or be empty.
        dir: PathBuf,
        /// Manifest id and slug (default: the directory name, sanitised).
        #[arg(long)]
        id: Option<String>,
        /// Manifest display name (default: the id).
        #[arg(long)]
        name: Option<String>,
        /// Initial manifest and crate version.
        #[arg(long, default_value = "0.1.0")]
        version: String,
        /// Path to the host's wisp-plugin-api crate (default: this CLI's own checkout).
        #[arg(long)]
        api_path: Option<PathBuf>,
    },
    /// Print the wisp.json JSON Schema (draft 2020-12).
    Schema {
        /// Write the schema to this file instead of stdout.
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Build a `.wisp` from a source tree.
    Pack {
        /// Directory containing wisp.json and the plugin files.
        dir: PathBuf,
        /// Output `.wisp` path.
        #[arg(short, long)]
        out: PathBuf,
        /// Ed25519 private key: a 32-byte seed (raw or hex) or a PKCS#8 document.
        #[arg(long)]
        key: Option<PathBuf>,
        /// Build an unsigned development package. Never use this for distribution.
        #[arg(long, conflicts_with = "key")]
        unsigned: bool,
    },
    /// Check the container, signature, manifest and every entry digest.
    Verify {
        package: PathBuf,
        /// Trusted Ed25519 public key (32 raw bytes or 64 hex characters).
        #[arg(long)]
        pubkey: Option<PathBuf>,
        /// Accept zip side-loads and unsigned packages.
        #[arg(long)]
        dev: bool,
    },
    /// Print a package's manifest, entries and declared capabilities.
    Inspect {
        package: PathBuf,
        /// Accept zip side-loads as well as .wisp containers.
        #[arg(long)]
        dev: bool,
        /// Print the same information as machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Call one op on a packaged plugin with a development host, without the app.
    Call {
        package: PathBuf,
        /// Op number (decimal or 0x-prefixed) or name from ops.rs (`search`, `lyrics.search`, …).
        op: String,
        /// JSON argument passed to the op; defaults to {}.
        #[arg(long)]
        arg: Option<String>,
        /// Read the JSON argument from this file (`-` for stdin).
        #[arg(long)]
        arg_file: Option<PathBuf>,
        /// Seed a secret for the call (repeatable): --secret cookie=...
        #[arg(long = "secret")]
        secrets: Vec<String>,
        /// Seed a plugin config key for the call (repeatable): --config key=value
        #[arg(long = "config")]
        configs: Vec<String>,
        /// Accept zip side-loads as well as .wisp containers.
        #[arg(long)]
        dev: bool,
    },
    /// Verify and install a package under <plugins-dir>/<id>/<version>.
    Install {
        package: PathBuf,
        /// Trusted Ed25519 public key (32 raw bytes or 64 hex characters).
        #[arg(long)]
        pubkey: Option<PathBuf>,
        /// Plugin root; defaults to the app's data directory.
        #[arg(long)]
        plugins_dir: Option<PathBuf>,
        /// Accept zip side-loads and unsigned packages.
        #[arg(long)]
        dev: bool,
        /// Allow installing a version older than CURRENT.
        #[arg(long)]
        allow_downgrade: bool,
    },
    /// Print the installed providers and their active versions.
    List {
        #[arg(long)]
        plugins_dir: Option<PathBuf>,
    },
    /// Point CURRENT at the newest version other than the active one.
    Rollback {
        id: String,
        #[arg(long)]
        plugins_dir: Option<PathBuf>,
    },
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    match Cli::parse().command {
        Command::Keygen { out, force } => {
            let seed_path = out.join("plugin-key.bin");
            let public_path = out.join("plugin-key.pub");
            if !force && (seed_path.exists() || public_path.exists()) {
                bail!(
                    "{} already holds a plugin key; pass --force to replace it",
                    out.display()
                );
            }
            fs::create_dir_all(&out)?;
            let mut seed = [0u8; 32];
            SystemRandom::new()
                .fill(&mut seed)
                .map_err(|_| anyhow::anyhow!("the system random source is unavailable"))?;
            let key_pair = Ed25519KeyPair::from_seed_unchecked(&seed)
                .map_err(|error| anyhow::anyhow!("cannot build the Ed25519 key: {error:?}"))?;
            fs::write(&seed_path, seed)?;
            fs::write(&public_path, key_pair.public_key().as_ref())?;
            println!("private key -> {}", seed_path.display());
            println!("public key  -> {}", public_path.display());
        }
        Command::New {
            dir,
            id,
            name,
            version,
            api_path,
        } => {
            let id = id.unwrap_or_else(|| default_id(&dir));
            let name = name.unwrap_or_else(|| id.clone());
            let api_path = api_path.unwrap_or_else(default_api_path);
            let files = scaffold(&dir, &ScaffoldOptions::new(id, name, version, api_path))?;
            println!("created a provider plugin in {}", dir.display());
            for file in files {
                println!("  {}", file.display());
            }
            println!("next: follow its README to build, pack and call the ops.");
        }
        Command::Schema { output } => {
            let schema = wisp_plugin_api::MANIFEST_SCHEMA;
            match output {
                Some(path) => {
                    fs::write(&path, schema)
                        .with_context(|| format!("cannot write {}", path.display()))?;
                    println!("wrote the manifest schema to {}", path.display());
                }
                None => {
                    print!("{schema}");
                    if !schema.ends_with('\n') {
                        println!();
                    }
                }
            }
        }
        Command::Pack {
            dir,
            out,
            key,
            unsigned,
        } => {
            if !unsigned && key.is_none() {
                bail!("packing a distribution package needs --key (or --unsigned for a dev build)");
            }
            let key = key.as_deref().map(read_key).transpose()?;
            let package = pack_dir(&dir, key.as_deref())?;
            write_wisp(&package, &out)?;
            println!(
                "packed {} {} ({} entries, {}) -> {}",
                package.manifest.id,
                package.manifest.version,
                package.entries.len(),
                if package.signed { "signed" } else { "unsigned" },
                out.display()
            );
        }
        Command::Verify {
            package,
            pubkey,
            dev,
        } => {
            let options = VerifyOptions {
                public_key: pubkey.as_deref().map(read_public_key).transpose()?,
                allow_unsigned: dev,
                allow_zip: dev,
                skip_signature: false,
            };
            let package = load(&package, &options)?;
            println!(
                "verified {} {} abi={}.{} ({} entries, {})",
                package.manifest.id,
                package.manifest.version,
                package.manifest.abi.major,
                package.manifest.abi.minor,
                package.entries.len(),
                if package.signed { "signed" } else { "unsigned" }
            );
        }
        Command::Inspect { package, dev, json } => {
            let package = load(
                &package,
                &VerifyOptions {
                    public_key: None,
                    allow_unsigned: true,
                    allow_zip: dev,
                    skip_signature: true,
                },
            )?;
            if json {
                let entries: Vec<serde_json::Value> = package
                    .entries
                    .iter()
                    .map(|entry| {
                        serde_json::json!({
                            "name": entry.name,
                            "bytes": entry.raw.len(),
                            "sha256": hex(&entry.sha256),
                            "method": match entry.method {
                                Method::Store => "store",
                                Method::Deflate => "deflate",
                            },
                        })
                    })
                    .collect();
                let report = serde_json::json!({
                    "manifest": package.manifest,
                    "signed": package.signed,
                    "entries": entries,
                });
                println!("{}", serde_json::to_string_pretty(&report)?);
                return Ok(());
            }
            let manifest = &package.manifest;
            println!("id: {}", manifest.id);
            println!("slug: {}", manifest.slug);
            println!("name: {}", manifest.name.default);
            println!("version: {}", manifest.version);
            println!("abi: {}.{}", manifest.abi.major, manifest.abi.minor);
            println!("min_app_version: {}", manifest.min_app_version);
            println!("entry: {}", manifest.entry);
            println!(
                "publisher: {} ({})",
                manifest.publisher.name, manifest.publisher.id
            );
            println!("license: {}", manifest.license);
            if let Some(homepage) = &manifest.homepage {
                println!("homepage: {homepage}");
            }
            if let Some(update) = &manifest.update {
                println!("update: {update}");
            }
            println!("signed: {}", package.signed);
            println!(
                "kind: {}",
                if manifest.declares.kind.is_empty() {
                    "(none)".to_owned()
                } else {
                    manifest.declares.kind.join(", ")
                }
            );
            println!(
                "ops ({}): {}",
                manifest.declares.ops.len(),
                manifest.declares.ops.join(", ")
            );
            println!(
                "sign_in: {}",
                if manifest.declares.sign_in.is_empty() {
                    "(host defaults)".to_owned()
                } else {
                    manifest.declares.sign_in.join(", ")
                }
            );
            println!("network hosts: {}", manifest.network.hosts.join(", "));
            println!("network schemes: {}", manifest.network.schemes.join(", "));
            println!(
                "secrets: {}",
                if manifest.secrets.is_empty() {
                    "(none)".to_owned()
                } else {
                    manifest.secrets.join(", ")
                }
            );
            println!(
                "storage: private_dir={} max_bytes={}",
                manifest.storage.private_dir, manifest.storage.max_bytes
            );
            println!("entries ({}):", package.entries.len());
            for entry in &package.entries {
                println!("  {}\t{} raw bytes", entry.name, entry.raw.len());
            }
        }
        Command::Call {
            package,
            op,
            arg,
            arg_file,
            secrets,
            configs,
            dev,
        } => call_op(&package, &op, arg, arg_file, &secrets, &configs, dev)?,
        Command::Install {
            package,
            pubkey,
            plugins_dir,
            dev,
            allow_downgrade,
        } => {
            let plugins_dir = plugins_dir.unwrap_or_else(default_plugins_dir);
            let installed = install(
                &package,
                &InstallOptions {
                    plugins_dir,
                    verify: VerifyOptions {
                        public_key: pubkey.as_deref().map(read_public_key).transpose()?,
                        allow_unsigned: dev,
                        allow_zip: dev,
                        skip_signature: false,
                    },
                    allow_downgrade,
                },
            )?;
            println!(
                "installed {} {} abi={} -> {}",
                installed.id,
                installed.version,
                installed.abi,
                installed.path.display()
            );
        }
        Command::List { plugins_dir } => {
            let installed = list(&plugins_dir.unwrap_or_else(default_plugins_dir))?;
            if installed.is_empty() {
                println!("no plugins installed");
            }
            for plugin in installed {
                println!(
                    "{}\t{}\tabi={}\t{}\t{}",
                    plugin.id,
                    plugin.version,
                    plugin.abi,
                    plugin.publisher,
                    plugin.path.display()
                );
            }
        }
        Command::Rollback { id, plugins_dir } => {
            let restored = rollback(&plugins_dir.unwrap_or_else(default_plugins_dir), &id)?;
            println!(
                "rolled {} back to {} ({})",
                restored.id,
                restored.version,
                restored.path.display()
            );
        }
    }
    Ok(())
}

fn read_key(path: &Path) -> Result<Vec<u8>> {
    std::fs::read(path).with_context(|| format!("cannot read the key {}", path.display()))
}

fn read_public_key(path: &Path) -> Result<Vec<u8>> {
    read_key(path)
}

fn default_plugins_dir() -> PathBuf {
    if let Some(base) = std::env::var_os("LOCALAPPDATA") {
        return PathBuf::from(base).join("wisp").join("plugins");
    }
    if let Some(base) = std::env::var_os("XDG_DATA_HOME") {
        return PathBuf::from(base).join("wisp").join("plugins");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("wisp")
            .join("plugins");
    }
    PathBuf::from("plugins")
}

fn default_id(dir: &Path) -> String {
    let raw = dir
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("provider")
        .to_ascii_lowercase();
    let cleaned: String = raw
        .chars()
        .map(|ch| match ch {
            'a'..='z' | '0'..='9' | '.' | '_' | '-' => ch,
            _ => '-',
        })
        .collect();
    let trimmed = cleaned.trim_matches(|ch| ch == '-' || ch == '.');
    let truncated = &trimmed[..trimmed.len().min(64)];
    let id = truncated.trim_matches(|ch| ch == '-' || ch == '.');
    match id.is_empty() {
        true => "provider".to_owned(),
        false => id.to_owned(),
    }
}

fn default_api_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../wisp-plugin-api")
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;

    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut out, byte| {
            let _ = write!(out, "{byte:02x}");
            out
        })
}

fn parse_op(raw: &str) -> Result<u32> {
    let raw = raw.trim();
    if let Some(hex) = raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")) {
        return u32::from_str_radix(hex, 16)
            .with_context(|| format!("`{raw}` is not a hexadecimal op number"));
    }
    if !raw.is_empty() && raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return raw
            .parse::<u32>()
            .with_context(|| format!("`{raw}` is not an op number"));
    }
    wisp_plugin_api::ops::by_name(raw).with_context(|| {
        format!("unknown op `{raw}`; pass a number or a name such as search or stream_resolve")
    })
}

fn call_op(
    package: &Path,
    raw_op: &str,
    arg: Option<String>,
    arg_file: Option<PathBuf>,
    secrets: &[String],
    configs: &[String],
    dev: bool,
) -> Result<()> {
    let op = parse_op(raw_op)?;
    let arg = match (arg, arg_file) {
        (Some(_), Some(_)) => bail!("pass either --arg or --arg-file, not both"),
        (Some(arg), None) => arg,
        (None, Some(file)) if file == Path::new("-") => {
            let mut text = String::new();
            std::io::Read::read_to_string(&mut std::io::stdin(), &mut text)
                .context("cannot read the argument from stdin")?;
            text
        }
        (None, Some(file)) => {
            fs::read_to_string(&file).with_context(|| format!("cannot read {}", file.display()))?
        }
        (None, None) => "{}".to_owned(),
    };
    let loaded = load(
        package,
        &VerifyOptions {
            public_key: None,
            allow_unsigned: true,
            allow_zip: dev,
            skip_signature: true,
        },
    )?;
    let entry = loaded
        .entry(&loaded.manifest.entry)
        .with_context(|| format!("the manifest entry `{}` is missing", loaded.manifest.entry))?;
    // reqwest's rustls backend needs a process-wide crypto provider before the client builds.
    let _ = rustls::crypto::ring::default_provider().install_default();
    let host = CliHost::new(&loaded.manifest, secrets, configs)?;
    let policy = Arc::new(PolicyHost::new(loaded.manifest.clone(), Arc::new(host)));
    let runtime = Runtime::new();
    let mut plugin = runtime
        .load_with_host(&entry.raw, policy)
        .with_context(|| format!("{} does not instantiate", loaded.manifest.id))?;
    plugin
        .describe()
        .with_context(|| format!("{} does not answer describe()", loaded.manifest.id))?;
    let reply = plugin
        .call(op, &arg)
        .with_context(|| format!("op `{raw_op}` ({op:#06x}) failed"))?;
    let value = serde_json::from_str::<serde_json::Value>(&reply).ok();
    match &value {
        Some(value) => println!("{}", serde_json::to_string_pretty(value)?),
        None => println!("{reply}"),
    }
    if let Some(value) = value
        && value.get("code").is_some()
        && let Ok(error) = serde_json::from_value::<PluginError>(value)
    {
        bail!("plugin returned {:?}: {}", error.code, error.message);
    }
    Ok(())
}

fn pairs(flag: &str, values: &[String]) -> Result<HashMap<String, String>> {
    let mut map = HashMap::new();
    for value in values {
        let Some((key, val)) = value.split_once('=') else {
            bail!("{flag} expects key=value, got `{value}`");
        };
        map.insert(key.to_owned(), val.to_owned());
    }
    Ok(map)
}

/// The development host behind `call`: real HTTP through reqwest (manifest policy is still
/// applied by [`PolicyHost`] around it), secrets/config/storage kept in memory for one call,
/// host clock and RNG, and plugin logs printed to stderr.
struct CliHost {
    http: reqwest::blocking::Client,
    secrets: Mutex<HashMap<String, String>>,
    configs: Mutex<HashMap<String, String>>,
    storage: Mutex<HashMap<String, Vec<u8>>>,
}

impl CliHost {
    fn new(
        manifest: &wisp_plugin_api::Manifest,
        secrets: &[String],
        configs: &[String],
    ) -> Result<Self> {
        let http = reqwest::blocking::Client::builder()
            .redirect(reqwest::redirect::Policy::limited(
                manifest.network.redirects as usize,
            ))
            .build()
            .context("cannot build the HTTP client for the development host")?;
        Ok(Self {
            http,
            secrets: Mutex::new(pairs("--secret", secrets)?),
            configs: Mutex::new(pairs("--config", configs)?),
            storage: Mutex::new(HashMap::new()),
        })
    }
}

impl Host for CliHost {
    fn http(&self, request: HttpRequest) -> std::result::Result<HttpResponse, PluginError> {
        let method = match request.method {
            HttpMethod::Get => reqwest::Method::GET,
            HttpMethod::Post => reqwest::Method::POST,
        };
        let mut builder = self.http.request(method, &request.url);
        for header in &request.headers {
            builder = builder.header(&header.name, &header.value);
        }
        if let Some(timeout) = request.timeout_ms {
            builder = builder.timeout(Duration::from_millis(timeout));
        }
        if let Some(body) = request.body {
            builder = builder.body(body);
        }
        let response = builder.send().map_err(|error| {
            let code = match error.is_timeout() {
                true => ErrorCode::Timeout,
                false => ErrorCode::Network,
            };
            PluginError::new(code, error.to_string())
        })?;
        let status = response.status().as_u16();
        let headers = response
            .headers()
            .iter()
            .filter_map(|(name, value)| {
                value.to_str().ok().map(|value| wisp_plugin_api::Header {
                    name: name.as_str().to_owned(),
                    value: value.to_owned(),
                })
            })
            .collect();
        let body = response
            .bytes()
            .map_err(|error| PluginError::new(ErrorCode::Network, error.to_string()))?
            .to_vec();
        Ok(HttpResponse {
            status,
            headers,
            body,
        })
    }

    fn secret_get(&self, key: &str) -> Option<String> {
        self.secrets.lock().ok()?.get(key).cloned()
    }

    fn secret_set(&self, key: &str, value: &str) -> std::result::Result<(), PluginError> {
        self.secrets
            .lock()
            .map_err(|_| PluginError::new(ErrorCode::Internal, "secret map poisoned"))?
            .insert(key.to_owned(), value.to_owned());
        Ok(())
    }

    fn config_get(&self, key: &str) -> Option<String> {
        self.configs.lock().ok()?.get(key).cloned()
    }

    fn config_set(&self, key: &str, value: &str) -> std::result::Result<(), PluginError> {
        self.configs
            .lock()
            .map_err(|_| PluginError::new(ErrorCode::Internal, "config map poisoned"))?
            .insert(key.to_owned(), value.to_owned());
        Ok(())
    }

    fn storage_read(&self, key: &str) -> Option<Vec<u8>> {
        self.storage.lock().ok()?.get(key).cloned()
    }

    fn storage_write(&self, key: &str, bytes: &[u8]) -> std::result::Result<(), PluginError> {
        self.storage
            .lock()
            .map_err(|_| PluginError::new(ErrorCode::Internal, "storage map poisoned"))?
            .insert(key.to_owned(), bytes.to_vec());
        Ok(())
    }

    fn storage_delete(&self, key: &str) -> std::result::Result<(), PluginError> {
        self.storage
            .lock()
            .map_err(|_| PluginError::new(ErrorCode::Internal, "storage map poisoned"))?
            .remove(key);
        Ok(())
    }

    fn now_ms(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_millis() as u64)
            .unwrap_or(0)
    }

    fn random_bytes(&self, len: usize) -> Vec<u8> {
        let mut bytes = vec![0u8; len];
        match SystemRandom::new().fill(&mut bytes) {
            Ok(()) => bytes,
            Err(_) => Vec::new(),
        }
    }

    fn log(&self, level: LogLevel, message: &str) {
        eprintln!("[plugin {level:?}] {message}");
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{default_id, hex, parse_op};

    #[test]
    fn default_ids_are_sanitised_dir_names() {
        assert_eq!(default_id(Path::new("my-provider")), "my-provider");
        assert_eq!(default_id(Path::new(r"C:\work\My Provider")), "my-provider");
        assert_eq!(default_id(Path::new("...")), "provider");
        let long = "a".repeat(80);
        assert_eq!(default_id(Path::new(&long)).len(), 64);
    }

    #[test]
    fn ops_accept_names_hex_and_decimal() {
        assert_eq!(parse_op("search").expect("search"), 0x0121);
        assert_eq!(parse_op("lyrics.search").expect("lyrics.search"), 0x0301);
        assert_eq!(
            parse_op("  stream_resolve ").expect("stream_resolve"),
            0x0400
        );
        assert_eq!(parse_op("0x0400").expect("hex"), 0x0400);
        assert_eq!(parse_op("289").expect("decimal"), 0x0121);
        assert!(parse_op("not_an_op").is_err());
        assert!(parse_op("0xZZ").is_err());
    }

    #[test]
    fn hashes_print_as_lowercase_hex() {
        assert_eq!(hex(&[0x0a, 0xff, 0x00]), "0aff00");
    }
}
