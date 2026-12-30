//! 歌词行的字形轮廓。
//!
//! 扇形歌词不走位图：整行文字交给 usvg 成形并取出轮廓，再交给 GPUI 的矢量路径渲染，
//! 由 GPU 逐像素算绕数。旋转、缩放都写进路径本身，任何角度、任何字号都是精确的
//! 抗锯齿边缘；也没有位图可缓存，自然没有位图会过期，或者一张张堆在显存里。
//!
//! 成形用的是内嵌的歌词字体，缺字先落到内嵌的界面字体和 Hangul 子集；系统字体由后台
//! 线程扫完再补进来，到位前排好的行按新的一轮重排一次。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};

use gpui::{App, AppContext as _};
use usvg::fontdb::Database;

/// 内嵌的三张脸，按回退查找的先后排：歌词字体、界面字体、Hangul 子集。
const BUNDLED: [&str; 3] = [
    "fonts/AlimamaDongFangDaKai-Regular.ttf",
    "fonts/AlibabaPuHuiTi-3-65-Medium.ttf",
    "fonts/SonoraHangul.ttf",
];

/// 一段轮廓指令。坐标在行自己的坐标系里：基线是 `y = 0`，行首是 `x = 0`。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Verb {
    Move([f32; 2]),
    Line([f32; 2]),
    /// 终点在前，控制点在后。
    Quad([f32; 2], [f32; 2]),
    /// 终点在前，两个控制点在后。
    Cubic([f32; 2], [f32; 2], [f32; 2]),
    Close,
}

/// 一行文字的全部笔画轮廓，连同它的墨迹范围。
#[derive(Debug, Default)]
pub(crate) struct Outline {
    pub(crate) verbs: Vec<Verb>,
    /// 墨迹的左、上、右、下。
    bounds: [f32; 4],
}

impl Outline {
    pub(crate) fn is_empty(&self) -> bool {
        self.verbs.is_empty()
    }

    pub(crate) fn left(&self) -> f32 {
        self.bounds[0]
    }

    pub(crate) fn right(&self) -> f32 {
        self.bounds[2]
    }

    /// 墨迹的上、下缘；排版留白时用它核对字没有画出字身。
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn span(&self) -> [f32; 4] {
        self.bounds
    }

    pub(crate) fn width(&self) -> f32 {
        (self.bounds[2] - self.bounds[0]).max(0.)
    }

    /// 记下一个点并换到行坐标系里。
    fn place(&mut self, transform: usvg::Transform, at: (f32, f32)) -> Option<[f32; 2]> {
        let (x, y) = (
            transform.sx * at.0 + transform.kx * at.1 + transform.tx,
            transform.ky * at.0 + transform.sy * at.1 + transform.ty,
        );
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        self.bounds[0] = self.bounds[0].min(x);
        self.bounds[1] = self.bounds[1].min(y);
        self.bounds[2] = self.bounds[2].max(x);
        self.bounds[3] = self.bounds[3].max(y);
        Some([x, y])
    }

    /// 收下一张路径的全部子路径。
    fn absorb(&mut self, path: &usvg::tiny_skia_path::Path, transform: usvg::Transform) {
        use usvg::tiny_skia_path::PathSegment;

        let mut current = [0.; 2];
        for segment in path.segments() {
            match segment {
                PathSegment::MoveTo(at) => {
                    if let Some(at) = self.place(transform, (at.x, at.y)) {
                        current = at;
                        self.verbs.push(Verb::Move(at));
                    }
                }
                PathSegment::LineTo(at) => {
                    if let Some(at) = self.place(transform, (at.x, at.y)) {
                        current = at;
                        self.verbs.push(Verb::Line(at));
                    }
                }
                PathSegment::QuadTo(control, at) => {
                    let (Some(control), Some(at)) = (
                        self.place(transform, (control.x, control.y)),
                        self.place(transform, (at.x, at.y)),
                    ) else {
                        continue;
                    };
                    current = at;
                    self.verbs.push(Verb::Quad(at, control));
                }
                PathSegment::CubicTo(first, second, at) => {
                    let (Some(first), Some(second), Some(at)) = (
                        self.place(transform, (first.x, first.y)),
                        self.place(transform, (second.x, second.y)),
                        self.place(transform, (at.x, at.y)),
                    ) else {
                        continue;
                    };
                    // 路径渲染把三阶曲线拆成二阶时容差是四分之一像素；对半切两次，
                    // 这点误差就小到看不出了。
                    self.split(current, first, second, at, 2);
                    current = at;
                }
                PathSegment::Close => self.verbs.push(Verb::Close),
            }
        }
    }

    /// 把一段三阶曲线对半切 `depth` 次。
    fn split(
        &mut self,
        from: [f32; 2],
        first: [f32; 2],
        second: [f32; 2],
        to: [f32; 2],
        depth: u8,
    ) {
        if depth == 0 {
            self.verbs.push(Verb::Cubic(to, first, second));
            return;
        }
        let mid = |p: [f32; 2], q: [f32; 2]| [(p[0] + q[0]) / 2., (p[1] + q[1]) / 2.];
        let a = mid(from, first);
        let b = mid(first, second);
        let c = mid(second, to);
        let ab = mid(a, b);
        let bc = mid(b, c);
        let middle = mid(ab, bc);
        self.split(from, a, ab, middle, depth - 1);
        self.split(middle, bc, c, to, depth - 1);
    }
}

/// 一轮可用的字体。`generation` 每换一轮加一，靠它排过的行才知道该重排。
pub(crate) struct Faces {
    pub(crate) db: Arc<Database>,
    pub(crate) generation: u64,
}

static FACES: RwLock<Option<Arc<Faces>>> = RwLock::new(None);
static LOADING: AtomicBool = AtomicBool::new(false);

fn loaded() -> Option<Arc<Faces>> {
    FACES.read().ok()?.clone()
}

/// 当前这一轮字体。第一次问起时先把内嵌的几张装上，再让后台线程去补系统字体。
pub(crate) fn faces(cx: &mut App) -> Arc<Faces> {
    if let Some(faces) = loaded() {
        return faces;
    }
    let mut slot = FACES.write().expect("the face registry is never poisoned");
    let faces = slot
        .get_or_insert_with(|| {
            Arc::new(Faces {
                db: bundled(cx),
                generation: 1,
            })
        })
        .clone();
    drop(slot);
    gather_system(cx);
    faces
}

fn bundled(cx: &App) -> Arc<Database> {
    let mut db = Database::new();
    let source = cx.asset_source().clone();
    for path in BUNDLED {
        match source.load(path) {
            Ok(Some(bytes)) => {
                db.load_font_data(bytes.into_owned());
            }
            Ok(None) => log::warn!("glyphs: {path} is not bundled"),
            Err(error) => log::warn!("glyphs: {path} failed to load: {error}"),
        }
    }
    db.set_sans_serif_family("Alibaba PuHuiTi 3.0");
    db.set_serif_family("Alibaba PuHuiTi 3.0");
    Arc::new(db)
}

/// 系统字体要扫上几百毫秒，放到后台线程去；装好之后换上新的一轮。
fn gather_system(cx: &mut App) {
    let Some(base) = loaded().map(|faces| faces.db.clone()) else {
        return;
    };
    if LOADING.swap(true, Ordering::AcqRel) {
        return;
    }
    cx.spawn(async move |cx| {
        let db = cx
            .background_spawn(async move {
                // 内嵌的几张排在前面，回退查找才会先轮到它们。
                let mut db = (*base).clone();
                db.load_system_fonts();
                db
            })
            .await;
        if let Ok(mut slot) = FACES.write() {
            *slot = Some(Arc::new(Faces {
                db: Arc::new(db),
                generation: slot.as_ref().map_or(1, |faces| faces.generation + 1),
            }));
        }
        LOADING.store(false, Ordering::Release);
    })
    .detach();
}

/// 一行文字的轮廓。缺字的回退由 usvg 自己到库里找，找不到就跳过这个字。
pub(crate) fn outline(text: &str, size: f32, family: &str, faces: &Faces) -> Outline {
    let family = escape_xml(&format!("'{}'", css_family(family)));
    let svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\"><text x=\"0\" y=\"0\" font-family=\"{family}\" font-size=\"{size:.2}\" font-weight=\"400\" xml:space=\"preserve\">{}</text></svg>",
        escape_xml(text)
    );
    let options = usvg::Options {
        fontdb: faces.db.clone(),
        ..Default::default()
    };
    let mut outline = Outline::default();
    if let Ok(tree) = usvg::Tree::from_data(svg.as_bytes(), &options) {
        collect_group(tree.root(), &mut outline);
    }
    outline
}

fn collect_group(group: &usvg::Group, outline: &mut Outline) {
    for child in group.children() {
        collect(child, outline);
    }
}

fn collect(node: &usvg::Node, outline: &mut Outline) {
    match node {
        usvg::Node::Group(group) => collect_group(group, outline),
        usvg::Node::Path(path) => outline.absorb(path.data(), path.abs_transform()),
        usvg::Node::Text(text) => collect_group(text.flattened(), outline),
        // 彩色的 emoji 字在这里画不成单色，跳过。
        usvg::Node::Image(_) => {}
    }
}

fn escape_xml(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            // XML 1.0 不收的控制字符，留着会让整份文档解析失败。
            '\u{0}'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' | '\u{7f}' => {}
            _ => escaped.push(character),
        }
    }
    escaped
}

/// Escapes a font family for a single-quoted CSS font-family string. XML escaping runs after
/// this and turns any apostrophe back into a character the CSS parser sees as escaped.
fn css_family(family: &str) -> String {
    let mut escaped = String::with_capacity(family.len());
    for character in family.chars() {
        match character {
            '\\' | '\'' => {
                escaped.push('\\');
                escaped.push(character);
            }
            '\u{0}'..='\u{1f}' | '\u{7f}' => {
                escaped.push_str(&format!("\\{:x} ", character as u32));
            }
            _ => escaped.push(character),
        }
    }
    escaped
}

/// 测试没有 AssetSource，字体直接从磁盘读。
#[cfg(all(test, target_os = "windows"))]
pub(crate) mod testing {
    use super::*;

    pub(crate) fn faces() -> Faces {
        let mut db = Database::new();
        for name in [
            "AlimamaDongFangDaKai-Regular.ttf",
            "AlibabaPuHuiTi-3-65-Medium.ttf",
            "SonoraHangul.ttf",
        ] {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../assets/fonts")
                .join(name);
            db.load_font_data(std::fs::read(path).expect("a bundled face"));
        }
        db.set_sans_serif_family("Alibaba PuHuiTi 3.0");
        db.set_serif_family("Alibaba PuHuiTi 3.0");
        Faces {
            db: Arc::new(db),
            generation: 1,
        }
    }
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::testing::faces;
    use super::*;
    use crate::shared::typeface::LYRICS_FONT;

    #[test]
    fn a_line_of_cjk_lands_on_its_baseline_at_full_width() {
        let outline = outline("你按照轮流发言", 42., LYRICS_FONT, &faces());
        assert!(!outline.is_empty());
        assert!((outline.width() - 290.).abs() < 4., "{:?}", outline.bounds);
        // 字身坐在基线之上，底下只留一点点。
        assert!(outline.bounds[1] < -30. && outline.bounds[1] > -40.);
        assert!(outline.bounds[3] > 0. && outline.bounds[3] < 12.);
        assert_eq!(outline.bounds[0], outline.left());
        assert!(outline.verbs.iter().any(|verb| matches!(verb, Verb::Close)));
        // 歌词字体是 TrueType 轮廓，全是二阶曲线。
        assert!(
            outline
                .verbs
                .iter()
                .all(|verb| !matches!(verb, Verb::Cubic(..)))
        );
    }

    #[test]
    fn a_wider_size_stretches_the_same_line() {
        let faces = faces();
        let small = outline("Hello world 123", 20., LYRICS_FONT, &faces);
        let large = outline("Hello world 123", 40., LYRICS_FONT, &faces);
        assert!((large.width() / small.width() - 2.).abs() < 0.05);
    }

    #[test]
    fn nothing_in_and_nothing_out() {
        let faces = faces();
        assert!(outline("", 42., LYRICS_FONT, &faces).is_empty());
        assert!(outline("   ", 42., LYRICS_FONT, &faces).is_empty());
    }

    #[test]
    fn xml_specials_and_stray_controls_survive_shaping() {
        let faces = faces();
        for text in ["<&\">'", "a\u{0}b", "\u{1}"] {
            let outline = outline(text, 42., LYRICS_FONT, &faces);
            if !text.trim_matches(['\u{0}', '\u{1}']).is_empty() {
                assert!(!outline.is_empty(), "{text:?}");
            }
        }
    }

    #[test]
    fn the_hangul_subset_answers_for_korean() {
        let outline = outline("안녕하세요", 30., LYRICS_FONT, &faces());
        assert!(!outline.is_empty());
        assert!(outline.width() > 100.);
    }
}
