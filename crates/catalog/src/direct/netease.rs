use std::collections::HashMap;

use model::{LyricText, MusicPlatform, Playlist, Song};
use serde_json::Value;

use super::Boards;
use crate::{
    CatalogError, PlaylistPage, SongMatch,
    client::{Client, Headers},
    has_more,
    read::{PlaylistFields, SongFields, duration, encode, items, names, number, or, query, text},
};

pub(super) const BOARDS: Boards = &[
    ("19723756", "飙升榜"),
    ("3778678", "热歌榜"),
    ("3779629", "新歌榜"),
    ("2884035", "原创榜"),
    ("71384707", "古典榜"),
    ("991319590", "说唱榜"),
    ("1978921795", "电音榜"),
    ("71385702", "ACG榜"),
    ("745956260", "韩语榜"),
    ("5059633707", "摇滚榜"),
];

const REFERER: (&str, &str) = ("Referer", "https://music.163.com");
const PLAIN: Headers<'static> = &[REFERER];
const PLAYLIST: Headers<'static> = &[REFERER, ("Cookie", "os=pc; appver=2.10.13")];
const DESKTOP: Headers<'static> =
    &[REFERER, ("Cookie", "os=pc; osver=Microsoft-Windows-10-Professional-build-19045-64bit; appver=2.9.7")];

pub(super) async fn search(client: &Client, keyword: &str, page: u32, limit: u32) -> Result<Vec<Song>, CatalogError> {
    let offset = page.saturating_sub(1).saturating_mul(limit);
    let url =
        format!("https://music.163.com/api/cloudsearch/pc?s={}&type=1&limit={limit}&offset={offset}", encode(keyword));
    Ok(songs(items(&client.get_json(&url, PLAIN).await?["result"]["songs"])))
}

pub(super) async fn board_songs(client: &Client, id: &str) -> Result<Vec<Song>, CatalogError> {
    Ok(playlist_detail(client, id).await?.and_then(|playlist| playlist.songs).unwrap_or_default())
}

pub(super) async fn playlists(client: &Client, page: u32) -> Result<PlaylistPage, CatalogError> {
    const PAGE_SIZE: u32 = 30;
    let offset = page.saturating_sub(1).saturating_mul(PAGE_SIZE).to_string();
    let pairs = [("cat", "全部"), ("order", "hot"), ("offset", &offset), ("total", "true"), ("limit", "30")];
    let url = format!("https://music.163.com/api/playlist/list?{}", query(&pairs));
    let root = client.get_json(&url, PLAIN).await?;
    let playlists: Vec<Playlist> = items(&root["playlists"]).iter().filter_map(|raw| about(raw).finish(None)).collect();
    let has_more = has_more(page, PAGE_SIZE.into(), number(&root, &["total"]), playlists.len());
    Ok(PlaylistPage { playlists, has_more })
}

pub(super) async fn playlist_detail(client: &Client, id: &str) -> Result<Option<Playlist>, CatalogError> {
    let url = format!("https://music.163.com/api/v6/playlist/detail?id={}&n=1000&s=8", encode(id));
    let root = client.get_json(&url, PLAYLIST).await?;
    let detail = if root["result"].is_object() { &root["result"] } else { &root["playlist"] };
    let songs = all_tracks(client, detail).await?;
    Ok(about(detail).finish(Some(songs)))
}

/// 详情只附带部分歌曲，其余的分批补齐，并按歌单原来的顺序排列。
async fn all_tracks(client: &Client, detail: &Value) -> Result<Vec<Song>, CatalogError> {
    const BATCH: usize = 200;
    let (tracks, track_ids) = (items(&detail["tracks"]), items(&detail["trackIds"]));
    if tracks.len() >= track_ids.len() {
        return Ok(songs(tracks));
    }
    let keyed = |tracks: &[Value]| -> Vec<(String, Song)> {
        tracks.iter().filter(|track| track.is_object()).map(|track| (text(track, &["id"]), song(track))).collect()
    };
    let order: Vec<String> = track_ids.iter().map(|item| text(item, &["id"])).collect();
    let mut available: HashMap<String, Song> = keyed(tracks).into_iter().collect();
    let missing: Vec<&str> = order
        .iter()
        .map(String::as_str)
        .filter(|id| !available.contains_key(*id) && id.parse::<u64>().is_ok())
        .collect();
    let mut fetched = Vec::new();
    for batch in missing.chunks(BATCH) {
        let ids = format!("[{}]", batch.join(","));
        let url = format!(
            "https://music.163.com/api/song/detail?{}",
            query(&[("id", batch.first().copied().unwrap_or_default()), ("ids", &ids)])
        );
        fetched.extend(keyed(items(&client.get_json(&url, PLAIN).await?["songs"])));
    }
    available.extend(fetched);
    Ok(order.iter().filter_map(|id| available.get(id).cloned()).collect())
}

pub(super) async fn lyric(client: &Client, song: &Song) -> Result<LyricText, CatalogError> {
    let id = song.songmid().unwrap_or_default();
    if id.parse::<u64>().is_err() {
        return Ok(LyricText::default());
    }
    lyric_by_id(client, &id).await
}

async fn lyric_by_id(client: &Client, id: &str) -> Result<LyricText, CatalogError> {
    let url = format!("https://music.163.com/api/song/lyric/v1?id={id}&cp=false&lv=0&tv=0&rv=0&yv=0");
    let root = client.get_json(&url, DESKTOP).await?;
    let part = |name: &str| text(&root[name], &["lyric"]);
    Ok(LyricText {
        original: part("lrc").lines().map(|line| credit(line).unwrap_or_else(|| line.to_owned()) + "\n").collect(),
        translation: part("tlyric"),
        romanization: part("romalrc"),
        word_timed: part("yrc").lines().filter_map(word_timed_line).collect(),
    })
}

/// 作者信息写成 JSON：`{"t":毫秒,"c":[{"tx":"作词: "},{"tx":"名字"}]}`。
fn credit(line: &str) -> Option<String> {
    let raw: Value = serde_json::from_str(line).ok().filter(Value::is_object)?;
    let names: String = items(&raw["c"]).iter().map(|piece| text(piece, &["tx"])).collect();
    Some(format!("[{},0]{names}", number(&raw, &["t"]).max(0)))
}

/// 把 `[开始,时长](开始,时长,0)字` 中的逐字时间改为 LX 的 `<距行首,时长>字`。
fn word_timed_line(line: &str) -> Option<String> {
    let (tag, mut rest) = line.strip_prefix('[')?.split_once(']')?;
    let line_start: i64 = tag.split_once(',')?.0.parse().ok()?;
    let mut output = format!("[{tag}]");
    while let Some(at) = rest.find('(') {
        let word = rest[at + 1..].split_once(')').and_then(|(tag, after)| {
            let mut numbers = tag.split(',').map(|number| number.parse::<i64>().ok());
            let times = (numbers.next()??, numbers.next()??);
            (numbers.next()?.is_some() && numbers.next().is_none()).then_some((times, after))
        });
        output.push_str(&rest[..at]);
        match word {
            Some(((start, duration), after)) => {
                output.push_str(&format!("<{},{duration}>", start.saturating_sub(line_start)));
                rest = after;
            }
            None => {
                output.push('(');
                rest = &rest[at + 1..];
            }
        }
    }
    Some(output + rest + "\n")
}

/// 歌手和歌名都相同的优先，其次是歌手相同的，最后是第一个结果。
pub(crate) async fn find_by_name(client: &Client, name: &str) -> Result<Option<SongMatch>, CatalogError> {
    let name = search_name(name);
    let url = format!("https://music.163.com/api/cloudsearch/pc?s={}&type=1&limit=5", encode(&name));
    let root = client.get_json(&url, PLAIN).await?;
    let found = items(&root["result"]["songs"]);
    let same = |a: &str, b: &str| a.trim().to_lowercase() == b.trim().to_lowercase();
    let wanted = name.split_once(" - ");
    let score = |raw: &Value| match wanted {
        Some((singer, title)) if same(&first_singer(raw), singer) => 1 + u8::from(same(&text(raw, &["name"]), title)),
        _ => 0,
    };
    // 分数相同时保留靠前的
    let Some(best) = found.iter().rev().max_by_key(|raw| score(raw)) else { return Ok(None) };
    // 没有歌词时封面仍然有用
    let lyric = lyric_by_id(client, &encode(&text(best, &["id"]))).await.unwrap_or_default();
    let cover_url = text(album(best), &["picUrl"]).replacen("http://", "https://", 1);
    Ok(Some(SongMatch { singer: first_singer(best), cover_url, lyric }))
}

/// 去掉文件后缀和 `[...]`、`(...)` 中的附加说明。
fn search_name(name: &str) -> String {
    let stem = match name.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem,
        _ => name,
    };
    let mut cleaned = stem.to_owned();
    for (open, close) in [('[', ']'), ('(', ')')] {
        while let Some(start) = cleaned.find(open)
            && let Some(length) = cleaned[start..].find(close)
        {
            cleaned.replace_range(start..=start + length, "");
        }
    }
    or(cleaned.trim().to_owned(), stem.trim())
}

fn artists(raw: &Value) -> &Value {
    if raw["ar"].is_array() { &raw["ar"] } else { &raw["artists"] }
}

fn album(raw: &Value) -> &Value {
    if raw["al"].is_object() { &raw["al"] } else { &raw["album"] }
}

fn first_singer(raw: &Value) -> String {
    items(artists(raw)).first().map(|artist| text(artist, &["name"])).unwrap_or_default()
}

fn songs(raw: &[Value]) -> Vec<Song> {
    raw.iter().filter(|track| track.is_object()).map(song).collect()
}

fn song(raw: &Value) -> Song {
    let album = album(raw);
    let singer = names(artists(raw));
    let mut song = SongFields::new(MusicPlatform::Netease, &text(raw, &["id"]), text(raw, &["name"]), singer);
    song.set("albumName", text(album, &["name"]));
    song.set("albumId", text(album, &["id"]));
    song.set("img", text(album, &["picUrl"]));
    song.set("interval", duration(number(raw, &["dt", "duration"]) / 1000));
    for code in ["128k", "320k", "flac"] {
        song.quality(code, "", "");
    }
    song.finish()
}

fn about(raw: &Value) -> PlaylistFields {
    PlaylistFields {
        platform: MusicPlatform::Netease,
        id: text(raw, &["id"]),
        name: or(text(raw, &["name"]), "歌单"),
        cover: text(raw, &["coverImgUrl"]),
        description: text(raw, &["description"]),
        creator: text(&raw["creator"], &["nickname"]),
        song_count: number(raw, &["trackCount"]),
        play_count: number(raw, &["playCount"]).into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::tests::Recording;

    #[tokio::test]
    async fn search_maps_both_field_styles() {
        let reply = r#"{"result":{"songs":[{"id":1,"name":"歌","ar":[{"name":"甲"},{"name":"乙"}],"al":{"id":2,"name":"专辑","picUrl":"p"},"dt":225999},
            {"id":3,"name":"旧","artists":[{"name":"丙"}],"album":{"name":"旧专辑"},"duration":60000}]}}"#;
        let (client, recording) = Recording::client(&[reply]);
        let found = search(&client, "歌 名", 3, 30).await.unwrap();

        assert_eq!(
            recording.url(),
            "https://music.163.com/api/cloudsearch/pc?s=%E6%AD%8C%20%E5%90%8D&type=1&limit=30&offset=60"
        );
        assert_eq!((found[0].singer().unwrap(), found[0].duration_text().unwrap()), ("甲、乙".into(), "03:45".into()));
        assert_eq!((found[1].singer().unwrap(), found[1].album().unwrap()), ("丙".into(), "旧专辑".into()));
        assert_eq!(found[1].declared_qualities(), ["128k", "320k", "flac"]);
    }

    #[tokio::test]
    async fn missing_tracks_are_fetched_and_keep_the_playlist_order() {
        let (client, recording) = Recording::client(&[
            r#"{"playlist":{"id":9,"name":"歌单","trackCount":3,"trackIds":[{"id":3},{"id":1},{"id":2},{"id":4}],"tracks":[{"id":1,"name":"一"}]}}"#,
            r#"{"songs":[{"id":2,"name":"二"},{"id":3,"name":"三"}]}"#,
        ]);
        let songs = playlist_detail(&client, "9").await.unwrap().unwrap().songs.unwrap();
        let names: Vec<_> = songs.iter().map(|song| song.name().unwrap()).collect();
        assert_eq!(names, ["三", "一", "二"]);
        assert!(recording.sent()[1].url.ends_with("song/detail?id=3&ids=%5B3%2C2%2C4%5D"));
    }

    #[tokio::test]
    async fn large_playlists_are_fetched_in_batches() {
        let ids: Vec<Value> = (1..=401).map(|id| serde_json::json!({ "id": id })).collect();
        let detail = serde_json::json!({ "playlist": { "id": 9, "trackIds": ids } }).to_string();
        let (client, recording) = Recording::client(&[&detail, "{}", "{}", "{}"]);
        playlist_detail(&client, "9").await.unwrap();
        assert_eq!(recording.sent().len(), 4);
    }

    #[tokio::test]
    async fn lyric_has_all_four_parts() {
        let (client, _) = Recording::client(&[
            r#"{"lrc":{"lyric":"{\"t\":1000,\"c\":[{\"tx\":\"作词: \"},{\"tx\":\"甲\"}]}\n[00:02]原"},"tlyric":{"lyric":"译"},
                "romalrc":{"lyric":"音"},"yrc":{"lyric":"{\"t\":0,\"c\":[]}\n[20,30](20,10,0)原(Live)(30,20,0)文\n"}}"#,
            r#"{"lrc":{"lyric":"原"},"tlyric":null}"#,
        ]);
        let song = |id: &str| {
            Song::from_json(serde_json::json!({ "source": "wy", "songmid": id }).as_object().unwrap().clone())
        };
        let found = lyric(&client, &song("1")).await.unwrap();
        assert_eq!(
            (&*found.original, &*found.translation, &*found.romanization, &*found.word_timed),
            ("[1000,0]作词: 甲\n[00:02]原\n", "译", "音", "[20,30]<0,10>原(Live)<10,20>文\n")
        );
        assert_eq!(
            lyric(&client, &song("1")).await.unwrap(),
            LyricText { original: "原\n".into(), ..LyricText::default() }
        );
        assert_eq!(lyric(&client, &song("local")).await.unwrap(), LyricText::default());
    }

    #[tokio::test]
    async fn the_best_match_needs_the_same_singer_and_title() {
        let (client, recording) = Recording::client(&[
            r#"{"result":{"songs":[{"id":1,"name":"歌","ar":[{"name":"别人"}]},{"id":2,"name":"歌 Live","ar":[{"name":"Jia"}]},
                {"id":3,"name":"歌","ar":[{"name":"jia"}],"al":{"picUrl":"http://p"}}]}}"#,
            r#"{"lrc":{"lyric":"词"}}"#,
        ]);
        let found = find_by_name(&client, "Jia - 歌(Live)[1080].flac").await.unwrap().unwrap();
        assert!(recording.url().contains("?s=Jia%20-%20%E6%AD%8C&type=1"));
        assert!(recording.sent()[1].url.contains("lyric/v1?id=3&"));
        let lyric = LyricText { original: "词\n".into(), ..LyricText::default() };
        assert_eq!(found, SongMatch { singer: "jia".into(), cover_url: "https://p".into(), lyric });
    }

    #[test]
    fn names_made_only_of_notes_are_kept() {
        assert_eq!((search_name("(Intro).mp3"), search_name("歌")), ("(Intro)".to_owned(), "歌".to_owned()));
    }
}
