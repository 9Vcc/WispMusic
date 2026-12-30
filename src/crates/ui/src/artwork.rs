use crate::ground;
use crate::metrics::snapped;
use crate::palette::{CoverPalette, of_image};
use crate::skeleton::Skeleton;
use crate::smooth::Smooth as _;
use crate::theme::{ActiveTheme as _, legible};
use fast_image_resize::images::CroppedImage;
use fast_image_resize::{FilterType, ResizeAlg, ResizeError, ResizeOptions, Resizer};
use base64::Engine as _;
use futures::channel::oneshot;
use futures::{AsyncReadExt as _, FutureExt as _};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Asset, AssetLogger, BorderStyle, Bounds, Context, Div, ElementId, Entity,
    Global, GlobalElementId, Hsla, ImageCache, ImageCacheError, ImageSource, InspectorElementId,
    Interactivity, LayoutId, ObjectFit, Pixels, Position, RenderImage, Resource, SharedString,
    SharedUri, Style, StyleRefinement, Styled, Task, Window, canvas, div, img, px, svg,
};
use image::{
    AnimationDecoder, ColorType, DynamicImage, Frame, ImageDecoder, ImageFormat, Limits, Rgba,
    RgbaImage,
    codecs::{gif::GifDecoder, png::PngDecoder, webp::WebPDecoder},
    imageops,
};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::{Cursor, Read as _};
use std::panic::Location;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak, mpsc};
use std::time::{Duration, Instant};

const FILE_PREFIX: &str = "file://";
/// The most bytes a picture file may take, well above a cover scanned without loss.
const LARGEST_FILE: u64 = 64 * 1024 * 1024;
/// The most memory the frames of one animated cover may take at the size they are kept.
const ANIMATION_BYTES: usize = 128 * 1024 * 1024;
/// The most bytes one animated cover may decode to at its own size, which bounds the time it takes.
const ANIMATION_WORK: usize = 4 * 1024 * 1024 * 1024;
/// How many times its shorter side the longer one of a picture may be where it is kept whole.
const TALLEST: u32 = 4;

const FALLBACK_ICON: &str = "icons/music.svg";
/// How much of a marked cover's width its veil glyph takes.
const VEIL_GLYPH_RATIO: f32 = 0.34;
/// The smallest a veil glyph is drawn.
const VEIL_GLYPH_MIN: Pixels = px(12.);
/// How thick the outline of a cover is.
const OUTLINE: Pixels = px(1.);
pub(crate) const ROUNDED: Pixels = px(4.);
/// What the cache trims back to at the least. The budget grows to one screenful of the
/// largest window a cover was drawn in, plus the `PREFETCH_REACH` laid out past both of its
/// edges, so a HiDPI grid never trims what it shows or is about to. The cache is allowed half
/// as much again past its budget while a scroll pulls covers in, since a trim asks every
/// window to redraw and is worth doing in one batch.
const CACHE_BYTES: usize = 16 * 1024 * 1024;
const CACHE_ITEMS: usize = 256;
/// The largest edge a cover is decoded at. It sits above a fullscreen cover on a 5K screen at
/// 2x, so it only ever stops a local original of several thousand pixels from being kept whole.
const MAX_SAMPLE_EDGE: u32 = 4096;
/// The step decode edges are rounded up to. A power of two would decode up to four times
/// the pixels drawn.
const EDGE_STEP: u32 = 64;
/// The edge a cover is decoded at when only its palette is wanted.
const PALETTE_EDGE: u32 = 128;
/// Set on a decode edge when the image keeps its own aspect and is scaled to that width, for
/// banners that a square crop would cut down. A wide decode never stands in for a square one.
const WIDE: u32 = 1 << 31;
/// Set on a decode edge when the cover should play every frame of an animated GIF, WebP or APNG.
/// Other covers keep the first frame, so lists never pay for an animation nobody asked to see.
const ANIMATED: u32 = 1 << 30;
const GRACE: Duration = Duration::from_secs(5);
const KEEP_ITEMS: usize = 96;
const IDLE: Duration = Duration::from_secs(120);
const ORPHAN: Duration = Duration::from_secs(20);
const SWEEP: Duration = Duration::from_secs(30);
/// How many softened covers are kept. Only the cover waiting on its large art is drawn
/// soft, so two cover the current track and a skip back.
const SOFT_ITEMS: usize = 2;
const SOFT_SIGMA: f32 = 1.6;
const SMALL_BYTES: usize = 64 * 1024;
const BIG_BYTES: usize = 256 * 1024;
/// How many covers may be loading at once. The FM stack shows thirty covers, so a whole
/// stack is let in together rather than a few at a time.
const MAX_PENDING: usize = 32;
/// How many of the `MAX_PENDING` loads a prefetched cover may take, so a cover on screen always
/// finds a free one.
const PREFETCH_PENDING: usize = MAX_PENDING / 2;
/// How far past each edge of a scrolled region rows are laid out unseen so their covers load
/// before they scroll in, as a share of the region's length.
pub const PREFETCH_REACH: f32 = 0.5;
/// How many covers decode at once. A decode holds the whole source image, so this bounds
/// the transient memory, and running decodes on their own threads keeps those buffers in a
/// couple of malloc arenas rather than one per worker thread.
const DECODERS: usize = 2;
/// How long a condemned cover is held before it is dropped. One redraw of every window
/// is all it takes for anything still on screen to ask for its cover again, and that
/// redraw is already on its way when the batch is condemned.
const REPRIEVE: Duration = Duration::from_millis(250);
/// How many cover palettes are kept. Each one is two colours, so the map costs
/// nothing beside the frames, and holding them past an eviction is what keeps a
/// button its colour while its cover is decoded again.
const TINT_ITEMS: usize = 4096;

type ArtworkKey = (Picture, u32);

/// What the cache draws: a cover, or the ground of a plate, which takes a while to draw as a cover
/// takes a while to load and is kept and let go the same way.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Picture {
    Cover(Resource),
    /// The ground of the plate called `name`, on its cover when it has one. Its edge is the width
    /// it is drawn at.
    Ground {
        name: SharedString,
        cover: Option<Resource>,
    },
}

thread_local! {
    /// Set while `prefetch` lays out rows that will not be drawn.
    static PREFETCHING: Cell<bool> = const { Cell::new(false) };
    /// Set when a cover laid out by `prefetch` was not ready yet, so its caller lays it out
    /// again on a later frame.
    static PREFETCH_MISSED: Cell<bool> = const { Cell::new(false) };
    /// Moves whenever a cover lands in the cache or is condemned, so a prefetch that found
    /// every cover ready holds only until the cache changes.
    static EPOCH: Cell<u64> = const { Cell::new(0) };
}

type Job = Box<dyn FnOnce() + Send>;
type Settled = Box<dyn FnOnce(&[bool])>;

#[derive(Clone, Hash)]
struct ArtworkSource {
    picture: Picture,
    edge: u32,
}

#[derive(Clone)]
enum ArtworkAssetLoader {}

type ArtworkResourceLoader = AssetLogger<ArtworkAssetLoader>;

/// Reads a picture file. One larger than `LARGEST_FILE` is refused, since a file in a music folder
/// can be of any size and is held whole while it decodes.
pub fn read_picture(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(LARGEST_FILE + 1)
        .read_to_end(&mut bytes)?;
    match bytes.len() as u64 > LARGEST_FILE {
        true => Err(std::io::ErrorKind::FileTooLarge.into()),
        false => Ok(bytes),
    }
}

/// Reads the encoded bytes of a cover. Nothing holds on to them once the decode has
/// landed, because the HTTP disk cache makes a second read cheap.
fn fetch(
    resource: Resource,
    cx: &App,
) -> impl std::future::Future<Output = Result<Vec<u8>, ImageCacheError>> + Send + 'static {
    let client = cx.http_client();
    let asset_source = cx.asset_source().clone();

    async move {
        match resource {
            Resource::Path(path) => Ok(read_picture(path.as_ref())?),
            Resource::Uri(uri) => {
                let mut response = client.get(uri.as_ref(), ().into(), true).await?;
                let mut body = Vec::new();
                response.body_mut().read_to_end(&mut body).await?;
                if !response.status().is_success() {
                    let mut body = String::from_utf8_lossy(&body).into_owned();
                    let first_line = body.lines().next().unwrap_or("").trim_end();
                    body.truncate(first_line.len());
                    return Err(ImageCacheError::BadStatus {
                        uri,
                        status: response.status(),
                        body,
                    });
                }
                Ok(body)
            }
            Resource::Embedded(path) => {
                let Some(data) = asset_source.load(&path)? else {
                    return Err(ImageCacheError::Asset(
                        format!("Embedded resource not found: {path}").into(),
                    ));
                };
                Ok(data.into_owned())
            }
        }
    }
}

/// A decoded cover with the palette sampled from it. The loader samples it on its own
/// thread, so a cover landing mid-scroll costs the frame nothing beyond storing it.
#[derive(Clone)]
struct Decoded {
    image: Arc<RenderImage>,
    palette: CoverPalette,
}

impl Asset for ArtworkAssetLoader {
    type Source = ArtworkSource;
    type Output = Result<Decoded, ImageCacheError>;

    fn load(
        source: Self::Source,
        cx: &mut App,
    ) -> impl std::future::Future<Output = Self::Output> + Send + 'static {
        match source.picture {
            Picture::Cover(resource) => load_cover(resource, source.edge, cx).boxed(),
            Picture::Ground { name, cover } => load_ground(name, cover, source.edge, cx).boxed(),
        }
    }
}

/// Loads and decodes the cover at `resource` for drawing at `edge`.
fn load_cover(
    resource: Resource,
    edge: u32,
    cx: &App,
) -> impl std::future::Future<Output = Result<Decoded, ImageCacheError>> + Send + 'static {
    // the app's own drawings are the only vector pictures shown as covers
    let svg_renderer = matches!(&resource, Resource::Embedded(_)).then(|| cx.svg_renderer());
    let animated = edge & ANIMATED != 0;
    let edge = edge & !ANIMATED;
    let bytes = fetch(resource, cx);

    async move {
        let bytes = bytes.await?;

        let Some(format) = picture_format(&bytes) else {
            // a drawing of a few hundred bytes can overflow the stack or ask for gigabytes,
            // which ends the app wherever it is drawn
            let Some(svg_renderer) = svg_renderer else {
                return Err(ImageCacheError::Asset("the cover is no picture".into()));
            };
            let image = svg_renderer.render_single_frame(&bytes, 1.0)?;
            let palette = of_image(&image);
            return Ok(Decoded { image, palette });
        };
        on_decoder(move || {
            let frames = raster_frames(&bytes, format, edge, animated)?;
            let image = Arc::new(RenderImage::new(frames));
            let palette = of_image(&image);
            Ok(Decoded { image, palette })
        })
        .await
        .unwrap_or_else(|| Err(ImageCacheError::Asset("artwork decoder stopped".into())))
    }
}

/// Draws the ground of the plate called `name`, `width` pixels wide. One whose picture does not
/// load gets the light of its name.
fn load_ground(
    name: SharedString,
    cover: Option<Resource>,
    width: u32,
    cx: &App,
) -> impl std::future::Future<Output = Result<Decoded, ImageCacheError>> + Send + 'static {
    let bytes = cover.map(|cover| fetch(cover, cx));

    async move {
        let bytes = match bytes {
            None => None,
            Some(bytes) => bytes
                .await
                .inspect_err(|error| log::debug!("artwork: no picture for {name}: {error}"))
                .ok(),
        };
        on_decoder(move || Decoded {
            image: Arc::new(RenderImage::new(vec![Frame::new(ground::draw(
                &name,
                bytes.as_deref(),
                width,
            ))])),
            palette: CoverPalette::default(),
        })
        .await
        .ok_or_else(|| ImageCacheError::Asset("artwork decoder stopped".into()))
    }
}

/// Runs `decode` on one of the `DECODERS` artwork threads and resolves with its result, or
/// with none when the job died with its thread. A job whose caller stopped waiting is skipped.
fn on_decoder<T: Send + 'static>(
    decode: impl FnOnce() -> T + Send + 'static,
) -> impl std::future::Future<Output = Option<T>> + Send + 'static {
    static QUEUE: OnceLock<mpsc::Sender<Job>> = OnceLock::new();

    let (sender, receiver) = oneshot::channel();
    let job: Job = Box::new(move || {
        if !sender.is_canceled() {
            sender.send(decode()).ok();
        }
    });
    if let Err(mpsc::SendError(job)) = QUEUE.get_or_init(decoders).send(job) {
        job();
    }

    async move { receiver.await.ok() }
}

/// Starts the artwork decode threads and hands back the queue that feeds them. When none
/// could start, the queue refuses every job and `on_decoder` runs it in place.
fn decoders() -> mpsc::Sender<Job> {
    let (sender, receiver) = mpsc::channel::<Job>();
    let receiver = Arc::new(Mutex::new(receiver));
    for index in 0..DECODERS {
        let receiver = receiver.clone();
        let started = std::thread::Builder::new()
            .name(format!("artwork-{index}"))
            .spawn(move || {
                loop {
                    let next = receiver.lock().ok().and_then(|queue| queue.recv().ok());
                    let Some(job) = next else {
                        return;
                    };
                    job();
                }
            });
        if let Err(error) = started {
            log::warn!("artwork: cannot start a decoder: {error}");
        }
    }

    sender
}

fn raster_frames(
    bytes: &[u8],
    format: ImageFormat,
    edge: u32,
    animated: bool,
) -> Result<Vec<Frame>, ImageCacheError> {
    match format {
        ImageFormat::Gif => {
            let mut decoder = GifDecoder::new(Cursor::new(bytes))?;
            decoder.set_limits(Limits::default())?;
            affordable(&decoder)?;
            animated_frames(decoder, edge, animated)
        }
        ImageFormat::WebP => {
            let mut decoder = WebPDecoder::new(Cursor::new(bytes))?;
            if decoder.has_animation() {
                // its frames come out with an alpha channel, which an opaque one does not count
                let (width, height) = decoder.dimensions();
                Limits::default().reserve_buffer(width, height, ColorType::Rgba8)?;
                let _ = decoder.set_background_color(image::Rgba([0, 0, 0, 0]));
                animated_frames(decoder, edge, animated)
            } else {
                static_frame(decoder, edge)
            }
        }
        ImageFormat::Png if animated => {
            // The animated decoder shares these limits for its canvas and every frame it mixes.
            let decoder = PngDecoder::with_limits(Cursor::new(bytes), Limits::default())?;
            let color = decoder.color_type();
            // Frames of 16 bits a channel cannot be composed, so such a cover shows its still.
            if decoder.is_apng()? && color.bytes_per_pixel() == color.channel_count() {
                animated_frames(decoder.apng()?, edge, true)
            } else {
                static_frame(decoder, edge)
            }
        }
        _ => {
            let decoder =
                image::ImageReader::with_format(Cursor::new(bytes), format).into_decoder()?;
            static_frame(decoder, edge)
        }
    }
}

/// The format of an encoded picture, or `None` when it is none the app shows. OpenEXR and the other
/// formats linked with gpui stay out, since an OpenEXR picture allocates by the size of its blocks,
/// which `affordable` does not see.
pub fn picture_format(bytes: &[u8]) -> Option<ImageFormat> {
    image::guess_format(bytes).ok().filter(|format| {
        matches!(
            format,
            ImageFormat::Jpeg
                | ImageFormat::Png
                | ImageFormat::WebP
                | ImageFormat::Gif
                | ImageFormat::Bmp
                | ImageFormat::Tiff
                | ImageFormat::Ico
        )
    })
}

/// Refuses an image that decodes to more than the `image` crate allows by default. A decoder
/// built by hand allocates whatever its header claims before it reads a pixel, and an
/// allocation that fails aborts the app.
pub(crate) fn affordable(decoder: &impl ImageDecoder) -> Result<(), ImageCacheError> {
    Ok(Limits::default().reserve(decoder.total_bytes())?)
}

fn static_frame(mut decoder: impl ImageDecoder, edge: u32) -> Result<Vec<Frame>, ImageCacheError> {
    affordable(&decoder)?;
    // whatever it decodes to, it is held with four channels
    let (width, height) = decoder.dimensions();
    Limits::default().reserve_buffer(width, height, ColorType::Rgba8)?;
    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    Ok(vec![Frame::new(artwork_frame(image, edge))])
}

/// Every frame of an animation at `edge`, up to the first one that is broken or past what an
/// animated cover may take. A still decode of an animation keeps only its first frame.
fn animated_frames<'a>(
    decoder: impl AnimationDecoder<'a>,
    edge: u32,
    animated: bool,
) -> Result<Vec<Frame>, ImageCacheError> {
    let mut frames = Vec::new();
    let (mut held, mut worked) = (0_usize, 0_usize);
    for frame in decoder.into_frames() {
        match frame {
            Ok(frame) => {
                let delay = frame.delay();
                worked = worked.saturating_add(frame.buffer().as_raw().len());
                let image = artwork_frame(DynamicImage::ImageRgba8(frame.into_buffer()), edge);
                held = held.saturating_add(image.as_raw().len());
                if !frames.is_empty() && (held > ANIMATION_BYTES || worked > ANIMATION_WORK) {
                    log::debug!(
                        "artwork: an animated cover ends after {} frames",
                        frames.len()
                    );
                    break;
                }
                frames.push(Frame::from_parts(image, 0, 0, delay));
                if !animated {
                    break;
                }
            }
            // a decoder may answer with the same error for ever
            Err(error) => {
                log::debug!("artwork: an animated cover ends at a broken frame: {error}");
                break;
            }
        }
    }
    if frames.is_empty() {
        return Err(ImageCacheError::Asset(
            "Animated artwork contained no decodable frames".into(),
        ));
    }
    Ok(frames)
}

/// Crops a decoded cover to its centre square, scales it down to `edge` and swaps it to
/// BGRA. The scaling happens in the decoder's own pixel format, so an RGB JPEG only grows
/// a fourth channel at the size it is drawn. An image no bigger than `edge`, or any image
/// when `edge` is zero, keeps its size, less what makes it longer than [`TALLEST`] allows.
/// An edge flagged `WIDE` keeps the image, up to [`TALLEST`] times its width, and scales its
/// width down to the rest of the edge. A cover shrunk by more than half takes the Hamming
/// filter, which comes closest to averaging every source pixel under each one drawn.
fn artwork_frame(image: DynamicImage, edge: u32) -> RgbaImage {
    let (width, height) = (image.width(), image.height());
    if edge & WIDE != 0 {
        let wide = edge & !(WIDE | ANIMATED);
        let most = width.saturating_mul(TALLEST);
        let (image, height) = match height > most {
            true => (image.crop_imm(0, (height - most) / 2, width, most), most),
            false => (image, height),
        };
        let image = match width <= wide {
            true => image,
            false => {
                let tall = (f64::from(height) * f64::from(wide) / f64::from(width)).round();
                let whole = [0, 0, width, height];
                scaled(
                    image,
                    whole,
                    wide,
                    (tall as u32).max(1),
                    FilterType::Bilinear,
                )
            }
        };
        let mut image = image.into_rgba8();
        bgra(&mut image);
        return image;
    }
    let edge = edge & !ANIMATED;
    let side = width.min(height);
    let (left, top) = ((width - side) / 2, (height - side) / 2);
    let image = match edge == 0 || side <= edge {
        true if edge == 0 || width.max(height) <= side.saturating_mul(TALLEST) => image,
        true => {
            let long = side * TALLEST;
            let (across, down) = (width.min(long), height.min(long));
            image.crop_imm((width - across) / 2, (height - down) / 2, across, down)
        }
        false => {
            let square = [left, top, side, side];
            let filter = match side > edge.saturating_mul(2) {
                true => FilterType::Hamming,
                false => FilterType::Bilinear,
            };
            scaled(image, square, edge, edge, filter)
        }
    };
    let mut image = image.into_rgba8();
    bgra(&mut image);
    image
}

/// Scales the `crop` of `image`, given as left, top, width and height, to `width` by `height`
/// in the image's own pixel format with the SIMD resizer. Alpha is filtered straight, as
/// `imageops` does, so a translucent cover keeps the colours it had. The filter reads only pixels
/// inside the crop, so the margins cut off a non-square cover never bleed into its edges.
pub(crate) fn scaled(
    image: DynamicImage,
    crop: [u32; 4],
    width: u32,
    height: u32,
    filter: FilterType,
) -> DynamicImage {
    let [left, top, across, down] = crop;
    let options = ResizeOptions::new()
        .resize_alg(ResizeAlg::Convolution(filter))
        .use_alpha(false);
    let mut target = DynamicImage::new(width, height, image.color());
    let resized = CroppedImage::new(&image, left, top, across, down)
        .map_err(ResizeError::from)
        .and_then(|view| Resizer::new().resize(&view, &mut target, &options));
    match resized {
        Ok(()) => target,
        Err(error) => {
            log::warn!("artwork: cannot resize a cover: {error}");
            image.crop_imm(left, top, across, down).resize_exact(
                width,
                height,
                imageops::FilterType::Triangle,
            )
        }
    }
}

/// Swaps a decoded image from RGBA to the BGRA the renderer draws from.
pub(crate) fn bgra(image: &mut RgbaImage) {
    for pixel in image.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
}

struct Cached {
    value: Result<Arc<RenderImage>, ImageCacheError>,
    bytes: usize,
    used: Instant,
}

struct ArtworkCache {
    items: HashMap<ArtworkKey, Cached>,
    /// Covers taken out of `items` and kept alive until the windows have redrawn once. See
    /// `condemn`.
    condemned: HashMap<ArtworkKey, Cached>,
    condemned_soft: Vec<Arc<RenderImage>>,
    condemned_at: Option<Instant>,
    pending: HashMap<ArtworkKey, Instant>,
    soft: HashMap<ArtworkKey, Arc<RenderImage>>,
    /// The palette of every cover decoded this run, kept apart from the frames
    /// so an eviction never costs a button its colour.
    tints: HashMap<Picture, CoverPalette>,
    bytes: usize,
    /// The size in bytes of the largest window a cover was drawn in, which sets the budget.
    screen: usize,
    _sweep: Task<()>,
}

struct Installed(Entity<ArtworkCache>);

impl Global for Installed {}

impl ArtworkCache {
    fn entity(cx: &mut App) -> Entity<Self> {
        if cx.try_global::<Installed>().is_none() {
            let cache = cx.new(|cx| Self {
                items: HashMap::new(),
                condemned: HashMap::new(),
                condemned_soft: Vec::new(),
                condemned_at: None,
                pending: HashMap::new(),
                soft: HashMap::new(),
                tints: HashMap::new(),
                bytes: 0,
                screen: 0,
                _sweep: sweeper(cx),
            });
            cx.set_global(Installed(cache));
        }
        cx.global::<Installed>().0.clone()
    }

    fn insert(
        &mut self,
        resource: ArtworkKey,
        decoded: Result<Decoded, ImageCacheError>,
        cx: &mut App,
    ) {
        if let Ok(decoded) = &decoded
            && !self.tints.contains_key(&resource.0)
        {
            self.trim_tints();
            self.tints.insert(resource.0.clone(), decoded.palette);
        }
        let value = decoded.map(|decoded| decoded.image);
        let bytes = value.as_ref().map_or(0, |image| image_bytes(image));
        advance_epoch();
        self.bytes = self.bytes.saturating_add(bytes);
        self.items.insert(
            resource,
            Cached {
                value,
                bytes,
                used: Instant::now(),
            },
        );

        self.trim(cx);
    }

    /// Drops the palettes of covers no longer held, once the map has grown past
    /// its cap. Scrolling through more art than that pays one pass.
    fn trim_tints(&mut self) {
        if self.tints.len() < TINT_ITEMS {
            return;
        }
        let live = &self.items;
        self.tints
            .retain(|resource, _| live.keys().any(|key| &key.0 == resource));
    }

    fn oldest(&self) -> Option<(ArtworkKey, Instant)> {
        self.items
            .iter()
            .min_by_key(|(_, cached)| cached.used)
            .map(|(resource, cached)| (resource.clone(), cached.used))
    }

    /// Takes a cover out of the cache without dropping it. Dropping one frees its tile in
    /// the GPU atlas, and a view whose layout was cached redraws from the primitives it
    /// recorded last frame, so a cover still shown there would be painted with whatever art
    /// took its tile over. A condemned cover keeps its frames until `flush`, and `load_at`
    /// takes it back the moment anything asks for it again.
    fn condemn(&mut self, resource: &ArtworkKey) {
        let Some(cached) = self.items.remove(resource) else {
            return;
        };
        advance_epoch();
        self.bytes = self.bytes.saturating_sub(cached.bytes);
        self.condemned.insert(resource.clone(), cached);
    }

    /// What the cache trims back to: `CACHE_BYTES`, or one screenful of the largest window and
    /// its prefetched reach when that is more.
    fn budget(&self) -> usize {
        let reach = (self.screen as f32 * PREFETCH_REACH * 2.) as usize;
        CACHE_BYTES.max(self.screen + reach)
    }

    /// Condemns the least recently drawn covers until the cache is back inside its budget,
    /// then asks every window to redraw. The redraw is what makes the condemned batch safe
    /// to drop: it rebuilds every cached view, so nothing is replayed from last frame's
    /// primitives and everything still on screen asks for its cover again.
    fn trim(&mut self, cx: &mut App) {
        let budget = self.budget();
        if self.bytes <= budget + budget / 2 && self.items.len() <= CACHE_ITEMS {
            return;
        }
        let before = self.condemned.len();
        while self.items.len() > 1 && (self.bytes > budget || self.items.len() > CACHE_ITEMS) {
            let Some((resource, _)) = self.oldest() else {
                break;
            };
            self.condemn(&resource);
        }
        if self.condemned.len() > before {
            self.condemned_at = Some(Instant::now());
            cx.refresh_windows();
        }
    }

    /// Drops every cover still condemned once the redraw that `trim` asked for has been and
    /// gone. Whatever is left here was on no screen through a full rebuild of every view.
    fn flush(&mut self, cx: &mut App) {
        if self.condemned_at.is_none_or(|at| at.elapsed() < REPRIEVE) {
            return;
        }
        self.condemned_at = None;
        for (resource, cached) in std::mem::take(&mut self.condemned) {
            cx.remove_asset::<ArtworkResourceLoader>(&ArtworkSource {
                picture: resource.0.clone(),
                edge: resource.1,
            });
            if let Ok(image) = cached.value {
                cx.drop_image(image, None);
            }
        }
        for image in std::mem::take(&mut self.condemned_soft) {
            cx.drop_image(image, None);
        }
    }

    fn prepared(&self, resource: &Picture, edge: u32, soft: bool) -> Option<Arc<RenderImage>> {
        match soft {
            true => self.soft.get(&(resource.clone(), edge)).cloned(),
            false => None,
        }
    }

    /// The picture a cover at `edge` is drawn from now, or none while it loads or after it failed.
    fn drawn(&self, resource: &Picture, edge: u32, soft: bool) -> Option<&RenderImage> {
        if soft {
            return self
                .soft
                .get(&(resource.clone(), edge))
                .map(|image| &**image);
        }
        let key = (resource.clone(), edge);
        if let Some(cached) = self.items.get(&key) {
            return cached.value.as_deref().ok();
        }
        let (_, cached) = self
            .items
            .iter()
            .filter(|((held, size), cached)| {
                held == resource && near(*size, edge) && cached.value.is_ok()
            })
            .max_by_key(|((_, size), _)| *size)?;
        cached.value.as_deref().ok()
    }

    fn prepare(
        &mut self,
        resource: &Picture,
        edge: u32,
        soft: bool,
        image: Arc<RenderImage>,
        cx: &mut App,
    ) -> Arc<RenderImage> {
        if !soft {
            return image;
        }

        let key = (resource.clone(), edge);
        if let Some(found) = self.soft.get(&key) {
            return found.clone();
        }
        if self.soft.len() >= SOFT_ITEMS {
            self.condemned_soft
                .extend(self.soft.drain().map(|(_, image)| image));
            self.condemned_at = Some(Instant::now());
            cx.refresh_windows();
        }
        let Some(softened) = blurred(&image) else {
            return image;
        };
        self.soft.insert(key, softened.clone());
        softened
    }

    fn sweep(&mut self, cx: &mut App) {
        let held = self.items.len();
        let abandoned: Vec<ArtworkKey> = self
            .pending
            .iter()
            .filter(|(_, started)| started.elapsed() > ORPHAN)
            .map(|(resource, _)| resource.clone())
            .collect();

        for resource in &abandoned {
            self.pending.remove(resource);
            cx.remove_asset::<ArtworkResourceLoader>(&ArtworkSource {
                picture: resource.0.clone(),
                edge: resource.1,
            });
        }

        let mut ages: Vec<(ArtworkKey, Instant, usize)> = self
            .items
            .iter()
            .map(|(resource, cached)| (resource.clone(), cached.used, cached.bytes))
            .collect();
        ages.sort_unstable_by_key(|(_, used, _)| *used);

        let idle = ages
            .iter()
            .filter(|(_, used, _)| used.elapsed() > IDLE)
            .count();
        let protected = ages.len().saturating_sub(KEEP_ITEMS);
        let budget = self.budget();
        let mut bytes = self.bytes;
        let mut stale = Vec::new();

        for (index, (resource, used, size)) in ages.iter().enumerate() {
            if index >= protected || used.elapsed() <= GRACE {
                break;
            }
            if bytes <= budget && used.elapsed() <= IDLE {
                break;
            }
            stale.push(resource.clone());
            bytes = bytes.saturating_sub(*size);
        }

        for resource in &stale {
            self.condemn(resource);
        }
        if !stale.is_empty() {
            self.condemned_at = Some(Instant::now());
            cx.refresh_windows();
        }

        let tiny = self.count(..SMALL_BYTES);
        let small = self.count(SMALL_BYTES..BIG_BYTES);
        let big = self.count(BIG_BYTES..);

        log::debug!(
            "artwork: {} held / {} KiB, dropped {}, idle {idle}, abandoned {}, waiting {}, sizes {tiny}/{small}/{big}",
            self.items.len(),
            self.bytes / 1024,
            held - self.items.len(),
            abandoned.len(),
            self.pending.len()
        );
    }

    fn count(&self, range: impl std::ops::RangeBounds<usize>) -> usize {
        self.items
            .values()
            .filter(|cached| range.contains(&cached.bytes))
            .count()
    }
}

/// Releases condemned covers as their reprieve runs out and sweeps the cache on its own
/// slower clock. The two share one timer because a tick that finds nothing to release costs
/// a look at an empty map.
fn sweeper(cx: &mut Context<ArtworkCache>) -> Task<()> {
    cx.spawn(async move |this, cx| {
        let mut swept = Instant::now();
        loop {
            cx.background_executor().timer(REPRIEVE).await;
            let due = swept.elapsed() >= SWEEP;
            let alive = this.update(cx, |this, cx| {
                this.flush(cx);
                if due {
                    this.sweep(cx);
                }
            });
            if alive.is_err() {
                return;
            }
            if due {
                swept = Instant::now();
            }
        }
    })
}

impl ImageCache for ArtworkCache {
    fn load(
        &mut self,
        resource: &Resource,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
        self.load_at(&Picture::Cover(resource.clone()), 0, window, cx)
    }
}

impl ArtworkCache {
    fn reap_pending(&mut self, window: &mut Window, cx: &mut App) {
        let pending: Vec<ArtworkKey> = self.pending.keys().cloned().collect();
        for key in pending {
            let source = ArtworkSource {
                picture: key.0.clone(),
                edge: key.1,
            };
            let Some(value) = window.use_asset::<ArtworkResourceLoader>(&source, cx) else {
                continue;
            };
            self.pending.remove(&key);
            self.insert(key, value, cx);
        }
    }

    fn load_at(
        &mut self,
        resource: &Picture,
        edge: u32,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
        let key = (resource.clone(), edge);
        if let Some(cached) = self.items.get_mut(&key) {
            cached.used = Instant::now();
            return Some(cached.value.clone());
        }
        // Still on screen after all, so it goes back in the cache rather than being dropped.
        if let Some(mut cached) = self.condemned.remove(&key) {
            cached.used = Instant::now();
            let value = cached.value.clone();
            self.bytes = self.bytes.saturating_add(cached.bytes);
            self.items.insert(key, cached);
            return Some(value);
        }
        let viewport = window.viewport_size();
        let scale = window.scale_factor();
        let screen =
            (viewport.width.as_f32() * viewport.height.as_f32() * scale * scale) as usize * 4;
        self.screen = self.screen.max(screen);

        let room = match PREFETCHING.get() {
            true => PREFETCH_PENDING,
            false => MAX_PENDING,
        };
        if !self.pending.contains_key(&key) && self.pending.len() >= room {
            self.reap_pending(window, cx);
            if self.pending.len() >= room {
                return None;
            }
        }

        let source = ArtworkSource {
            picture: resource.clone(),
            edge,
        };
        let Some(value) = window.use_asset::<ArtworkResourceLoader>(&source, cx) else {
            self.pending.insert(key, Instant::now());
            return None;
        };

        let image = value.clone().map(|decoded| decoded.image);
        self.pending.remove(&key);
        self.insert(key, value, cx);
        Some(image)
    }

    /// Whether a cover at `edge` can be drawn without waiting on a load, counting a failed load,
    /// which draws the placeholder, and a stand-in at a nearby edge.
    fn holds(&self, resource: &Picture, edge: u32, soft: bool) -> bool {
        let key = (resource.clone(), edge);
        if self.items.contains_key(&key) || self.condemned.contains_key(&key) {
            return true;
        }
        match soft {
            true => self.soft.contains_key(&key),
            false => self.items.iter().any(|((held, size), cached)| {
                held == resource && near(*size, edge) && cached.value.is_ok()
            }),
        }
    }

    /// The largest decode the cache holds of the same cover at no less than half of `edge`, to
    /// draw while the one at `edge` loads. A resize that moves a cover to the next edge step
    /// keeps it on screen instead of flashing the skeleton.
    fn stand_in(&mut self, resource: &Picture, edge: u32) -> Option<Arc<RenderImage>> {
        let (_, cached) = self
            .items
            .iter_mut()
            .filter(|((held, size), cached)| {
                held == resource && near(*size, edge) && cached.value.is_ok()
            })
            .max_by_key(|((_, size), _)| *size)?;
        cached.used = Instant::now();
        cached.value.clone().ok()
    }
}

fn blurred(image: &RenderImage) -> Option<Arc<RenderImage>> {
    let frames: Vec<Frame> = (0..image.frame_count())
        .filter_map(|index| {
            let size = image.size(index);
            let width = size.width.0.max(0) as u32;
            let height = size.height.0.max(0) as u32;
            let bytes = image.as_bytes(index)?.to_vec();
            let whole = RgbaImage::from_raw(width, height, bytes)?;

            Some(Frame::from_parts(
                imageops::fast_blur(&whole, SOFT_SIGMA),
                0,
                0,
                image::Delay::from_saturating_duration(image.frame_duration(index)),
            ))
        })
        .collect();
    if frames.len() != image.frame_count() {
        log::warn!("artwork: cannot soften an image");
        return None;
    }

    Some(Arc::new(RenderImage::new(frames)))
}

/// The edge a cover drawn at `size` is decoded at: its physical size rounded up to the next
/// `EDGE_STEP`, so nearby sizes share one decode, and never past `MAX_SAMPLE_EDGE`.
fn sample_edge(size: Pixels, window: &Window) -> u32 {
    let physical = ((size / px(1.)) * window.scale_factor()).ceil().max(1.) as u32;
    physical.next_multiple_of(EDGE_STEP).min(MAX_SAMPLE_EDGE)
}

/// Whether a decode at `held` may stand in for one at `edge`: the same shape, square or wide,
/// and the same still or animated mode, at no less than half the size.
fn near(held: u32, edge: u32) -> bool {
    let flags = WIDE | ANIMATED;
    held & flags == edge & flags && held & !flags >= (edge & !flags) / 2
}

pub(crate) fn resource(url: impl Into<SharedString>) -> Resource {
    let url = url.into();
    match url.strip_prefix(FILE_PREFIX) {
        Some(path) => Resource::Path(Arc::from(Path::new(path))),
        None => Resource::Uri(SharedUri::from(url)),
    }
}

/// The palette of a cover the artwork cache has already decoded, or none while
/// it has not been drawn yet. Nothing is decoded here, so the colours land on
/// the frame the cover appears and never before it.
pub fn cover_palette(url: &str, cx: &App) -> Option<CoverPalette> {
    let installed = cx.try_global::<Installed>()?;
    let cover = Picture::Cover(resource(url.to_owned()));

    installed.0.read(cx).tints.get(&cover).copied()
}

/// The palette of the cover at `url` without keeping its pixels. A cover the cache has
/// drawn answers from its stored palette, and any other is decoded at `PALETTE_EDGE`,
/// which is plenty for a hue count and costs a fraction of the full-size frame.
pub(crate) fn sample_palette(url: SharedString, cx: &mut App) -> Task<CoverPalette> {
    if let Some(palette) = cover_palette(&url, cx) {
        return Task::ready(palette);
    }
    let load = load_cover(resource(url), PALETTE_EDGE, cx);

    cx.background_spawn(async move {
        load.await
            .map(|decoded| decoded.palette)
            .unwrap_or_default()
    })
}

/// Decodes a `data:image/...;base64,...` URI into an image an element can draw directly. Used
/// for QR codes a platform mints itself, which cannot be re-encoded from a URL.
pub fn data_uri_image(uri: &str) -> Option<Arc<RenderImage>> {
    let (header, data) = uri.split_once(',')?;
    if !header.starts_with("data:image/") {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .ok()?;
    let format = picture_format(&bytes)?;
    let frames = raster_frames(&bytes, format, 0, false).ok()?;
    Some(Arc::new(RenderImage::new(frames)))
}

pub fn artwork_usage(cx: &App) -> Option<(usize, usize)> {
    let installed = cx.try_global::<Installed>()?;
    let cache = installed.0.read(cx);
    let soft_bytes: usize = cache.soft.values().map(|image| image_bytes(image)).sum();
    Some((
        cache.items.len() + cache.soft.len(),
        cache.bytes + soft_bytes,
    ))
}

/// Lays out `element` without drawing it, so the covers inside start loading before it
/// scrolls into view. Those loads take at most `PREFETCH_PENDING` of the slots, so a cover
/// already on screen never waits behind one that is not. Answers whether every cover it asked
/// for was ready, in which case laying it out again gains nothing until [`artwork_epoch`]
/// moves.
pub fn prefetch(mut element: AnyElement, window: &mut Window, cx: &mut App) -> bool {
    let outer = PREFETCHING.replace(true);
    let missed = PREFETCH_MISSED.replace(false);
    element.request_layout(window, cx);
    PREFETCHING.set(outer);
    let ready = !PREFETCH_MISSED.get();
    PREFETCH_MISSED.set(missed || !ready);
    ready
}

/// The ground of the plate called `name`, on the picture at `cover` when it has one, for drawing
/// `width` pixels wide. Until that width is drawn it answers one of about the same size to stretch,
/// and nothing when there is none.
pub(crate) fn plate_ground(
    name: &SharedString,
    cover: Option<&str>,
    width: u32,
    window: &mut Window,
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    let picture = Picture::Ground {
        name: name.clone(),
        cover: cover.map(|cover| resource(cover.to_owned())),
    };
    let width = width.clamp(1, MAX_SAMPLE_EDGE);
    let cache = ArtworkCache::entity(cx);
    cache.update(cx, |cache, cx| {
        match cache.load_at(&picture, width, window, cx) {
            Some(drawn) => drawn.ok(),
            None => {
                if PREFETCHING.get() {
                    PREFETCH_MISSED.set(true);
                }
                cache.stand_in(&picture, width)
            }
        }
    })
}

/// Counts the changes to the cover cache. A prefetch that found every cover ready under one
/// count finds them ready again under the same count, so it can be left out until it moves.
pub(crate) fn artwork_epoch() -> u64 {
    EPOCH.get()
}

fn advance_epoch() {
    EPOCH.set(EPOCH.get().wrapping_add(1));
}

/// Whether `prefetch` is laying out what is being built, which will not be drawn. An element
/// that draws a view through `cached` has to render it plainly then, since a cached view is
/// laid out without rendering and so would load no covers.
pub fn prefetching() -> bool {
    PREFETCHING.get()
}

/// Rows just past the edge of a list, laid out with `prefetch` while the list is, so their
/// covers are loading when they scroll in. It takes no room and draws nothing.
pub struct Prefetch {
    rows: Vec<AnyElement>,
    settled: Option<Settled>,
}

impl Prefetch {
    pub fn new(rows: impl IntoIterator<Item = AnyElement>) -> Self {
        Self {
            rows: rows.into_iter().collect(),
            settled: None,
        }
    }

    /// Tells `settled` once the rows are laid out whether every cover they asked for was
    /// ready, as [`prefetch`] answers it.
    pub fn on_settled(mut self, settled: impl FnOnce(&[bool]) + 'static) -> Self {
        self.settled = Some(Box::new(settled));
        self
    }
}

impl Element for Prefetch {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let ready: Vec<bool> = self
            .rows
            .drain(..)
            .map(|row| prefetch(row, window, cx))
            .collect();
        if let Some(settled) = self.settled.take() {
            settled(&ready);
        }
        let style = Style {
            position: Position::Absolute,
            ..Style::default()
        };

        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        _window: &mut Window,
        _cx: &mut App,
    ) {
    }
}

fn image_bytes(image: &RenderImage) -> usize {
    (0..image.frame_count())
        .filter_map(|frame| image.as_bytes(frame))
        .fold(0, |bytes, frame| bytes.saturating_add(frame.len()))
}

#[derive(IntoElement)]
pub struct Avatar {
    art: Artwork,
}

impl Avatar {
    #[track_caller]
    pub fn new(url: Option<impl Into<SharedString>>) -> Self {
        Self {
            art: Artwork::new(url).circle().flex_none(),
        }
    }

    pub fn size(mut self, size: Pixels) -> Self {
        self.art = self.art.size(size);
        self
    }

    pub fn fallback(mut self, icon: impl Into<SharedString>) -> Self {
        self.art = self.art.fallback(icon);
        self
    }
}

impl Styled for Avatar {
    fn style(&mut self) -> &mut StyleRefinement {
        self.art.style()
    }
}

impl RenderOnce for Avatar {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        self.art
    }
}

#[derive(IntoElement)]
pub struct Artwork {
    url: Option<SharedString>,
    size: Pixels,
    /// The height of a wide image, which is `size` wide. None keeps the square.
    tall: Option<Pixels>,
    circle: bool,
    radius: Option<Pixels>,
    fallback: SharedString,
    /// A word drawn in place of the fallback icon when there is no cover, as a genre tile does.
    fallback_text: Option<SharedString>,
    accent: bool,
    soft: bool,
    animated: bool,
    overlay: bool,
    /// Whether the cover goes without the thin outline along its edge.
    bare: bool,
    fit: ObjectFit,
    /// The size the image is decoded for, when it differs from the size it is drawn at.
    sample: Option<Pixels>,
    interactivity: Interactivity,
}

impl Artwork {
    #[track_caller]
    pub fn new(url: Option<impl Into<SharedString>>) -> Self {
        Self {
            url: url.map(Into::into),
            size: px(28.),
            tall: None,
            circle: false,
            radius: None,
            soft: false,
            animated: false,
            overlay: false,
            bare: false,
            fallback: FALLBACK_ICON.into(),
            fallback_text: None,
            accent: false,
            fit: ObjectFit::Cover,
            sample: None,
            interactivity: Interactivity::new(),
        }
    }

    pub fn size(mut self, size: Pixels) -> Self {
        self.size = size;
        self
    }

    pub fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.interactivity.element_id = Some(id.into());
        self
    }

    /// Draws the image `size` wide and `height` tall, keeping its own aspect and covering the
    /// box instead of cropping it to a square first. Meant for banners.
    pub fn wide(mut self, height: Pixels) -> Self {
        self.tall = Some(height);
        self
    }

    pub fn circle(mut self) -> Self {
        self.circle = true;
        self
    }

    /// The corner radius a cover takes when it is given none.
    pub fn rounding(cx: &App) -> Pixels {
        Self::rounding_for(cx.theme())
    }

    /// `rounding` under `theme`: the theme's radius, held down so a small cover never rounds
    /// into a circle.
    pub fn rounding_for(theme: &crate::Theme) -> Pixels {
        theme.radius.min(ROUNDED)
    }

    pub fn corner_radius(mut self, radius: Pixels) -> Self {
        self.radius = Some(radius);
        self
    }

    pub fn fallback(mut self, icon: impl Into<SharedString>) -> Self {
        self.fallback = icon.into();
        self
    }

    /// Draws `text` over the placeholder instead of the music glyph, so a coverless genre still
    /// reads as its own tile.
    pub fn fallback_text(mut self, text: impl Into<SharedString>) -> Self {
        self.fallback_text = Some(text.into());
        self
    }

    pub fn soft(mut self, soft: bool) -> Self {
        self.soft = soft;
        self
    }

    /// Plays every frame of an animated cover. Off by default, so a list never animates.
    pub fn animated(mut self, animated: bool) -> Self {
        self.animated = animated;
        self
    }

    /// Keeps the whole image inside the square instead of cropping it to fill, for art whose
    /// edges matter, as in the full-size cover view.
    pub fn contain(mut self) -> Self {
        self.fit = ObjectFit::Contain;
        self
    }

    /// Decodes the image for drawing at `size` and stretches that decode to the drawn size, so a
    /// large copy can reuse the decode a smaller one already holds while its own loads.
    pub fn sampled_at(mut self, size: Pixels) -> Self {
        self.sample = Some(size);
        self
    }

    /// Whether the artwork cache holds `url` decoded for drawing at `size`, or near enough to
    /// stand in for it, for an overlay that fades in only once it has something to show.
    pub fn decoded(url: &str, size: Pixels, window: &Window, cx: &mut App) -> bool {
        Self::decoded_with(url, size, false, window, cx)
    }

    /// The same check for a cover drawn with [`Artwork::animated`], which is held apart from its
    /// still copy.
    pub fn decoded_animated(url: &str, size: Pixels, window: &Window, cx: &mut App) -> bool {
        Self::decoded_with(url, size, true, window, cx)
    }

    fn decoded_with(
        url: &str,
        size: Pixels,
        animated: bool,
        window: &Window,
        cx: &mut App,
    ) -> bool {
        let cache = ArtworkCache::entity(cx);
        let edge = sample_edge(snapped(size, window), window)
            | match animated {
                true => ANIMATED,
                false => 0,
            };
        cache
            .read(cx)
            .holds(&Picture::Cover(resource(url.to_owned())), edge, false)
    }

    /// Draws nothing while the image loads or after it fails, for a cover stacked over another
    /// that already shows, so neither the skeleton nor the placeholder hides it.
    pub fn overlay(mut self) -> Self {
        self.overlay = true;
        self
    }

    pub fn accent(mut self) -> Self {
        self.accent = true;
        self
    }

    /// Leaves out the thin outline that sets a cover off from a page of its own colour, for a
    /// picture that is part of a ground or of a mock of another app.
    pub fn bare(mut self) -> Self {
        self.bare = true;
        self
    }
}

impl Styled for Artwork {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.interactivity.base_style
    }
}

impl InteractiveElement for Artwork {
    fn interactivity(&mut self) -> &mut Interactivity {
        &mut self.interactivity
    }
}

impl RenderOnce for Artwork {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            url,
            size,
            tall,
            circle,
            radius,
            fallback,
            fallback_text,
            accent,
            soft,
            animated,
            overlay,
            bare,
            fit,
            sample,
            interactivity,
        } = self;
        let theme = *cx.theme();
        let muted = theme.muted_foreground;
        let glyph = match (accent, fallback_text.is_some()) {
            (true, _) => legible(theme.tint.unwrap_or(theme.primary), theme.background),
            // A genre monogram reads as the tile itself, not as a faint watermark.
            (false, true) => theme.foreground.opacity(0.72),
            (false, false) => muted.opacity(0.5),
        };
        let size = snapped(size, window);
        let wide = tall.is_some();
        let bare = bare || wide;
        let tall = tall.map_or(size, |tall| snapped(tall, window));
        let rounded = match (circle, radius) {
            (true, _) => size / 2.,
            (false, Some(radius)) => radius,
            (false, None) => theme.cover_radius(size),
        };
        let placeholder = {
            let fallback = fallback.clone();
            let fallback_text = fallback_text.clone();
            move || match overlay {
                true => div().w(size).h(tall).into_any_element(),
                false => blank(
                    size,
                    tall,
                    rounded,
                    muted,
                    glyph,
                    fallback.clone(),
                    fallback_text.clone(),
                )
                .into_any_element(),
            }
        };

        match url {
            Some(url) => {
                let cache = ArtworkCache::entity(cx);
                let resource = Picture::Cover(resource(url.clone()));
                let sampled = sample.map_or(size, |sample| snapped(sample, window));
                let edge = sample_edge(sampled, window)
                    | match wide {
                        true => WIDE,
                        false => 0,
                    }
                    | match animated {
                        true => ANIMATED,
                        false => 0,
                    };
                if PREFETCHING.get() {
                    let loaded =
                        cache.update(cx, |cache, cx| cache.load_at(&resource, edge, window, cx));
                    if loaded.is_none() {
                        PREFETCH_MISSED.set(true);
                    }
                    return div().w(size).h(tall).into_any_element();
                }
                // Drawn at once rather than after `img`'s loading delay, and under the cover,
                // so a cover that lands mid-pulse simply covers it.
                let waiting = !overlay && !cache.read(cx).holds(&resource, edge, soft);
                let whole = matches!(fit, ObjectFit::Contain);
                let outlined = {
                    let (cache, resource) = (cache.clone(), resource.clone());
                    move |cx: &App| {
                        let cache = cache.read(cx);
                        match cache.drawn(&resource, edge, soft) {
                            // One kept whole may not reach the edges of its square.
                            Some(image) if whole => {
                                let size = image.size(0);
                                size.width == size.height
                            }
                            Some(_) => true,
                            None => !overlay && cache.holds(&resource, edge, soft),
                        }
                    }
                };
                let source = ImageSource::Custom(Arc::new({
                    let cache = cache.clone();
                    move |window, cx| {
                        if let Some(prepared) =
                            cache.update(cx, |cache, _| cache.prepared(&resource, edge, soft))
                        {
                            return Some(Ok(prepared));
                        }
                        let Some(loaded) = cache
                            .update(cx, |cache, cx| cache.load_at(&resource, edge, window, cx))
                        else {
                            return match soft {
                                true => None,
                                false => cache
                                    .update(cx, |cache, _| cache.stand_in(&resource, edge))
                                    .map(Ok),
                            };
                        };
                        let loaded = loaded.map(|image| {
                            cache.update(cx, |cache, cx| {
                                cache.prepare(&resource, edge, soft, image, cx)
                            })
                        });
                        Some(loaded)
                    }
                }));
                refined(
                    div()
                        .relative()
                        .w(size)
                        .h(tall)
                        .when(waiting, |this| {
                            this.child(
                                Skeleton::new()
                                    .absolute()
                                    .top_0()
                                    .left_0()
                                    .w(size)
                                    .h(tall)
                                    .smooth(rounded),
                            )
                        })
                        .child(
                            // gpui keys frame playback and the redraw of an animated image on
                            // the image's own element id, so it needs one to play at all.
                            img(source)
                                .image_cache(&cache)
                                .w(size)
                                .h(tall)
                                .object_fit(fit)
                                .smooth(rounded)
                                .with_fallback(placeholder)
                                .id((url, edge as usize)),
                        )
                        .when(!bare, |this| this.child(outline(rounded, outlined))),
                    interactivity,
                )
                .into_any_element()
            }
            None => refined(
                blank(size, tall, rounded, muted, glyph, fallback, fallback_text).when(!bare, |this| {
                    this.relative().child(outline(rounded, |_| true))
                }),
                interactivity,
            )
            .into_any_element(),
        }
    }
}

fn refined<T: Styled + InteractiveElement>(mut element: T, mut caller: Interactivity) -> T {
    let mut style = std::mem::take(element.style());
    style.refine(&caller.base_style);
    caller.base_style = style;
    *element.interactivity() = caller;
    element
}

/// Lays `icon` over `cover`, a square `size` wide, under the theme's overlay veil rounded to
/// `corner`. It marks a cover that alone would pass for something else, as a folder wearing
/// the cover of a playlist inside it does.
pub fn marked(
    cover: impl IntoElement,
    size: Pixels,
    corner: Pixels,
    icon: impl Into<SharedString>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let glyph = px((size / px(1.) * VEIL_GLYPH_RATIO).round()).max(VEIL_GLYPH_MIN);

    div()
        .relative()
        .flex_none()
        .size(size)
        .child(cover)
        .child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .smooth(corner)
                .bg(theme.overlay)
                .child(
                    svg()
                        .path(icons::path(icon.into()))
                        .size(glyph)
                        .flex_none()
                        .text_color(theme.overlay_foreground),
                ),
        )
        .into_any_element()
}

/// A thin line just inside the edges of the cover it lies on, whose corners are rounded to `corner`.
/// It asks `shown` as it is painted, since a cover may land after its element was built.
pub(crate) fn outline(corner: Pixels, shown: impl Fn(&App) -> bool + 'static) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            if !shown(cx) {
                return;
            }
            let color = cx.theme().cover_outline();
            window.paint_quad(
                gpui::outline(bounds, color, BorderStyle::Solid)
                    .border_widths(OUTLINE)
                    .corner_radii(corner)
                    .corner_smoothing(1.),
            );
        },
    )
    .absolute()
    .inset_0()
}

fn blank(
    size: Pixels,
    tall: Pixels,
    rounded: Pixels,
    muted: Hsla,
    glyph: Hsla,
    fallback: SharedString,
    text: Option<SharedString>,
) -> Div {
    let cover = match text {
        Some(text) => div()
            .text_size(size.min(tall) * 0.26)
            .font_weight(gpui::FontWeight::BOLD)
            .text_color(glyph)
            .child(text)
            .into_any_element(),
        None => svg()
            .path(icons::path(fallback))
            .size(size.min(tall) * 0.46)
            .text_color(glyph)
            .into_any_element(),
    };
    div()
        .w(size)
        .h(tall)
        .smooth(rounded)
        .bg(muted.opacity(0.12))
        .flex()
        .items_center()
        .justify_center()
        .child(cover)
}

/// The edge a spinning cover is baked at: the size it is drawn at.
const SPIN_EDGE: u32 = 192;
/// How many frames one whole turn is cut into: one for every frame a 60 Hz display draws
/// during the playing cover's whole turn, so a slow disc advances a degree at a time rather
/// than stepping in threes. A faster display shows each frame more than once.
const TURN_FRAMES: usize = 360;
/// How far ahead of the playhead frames are baked, and how far behind them they are kept.
/// A cover's whole turn is 44 MB of frames, so a strip holds only about a second of turn
/// around the playhead, and the frames behind it are baked again when the turn comes back
/// round.
const TURN_AHEAD: usize = 30;
const TURN_BEHIND: usize = 24;
/// How many poses a one-shot roll is cut into. The strip's thread bakes them ahead of the
/// roll, so a roll never turns a frame on the drawing thread; a 560 ms roll shows a pose
/// for every frame of a 60 Hz display.
const ROLL_POSES: usize = 30;
/// The step through the turn between two roll poses.
const ROLL_STRIDE: usize = TURN_FRAMES / ROLL_POSES;
/// How many turns are kept: the playing cover, the one rolling off it, and the turns still
/// held between rolls. Only those two spin, so a stack of mostly still covers costs no more
/// than they do.
const TURN_STRIPS: usize = 6;
/// How long a turning thread waits on its playhead before it looks again at whether its
/// cover is still there.
const TURN_PATIENCE: Duration = Duration::from_millis(250);

thread_local! {
    /// The turns behind spinning covers, the most recently drawn first. Each strip bakes
    /// its frames on its own thread just ahead of the playhead, so drawing a frame costs a
    /// lookup rather than a resample in the middle of the frame.
    static TURNING: RefCell<Vec<((Resource, u32), TurnStrip)>> = const { RefCell::new(Vec::new()) };
}

/// One cover's turn: the square it turns and the frames drawn out of it, shared with the
/// thread that bakes them. The thread holds a `Weak`, so letting the strip go stops it once
/// it next looks.
struct TurnFrames {
    still: Arc<RenderImage>,
    edge: u32,
    /// The square the turn is sampled from, made once on the turning thread.
    base: OnceLock<Option<RgbaImage>>,
    /// Where in `0..TURN_FRAMES` the drawn frame of the playing turn is.
    playhead: AtomicUsize,
    /// Whether the playing cover is turning, so the thread bakes its frames ahead of the
    /// roll poses rather than beside them.
    playing: AtomicBool,
    /// Whether a roll pose has been asked for. Poses are baked only for a cover rolling off
    /// the stack, never ahead of time for every cover on it.
    rolling: AtomicBool,
    slots: Mutex<Vec<Option<Arc<RenderImage>>>>,
    /// The poses a roll draws, a coarser turn that is kept whole so a roll always finds one.
    roll: Mutex<Vec<Option<Arc<RenderImage>>>>,
    /// Wakes the turning thread when the playhead moves.
    wake: (Mutex<()>, Condvar),
}

impl TurnFrames {
    fn new(still: Arc<RenderImage>, edge: u32) -> Self {
        Self {
            still,
            edge,
            base: OnceLock::new(),
            playhead: AtomicUsize::new(0),
            playing: AtomicBool::new(false),
            rolling: AtomicBool::new(false),
            slots: Mutex::new(vec![None; TURN_FRAMES]),
            roll: Mutex::new(vec![None; ROLL_POSES]),
            wake: (Mutex::new(()), Condvar::new()),
        }
    }

    /// Turns the still into the square the turn samples, once. It runs on the turning
    /// thread, so a cover arriving on the strip never resamples in the middle of a frame.
    fn prepare(&self) {
        let _ = self.base.set(turned_base(&self.still, self.edge));
    }

    /// The square the turn samples, once `prepare` has made it.
    fn base(&self) -> Option<&RgbaImage> {
        self.base.get().and_then(|base| base.as_ref())
    }

    /// The frame at `index`, turned now from `base`.
    fn bake(&self, base: &RgbaImage, index: usize) -> Arc<RenderImage> {
        let mut turned = match index {
            0 => base.clone(),
            // Counterclockwise, the way a cover rolls as it travels left.
            _ => rotate_cover(base, -std::f32::consts::TAU * index as f32 / TURN_FRAMES as f32),
        };
        bgra(&mut turned);
        Arc::new(RenderImage::new(vec![Frame::new(turned)]))
    }

    /// Bakes the first frame between the playhead and `TURN_AHEAD` past it that is still
    /// missing, and says whether there was one. The frame is turned without the lock held,
    /// so drawing keeps reading frames all the while.
    fn bake_ahead(&self, playhead: usize) -> bool {
        let Some(base) = self.base() else {
            return false;
        };
        let missing = {
            let slots = self
                .slots
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            (0..=TURN_AHEAD)
                .map(|step| (playhead + step) % TURN_FRAMES)
                .find(|index| slots[*index].is_none())
        };
        let Some(index) = missing else {
            return false;
        };
        let frame = self.bake(base, index);
        let mut slots = self
            .slots
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if slots[index].is_none() {
            slots[index] = Some(frame);
        }
        true
    }

    /// Bakes the first pose of a roll that is still missing, and says whether there was
    /// one. Poses are turned in their own order, so a roll that starts before they are
    /// ready fills in behind the angle it is showing.
    fn bake_roll(&self) -> bool {
        let Some(base) = self.base() else {
            return false;
        };
        let missing = {
            let roll = self
                .roll
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            (0..ROLL_POSES).find(|pose| roll[*pose].is_none())
        };
        let Some(pose) = missing else {
            return false;
        };
        let frame = self.bake(base, pose * ROLL_STRIDE);
        let mut roll = self
            .roll
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if roll[pose].is_none() {
            roll[pose] = Some(frame);
        }
        true
    }

    /// The frame nearest the playhead that is baked and not past it, from the playing
    /// window, or a roll pose at the same angle while the window is still being baked.
    fn frame(&self, playhead: usize) -> Option<Arc<RenderImage>> {
        let baked = {
            let slots = self
                .slots
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            (0..=TURN_BEHIND).find_map(|step| {
                let index = (playhead + TURN_FRAMES - step) % TURN_FRAMES;
                slots[index].clone()
            })
        };
        baked.or_else(|| self.roll_frame(playhead / ROLL_STRIDE))
    }

    /// The roll pose nearest `pose` that is baked and not past it.
    fn roll_frame(&self, pose: usize) -> Option<Arc<RenderImage>> {
        let roll = self
            .roll
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (0..ROLL_POSES).find_map(|step| roll[(pose + ROLL_POSES - step) % ROLL_POSES].clone())
    }

    /// Forgets the frames further from the playhead than the window keeps, handing each to
    /// `release` so the sprite atlas lets go of it too.
    fn sweep(&self, playhead: usize, release: &mut impl FnMut(Arc<RenderImage>)) {
        let mut slots = self
            .slots
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for (index, slot) in slots.iter_mut().enumerate() {
            let ahead = (index + TURN_FRAMES - playhead) % TURN_FRAMES;
            let behind = (playhead + TURN_FRAMES - index) % TURN_FRAMES;
            if ahead > TURN_AHEAD
                && behind > TURN_BEHIND
                && let Some(frame) = slot.take()
            {
                release(frame);
            }
        }
    }

    /// Hands every baked frame to `release`, for a strip leaving the cache.
    fn forget(&self, release: &mut impl FnMut(Arc<RenderImage>)) {
        let mut slots = self
            .slots
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for slot in slots.iter_mut() {
            if let Some(frame) = slot.take() {
                release(frame);
            }
        }
        drop(slots);
        let mut roll = self
            .roll
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for pose in roll.iter_mut() {
            if let Some(frame) = pose.take() {
                release(frame);
            }
        }
    }
}

/// One cover's turn and the frames drawn from it. `new` holds the still; the turning thread
/// makes the square it samples and the frames as the playhead reaches them.
struct TurnStrip {
    frames: Arc<TurnFrames>,
    /// Whether the turning thread has been started for this strip.
    turning: bool,
}

impl TurnStrip {
    fn new(still: Arc<RenderImage>, edge: u32) -> Self {
        Self {
            frames: Arc::new(TurnFrames::new(still, edge)),
            turning: false,
        }
    }

    /// Moves the playing turn's playhead to `index`, or draws roll pose `roll`, and gives the
    /// frame to draw now: the nearest baked frame at or behind that angle, with the turning
    /// thread set to baking what is missing. Drawing never turns a frame itself. `release`
    /// receives the frames that fell out of the window.
    fn frame(
        &mut self,
        index: usize,
        roll: Option<usize>,
        release: &mut impl FnMut(Arc<RenderImage>),
    ) -> Option<Arc<RenderImage>> {
        self.start_turning();
        match roll {
            Some(pose) => {
                self.frames.playing.store(false, Ordering::Relaxed);
                self.frames.rolling.store(true, Ordering::Relaxed);
                self.frames.wake.1.notify_one();
                self.frames.roll_frame(pose)
            }
            None => {
                self.frames.playing.store(true, Ordering::Relaxed);
                self.frames.playhead.store(index, Ordering::Relaxed);
                self.frames.wake.1.notify_one();
                self.frames.sweep(index, release);
                self.frames.frame(index)
            }
        }
    }

    /// Starts the strip's turning thread on first use.
    fn start_turning(&mut self) {
        if self.turning {
            return;
        }
        self.turning = true;
        let weak = Arc::downgrade(&self.frames);
        let started = std::thread::Builder::new()
            .name("turning".into())
            .spawn(move || turn(weak));
        if let Err(error) = started {
            log::warn!("artwork: cannot start a turning thread: {error}");
        }
    }

    /// Hands every baked frame to `release`, for a strip leaving the cache.
    fn forget(&self, release: &mut impl FnMut(Arc<RenderImage>)) {
        self.frames.forget(release);
    }
}

/// Bakes `turn`'s frames as they are drawn: the playing window ahead of the playhead first,
/// then the poses of a roll that has asked for them, and returns once the strip is gone.
fn turn(weak: Weak<TurnFrames>) {
    loop {
        let Some(frames) = weak.upgrade() else {
            return;
        };
        if frames.base.get().is_none() {
            frames.prepare();
            continue;
        }
        let rolling = frames.rolling.load(Ordering::Relaxed);
        let baked = match frames.playing.load(Ordering::Relaxed) {
            true => {
                let playhead = frames.playhead.load(Ordering::Relaxed);
                frames.bake_ahead(playhead) || (rolling && frames.bake_roll())
            }
            // A roll draws its own poses, so nothing of the playing window is on screen.
            false => rolling && frames.bake_roll(),
        };
        if baked {
            continue;
        }
        let (lock, wake) = &frames.wake;
        let guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let _ = wake.wait_timeout(guard, TURN_PATIENCE);
        // The strip may have gone while waiting for the playhead to move.
        drop(frames);
    }
}

/// The frame of the turn that `turn`, from 0 to 1, falls on. A whole turn lands in the
/// frame it started from.
fn turn_index(turn: f32) -> usize {
    (turn.clamp(0., 1.) * TURN_FRAMES as f32).round() as usize % TURN_FRAMES
}

/// The roll pose that `turn`, from 0 to 1, falls on, out of the coarser set a roll draws.
fn roll_index(turn: f32) -> usize {
    (turn.clamp(0., 1.) * ROLL_POSES as f32).round() as usize % ROLL_POSES
}

/// The frame of `resource`'s turn that `turn` falls on, baked ahead by the strip's own
/// thread, or the newest frame behind it while the frames around it are still being baked.
/// An `eager` turn is a roll, drawn from the coarse poses the thread bakes for rolls.
fn turned_frame(
    resource: &Resource,
    still: &Arc<RenderImage>,
    edge: u32,
    turn: f32,
    eager: bool,
    window: &mut Window,
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    let index = turn_index(turn);
    let roll = match eager {
        true => Some(roll_index(turn)),
        false => None,
    };
    TURNING.with(|cache| {
        let mut cache = cache.borrow_mut();
        let key = (resource.clone(), edge);
        let at = match cache.iter().position(|(held, _)| held == &key) {
            Some(at) => at,
            None => {
                cache.insert(0, (key, TurnStrip::new(still.clone(), edge)));
                if cache.len() > TURN_STRIPS {
                    for (_, strip) in cache.drain(TURN_STRIPS..) {
                        strip.forget(&mut |frame| cx.drop_image(frame, Some(window)));
                    }
                }
                0
            }
        };
        // Most recently drawn first, so a strip between turns is what an arriving cover
        // evicts.
        if at != 0 {
            let drawn = cache.remove(at);
            cache.insert(0, drawn);
        }
        let (_, strip) = &mut cache[0];
        let mut dropped = Vec::new();
        let frame = strip.frame(index, roll, &mut |frame| dropped.push(frame));
        for frame in dropped {
            cx.drop_image(frame, Some(window));
        }
        frame
    })
}

/// A cover drawn from frames turned around its centre. `turn` is how far through one whole
/// counterclockwise turn it is, from 0 to 1; the caller drives it from the slide's own clock,
/// so the cover turns exactly as it travels and lands upright.
#[derive(IntoElement)]
pub struct SpinningArtwork {
    url: Option<SharedString>,
    size: Pixels,
    turn: f32,
    eager: bool,
}

impl SpinningArtwork {
    #[track_caller]
    pub fn new(url: Option<impl Into<SharedString>>) -> Self {
        Self {
            url: url.map(Into::into),
            size: px(28.),
            turn: 0.,
            eager: false,
        }
    }

    pub fn size(mut self, size: Pixels) -> Self {
        self.size = size;
        self
    }

    /// How far through its whole turn the cover is: 0 upright, 1 upright again.
    pub fn turn(mut self, turn: f32) -> Self {
        self.turn = turn;
        self
    }

    /// Draws a one-shot roll: the frame comes from the coarse poses the strip bakes for
    /// rolls, which the thread keeps up with, so a whole turn never lands as work on the
    /// drawing thread.
    pub fn eager(mut self) -> Self {
        self.eager = true;
        self
    }
}

impl RenderOnce for SpinningArtwork {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let size = snapped(self.size, window);
        let fallback = Artwork::new(self.url.clone())
            .size(size)
            .circle()
            .into_any_element();
        let Some(url) = self.url else {
            return fallback;
        };

        let cache = ArtworkCache::entity(cx);
        let resource = resource(url);
        let picture = Picture::Cover(resource.clone());
        let edge = sample_edge(size, window);
        let loaded = cache.update(cx, |cache, cx| cache.load_at(&picture, edge, window, cx));
        let turned = match loaded {
            Some(Ok(still)) => turned_frame(
                &resource,
                &still,
                edge.min(SPIN_EDGE),
                self.turn,
                self.eager,
                window,
                cx,
            ),
            Some(Err(_)) | None => None,
        };
        match turned {
            Some(frame) => img(ImageSource::Render(frame))
                .size(size)
                .object_fit(ObjectFit::Cover)
                .rounded(size / 2.)
                .into_any_element(),
            None => fallback,
        }
    }
}

/// Crops a still to its centre square and scales it to `edge`, the square the turn samples.
/// The still arrives BGRA; the turn is sampled in RGBA.
fn turned_base(still: &RenderImage, edge: u32) -> Option<RgbaImage> {
    let bytes = still.as_bytes(0)?;
    let size = still.size(0);
    let (width, height) = (size.width.0 as u32, size.height.0 as u32);
    if width == 0 || height == 0 {
        return None;
    }
    let mut rgba = Vec::with_capacity(bytes.len());
    for pixel in bytes.as_chunks::<4>().0 {
        rgba.extend_from_slice(&[pixel[2], pixel[1], pixel[0], pixel[3]]);
    }
    let source = RgbaImage::from_raw(width, height, rgba)?;
    let side = width.min(height);
    let square =
        imageops::crop_imm(&source, (width - side) / 2, (height - side) / 2, side, side).to_image();
    Some(match side > edge {
        true => imageops::resize(&square, edge, edge, imageops::FilterType::Triangle),
        false => square,
    })
}

fn rotate_cover(source: &RgbaImage, angle: f32) -> RgbaImage {
    let (width, height) = source.dimensions();
    let center = (width as f32 - 1.) / 2.;
    let (sin, cos) = angle.sin_cos();
    let mut turned = RgbaImage::new(width, height);
    for y in 0..height {
        for x in 0..width {
            let dx = x as f32 - center;
            let dy = y as f32 - center;
            let sx = cos * dx + sin * dy + center;
            let sy = -sin * dx + cos * dy + center;
            let pixel = sample_cover(source, sx, sy);
            turned.put_pixel(x, y, pixel);
        }
    }
    turned
}

fn sample_cover(source: &RgbaImage, x: f32, y: f32) -> Rgba<u8> {
    let (width, height) = source.dimensions();
    if x < 0. || y < 0. || x > (width - 1) as f32 || y > (height - 1) as f32 {
        return Rgba([0, 0, 0, 0]);
    }
    let x0 = x.floor() as u32;
    let y0 = y.floor() as u32;
    let x1 = (x0 + 1).min(width - 1);
    let y1 = (y0 + 1).min(height - 1);
    let fx = x - x0 as f32;
    let fy = y - y0 as f32;
    let sample = |x: u32, y: u32, weight: f32| {
        let pixel = source.get_pixel(x, y);
        [
            pixel[0] as f32 * weight,
            pixel[1] as f32 * weight,
            pixel[2] as f32 * weight,
            pixel[3] as f32 * weight,
        ]
    };
    let mut out = [0.; 4];
    for (x, y, weight) in [
        (x0, y0, (1. - fx) * (1. - fy)),
        (x1, y0, fx * (1. - fy)),
        (x0, y1, (1. - fx) * fy),
        (x1, y1, fx * fy),
    ] {
        let pixel = sample(x, y, weight);
        for channel in 0..4 {
            out[channel] += pixel[channel];
        }
    }
    Rgba([
        out[0].round().clamp(0., 255.) as u8,
        out[1].round().clamp(0., 255.) as u8,
        out[2].round().clamp(0., 255.) as u8,
        out[3].round().clamp(0., 255.) as u8,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Delay, Rgba, codecs::gif::GifEncoder};

    #[test]
    fn a_turning_cover_bakes_a_whole_turn() {
        let image = Arc::new(RenderImage::new(vec![Frame::new(RgbaImage::from_pixel(
            SPIN_EDGE,
            SPIN_EDGE,
            Rgba([40, 80, 120, 255]),
        ))]));
        let strip = TurnStrip::new(image.clone(), SPIN_EDGE);
        let base = turned_base(&image, SPIN_EDGE).expect("base");
        let start = strip.frames.bake(&base, 0);
        let quarter = strip.frames.bake(&base, TURN_FRAMES / 4);
        assert_eq!(start.size(0), image.size(0));
        assert!(!Arc::ptr_eq(&start, &quarter));
        // One whole turn lands in the pose it started in.
        assert_eq!(turn_index(1.), turn_index(0.));
        assert_eq!(turn_index(0.25), TURN_FRAMES / 4);
    }

    #[test]
    fn artwork_loader_targets_the_requested_edge() {
        let image = RgbaImage::from_pixel(240, 120, Rgba([20, 40, 60, 255]));
        let frame = artwork_frame(DynamicImage::ImageRgba8(image), 64);

        assert_eq!(frame.width(), 64);
        assert_eq!(frame.height(), 64);
    }

    /// A tall picture as narrow as it is drawn was held whole, gigabytes of it.
    #[test]
    fn a_narrow_picture_is_not_held_at_its_full_height() {
        let tall = || DynamicImage::ImageRgba8(RgbaImage::new(16, 4_000));
        assert_eq!(artwork_frame(tall(), 64).dimensions(), (16, 64));
        let small = DynamicImage::ImageRgba8(RgbaImage::new(16, 32));
        assert_eq!(artwork_frame(small, 64).dimensions(), (16, 32));
        assert_eq!(artwork_frame(tall(), WIDE | 64).dimensions(), (16, 64));
        assert_eq!(artwork_frame(tall(), WIDE | 8).dimensions(), (8, 32));
    }

    /// The frames of a canvas past the limit fail without end, so none of them may be asked for.
    #[test]
    fn an_animation_on_a_giant_canvas_is_refused() {
        let mut bytes = Vec::new();
        GifEncoder::new(&mut bytes)
            .encode_frames([Frame::new(RgbaImage::from_pixel(
                2,
                2,
                Rgba([1, 2, 3, 255]),
            ))])
            .unwrap();
        bytes[6..10].copy_from_slice(&[0, 64, 0, 64]);
        assert!(raster_frames(&bytes, ImageFormat::Gif, 64, true).is_err());
    }

    /// Every frame of a tiny animation can cover a large canvas, so what is kept adds up.
    #[test]
    fn an_animation_ends_where_it_would_take_too_much() {
        let mut bytes = Vec::new();
        let frame = || Frame::new(RgbaImage::from_pixel(1024, 1024, Rgba([1, 2, 3, 255])));
        GifEncoder::new(&mut bytes)
            .encode_frames((0..40).map(|_| frame()))
            .unwrap();
        let frames = raster_frames(&bytes, ImageFormat::Gif, 0, true).unwrap();
        assert_eq!(frames.len(), ANIMATION_BYTES / (1024 * 1024 * 4));
    }

    #[test]
    fn a_picture_file_past_the_limit_is_not_read() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("cover.jpg");
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(LARGEST_FILE).unwrap();
        assert!(read_picture(&path).is_ok());
        file.set_len(LARGEST_FILE + 1).unwrap();
        assert!(read_picture(&path).is_err());
    }

    /// An OpenEXR picture that is drawn `shown` wide and tall and stores its one block `stored` wide.
    fn open_exr(shown: i32, stored: i32) -> Vec<u8> {
        let attribute = |name: &str, kind: &str, value: &[u8]| {
            let size = (value.len() as i32).to_le_bytes();
            [name.as_bytes(), b"\0", kind.as_bytes(), b"\0", &size, value].concat()
        };
        let window =
            |across: i32, down: i32| [0, 0, across - 1, down - 1].map(i32::to_le_bytes).concat();
        let channels: Vec<u8> = ["B", "G", "R"]
            .into_iter()
            .flat_map(|name| {
                let numbers = [1, 0, 1, 1].map(i32::to_le_bytes).concat();
                [name.as_bytes(), b"\0", &numbers].concat()
            })
            .chain([0])
            .collect();
        let one = 1_f32.to_le_bytes();
        let block = [120, 156, 3, 0, 0, 0, 0, 1];
        let head = [
            vec![0x76, 0x2f, 0x31, 0x01, 2, 0, 0, 0],
            attribute("channels", "chlist", &channels),
            attribute("compression", "compression", &[3]),
            attribute("dataWindow", "box2i", &window(stored, 16)),
            attribute("displayWindow", "box2i", &window(shown, shown)),
            attribute("lineOrder", "lineOrder", &[0]),
            attribute("pixelAspectRatio", "float", &one),
            attribute("screenWindowCenter", "v2f", &[0; 8]),
            attribute("screenWindowWidth", "float", &one),
            vec![0],
        ]
        .concat();
        let at = (head.len() as u64 + 8).to_le_bytes();
        let size = (block.len() as i32).to_le_bytes();
        [&head[..], &at, &[0; 4], &size, &block].concat()
    }

    /// The size of an OpenEXR picture says nothing about the block it is stored in, which is
    /// allocated whole.
    #[test]
    fn a_small_picture_stored_in_a_giant_block_is_refused() {
        let bytes = open_exr(1, 1_000_000_000);
        assert_eq!(image::guess_format(&bytes).unwrap(), ImageFormat::OpenExr);
        assert_eq!(picture_format(&bytes), None);
        let png = include_bytes!("../tests/fixtures/two-frame.png");
        assert_eq!(picture_format(png), Some(ImageFormat::Png));
    }

    /// A PNG of 45 bytes whose header claims a picture of petabytes.
    #[test]
    fn a_picture_that_claims_more_than_it_may_take_is_refused() {
        let bytes = [
            137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 15, 66, 64, 127, 255,
            255, 255, 8, 6, 0, 0, 0, 38, 34, 175, 243, 0, 0, 0, 0, 73, 68, 65, 84, 53, 175, 6, 30,
        ];
        assert!(raster_frames(&bytes, ImageFormat::Png, 64, false).is_err());
        assert!(raster_frames(&bytes, ImageFormat::Png, 64, true).is_err());
    }

    #[test]
    fn artwork_loader_preserves_animated_frames() {
        let mut bytes = Vec::new();
        GifEncoder::new(&mut bytes)
            .encode_frames([
                Frame::from_parts(
                    RgbaImage::from_pixel(120, 120, Rgba([20, 40, 60, 255])),
                    0,
                    0,
                    Delay::from_numer_denom_ms(80, 1),
                ),
                Frame::from_parts(
                    RgbaImage::from_pixel(120, 120, Rgba([80, 100, 120, 255])),
                    0,
                    0,
                    Delay::from_numer_denom_ms(120, 1),
                ),
            ])
            .unwrap();

        let frames = raster_frames(&bytes, ImageFormat::Gif, 64, true).unwrap();

        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].buffer().dimensions(), (64, 64));
        assert_eq!(frames[0].delay(), Delay::from_numer_denom_ms(80, 1));
        assert_eq!(frames[1].delay(), Delay::from_numer_denom_ms(120, 1));

        let still = raster_frames(&bytes, ImageFormat::Gif, 64, false).unwrap();
        assert_eq!(still.len(), 1);
        assert_eq!(still[0].delay(), Delay::from_numer_denom_ms(80, 1));
    }

    /// An animated PNG keeps its frames only when a surface asks for animation, and plays them
    /// with the delays the file gives.
    #[test]
    fn an_apng_cover_plays_only_when_animated() {
        let bytes = include_bytes!("../tests/fixtures/two-frame.png");

        let frames = raster_frames(bytes, ImageFormat::Png, 0, true).unwrap();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].delay(), Delay::from_numer_denom_ms(80, 1));
        assert_eq!(frames[1].delay(), Delay::from_numer_denom_ms(120, 1));

        let still = raster_frames(bytes, ImageFormat::Png, 0, false).unwrap();
        assert_eq!(still.len(), 1);
    }

    /// The decoder composes no animation of 16 bits a channel, and the cover must not go missing.
    #[test]
    fn a_16_bit_apng_cover_shows_its_still() {
        let bytes = include_bytes!("../tests/fixtures/two-frame-16-bit.png");

        assert_eq!(
            raster_frames(bytes, ImageFormat::Png, 0, true)
                .unwrap()
                .len(),
            1
        );
    }

    /// A still decode never stands in for an animated one, or the other way around, and the
    /// animation flag never counts as part of the edge.
    #[test]
    fn animation_sets_decodes_apart_from_stills() {
        assert!(!near(64 | ANIMATED, 64));
        assert!(!near(64, 64 | ANIMATED));
        assert!(near(128 | ANIMATED, 64 | ANIMATED));
        assert_eq!(
            artwork_frame(
                DynamicImage::ImageRgba8(RgbaImage::from_pixel(16, 16, Rgba([1, 2, 3, 255]))),
                8 | ANIMATED
            )
            .dimensions(),
            (8, 8)
        );
    }
}
