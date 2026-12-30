// [wisp] vendored Sonora 界面代码，设置页裁剪后留下未用的槽位与行构造器，暂不逐个删除。
mod brand;
mod chrome;
mod root;
mod screens;
mod shared;
mod shells;
mod splash;

pub use chrome::ToastStack;
pub use chrome::install_legacy_client_area;
#[cfg(target_os = "macos")]
pub use chrome::traffic_lights;
pub use chrome::tray_menu::{MENU_HEIGHT, MENU_WIDTH, TrayMenuClosed, TrayMenuView};
pub use root::Root;
use screens::artist::ArtistView;
use screens::artist_songs::ArtistSongsView;
use screens::detail::DetailView;
use screens::equalizer::EqualizerView;
use screens::genre::GenreView;
use screens::history::HistoryView;
use screens::home::HomeView;
pub use screens::library::LibraryView;
pub use screens::login::LoginView;
pub use screens::settings::SettingsView;
use screens::song::SongView;
use screens::user::UserView;
use shared::adaptive::Adaptive;
/// Whether the typeface picker is probing a family right now, which is the only reason a panic
/// is expected in this process. The panic hook reads it to stay quiet about those.
pub use shared::typeface::probing as probing_typefaces;
pub use shells::desktop_lyrics::install as install_desktop_lyrics;
use shells::fullscreen::FullscreenView;
/// Shows or closes the mini player from outside the interface, for the tray and the
/// second-instance hand-off, which both work on the main window instead.
pub use shells::mini::{dismiss as dismiss_mini, reveal as reveal_mini};

/// The binary supplies the debug badge's branch so a new checkout can reuse the compiled views.
pub struct BuildBranch(pub &'static str);

impl gpui::Global for BuildBranch {}
