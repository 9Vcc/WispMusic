use std::borrow::Cow;
use std::io::Read;

use anyhow::Result;
use gpui::{App, AssetSource, SharedString};

include!(concat!(env!("OUT_DIR"), "/fonts.rs"));

/// RGBA icon sizes shared by X11 windows and status notifier pixmaps.
#[cfg(target_os = "linux")]
pub const LINUX_ICONS: &[(u32, &[u8])] = &[
    (
        16,
        include_bytes!("../../../assets/linux/icons/hicolor/16x16/apps/wisp.png"),
    ),
    (
        22,
        include_bytes!("../../../assets/linux/icons/hicolor/22x22/apps/wisp.png"),
    ),
    (
        24,
        include_bytes!("../../../assets/linux/icons/hicolor/24x24/apps/wisp.png"),
    ),
    (
        32,
        include_bytes!("../../../assets/linux/icons/hicolor/32x32/apps/wisp.png"),
    ),
    (
        48,
        include_bytes!("../../../assets/linux/icons/hicolor/48x48/apps/wisp.png"),
    ),
    (
        64,
        include_bytes!("../../../assets/linux/icons/hicolor/64x64/apps/wisp.png"),
    ),
    (
        128,
        include_bytes!("../../../assets/linux/icons/hicolor/128x128/apps/wisp.png"),
    ),
    (
        256,
        include_bytes!("../../../assets/linux/icons/hicolor/256x256/apps/wisp.png"),
    ),
    (
        512,
        include_bytes!("../../../assets/linux/icons/hicolor/512x512/apps/wisp.png"),
    ),
];

/// Embedded fonts and platform artwork exposed to GPUI alongside the active icon pack.
pub struct Assets;

fn decompress_font(bytes: &'static [u8]) -> Result<Cow<'static, [u8]>> {
    let mut font = Vec::new();
    flate2::read::GzDecoder::new(bytes).read_to_end(&mut font)?;
    Ok(Cow::Owned(font))
}

impl Assets {
    pub fn load_fonts(&self, cx: &App) -> Result<()> {
        let embedded = FONTS
            .iter()
            .map(|(_, bytes)| decompress_font(bytes))
            .collect::<Result<Vec<_>>>()?;

        cx.text_system().add_fonts(embedded)
    }
}

/// GPUI's SVG renderer loads these two paths into its own font database. Point
/// them at the app's bundled faces so SVG text draws with the same typeface as
/// native lyrics.
const SVG_FONT_SOURCES: [(&str, &str); 2] = [
    (
        "fonts/ibm-plex-sans/IBMPlexSans-Regular.ttf",
        "fonts/AlimamaDongFangDaKai-Regular.ttf",
    ),
    (
        "fonts/lilex/Lilex-Regular.ttf",
        "fonts/AlibabaPuHuiTi-3-65-Medium.ttf",
    ),
];

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(bytes) = icons::Assets.load(path)? {
            return Ok(Some(bytes));
        }
        if let Some((_, target)) = SVG_FONT_SOURCES.iter().find(|(alias, _)| *alias == path) {
            if let Some((_, bytes)) = FONTS.iter().find(|(name, _)| name == target) {
                return decompress_font(bytes).map(Some);
            }
        }
        if let Some((_, bytes)) = FONTS.iter().find(|(name, _)| *name == path) {
            return decompress_font(bytes).map(Some);
        }
        log::warn!("assets: {path} is not registered");
        Ok(None)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut listed = icons::Assets.list(path)?;
        listed.extend(
            FONTS
                .iter()
                .filter(|(name, _)| name.starts_with(path))
                .map(|(name, _)| SharedString::new_static(name)),
        );
        Ok(listed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{DevicePixels, Size, SvgRenderer, SvgSize};
    use std::sync::Arc;

    #[test]
    fn svg_font_paths_point_at_the_bundled_faces() {
        for (alias, target) in SVG_FONT_SOURCES {
            let alias = Assets.load(alias).unwrap().unwrap();
            let target = Assets.load(target).unwrap().unwrap();
            assert_eq!(alias, target);
        }
    }

    #[test]
    fn svg_text_draws_with_the_bundled_lyric_face() {
        let platform = gpui_platform::current_platform(false);
        let text = Arc::new(gpui::TextSystem::new(platform.text_system()));
        let renderer = SvgRenderer::new(Arc::new(Assets), text);
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="320" height="80"><text x="0" y="60" font-family="'Alimama DongFangDaKai'" font-weight="400" font-size="48" fill="#fff">歌词</text></svg>"##;
        let parsed = renderer.parse_svg(svg.as_bytes()).unwrap();
        let image = renderer
            .render_parsed(
                &parsed,
                SvgSize::ExactSize(Size::new(DevicePixels(320), DevicePixels(80))),
            )
            .unwrap();
        let alpha = image
            .as_bytes(0)
            .unwrap()
            .iter()
            .skip(3)
            .step_by(4)
            .any(|alpha| *alpha > 0);
        assert!(alpha);
    }
}

/// Matches the installed desktop file for launcher icons and window grouping on Linux.
pub fn app_id() -> &'static str {
    match cfg!(target_os = "linux") && std::path::Path::new("/.flatpak-info").exists() {
        true => "io.github.nolight132.wisp",
        false => "wisp",
    }
}
