//! Frozen `op` numbers for the single `wisp_call(op, arg)` entry point.
//!
//! Ranges are capability groups, not trait order: adding a method appends inside its group so
//! an existing number never moves. The ABI only grows; a removed op stays reserved.

/// `MusicApi` — session, covers and share links.
pub mod music_api {
    pub const ALIVE: u32 = 0x0100;
    pub const COVER_AT: u32 = 0x0101;
    pub const COVER_ORIGINAL: u32 = 0x0102;
    pub const SHARE_URL: u32 = 0x0103;
    pub const PROFILE: u32 = 0x0104;
    pub const USER: u32 = 0x0105;

    /// Artist pages and the saved-artist library.
    pub const ARTIST: u32 = 0x0110;
    pub const ARTIST_CATALOGUE: u32 = 0x0111;
    pub const ARTIST_TRACKS: u32 = 0x0112;
    pub const ARTIST_PROFILE: u32 = 0x0113;
    pub const ARTIST_IMAGES: u32 = 0x0114;
    pub const SAVED_ARTISTS: u32 = 0x0115;
    pub const ALL_ARTISTS: u32 = 0x0116;
    pub const SAVED_ARTISTS_PAGED: u32 = 0x0117;
    pub const ALL_ARTISTS_PAGED: u32 = 0x0118;
    pub const SET_ARTIST_SAVED: u32 = 0x0119;

    /// Search entry points.
    pub const SEARCH_KEYWORDS: u32 = 0x0120;
    pub const SEARCH: u32 = 0x0121;
    pub const SEARCH_ALBUMS: u32 = 0x0122;
    pub const SEARCH_PLAYLISTS: u32 = 0x0123;
    pub const SEARCH_ARTISTS: u32 = 0x0124;
    pub const SEARCH_ALL: u32 = 0x0125;

    /// Album pages and the saved-album library.
    pub const ALBUM: u32 = 0x0130;
    pub const ALBUM_TRACKS: u32 = 0x0131;
    pub const ALBUM_CATALOGUE: u32 = 0x0132;
    pub const SAVED_ALBUMS: u32 = 0x0133;
    pub const ALL_ALBUMS: u32 = 0x0134;
    pub const SAVED_ALBUMS_PAGED: u32 = 0x0135;
    pub const ALL_ALBUMS_PAGED: u32 = 0x0136;
    pub const SET_ALBUM_SAVED: u32 = 0x0137;

    /// Home feed, genres and recently played.
    pub const HOME: u32 = 0x0140;
    pub const HOME_PAGED: u32 = 0x0141;
    pub const NAME_HOME_PLAYLISTS: u32 = 0x0142;
    pub const GENRES: u32 = 0x0143;
    pub const GENRE: u32 = 0x0144;
    pub const GENRE_COVER: u32 = 0x0145;
    pub const RECENTLY_PLAYED: u32 = 0x0146;

    /// Tracks and the track library.
    pub const SAVED_TRACKS: u32 = 0x0150;
    pub const SAVED_TRACKS_PAGED: u32 = 0x0151;
    pub const ALL_TRACKS: u32 = 0x0152;
    pub const ALL_TRACKS_PAGED: u32 = 0x0153;
    pub const SET_TRACK_SAVED: u32 = 0x0154;
    pub const TRACK: u32 = 0x0155;
    pub const TRACK_TAGS: u32 = 0x0156;
    pub const SET_TRACK_TAGS: u32 = 0x0157;
    pub const DELETE_TRACK_FILE: u32 = 0x0158;
    pub const TRACK_PLAYCOUNT: u32 = 0x0159;
    pub const TRACK_RADIO: u32 = 0x015A;
    pub const REPORT: u32 = 0x015B;
    pub const PLAYED: u32 = 0x015C;
    pub const REPORT_PLAY: u32 = 0x015D;
    pub const DISLIKE: u32 = 0x015E;
    /// The song's climax segments, for the marks over the seek bar.
    pub const CLIMAX: u32 = 0x015F;

    /// Playlists, pins and playlist mutations.
    pub const PLAYLISTS: u32 = 0x0160;
    pub const SET_PINNED: u32 = 0x0161;
    pub const PIN_TARGETS: u32 = 0x0162;
    pub const PIN_URI: u32 = 0x0163;
    pub const PLAYLIST: u32 = 0x0164;
    pub const PLAYLIST_CONTINUATION: u32 = 0x0165;
    pub const PLAYLIST_TRACKS: u32 = 0x0166;
    pub const PLAYLIST_COVERS: u32 = 0x0167;
    pub const CREATE_PLAYLIST: u32 = 0x0168;
    pub const RENAME_PLAYLIST: u32 = 0x0169;
    pub const DELETE_PLAYLIST: u32 = 0x016A;
    pub const REMOVE_PLAYLIST_FROM_LIBRARY: u32 = 0x016B;
    pub const ADD_PLAYLIST_TO_LIBRARY: u32 = 0x016C;
    pub const SET_IN_LIBRARY: u32 = 0x016D;
    pub const SET_PLAYLIST_PUBLIC: u32 = 0x016E;
    pub const SET_PLAYLIST_COVER: u32 = 0x016F;

    /// Smart playlists, playlist track editing and import/export.
    pub const SMART_PLAYLIST: u32 = 0x0170;
    pub const CREATE_SMART_PLAYLIST: u32 = 0x0171;
    pub const UPDATE_SMART_PLAYLIST: u32 = 0x0172;
    pub const ADD_TRACK_TO_PLAYLIST: u32 = 0x0173;
    pub const ADD_TRACKS_TO_PLAYLIST: u32 = 0x0174;
    pub const REMOVE_TRACK_FROM_PLAYLIST: u32 = 0x0175;
    pub const REORDER_PLAYLIST: u32 = 0x0176;
    pub const IMPORT_PLAYLIST: u32 = 0x0177;
    pub const EXPORT_PLAYLIST: u32 = 0x0178;

    pub const ALL: [u32; 78] = [
        ALIVE,
        COVER_AT,
        COVER_ORIGINAL,
        SHARE_URL,
        PROFILE,
        USER,
        ARTIST,
        ARTIST_CATALOGUE,
        ARTIST_TRACKS,
        ARTIST_PROFILE,
        ARTIST_IMAGES,
        SAVED_ARTISTS,
        ALL_ARTISTS,
        SAVED_ARTISTS_PAGED,
        ALL_ARTISTS_PAGED,
        SET_ARTIST_SAVED,
        SEARCH_KEYWORDS,
        SEARCH,
        SEARCH_ALBUMS,
        SEARCH_PLAYLISTS,
        SEARCH_ARTISTS,
        SEARCH_ALL,
        ALBUM,
        ALBUM_TRACKS,
        ALBUM_CATALOGUE,
        SAVED_ALBUMS,
        ALL_ALBUMS,
        SAVED_ALBUMS_PAGED,
        ALL_ALBUMS_PAGED,
        SET_ALBUM_SAVED,
        HOME,
        HOME_PAGED,
        NAME_HOME_PLAYLISTS,
        GENRES,
        GENRE,
        GENRE_COVER,
        RECENTLY_PLAYED,
        SAVED_TRACKS,
        SAVED_TRACKS_PAGED,
        ALL_TRACKS,
        ALL_TRACKS_PAGED,
        SET_TRACK_SAVED,
        TRACK,
        TRACK_TAGS,
        SET_TRACK_TAGS,
        DELETE_TRACK_FILE,
        TRACK_PLAYCOUNT,
        TRACK_RADIO,
        REPORT,
        PLAYED,
        REPORT_PLAY,
        DISLIKE,
        CLIMAX,
        PLAYLISTS,
        SET_PINNED,
        PIN_TARGETS,
        PIN_URI,
        PLAYLIST,
        PLAYLIST_CONTINUATION,
        PLAYLIST_TRACKS,
        PLAYLIST_COVERS,
        CREATE_PLAYLIST,
        RENAME_PLAYLIST,
        DELETE_PLAYLIST,
        REMOVE_PLAYLIST_FROM_LIBRARY,
        ADD_PLAYLIST_TO_LIBRARY,
        SET_IN_LIBRARY,
        SET_PLAYLIST_PUBLIC,
        SET_PLAYLIST_COVER,
        SMART_PLAYLIST,
        CREATE_SMART_PLAYLIST,
        UPDATE_SMART_PLAYLIST,
        ADD_TRACK_TO_PLAYLIST,
        ADD_TRACKS_TO_PLAYLIST,
        REMOVE_TRACK_FROM_PLAYLIST,
        REORDER_PLAYLIST,
        IMPORT_PLAYLIST,
        EXPORT_PLAYLIST,
    ];
}

/// `MusicProvider` — identity, libraries and the sign-in lifecycle.
pub mod provider {
    pub const NAME: u32 = 0x0200;
    pub const SLUG: u32 = 0x0201;
    pub const HAS_LIBRARIES: u32 = 0x0202;
    pub const LIBRARY: u32 = 0x0203;
    pub const LIBRARIES: u32 = 0x0204;
    pub const CHOOSE_LIBRARY: u32 = 0x0205;
    pub const FORGET_SCAN: u32 = 0x0206;
    pub const PLAYBACK_FACTORY: u32 = 0x0207;
    pub const TRACK_FROM_PATH: u32 = 0x0208;
    pub const SIGN_IN_OPTIONS: u32 = 0x0209;
    pub const STORED: u32 = 0x020A;
    pub const STORED_GUEST: u32 = 0x020B;
    pub const LOCATION: u32 = 0x020C;
    pub const REACH: u32 = 0x020D;
    pub const LISTENING_TO: u32 = 0x020E;
    pub const PUBLIC_ART: u32 = 0x020F;
    pub const OFFLINE_PLAYBACK: u32 = 0x0210;
    pub const LINK: u32 = 0x0211;
    pub const RESTORE: u32 = 0x0212;
    pub const SIGN_IN: u32 = 0x0213;
    pub const ABANDON: u32 = 0x0214;
    pub const SIGN_OUT: u32 = 0x0215;
    pub const WEB_SIGN_IN: u32 = 0x0216;

    pub const ALL: [u32; 23] = [
        NAME,
        SLUG,
        HAS_LIBRARIES,
        LIBRARY,
        LIBRARIES,
        CHOOSE_LIBRARY,
        FORGET_SCAN,
        PLAYBACK_FACTORY,
        TRACK_FROM_PATH,
        SIGN_IN_OPTIONS,
        STORED,
        STORED_GUEST,
        LOCATION,
        REACH,
        LISTENING_TO,
        PUBLIC_ART,
        OFFLINE_PLAYBACK,
        LINK,
        RESTORE,
        SIGN_IN,
        ABANDON,
        SIGN_OUT,
        WEB_SIGN_IN,
    ];
}

/// `LyricsProvider`.
pub mod lyrics {
    pub const NAME: u32 = 0x0300;
    pub const SEARCH: u32 = 0x0301;

    pub const ALL: [u32; 2] = [NAME, SEARCH];
}

/// Extension ops that have no `MusicApi` equivalent.
pub mod ext {
    /// Resolve a track to a [`crate::StreamPlan`]; bytes stay in the host.
    pub const STREAM_RESOLVE: u32 = 0x0400;
    /// Claim the provider's daily membership reward.
    pub const CHECKIN: u32 = 0x0401;

    pub const ALL: [u32; 2] = [STREAM_RESOLVE, CHECKIN];
}

/// Whether `op` is one the v1 table defines.
pub fn is_known(op: u32) -> bool {
    music_api::ALL.contains(&op)
        || provider::ALL.contains(&op)
        || lyrics::ALL.contains(&op)
        || ext::ALL.contains(&op)
}

/// Every op with its group and the snake_case name `wisp.json`'s `declares.ops` uses. Names
/// repeat across groups (`name`, `search`), so lookups go by group as well as by plain name.
const NAMED: &[(&str, u32, &str)] = &[
    ("music_api", music_api::ALIVE, "alive"),
    ("music_api", music_api::COVER_AT, "cover_at"),
    ("music_api", music_api::COVER_ORIGINAL, "cover_original"),
    ("music_api", music_api::SHARE_URL, "share_url"),
    ("music_api", music_api::PROFILE, "profile"),
    ("music_api", music_api::USER, "user"),
    ("music_api", music_api::ARTIST, "artist"),
    ("music_api", music_api::ARTIST_CATALOGUE, "artist_catalogue"),
    ("music_api", music_api::ARTIST_TRACKS, "artist_tracks"),
    ("music_api", music_api::ARTIST_PROFILE, "artist_profile"),
    ("music_api", music_api::ARTIST_IMAGES, "artist_images"),
    ("music_api", music_api::SAVED_ARTISTS, "saved_artists"),
    ("music_api", music_api::ALL_ARTISTS, "all_artists"),
    (
        "music_api",
        music_api::SAVED_ARTISTS_PAGED,
        "saved_artists_paged",
    ),
    (
        "music_api",
        music_api::ALL_ARTISTS_PAGED,
        "all_artists_paged",
    ),
    ("music_api", music_api::SET_ARTIST_SAVED, "set_artist_saved"),
    ("music_api", music_api::SEARCH_KEYWORDS, "search_keywords"),
    ("music_api", music_api::SEARCH, "search"),
    ("music_api", music_api::SEARCH_ALBUMS, "search_albums"),
    ("music_api", music_api::SEARCH_PLAYLISTS, "search_playlists"),
    ("music_api", music_api::SEARCH_ARTISTS, "search_artists"),
    ("music_api", music_api::SEARCH_ALL, "search_all"),
    ("music_api", music_api::ALBUM, "album"),
    ("music_api", music_api::ALBUM_TRACKS, "album_tracks"),
    ("music_api", music_api::ALBUM_CATALOGUE, "album_catalogue"),
    ("music_api", music_api::SAVED_ALBUMS, "saved_albums"),
    ("music_api", music_api::ALL_ALBUMS, "all_albums"),
    (
        "music_api",
        music_api::SAVED_ALBUMS_PAGED,
        "saved_albums_paged",
    ),
    ("music_api", music_api::ALL_ALBUMS_PAGED, "all_albums_paged"),
    ("music_api", music_api::SET_ALBUM_SAVED, "set_album_saved"),
    ("music_api", music_api::HOME, "home"),
    ("music_api", music_api::HOME_PAGED, "home_paged"),
    (
        "music_api",
        music_api::NAME_HOME_PLAYLISTS,
        "name_home_playlists",
    ),
    ("music_api", music_api::GENRES, "genres"),
    ("music_api", music_api::GENRE, "genre"),
    ("music_api", music_api::GENRE_COVER, "genre_cover"),
    ("music_api", music_api::RECENTLY_PLAYED, "recently_played"),
    ("music_api", music_api::SAVED_TRACKS, "saved_tracks"),
    (
        "music_api",
        music_api::SAVED_TRACKS_PAGED,
        "saved_tracks_paged",
    ),
    ("music_api", music_api::ALL_TRACKS, "all_tracks"),
    ("music_api", music_api::ALL_TRACKS_PAGED, "all_tracks_paged"),
    ("music_api", music_api::SET_TRACK_SAVED, "set_track_saved"),
    ("music_api", music_api::TRACK, "track"),
    ("music_api", music_api::TRACK_TAGS, "track_tags"),
    ("music_api", music_api::SET_TRACK_TAGS, "set_track_tags"),
    (
        "music_api",
        music_api::DELETE_TRACK_FILE,
        "delete_track_file",
    ),
    ("music_api", music_api::TRACK_PLAYCOUNT, "track_playcount"),
    ("music_api", music_api::TRACK_RADIO, "track_radio"),
    ("music_api", music_api::REPORT, "report"),
    ("music_api", music_api::PLAYED, "played"),
    ("music_api", music_api::REPORT_PLAY, "report_play"),
    ("music_api", music_api::DISLIKE, "dislike"),
    ("music_api", music_api::CLIMAX, "climax"),
    ("music_api", music_api::PLAYLISTS, "playlists"),
    ("music_api", music_api::SET_PINNED, "set_pinned"),
    ("music_api", music_api::PIN_TARGETS, "pin_targets"),
    ("music_api", music_api::PIN_URI, "pin_uri"),
    ("music_api", music_api::PLAYLIST, "playlist"),
    (
        "music_api",
        music_api::PLAYLIST_CONTINUATION,
        "playlist_continuation",
    ),
    ("music_api", music_api::PLAYLIST_TRACKS, "playlist_tracks"),
    ("music_api", music_api::PLAYLIST_COVERS, "playlist_covers"),
    ("music_api", music_api::CREATE_PLAYLIST, "create_playlist"),
    ("music_api", music_api::RENAME_PLAYLIST, "rename_playlist"),
    ("music_api", music_api::DELETE_PLAYLIST, "delete_playlist"),
    (
        "music_api",
        music_api::REMOVE_PLAYLIST_FROM_LIBRARY,
        "remove_playlist_from_library",
    ),
    (
        "music_api",
        music_api::ADD_PLAYLIST_TO_LIBRARY,
        "add_playlist_to_library",
    ),
    ("music_api", music_api::SET_IN_LIBRARY, "set_in_library"),
    (
        "music_api",
        music_api::SET_PLAYLIST_PUBLIC,
        "set_playlist_public",
    ),
    (
        "music_api",
        music_api::SET_PLAYLIST_COVER,
        "set_playlist_cover",
    ),
    ("music_api", music_api::SMART_PLAYLIST, "smart_playlist"),
    (
        "music_api",
        music_api::CREATE_SMART_PLAYLIST,
        "create_smart_playlist",
    ),
    (
        "music_api",
        music_api::UPDATE_SMART_PLAYLIST,
        "update_smart_playlist",
    ),
    (
        "music_api",
        music_api::ADD_TRACK_TO_PLAYLIST,
        "add_track_to_playlist",
    ),
    (
        "music_api",
        music_api::ADD_TRACKS_TO_PLAYLIST,
        "add_tracks_to_playlist",
    ),
    (
        "music_api",
        music_api::REMOVE_TRACK_FROM_PLAYLIST,
        "remove_track_from_playlist",
    ),
    ("music_api", music_api::REORDER_PLAYLIST, "reorder_playlist"),
    ("music_api", music_api::IMPORT_PLAYLIST, "import_playlist"),
    ("music_api", music_api::EXPORT_PLAYLIST, "export_playlist"),
    ("provider", provider::NAME, "name"),
    ("provider", provider::SLUG, "slug"),
    ("provider", provider::HAS_LIBRARIES, "has_libraries"),
    ("provider", provider::LIBRARY, "library"),
    ("provider", provider::LIBRARIES, "libraries"),
    ("provider", provider::CHOOSE_LIBRARY, "choose_library"),
    ("provider", provider::FORGET_SCAN, "forget_scan"),
    ("provider", provider::PLAYBACK_FACTORY, "playback_factory"),
    ("provider", provider::TRACK_FROM_PATH, "track_from_path"),
    ("provider", provider::SIGN_IN_OPTIONS, "sign_in_options"),
    ("provider", provider::STORED, "stored"),
    ("provider", provider::STORED_GUEST, "stored_guest"),
    ("provider", provider::LOCATION, "location"),
    ("provider", provider::REACH, "reach"),
    ("provider", provider::LISTENING_TO, "listening_to"),
    ("provider", provider::PUBLIC_ART, "public_art"),
    ("provider", provider::OFFLINE_PLAYBACK, "offline_playback"),
    ("provider", provider::LINK, "link"),
    ("provider", provider::RESTORE, "restore"),
    ("provider", provider::SIGN_IN, "sign_in"),
    ("provider", provider::ABANDON, "abandon"),
    ("provider", provider::SIGN_OUT, "sign_out"),
    ("provider", provider::WEB_SIGN_IN, "web_sign_in"),
    ("lyrics", lyrics::NAME, "name"),
    ("lyrics", lyrics::SEARCH, "search"),
    ("ext", ext::STREAM_RESOLVE, "stream_resolve"),
    ("ext", ext::CHECKIN, "checkin"),
];

/// Resolves an op name the way `wisp.json` writes it (`search`, `stream_resolve`, …). A bare
/// name resolves in the fixed order `music_api`, `provider`, `lyrics`, `ext`; a `group.name`
/// form such as `lyrics.search` or `provider.name` picks a group explicitly. `None` when the
/// name is unknown.
pub fn by_name(name: &str) -> Option<u32> {
    let name = name.trim();
    let (group, op) = match name.split_once('.') {
        Some((group, op)) => (Some(group), op),
        None => (None, name),
    };
    NAMED
        .iter()
        .find(|(named_group, _, named_op)| {
            *named_op == op && group.is_none_or(|group| group == *named_group)
        })
        .map(|(_, code, _)| *code)
}

/// The canonical name of `op`, e.g. for log lines and CLI output.
pub fn name(op: u32) -> Option<&'static str> {
    NAMED
        .iter()
        .find(|(_, code, _)| *code == op)
        .map(|(_, _, name)| *name)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn the_table_matches_the_trait_surface() {
        assert_eq!(music_api::ALL.len(), 78);
        assert_eq!(provider::ALL.len(), 23);
        assert_eq!(lyrics::ALL.len(), 2);
    }

    #[test]
    fn every_number_is_unique() {
        let mut seen = HashSet::new();
        for op in music_api::ALL
            .iter()
            .chain(provider::ALL.iter())
            .chain(lyrics::ALL.iter())
            .chain(ext::ALL.iter())
        {
            assert!(seen.insert(*op), "duplicate op {op:#06x}");
        }
    }

    #[test]
    fn groups_keep_their_ranges() {
        assert!(
            music_api::ALL
                .iter()
                .all(|op| (0x0100..0x0180).contains(op))
        );
        assert!(provider::ALL.iter().all(|op| (0x0200..0x0220).contains(op)));
        assert!(lyrics::ALL.iter().all(|op| (0x0300..0x0310).contains(op)));
        assert!(ext::ALL.iter().all(|op| (0x0400..0x0410).contains(op)));
    }

    #[test]
    fn unknown_ops_are_reported_as_such() {
        assert!(!is_known(0x0000));
        assert!(!is_known(0x0199));
        assert!(!is_known(0x0999));
        assert!(is_known(music_api::SEARCH));
        assert!(is_known(provider::SIGN_IN));
        assert!(is_known(ext::STREAM_RESOLVE));
    }

    #[test]
    fn every_op_has_one_name_and_resolves_back() {
        assert_eq!(
            NAMED.len(),
            music_api::ALL.len() + provider::ALL.len() + lyrics::ALL.len() + ext::ALL.len()
        );
        let mut named = HashSet::new();
        for (group, code, named_op) in NAMED {
            assert!(is_known(*code), "{named_op} names an unknown op");
            assert!(
                !named_op.is_empty()
                    && named_op
                        .bytes()
                        .all(|byte| byte.is_ascii_lowercase() || byte == b'_'),
                "bad op name `{named_op}`"
            );
            assert!(
                named.insert((*group, *named_op)),
                "duplicate {group}.{named_op}"
            );
            assert!(by_name(named_op).is_some(), "`{named_op}` does not resolve");
            assert_eq!(by_name(&format!("{group}.{named_op}")), Some(*code));
            assert_eq!(name(*code), Some(*named_op));
        }
        for op in music_api::ALL
            .iter()
            .chain(&provider::ALL)
            .chain(&lyrics::ALL)
            .chain(&ext::ALL)
        {
            assert!(
                NAMED.iter().any(|(_, code, _)| code == op),
                "op {op:#06x} has no name"
            );
        }
    }

    #[test]
    fn bare_names_resolve_in_group_order() {
        assert_eq!(by_name("search"), Some(music_api::SEARCH));
        assert_eq!(by_name("lyrics.search"), Some(lyrics::SEARCH));
        assert_eq!(by_name("name"), Some(provider::NAME));
        assert_eq!(by_name("lyrics.name"), Some(lyrics::NAME));
        assert_eq!(by_name("stream_resolve"), Some(ext::STREAM_RESOLVE));
        assert_eq!(by_name("checkin"), Some(ext::CHECKIN));
        assert_eq!(by_name("not_an_op"), None);
        assert_eq!(by_name("lyrics.not_an_op"), None);
    }
}
