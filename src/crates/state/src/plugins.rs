use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use anyhow::{Context as _, Result, bail};
use gpui::{Context, EventEmitter};
use music::MusicProvider;
use semver::Version;
use wasm_provider::{Catalog, PluginHealth};
use wisp_plugin_pack::{VerifyOptions, load as load_package};

use crate::{Io, Outcome, Toasts};

pub enum PluginsEvent {
    Changed {
        providers: Vec<Arc<dyn MusicProvider>>,
    },
    AuthRequired {
        slug: String,
    },
}

/// The names, sizes and modification times of the files in the plugin folder, so a package or
/// sidecar changed outside the app is noticed without rescanning every second.
type DirStamp = Vec<(String, u64, Option<SystemTime>)>;

fn dir_stamp(dir: &Path, catalog: &Catalog) -> DirStamp {
    let mut files = Vec::new();
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if metadata.is_file() {
                files.push((name, metadata.len(), metadata.modified().ok()));
            }
        }
    }
    files.extend(catalog.dev_fingerprint());
    files.sort();
    files
}

/// The installed-plugin catalog, kept behind an entity so management actions can refresh the
/// settings list and the live provider list without rebuilding the whole app.
pub struct Plugins {
    dir: PathBuf,
    catalog: Catalog,
    /// Whether an update check is already running, so a second ask joins nothing.
    checking: bool,
    /// The plugin folder listing the catalog was last scanned from.
    stamp: DirStamp,
}

impl EventEmitter<PluginsEvent> for Plugins {}

impl Plugins {
    pub fn new(dir: PathBuf, catalog: Catalog) -> Self {
        let stamp = dir_stamp(&dir, &catalog);
        let this = Self {
            dir,
            catalog,
            checking: false,
            stamp,
        };
        this.register_icons();
        this
    }

    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    pub fn health(&self, slug: &str) -> Option<wasm_provider::PluginHealth> {
        wasm_provider::runtime::health_for(slug)
    }

    /// The recent log lines kept for `slug`, oldest first.
    pub fn logs(&self, slug: &str) -> Vec<wasm_provider::logs::PluginLogLine> {
        wasm_provider::logs::lines(slug)
    }

    /// Forgets the kept log lines of `slug`.
    pub fn clear_logs(&mut self, slug: &str, cx: &mut Context<Self>) {
        wasm_provider::logs::clear(slug);
        cx.notify();
    }

    pub fn sign_in_required(&self, slug: &str) -> bool {
        wasm_provider::runtime::sign_in_required_for(slug).unwrap_or(false)
    }

    fn take_auth_lost(&self, slug: &str) -> bool {
        wasm_provider::runtime::take_auth_lost_for(slug).unwrap_or(false)
    }

    /// Watches the runtime health of installed slots and surfaces the automatic transitions
    /// once, in the window, instead of only in the settings row.
    pub fn watch(&mut self, cx: &mut Context<Self>) {
        let mut last: HashMap<String, PluginHealth> = HashMap::new();
        for plugin in self.catalog.installed() {
            if let Some(health) = self.health(&plugin.slug) {
                last.insert(plugin.slug.clone(), health);
            }
        }
        cx.spawn(async move |this, cx| {
            let mut pending: Option<DirStamp> = None;
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let alive = this
                    .update(cx, |this, cx| {
                        let mut alerts = Vec::new();
                        let mut expired = Vec::new();
                        for plugin in this.catalog.installed() {
                            if this.take_auth_lost(&plugin.slug) {
                                expired.push(plugin.slug.clone());
                            }
                            let Some(health) = this.health(&plugin.slug) else {
                                continue;
                            };
                            let changed = last.get(&plugin.slug) != Some(&health);
                            last.insert(plugin.slug.clone(), health.clone());
                            if changed {
                                match health {
                                    PluginHealth::RolledBack => {
                                        alerts.push("toast-plugin-rolled-back")
                                    }
                                    PluginHealth::Quarantined(_) => {
                                        alerts.push("toast-plugin-quarantined")
                                    }
                                    PluginHealth::Active => {}
                                }
                            }
                        }
                        expired.sort();
                        for slug in expired {
                            log::warn!("plugins: {slug} rejected its saved sign-in");
                            cx.emit(PluginsEvent::AuthRequired { slug });
                        }
                        for key in alerts {
                            Toasts::show(Outcome::Warning, key, cx);
                        }
                        // A package or sidecar changed outside the app (a copied build, a
                        // rolled-back pointer) reloads the catalog. The listing has to stay
                        // the same on two ticks so a package caught mid-copy is not scanned
                        // half-written.
                        let stamp = dir_stamp(&this.dir, &this.catalog);
                        if stamp != this.stamp {
                            if pending.as_ref() == Some(&stamp) {
                                pending = None;
                                log::info!(
                                    "plugins: the plugin folder changed, reloading the catalog"
                                );
                                this.reload_async(cx);
                                this.stamp = stamp;
                            } else {
                                pending = Some(stamp);
                            }
                        } else {
                            pending = None;
                        }
                    })
                    .is_ok();
                if !alive {
                    return;
                }
            }
        })
        .detach();
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let (catalog, providers) = build_catalog(&self.dir);
        self.adopt(catalog, providers, cx);
    }

    /// Rescans the plugin folder after a package or sidecar was changed outside the app.
    pub fn reload_from_disk(&mut self, cx: &mut Context<Self>) {
        self.reload_async(cx);
    }

    fn reload_async(&mut self, cx: &mut Context<Self>) {
        let dir = self.dir.clone();
        cx.spawn(async move |this, cx| {
            let (catalog, providers) = cx
                .background_executor()
                .spawn(async move { build_catalog(&dir) })
                .await;
            this.update(cx, |this, cx| this.adopt(catalog, providers, cx))
                .ok();
        })
        .detach();
    }

    fn adopt(
        &mut self,
        catalog: Catalog,
        providers: Vec<Arc<dyn MusicProvider>>,
        cx: &mut Context<Self>,
    ) {
        self.catalog = catalog;
        self.stamp = dir_stamp(&self.dir, &self.catalog);
        self.register_icons();
        cx.notify();
        cx.emit(PluginsEvent::Changed { providers });
    }

    fn register_icons(&self) {
        for plugin in self.catalog.installed() {
            let Some(asset) = plugin.icon_asset else {
                continue;
            };
            if let Some(bytes) = &plugin.icon_bytes {
                icons::register(asset, bytes.clone());
                continue;
            }
            let Some(file) = plugin.icon_file.as_deref() else {
                continue;
            };
            match fs::read(file) {
                Ok(bytes) => icons::register(asset, bytes),
                Err(error) => log::warn!(
                    "plugins: cannot read the icon for {} at {}: {error}",
                    plugin.slug,
                    file.display()
                ),
            }
        }
    }

    pub fn rollback(&mut self, slug: &str, cx: &mut Context<Self>) -> Result<String> {
        let plugin = self
            .catalog
            .find(slug)
            .cloned()
            .with_context(|| format!("{slug} is not installed"))?;
        if plugin.dev.is_some() {
            anyhow::bail!(
                "{} is loaded from a development directory and has no installed versions",
                plugin.id
            );
        }
        let version = match plugin.package {
            Some(_) => wasm_provider::rollback_flat(&self.dir, &plugin.id)?,
            None => wasm_provider::rollback(&self.dir, slug)?,
        };
        self.reload_async(cx);
        Ok(version)
    }

    pub fn uninstall(&mut self, slug: &str, cx: &mut Context<Self>) -> Result<()> {
        let plugin = self
            .catalog
            .find(slug)
            .cloned()
            .with_context(|| format!("{slug} is not installed"))?;
        if plugin.dev.is_some() {
            // A development plugin only has a pointer in the plugin folder; the source
            // directory and any installed flat packages stay.
            wasm_provider::uninstall_dev(&self.dir, &plugin.id)?;
        } else {
            if plugin.package.is_some() {
                wasm_provider::uninstall_flat(&self.dir, &plugin.id)?;
            }
            let legacy = self.dir.join(&plugin.slug);
            if legacy.exists() {
                wasm_provider::uninstall(&self.dir, &plugin.slug)?;
            }
        }
        self.reload_async(cx);
        Ok(())
    }

    pub fn set_enabled(&mut self, slug: &str, enabled: bool, cx: &mut Context<Self>) -> Result<()> {
        let plugin = self
            .catalog
            .find(slug)
            .cloned()
            .with_context(|| format!("{slug} is not installed"))?;
        if plugin.package.is_some() || plugin.dev.is_some() {
            wasm_provider::set_flat_enabled(&self.dir, &plugin.id, enabled)?;
        } else {
            wasm_provider::set_enabled(&self.dir, slug, enabled)?;
        }
        self.reload_async(cx);
        Ok(())
    }

    /// Copies a `.wisp` package into the plugin root without extracting it. The container,
    /// manifest, ABI and every entry digest are still validated; only the publisher signature is
    /// skipped. `<id>.current` selects the active flat version.
    pub fn install(&mut self, package: &Path, cx: &mut Context<Self>) -> Result<()> {
        let known = known_versions(&self.catalog);
        stage_package(&self.dir, package, &known)?;
        let (catalog, providers) = build_catalog(&self.dir);
        self.adopt(catalog, providers, cx);
        Ok(())
    }

    /// The drag-and-drop and file-picker path. Package validation, copying and provider
    /// construction all run off the GPUI thread, one package at a time so two packages for the
    /// same service cannot race over its `.current` sidecar; only the catalog swap and the
    /// summary toast return to it.
    pub fn install_many_async(&mut self, packages: Vec<PathBuf>, cx: &mut Context<Self>) {
        if packages.is_empty() {
            return;
        }
        let dir = self.dir.clone();
        let known = known_versions(&self.catalog);
        cx.spawn(async move |this, cx| {
            let prepared = cx
                .background_executor()
                .spawn(async move {
                    let mut known = known;
                    let mut installed = 0usize;
                    let mut failed = 0usize;
                    let mut first_error = None;
                    for package in packages {
                        match stage_package(&dir, &package, &known) {
                            Ok((slug, version)) => {
                                installed += 1;
                                known.retain(|(known, _)| known != &slug);
                                known.push((slug, version));
                                log::info!("plugins: installed {}", package.display());
                            }
                            Err(error) => {
                                failed += 1;
                                let detail = format!("{error:#}");
                                log::warn!(
                                    "plugins: cannot install {}: {detail}",
                                    package.display()
                                );
                                first_error.get_or_insert(detail);
                            }
                        }
                    }
                    (build_catalog(&dir), installed, failed, first_error)
                })
                .await;
            let ((catalog, providers), installed, failed, first_error) = prepared;
            this.update(cx, |this, cx| {
                this.adopt(catalog, providers, cx);
                match (installed, failed) {
                    (_, 0) => Toasts::show(Outcome::Done, "toast-plugin-installed", cx),
                    (0, _) => Toasts::show(
                        Outcome::Failed,
                        install_error_key(first_error.as_deref().unwrap_or_default()),
                        cx,
                    ),
                    _ => Toasts::show(Outcome::Failed, "toast-plugin-installed-partial", cx),
                }
            })
            .ok();
        })
        .detach();
    }
}

/// The update index a plugin's `update` address answers.
#[derive(serde::Deserialize)]
struct UpdateIndex {
    plugins: Vec<UpdateEntry>,
}

/// One plugin's newest release in the index. `url` may stand relative to the index's own
/// address; `sha256` is the digest of the package file, lowercase hex.
#[derive(serde::Deserialize)]
struct UpdateEntry {
    slug: String,
    version: String,
    url: String,
    sha256: String,
}

/// How large a plugin package download may grow before it is refused.
const MAX_PACKAGE_BYTES: u64 = 64 * 1024 * 1024;
/// How large an update index may grow before it is refused.
const MAX_INDEX_BYTES: u64 = 2 * 1024 * 1024;
/// The index consulted for plugins whose manifest predates `update` addresses, so an install
/// from before the self-update era still gets carried into it. Entries apply by slug, so a
/// foreign plugin without an address of its own simply finds nothing here.
const DEFAULT_UPDATE_INDEX: &str =
    "https://cnb.cool/MR9vcc/wisp-plugins/-/git/raw/main/plugins.json";

impl Plugins {
    /// Checks every installed plugin's update address, falling back on the default index for a
    /// plugin that has none or whose address no longer answers, and installs the newer releases,
    /// each after its digest matches the index. `user` says the listener asked, so a run that
    /// finds nothing to do or fails says so; the startup run stays quiet.
    pub fn check_updates_async(&mut self, user: bool, cx: &mut Context<Self>) {
        if self.checking {
            return;
        }
        // One fetch per address, since a shared index serves several plugins. A plugin without
        // an address of its own, or whose address turns out dead, is looked up in the default
        // index instead, which is what carries installs from before the self-update era.
        let mut by_url: HashMap<String, Vec<(String, Version)>> = HashMap::new();
        let mut unlisted: Vec<(String, Version)> = Vec::new();
        for plugin in self.catalog.installed() {
            // Development plugins are built locally and must not be replaced by an index update.
            if plugin.dev.is_some() {
                continue;
            }
            let Ok(version) = Version::parse(&plugin.version) else {
                log::warn!("plugins: {} has no semantic version", plugin.slug);
                continue;
            };
            let entry = (plugin.slug.clone(), version);
            match plugin.update.clone() {
                Some(url) => by_url.entry(url).or_default().push(entry),
                None => unlisted.push(entry),
            }
        }
        if by_url.is_empty() && unlisted.is_empty() {
            if user {
                Toasts::show(Outcome::Done, "toast-plugin-up-to-date", cx);
            }
            return;
        }
        if crate::Network::lost(cx) {
            log::debug!("plugins: update check skipped, the network is gone");
            if user {
                Toasts::show(Outcome::Failed, "toast-plugin-update-failed", cx);
            }
            return;
        }

        self.checking = true;
        let http = music::tls::preconfigure(reqwest::Client::builder())
            .timeout(Duration::from_secs(20))
            .build()
            .expect("the plugin update client builds");
        Io::global(cx)
            .load(
                async move {
                    let mut packages = Vec::new();
                    let mut failed = false;
                    let mut retry = unlisted;
                    for (url, installed) in by_url {
                        match fetch_updates(&http, &url, &installed).await {
                            Ok(mut downloaded) => packages.append(&mut downloaded),
                            Err(error) => {
                                log::warn!("plugins: cannot check {url}: {error:#}");
                                if url == DEFAULT_UPDATE_INDEX {
                                    failed = true;
                                } else {
                                    retry.extend(installed);
                                }
                            }
                        }
                    }
                    if !retry.is_empty() {
                        match fetch_updates(&http, DEFAULT_UPDATE_INDEX, &retry).await {
                            Ok(mut downloaded) => packages.append(&mut downloaded),
                            Err(error) => {
                                failed = true;
                                log::warn!(
                                    "plugins: cannot check {DEFAULT_UPDATE_INDEX}: {error:#}"
                                );
                            }
                        }
                    }
                    Ok((packages, failed))
                },
                move |this, result, cx| {
                    this.checking = false;
                    let (packages, failed) = match result {
                        Ok((packages, failed)) => (packages, failed),
                        Err(error) => {
                            log::warn!("plugins: update check lost its worker: {error:#}");
                            (Vec::new(), true)
                        }
                    };
                    match (packages.is_empty(), failed) {
                        (false, _) => {
                            log::info!("plugins: installing {} update(s)", packages.len());
                            this.install_many_async(packages, cx);
                        }
                        (true, false) if user => {
                            Toasts::show(Outcome::Done, "toast-plugin-up-to-date", cx)
                        }
                        (true, true) if user => {
                            Toasts::show(Outcome::Failed, "toast-plugin-update-failed", cx)
                        }
                        _ => {}
                    }
                },
                cx,
            )
            .detach();
    }
}

/// Reads the index `url` answers and downloads every package newer than what is installed,
/// digest-checked and kept in the temporary folder.
async fn fetch_updates(
    http: &reqwest::Client,
    url: &str,
    installed: &[(String, Version)],
) -> Result<Vec<PathBuf>> {
    let response = http
        .get(url)
        .send()
        .await
        .context("cannot reach the update index")?
        .error_for_status()
        .context("the update index is missing")?;
    let bytes = response
        .bytes()
        .await
        .context("cannot read the update index")?;
    if bytes.len() as u64 > MAX_INDEX_BYTES {
        bail!("the update index is too large");
    }
    let index: UpdateIndex =
        serde_json::from_slice(&bytes).context("cannot parse the update index")?;
    let folder = std::env::temp_dir().join("wisp").join("plugin-updates");
    fs::create_dir_all(&folder).context("cannot make the update folder")?;

    let mut packages = Vec::new();
    for entry in index.plugins {
        let Some((slug, current)) = installed.iter().find(|(slug, _)| slug == &entry.slug) else {
            continue;
        };
        let Ok(version) = Version::parse(&entry.version) else {
            log::warn!(
                "plugins: index names a bad version for {slug}: {}",
                entry.version
            );
            continue;
        };
        if version <= *current {
            continue;
        }
        if entry.sha256.len() != 64 || !entry.sha256.chars().all(|c| c.is_ascii_hexdigit()) {
            log::warn!(
                "plugins: the index names no digest for {slug} {}",
                entry.version
            );
            continue;
        }
        let package_url = resolve_url(url, &entry.url);
        let path = folder.join(format!("{slug}-{}.wisp", entry.version));
        match download_package(http, &package_url, &path, &entry.sha256).await {
            Ok(()) => {
                log::info!("plugins: fetched {slug} {} from {package_url}", entry.version);
                packages.push(path);
            }
            Err(error) => log::warn!("plugins: cannot fetch {slug} {}: {error:#}", entry.version),
        }
    }
    Ok(packages)
}

/// Joins `url` to the index's address when it stands relative.
fn resolve_url(index: &str, url: &str) -> String {
    if url.starts_with("http://") || url.starts_with("https://") {
        return url.to_owned();
    }
    match index.rsplit_once('/') {
        Some((folder, _)) => format!("{folder}/{url}"),
        None => url.to_owned(),
    }
}

/// Streams the package to `path` and keeps it only when its digest matches `sha256`.
async fn download_package(
    http: &reqwest::Client,
    url: &str,
    path: &Path,
    sha256: &str,
) -> Result<()> {
    use sha2::Digest as _;

    let mut response = http
        .get(url)
        .send()
        .await
        .context("cannot reach the package")?
        .error_for_status()
        .context("the package is missing")?;
    let mut hasher = sha2::Sha256::new();
    let mut written = 0u64;
    let mut file = tokio::fs::File::create(path)
        .await
        .context("cannot create the package file")?;
    while let Some(chunk) = response.chunk().await.context("cannot read the package")? {
        written += chunk.len() as u64;
        if written > MAX_PACKAGE_BYTES {
            bail!("the package is too large");
        }
        hasher.update(&chunk);
        tokio::io::AsyncWriteExt::write_all(&mut file, &chunk)
            .await
            .context("cannot write the package file")?;
    }
    tokio::io::AsyncWriteExt::flush(&mut file)
        .await
        .context("cannot finish the package file")?;
    drop(file);
    let digest = hasher.finalize();
    let hex = digest.iter().fold(String::new(), |mut out, byte| {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
        out
    });
    if !hex.eq_ignore_ascii_case(sha256) {
        let _ = std::fs::remove_file(path);
        bail!("the package digest does not match the index");
    }
    Ok(())
}
fn known_versions(catalog: &Catalog) -> Vec<(String, Version)> {
    catalog
        .installed()
        .filter(|plugin| plugin.package.is_some())
        .filter_map(|plugin| {
            Version::parse(&plugin.version)
                .ok()
                .map(|version| (plugin.slug.clone(), version))
        })
        .collect()
}

fn build_catalog(dir: &Path) -> (Catalog, Vec<Arc<dyn MusicProvider>>) {
    let catalog = Catalog::scan(dir);
    let providers = catalog.providers();
    (catalog, providers)
}

fn stage_package(
    dir: &Path,
    package: &Path,
    known: &[(String, Version)],
) -> Result<(String, Version)> {
    let source = fs::canonicalize(package)
        .with_context(|| format!("cannot resolve {}", package.display()))?;
    let loaded = load_package(
        &source,
        &VerifyOptions {
            public_key: None,
            allow_unsigned: true,
            allow_zip: false,
            skip_signature: true,
        },
    )?;
    let version = Version::parse(&loaded.manifest.version)
        .context("the package version is not a semantic version")?;
    if let Some((_, current)) = known.iter().find(|(slug, _)| slug == &loaded.manifest.slug)
        && version < *current
    {
        bail!(
            "refusing to install {} {} over {current}",
            loaded.manifest.id,
            loaded.manifest.version
        );
    }
    fs::create_dir_all(dir)?;
    let file_name = format!("{}-{}.wisp", loaded.manifest.id, loaded.manifest.version);
    let target = dir.join(&file_name);
    if target.exists() {
        let existing = fs::canonicalize(&target).unwrap_or_else(|_| target.clone());
        if existing != source {
            bail!(
                "{} {} is already installed and version files are immutable",
                loaded.manifest.id,
                loaded.manifest.version
            );
        }
    } else {
        copy_atomic(&source, &target)?;
    }
    atomic_write(
        &dir.join(format!("{}.current", loaded.manifest.id)),
        format!("{file_name}\n").as_bytes(),
    )?;
    Ok((loaded.manifest.slug, version))
}

fn install_error_key(detail: &str) -> &'static str {
    if detail.contains("ABI") {
        "toast-plugin-incompatible"
    } else {
        "toast-plugin-failed"
    }
}

#[cfg(test)]
mod tests {
    use super::{dir_stamp, install_error_key, resolve_url};

    #[test]
    fn abi_errors_get_the_incompatible_copy() {
        assert_eq!(
            install_error_key("the plugin needs ABI 2, but this app supports 1"),
            "toast-plugin-incompatible"
        );
        assert_eq!(install_error_key("disk full"), "toast-plugin-failed");
    }

    #[test]
    fn the_directory_stamp_notices_files_dropped_into_the_plugin_folder() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let empty = wasm_provider::Catalog::default();
        let before = dir_stamp(dir.path(), &empty);
        assert!(before.is_empty());
        std::fs::write(dir.path().join("netease.current"), "netease-1.0.0.wisp\n")
            .expect("the sidecar");
        let after = dir_stamp(dir.path(), &empty);
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].0, "netease.current");
        assert_ne!(after, before);
        std::fs::create_dir(dir.path().join("nested")).expect("the nested dir");
        assert_eq!(dir_stamp(dir.path(), &empty), after);
    }

    #[test]
    fn a_relative_package_address_follows_the_index_folder() {
        assert_eq!(
            resolve_url(
                "https://host/repo/raw/main/plugins.json",
                "kugou-0.1.23.wisp"
            ),
            "https://host/repo/raw/main/kugou-0.1.23.wisp"
        );
        assert_eq!(
            resolve_url(
                "https://host/plugins.json",
                "https://cdn.example/kugou.wisp"
            ),
            "https://cdn.example/kugou.wisp"
        );
    }
}

fn copy_atomic(source: &Path, target: &Path) -> Result<()> {
    let temporary = target.with_file_name(format!(
        ".{}.tmp-{}",
        target
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("package"),
        std::process::id()
    ));
    fs::copy(source, &temporary).with_context(|| format!("cannot copy {}", source.display()))?;
    fs::rename(&temporary, target)
        .with_context(|| format!("cannot move {} into place", temporary.display()))?;
    Ok(())
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let temporary = path.with_file_name(format!(
        ".{}.tmp-{}",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("current"),
        std::process::id()
    ));
    fs::write(&temporary, bytes)
        .with_context(|| format!("cannot write {}", temporary.display()))?;
    if path.exists() {
        fs::remove_file(path).with_context(|| format!("cannot replace {}", path.display()))?;
    }
    fs::rename(&temporary, path)
        .with_context(|| format!("cannot move {} into place", temporary.display()))?;
    Ok(())
}
