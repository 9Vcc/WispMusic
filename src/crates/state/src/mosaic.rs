use std::fs;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context as _, Result, bail};
use futures::AsyncReadExt as _;
use gpui::http_client::{AsyncBody, HttpClient};
use image::imageops::FilterType;
use image::{DynamicImage, ImageFormat, RgbaImage};
use tokio::sync::Semaphore;

pub(crate) const TILES: usize = 4;

const TILE: u32 = 256;
const SIDE: u32 = TILE * 2;

/// Lets one mosaic decode or compose at a time. A library of playlists without art asks for
/// all of them at once, and each decode briefly holds a full-size cover. Fetches wait outside
/// it, so one stalled download does not hold up every other playlist.
static BUILDS: Semaphore = Semaphore::const_new(1);

fn path(id: &str, stamp: u32) -> PathBuf {
    paths::cache_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("wisp")
        .join("mosaics")
        .join(format!("{}-{stamp}.png", sanitised(id)))
}

fn sanitised(id: &str) -> String {
    id.chars()
        .map(|letter| match letter.is_ascii_alphanumeric() {
            true => letter,
            false => '_',
        })
        .collect()
}

fn located(path: &Path) -> String {
    format!("file://{}", path.display())
}

pub(crate) fn cached(id: &str, stamp: u32) -> Option<String> {
    let path = path(id, stamp);
    path.is_file().then(|| located(&path))
}

pub(crate) async fn build(
    http: Arc<dyn HttpClient>,
    id: &str,
    stamp: u32,
    covers: Vec<String>,
) -> Result<String> {
    if covers.len() < TILES {
        bail!("cannot build a mosaic from {} covers", covers.len());
    }

    let mut tiles = Vec::with_capacity(TILES);
    for url in covers.iter().take(TILES) {
        let bytes = fetch(&http, url).await?;
        let _turn = BUILDS.acquire().await.context("cannot queue a mosaic")?;
        tiles.push(tokio::task::spawn_blocking(move || tile(&bytes)).await??);
    }

    let path = path(id, stamp);
    tokio::task::spawn_blocking(move || {
        let canvas = compose(&tiles);
        let parent = path.parent().context("cannot place the mosaic")?;
        fs::create_dir_all(parent).context("cannot create the mosaic cache")?;
        canvas
            .save_with_format(&path, ImageFormat::Png)
            .context("cannot write the mosaic")?;
        forget_older(&path);

        Ok(located(&path))
    })
    .await?
}

/// The picture for the list `key` names out of up to four distinct covers, cached under a hash of
/// the covers. A single cover stands as its own address; a cover that cannot be read is passed
/// over.
pub(crate) async fn collage(
    http: Arc<dyn HttpClient>,
    key: &str,
    covers: Vec<String>,
) -> Result<String> {
    let mut seen = std::collections::HashSet::new();
    let covers: Vec<String> = covers
        .into_iter()
        .filter(|cover| seen.insert(cover.clone()))
        .take(TILES)
        .collect();
    if covers.is_empty() {
        bail!("cannot build a collage from no covers");
    }
    if covers.len() == 1 {
        return Ok(covers.into_iter().next().unwrap());
    }
    let mut hasher = DefaultHasher::new();
    covers.hash(&mut hasher);
    let path = path(key, hasher.finish() as u32);
    if path.is_file() {
        return Ok(located(&path));
    }

    let mut tiles: Vec<(String, DynamicImage)> = Vec::with_capacity(covers.len());
    for url in &covers {
        let bytes = match fetch(&http, url).await {
            Ok(bytes) => bytes,
            Err(error) => {
                log::debug!("mosaic: passing over a cover: {error:#}");
                continue;
            }
        };
        let _turn = BUILDS.acquire().await.context("cannot queue a mosaic")?;
        match tokio::task::spawn_blocking(move || tile(&bytes)).await? {
            Ok(tile) => tiles.push((url.clone(), tile)),
            Err(error) => log::debug!("mosaic: passing over a cover: {error:#}"),
        }
    }
    match tiles.len() {
        0 => bail!("cannot read any of the covers"),
        1 => Ok(tiles.remove(0).0),
        _ => tokio::task::spawn_blocking(move || {
            let tiles: Vec<DynamicImage> = tiles.into_iter().map(|(_, tile)| tile).collect();
            let canvas = compose(&tiles);
            let parent = path.parent().context("cannot place the mosaic")?;
            fs::create_dir_all(parent).context("cannot create the mosaic cache")?;
            canvas
                .save_with_format(&path, ImageFormat::Png)
                .context("cannot write the mosaic")?;
            forget_older(&path);
            Ok(located(&path))
        })
        .await?,
    }
}

/// Decodes a cover and cuts it down to one tile, so the full-size frame is gone before the
/// next cover is fetched.
fn tile(bytes: &[u8]) -> Result<DynamicImage> {
    let cover = image::load_from_memory(bytes).context("cannot decode a cover")?;

    Ok(cover.resize_to_fill(TILE, TILE, FilterType::Triangle))
}

/// Lays up to four covers out side by side over the whole square: four in a two by two grid, and
/// tiles without a neighbour below them stretched over the full height.
fn compose(tiles: &[DynamicImage]) -> RgbaImage {
    let mut canvas = RgbaImage::new(SIDE, SIDE);
    let places: &[(u32, u32, u32)] = match tiles.len() {
        0 | 1 => &[],
        2 => &[(0, 0, SIDE), (TILE, 0, SIDE)],
        3 => &[(0, 0, SIDE), (TILE, 0, TILE), (TILE, TILE, TILE)],
        _ => &[
            (0, 0, TILE),
            (TILE, 0, TILE),
            (0, TILE, TILE),
            (TILE, TILE, TILE),
        ],
    };
    for (tile, &(left, top, height)) in tiles.iter().zip(places) {
        let tile = tile
            .resize_to_fill(TILE, height, FilterType::Triangle)
            .to_rgba8();
        image::imageops::replace(&mut canvas, &tile, i64::from(left), i64::from(top));
    }

    canvas
}

async fn fetch(http: &Arc<dyn HttpClient>, url: &str) -> Result<Vec<u8>> {
    let mut response = http
        .get(url, AsyncBody::empty(), true)
        .await
        .context("cannot fetch a cover")?;
    if !response.status().is_success() {
        bail!("a cover request answered {}", response.status());
    }

    let mut bytes = Vec::new();
    response
        .body_mut()
        .read_to_end(&mut bytes)
        .await
        .context("cannot read a cover")?;

    Ok(bytes)
}

/// Removes the mosaics older stamps left for the playlist whose current mosaic is `kept`. A
/// sanitised id holds no `-`, so the text before the last one names the playlist.
fn forget_older(kept: &Path) {
    let playlist = |path: &Path| {
        let name = path.file_name()?.to_str()?;
        Some(name.rsplit_once('-')?.0.to_owned())
    };
    let (Some(folder), Some(id)) = (kept.parent(), playlist(kept)) else {
        return;
    };
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for path in entries.flatten().map(|entry| entry.path()) {
        if path != kept && playlist(&path).as_deref() == Some(id.as_str()) {
            fs::remove_file(path).ok();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_never_escapes_the_cache_directory() {
        let built = path("../../etc/passwd", 4);

        assert_eq!(
            built.file_name().and_then(|name| name.to_str()),
            Some("______etc_passwd-4.png")
        );
    }

    fn solid(red: u8, green: u8, blue: u8) -> DynamicImage {
        DynamicImage::ImageRgba8(RgbaImage::from_pixel(
            600,
            600,
            image::Rgba([red, green, blue, 255]),
        ))
    }

    fn quarters() -> RgbaImage {
        compose(&[
            solid(255, 0, 0),
            solid(0, 255, 0),
            solid(0, 0, 255),
            solid(255, 255, 0),
        ])
    }

    #[test]
    fn every_pixel_of_a_mosaic_is_opaque() {
        let canvas = quarters();

        assert!(canvas.pixels().all(|pixel| pixel.0[3] == 255));
    }

    #[test]
    fn the_seam_leaves_no_gap_between_tiles() {
        let canvas = quarters();
        let last = TILE - 1;

        assert_eq!(canvas.get_pixel(last, 0).0, [255, 0, 0, 255]);
        assert_eq!(canvas.get_pixel(TILE, 0).0, [0, 255, 0, 255]);
        assert_eq!(canvas.get_pixel(0, last).0, [255, 0, 0, 255]);
        assert_eq!(canvas.get_pixel(0, TILE).0, [0, 0, 255, 255]);
    }

    #[test]
    fn each_tile_fills_its_own_quarter() {
        let canvas = quarters();
        let mid = TILE / 2;

        assert_eq!(canvas.get_pixel(mid, mid).0, [255, 0, 0, 255]);
        assert_eq!(canvas.get_pixel(TILE + mid, mid).0, [0, 255, 0, 255]);
        assert_eq!(canvas.get_pixel(mid, TILE + mid).0, [0, 0, 255, 255]);
        assert_eq!(
            canvas.get_pixel(TILE + mid, TILE + mid).0,
            [255, 255, 0, 255]
        );
    }
}
