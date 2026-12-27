//! Fields consumed by the catalog, library and player decoders. Only use
//! these projections where the command normalizes the provider's objects.
//! Direct chapter lookups and unknown search groups return the original JSON.
use crate::services::fields::{
    Fields,
    Shape::{self, *},
};

const DEVICE: Fields = &[
    ("id", Output),
    ("name", Output),
    ("type", Output),
    ("is_active", Output),
    ("is_restricted", Output),
    ("volume_percent", Output),
];

macro_rules! item {
    ($($key:literal => $shape:expr),* $(,)?) => {
        &[("id",Output), ("name",Output), ("uri",Output), $(($key,$shape)),*]
    };
}
const SUMMARY: Fields = item!();
const TRACK: Fields = item!(
    "artists"=>Rows(SUMMARY), "album"=>Object(SUMMARY), "duration_ms"=>Output,
    "explicit"=>Output, "track_number"=>Output, "disc_number"=>Output, "is_local"=>Output,
);
const ALBUM: Fields = item!(
    "artists"=>Rows(SUMMARY), "release_date"=>Output, "total_tracks"=>Output,
    "images"=>Output, "album_type"=>Output,
);
const ARTIST: Fields = item!("genres"=>Output, "images"=>Output);
const PLAYLIST: Fields = item!(
    "description"=>Output, "public"=>Output, "collaborative"=>Output,
    "owner"=>Object(&[("id",Output),("display_name",Output)]),
    "tracks"=>Object(&[("total",Output)]), "items"=>Object(&[("total",Output)]),
    "snapshot_id"=>Output, "images"=>Output,
);
const SHOW: Fields = item!(
    "publisher"=>Output, "description"=>Output, "total_episodes"=>Output, "images"=>Output,
);
const RESUME: Fields = &[("fully_played", Output), ("resume_position_ms", Output)];
const EPISODE: Fields = item!(
    "description"=>Output, "duration_ms"=>Output, "release_date"=>Output,
    "show"=>Object(SUMMARY), "resume_point"=>Object(RESUME),
);
// Playlists and queues can mix tracks and episodes. Keep the discriminator.
const PLAYABLE: Fields = item!(
    "type"=>Output, "artists"=>Rows(SUMMARY), "album"=>Object(SUMMARY), "duration_ms"=>Output,
    "explicit"=>Output, "track_number"=>Output, "disc_number"=>Output, "is_local"=>Output,
    "description"=>Output, "release_date"=>Output, "show"=>Object(SUMMARY), "resume_point"=>Object(RESUME),
);
const BOOK: Fields = item!(
    "authors"=>Output, "narrators"=>Output, "description"=>Output,
    "total_chapters"=>Output, "images"=>Output,
);
const CHAPTER: Fields =
    item!("chapter_number"=>Output, "duration_ms"=>Output, "description"=>Output);
const ENTRY: Fields = &[
    ("added_at", Output),
    ("added_by", Object(&[("id", Output)])),
    ("track", Object(PLAYABLE)),
];

macro_rules! page {
    ($rows:expr) => {
        Object(&[("items", Rows($rows)), ("total", Output)])
    };
}

pub(super) fn selection(path: &str, query: &str) -> Option<Shape> {
    Some(match path {
        "/me/player/devices" => Object(&[("devices", Rows(DEVICE))]),
        "/me/player" => Object(&[
            ("device", Object(DEVICE)),
            ("item", Object(PLAYABLE)),
            ("is_playing", Output),
            ("context", Object(&[("type", Output), ("uri", Output)])),
            ("progress_ms", Output),
            ("shuffle_state", Output),
            ("repeat_state", Output),
            ("currently_playing_type", Output),
        ]),
        "/me/player/queue" => Object(&[
            ("currently_playing", Object(PLAYABLE)),
            ("queue", Rows(PLAYABLE)),
        ]),
        "/me/player/recently-played" => Object(&[(
            "items",
            Rows(&[
                ("track", Object(TRACK)),
                ("played_at", Output),
                ("context", Object(&[("uri", Output)])),
            ]),
        )]),
        "/me/following" => Object(&[(
            "artists",
            Object(&[
                ("items", Rows(ARTIST)),
                ("cursors", Object(&[("after", Output)])),
            ]),
        )]),
        "/me/top/tracks" => page!(TRACK),
        "/me/top/artists" => page!(ARTIST),
        "/me/playlists" => page!(PLAYLIST),
        "/me/tracks" => page!(&[("added_at", Output), ("track", Object(TRACK))]),
        "/me/albums" => page!(&[("album", Object(ALBUM))]),
        "/me/shows" => page!(&[("show", Object(SHOW))]),
        "/me/episodes" => page!(&[("episode", Object(EPISODE))]),
        // Library entries can be wrapped or bare audiobooks.
        "/me/audiobooks" => page!(item!(
            "audiobook"=>Object(BOOK), "authors"=>Output, "narrators"=>Output,
            "description"=>Output, "total_chapters"=>Output, "images"=>Output,
        )),
        "/search" => {
            let (_, kinds) =
                url::form_urlencoded::parse(query.as_bytes()).find(|(k, _)| k == "type")?;
            if !kinds
                .split(',')
                .all(|k| super::valid_type(k) && k != "chapter")
            {
                return None;
            }
            Object(&[
                ("tracks", page!(TRACK)),
                ("artists", page!(ARTIST)),
                ("albums", page!(ALBUM)),
                ("playlists", page!(PLAYLIST)),
                ("shows", page!(SHOW)),
                ("episodes", page!(EPISODE)),
                ("audiobooks", page!(BOOK)),
            ])
        }
        _ => {
            let mut parts = path.strip_prefix('/')?.split('/');
            let group = parts.next()?;
            let _id = parts.next()?;
            match (group, parts.next()) {
                ("playlists", Some("images")) => Rows(&[
                    ("width", Display),
                    ("height", Display),
                    ("url", Display),
                ]),
                ("playlists", Some("items")) => page!(ENTRY),
                ("artists", Some("albums")) => page!(ALBUM),
                ("albums", Some("tracks")) => page!(TRACK),
                ("shows", Some("episodes")) => page!(EPISODE),
                ("audiobooks", Some("chapters")) => page!(CHAPTER),
                ("tracks", None) => Object(TRACK),
                ("albums", None) => Object(ALBUM),
                ("artists", None) => Object(ARTIST),
                ("playlists", None) => Object(PLAYLIST),
                ("shows", None) => Object(SHOW),
                ("episodes", None) => Object(EPISODE),
                ("audiobooks", None) => Object(BOOK),
                _ => return None,
            }
        }
    })
}
