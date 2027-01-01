use std::collections::HashSet;

use model::{LyricText, MusicPlatform, Playlist, Song};
use serde_json::Value;

use super::Boards;
use crate::{
    CatalogError, PlaylistPage,
    client::{Client, Headers},
    read::{PlaylistFields, SongFields, duration, encode, items, names, number, or, seconds, size, songs, text},
};

pub(super) const BOARDS: Boards = &[
    ("27553319", "新歌榜"),
    ("27186466", "热歌榜"),
    ("27553408", "原创榜"),
    ("75959118", "音乐风向榜"),
    ("76557036", "彩铃分贝榜"),
    ("76557745", "会员臻爱榜"),
    ("23189800", "港台榜"),
    ("23189399", "内地榜"),
    ("83176390", "国风金曲榜"),
];

const MOBILE: Headers<'static> = &[
    (
        "User-Agent",
        "Mozilla/5.0 (iPhone; CPU iPhone OS 13_2_3 like Mac OS X) AppleWebKit/605.1.15 Mobile/15E148 Safari/604.1",
    ),
    ("Referer", "https://m.music.migu.cn/"),
];

/// 接口不理会请求的数量，固定每页 20 首，因此按需要的范围连续读取。
pub(super) async fn search(client: &Client, keyword: &str, page: u32, limit: u32) -> Result<Vec<Song>, CatalogError> {
    const BATCH: usize = 20;
    let limit = limit as usize;
    let start = page.saturating_sub(1) as usize * limit;
    let (first, skipped) = (start / BATCH, start % BATCH);
    let mut found = Vec::new();
    for batch in first..(start + limit).div_ceil(BATCH) {
        let url = format!(
            "https://app.c.nf.migu.cn/pc/resource/song/item/search/v1.0?text={}&pageNo={}&pageSize={BATCH}",
            encode(keyword),
            batch + 1
        );
        let reply = client.get_json(&url, &[]).await?;
        found.extend_from_slice(items(&reply));
        if items(&reply).len() < BATCH {
            break;
        }
    }
    Ok(songs(found.iter().skip(skipped).take(limit), song))
}

pub(super) async fn board_songs(client: &Client, id: &str) -> Result<Vec<Song>, CatalogError> {
    let url =
        format!("https://app.c.nf.migu.cn/MIGUM2.0/v1.0/content/querycontentbyId.do?columnId={}&needAll=0", encode(id));
    let root = client.get_json(&url, &[]).await?;
    let contents = items(&root["columnInfo"]["contents"]).iter();
    Ok(songs(contents.map(|item| if item["objectInfo"].is_object() { &item["objectInfo"] } else { item }), song))
}

/// 接口不给总数，装满一页就认为还有下一页。
pub(super) async fn playlists(client: &Client, page: u32) -> Result<PlaylistPage, CatalogError> {
    const PAGE_SIZE: usize = 30;
    let url = format!(
        "https://app.c.nf.migu.cn/pc/bmw/page-data/playlist-square-recommend/v1.0?templateVersion=2&pageNo={page}"
    );
    let mut playlists = Vec::new();
    collect_playlists(&client.get_json(&url, &[]).await?["data"], &mut playlists, &mut HashSet::new());
    Ok(PlaylistPage { has_more: playlists.len() >= PAGE_SIZE, playlists })
}

/// 歌单散落在层层嵌套的页面模块里，按出现顺序收集。
fn collect_playlists(value: &Value, found: &mut Vec<Playlist>, seen: &mut HashSet<String>) {
    let Value::Object(object) = value else {
        items(value).iter().for_each(|item| collect_playlists(item, found, seen));
        return;
    };
    let is_playlist = text(value, &["resType"]) == "2021" || text(value, &["action"]).contains("song-list-info");
    let id = text(value, &["resId"]);
    if is_playlist && !id.is_empty() && seen.insert(id.clone()) {
        let fields = PlaylistFields {
            platform: MusicPlatform::Migu,
            id,
            name: text(value, &["txt", "title"]),
            cover: text(value, &["img", "imageUrl"]),
            description: text(value, &["txt2"]),
            creator: String::new(),
            song_count: 0,
            play_count: Value::Null,
        };
        found.extend(fields.finish(None));
    }
    object.values().for_each(|child| collect_playlists(child, found, seen));
}

/// 接口每次最多给 50 首，连续读取直到凑满一页。
pub(super) async fn playlist_detail(client: &Client, id: &str, page: u32) -> Result<Option<Playlist>, CatalogError> {
    const BATCH: i64 = 50;
    const BATCHES_PER_PAGE: i64 = 20;
    let id_text = encode(id);
    let first = i64::from(page.saturating_sub(1)) * BATCHES_PER_PAGE + 1;
    let (mut raw_songs, mut total) = (Vec::new(), 0);
    for batch in first..first + BATCHES_PER_PAGE {
        let url = format!(
            "https://app.c.nf.migu.cn/MIGUM3.0/resource/playlist/song/v2.0?pageNo={batch}&pageSize={BATCH}\
             &playlistId={id_text}"
        );
        let content = &client.get_json(&url, MOBILE).await?["data"];
        total = total.max(number(content, &["totalCount"]));
        raw_songs.extend_from_slice(items(&content["songList"]));
        if batch * BATCH >= total {
            break;
        }
    }
    let url = format!("https://c.musicapp.migu.cn/MIGUM3.0/resource/playlist/v2.0?playlistId={id_text}");
    let about = &client.get_json(&url, MOBILE).await?["data"];
    let fields = PlaylistFields {
        platform: MusicPlatform::Migu,
        id: id.to_owned(),
        name: or(text(about, &["title"]), "咪咕歌单"),
        cover: text(&about["imgItem"], &["img"]),
        description: text(about, &["summary"]),
        creator: text(about, &["ownerName"]),
        song_count: total,
        play_count: Value::Null,
    };
    Ok(fields.finish(Some(songs(&raw_songs, song))))
}

pub(super) async fn lyric(client: &Client, song: &Song) -> Result<LyricText, CatalogError> {
    let address = |name| song.as_json().get(name).and_then(Value::as_str).filter(|url| !url.is_empty());
    let mut lyric = LyricText::default();
    if let Some(url) = address("lrcUrl") {
        lyric.original = client.get_text(url, MOBILE).await?;
    }
    if let Some(url) = address("trcUrl") {
        lyric.translation = client.get_text(url, MOBILE).await?;
    }
    Ok(lyric)
}

fn song(raw: &Value) -> Song {
    let singer = ["singerList", "singers", "artists"]
        .iter()
        .fold(text(raw, &["singer"]), |singer, list| or(singer, &names(&raw[*list])));
    let id = text(raw, &["songId", "id"]);
    let mut song = SongFields::new(MusicPlatform::Migu, &id, text(raw, &["songName", "name"]), singer);
    let album = items(&raw["albums"]).first().unwrap_or(&Value::Null);
    song.set("albumName", or(text(raw, &["album"]), &text(album, &["name"])));
    song.set("albumId", or(text(raw, &["albumId"]), &text(album, &["id"])));
    song.set("copyrightId", text(raw, &["copyrightId"]));
    song.set("lrcUrl", text(raw, &["lrcUrl", "lyricUrl"]));
    song.set("mrcUrl", text(raw, &["mrcUrl", "mrcurl"]));
    song.set("trcUrl", or(text(raw, &["trcUrl"]), &text(&raw["ext"], &["trcUrl"])));
    let first_image = |list: &str| items(&raw[list]).first().map(|item| text(item, &["img"])).unwrap_or_default();
    let mut cover = or(or(text(raw, &["img3", "img2", "img1"]), &first_image("imgItems")), &first_image("albumImgs"));
    if !cover.is_empty() && !cover.starts_with("http") {
        cover.insert_str(0, "https://d.musicapp.migu.cn");
    }
    song.set("img", cover);
    let length = match number(raw, &["duration"]) {
        0 => seconds(&text(raw, &["length"])),
        length => length,
    };
    song.set("interval", duration(length));
    let formats = ["audioFormats", "newRateFormats", "rateFormats"].iter().map(|name| items(&raw[*name]));
    for format in formats.into_iter().find(|formats| !formats.is_empty()).unwrap_or_default() {
        let code = match text(format, &["formatType"]).as_str() {
            "PQ" => "128k",
            "HQ" => "320k",
            "SQ" => "flac",
            "ZQ" | "ZQ24" => "flac24bit",
            _ => continue,
        };
        song.quality(code, &size(number(format, &["asize", "androidSize", "size", "isize"])), "");
    }
    if !song.has_quality() {
        song.quality("128k", "", "");
    }
    song.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::tests::Recording;

    #[tokio::test]
    async fn search_maps_songs() {
        let reply = r#"[{"songId":"1","songName":"歌","singerList":[{"name":"甲"}],"album":"专辑","albumId":"5","img3":"/a.webp",
            "duration":225,"lrcUrl":"http://l","ext":{"trcUrl":"http://t"},
            "audioFormats":[{"formatType":"PQ","asize":"1048576"},{"formatType":"SQ","asize":"2097152"},{"formatType":"LQ"}]},{"songId":"2"}]"#;
        let (client, recording) = Recording::client(&[reply]);
        let found = search(&client, "歌", 1, 30).await.unwrap();

        assert!(recording.url().ends_with("?text=%E6%AD%8C&pageNo=1&pageSize=20"));
        let song = &found[0];
        assert_eq!((song.singer().unwrap(), song.album().unwrap()), ("甲".into(), "专辑".into()));
        assert_eq!(song.cover_url().unwrap(), "https://d.musicapp.migu.cn/a.webp");
        assert_eq!(
            (song.duration_text().unwrap(), &song.as_json()["trcUrl"]),
            ("03:45".into(), &Value::from("http://t"))
        );
        assert_eq!(song.declared_qualities(), ["128k", "flac"]);
        assert_eq!(found[1].declared_qualities(), ["128k"]);
    }

    #[tokio::test]
    async fn older_song_fields_are_still_understood() {
        let raw = r#"{"id":"1","name":"歌","singers":[{"name":"甲"}],"albums":[{"id":"5","name":"专辑"}],"imgItems":[{"img":"http://i"}],
            "length":"00:03:45","rateFormats":[{"formatType":"HQ","size":"1"}]}"#;
        let song = song(&serde_json::from_str(raw).unwrap());
        assert_eq!((song.album().unwrap(), song.duration_text().unwrap()), ("专辑".into(), "03:45".into()));
        assert_eq!((song.cover_url().unwrap(), song.declared_qualities()), ("http://i".into(), vec!["320k"]));
    }

    #[tokio::test]
    async fn rank_entries_may_be_wrapped() {
        let (client, _) =
            Recording::client(&[r#"{"columnInfo":{"contents":[{"objectInfo":{"songId":"1"}},{"songId":"2"}]}}"#]);
        assert_eq!(board_songs(&client, "27186466").await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn playlists_are_collected_from_nested_blocks_once() {
        let reply = r#"{"data":{"contents":[{"view":"x","contents":[{"resType":"2021","resId":"7","txt":"歌单","img":"i"}]},
            {"resId":"7","action":"mgmusic://song-list-info?id=7"},{"resType":"2003","resId":"8"}]}}"#;
        let (client, _) = Recording::client(&[reply]);
        let page = playlists(&client, 1).await.unwrap();
        assert!(!page.has_more);
        assert_eq!(page.playlists.len(), 1);
        assert_eq!(page.playlists[0].name().unwrap(), "歌单");
    }

    #[tokio::test]
    async fn playlist_detail_reads_until_the_total_is_reached() {
        let (client, recording) = Recording::client(&[
            r#"{"data":{"totalCount":"60","songList":[{"songId":"1"}]}}"#,
            r#"{"data":{"totalCount":"60","songList":[{"songId":"2"}]}}"#,
            r#"{"data":{"title":"歌单","imgItem":{"img":"i"},"ownerName":"作者"}}"#,
            r#"{"info":"没有更多"}"#,
            "{}",
        ]);
        let playlist = playlist_detail(&client, "7", 1).await.unwrap().unwrap();
        assert!(recording.sent()[1].url.ends_with("pageNo=2&pageSize=50&playlistId=7"));
        assert_eq!((playlist.song_count(), playlist.songs.as_ref().unwrap().len()), (60, 2));
        assert_eq!((playlist.cover_url().unwrap(), playlist.creator().unwrap()), ("i".into(), "作者".into()));

        playlist_detail(&client, "7", 2).await.unwrap();
        assert!(recording.sent()[3].url.contains("pageNo=21&") && recording.sent().len() == 5);
    }

    #[tokio::test]
    async fn lyric_uses_the_addresses_kept_in_the_song() {
        let (client, recording) = Recording::client(&["原文"]);
        let song = Song::from_json(
            serde_json::from_str(r#"{"source":"mg","songmid":"1","lrcUrl":"http://l","trcUrl":""}"#).unwrap(),
        );
        assert_eq!(lyric(&client, &song).await.unwrap().original, "原文");
        assert_eq!((recording.url().as_str(), recording.sent().len()), ("http://l", 1));
    }

    #[tokio::test]
    async fn search_pages_are_cut_from_fixed_batches() {
        let batch = |ids: std::ops::Range<u32>| {
            serde_json::Value::from_iter(ids.map(|id| serde_json::json!({ "songId": id, "songName": "歌" })))
                .to_string()
        };
        let (client, recording) = Recording::client(&[&batch(20..40), &batch(40..55)]);
        let found = search(&client, "歌", 2, 30).await.unwrap();
        let ids: Vec<_> = found.iter().map(|song| song.songmid().unwrap().into_owned()).collect();
        assert_eq!(ids, (30..55).map(|id| id.to_string()).collect::<Vec<_>>());
        let pages: Vec<_> = recording.sent().iter().map(|sent| sent.url.contains("&pageNo=2&")).collect();
        assert_eq!(pages, [true, false]);

        let (client, recording) = Recording::client(&[&batch(0..20)]);
        assert_eq!(search(&client, "歌", 1, 8).await.unwrap().len(), 8);
        assert_eq!(recording.sent().len(), 1);
    }
}
