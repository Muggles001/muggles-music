use model::{LyricText, MusicPlatform, Playlist, Song};
use serde_json::{Value, json};

use super::Boards;
use crate::{
    CatalogError, PlaylistPage,
    client::{Client, Headers},
    has_more,
    read::{PlaylistFields, SongFields, base64_text, duration, encode, items, names, number, or, plain, songs, text},
};

pub(super) const BOARDS: Boards = &[
    ("4", "流行指数榜"),
    ("26", "热歌榜"),
    ("27", "新歌榜"),
    ("62", "飙升榜"),
    ("58", "说唱榜"),
    ("57", "电音榜"),
    ("28", "网络歌曲榜"),
    ("5", "内地榜"),
    ("3", "欧美榜"),
    ("16", "韩国榜"),
];

const REFERER: Headers<'static> = &[("Referer", "https://y.qq.com/portal/player.html")];

pub(super) async fn search(client: &Client, keyword: &str, page: u32, limit: u32) -> Result<Vec<Song>, CatalogError> {
    let body = json!({
        "comm": {
            "ct": "11", "cv": "14090508", "v": "14090508", "tmeAppID": "qqmusic", "phonetype": "EBG-AN10",
            "deviceScore": "553.47", "devicelevel": "50", "newdevicelevel": "20",
            "rom": "HuaWei/EMOTION/EmotionUI_14.2.0", "os_ver": "12",
            "OpenUDID": "0", "OpenUDID2": "0", "QIMEI36": "0", "udid": "0", "chid": "0", "aid": "0",
            "oaid": "0", "taid": "0", "tid": "0", "wid": "0", "uid": "0", "sid": "0",
            "modeSwitch": "6", "teenMode": "0", "ui_mode": "2", "nettype": "1020", "v4ip": "",
        },
        "req": {
            "module": "music.search.SearchCgiService",
            "method": "DoSearchForQQMusicMobile",
            "param": {
                "search_type": 0, "query": keyword, "page_num": page, "num_per_page": limit, "highlight": 0,
                "nqc_flag": 0, "multi_zhida": 0, "cat": 2, "grp": 1, "sin": 0, "sem": 0,
            },
        },
    });
    let headers = [("User-Agent", "QQMusic 14090508(android 12)")];
    let root = client.post_json("https://u.y.qq.com/cgi-bin/musicu.fcg", &headers, &body).await?;
    Ok(songs(items(&root["req"]["data"]["body"]["item_song"]), song))
}

/// 接口每次最多给 50 首，连续读取整个榜单。
pub(super) async fn board_songs(client: &Client, id: &str) -> Result<Vec<Song>, CatalogError> {
    const MAX_SONGS: i64 = 300;
    let mut entries = Vec::new();
    loop {
        let url = format!(
            "https://c.y.qq.com/v8/fcg-bin/fcg_v8_toplist_cp.fcg?topid={}&page=detail&type=top&song_begin={}&song_num=50\
             &g_tk=5381&uin=0&format=json&inCharset=utf-8&outCharset=utf-8&notice=0&platform=h5&needNewCode=1",
            encode(id),
            entries.len()
        );
        let root = client.get_json(&url, &[("Referer", "https://y.qq.com/")]).await?;
        let batch = items(&root["songlist"]);
        entries.extend_from_slice(batch);
        if batch.is_empty() || entries.len() as i64 >= number(&root, &["total_song_num"]).min(MAX_SONGS) {
            return Ok(songs(entries.iter().map(|item| &item["data"]), song));
        }
    }
}

pub(super) async fn playlists(client: &Client, page: u32) -> Result<PlaylistPage, CatalogError> {
    let data = json!({
        "comm": { "cv": 1602, "ct": 20 },
        "playlist": {
            "method": "get_playlist_by_tag",
            "module": "playlist.PlayListPlazaServer",
            "param": {
                "id": 10_000_000, "sin": page.saturating_sub(1).saturating_mul(36), "size": 36, "order": 5,
                "cur_page": page,
            },
        },
    });
    let url = format!(
        "https://u.y.qq.com/cgi-bin/musicu.fcg?loginUin=0&hostUin=0&format=json&inCharset=utf-8&outCharset=utf-8\
         &notice=0&platform=wk_v15.json&needNewCode=0&data={}",
        encode(&data.to_string())
    );
    let result = &client.get_json(&url, &[]).await?["playlist"]["data"];
    let playlists: Vec<Playlist> = items(&result["v_playlist"]).iter().filter_map(playlist).collect();
    Ok(PlaylistPage { has_more: has_more(page, 36, number(result, &["total"]), playlists.len()), playlists })
}

pub(super) async fn playlist_detail(client: &Client, id: &str) -> Result<Option<Playlist>, CatalogError> {
    let url = format!(
        "https://c.y.qq.com/qzone/fcg-bin/fcg_ucc_getcdinfo_byids_cp.fcg?type=1&json=1&utf8=1&onlysong=0&new_format=1\
         &disstid={}&loginUin=0&hostUin=0&format=json&inCharset=utf8&outCharset=utf-8&notice=0&platform=yqq.json\
         &needNewCode=0",
        encode(id)
    );
    let referer = format!("https://y.qq.com/n/yqq/playsquare/{}.html", encode(id));
    let root = client.get_json(&url, &[("Origin", "https://y.qq.com"), ("Referer", &referer)]).await?;
    let detail = items(&root["cdlist"]).first().unwrap_or(&Value::Null);
    let raw_songs = items(&detail["songlist"]);
    let fields = PlaylistFields {
        platform: MusicPlatform::Qq,
        id: id.to_owned(),
        name: or(text(detail, &["dissname"]), "QQ音乐歌单"),
        cover: text(detail, &["logo"]),
        description: plain(&text(detail, &["desc"])),
        creator: text(detail, &["nickname"]),
        song_count: raw_songs.len() as i64,
        play_count: Value::Null,
    };
    Ok(fields.finish(Some(songs(raw_songs, song))))
}

pub(super) async fn lyric(client: &Client, song: &Song) -> Result<LyricText, CatalogError> {
    let id = song.songmid().unwrap_or_default();
    let param = json!({ "songMID": id, "trans": 1, "roma": 1, "qrc": 0, "crypt": 0 });
    let request =
        json!({ "module": "music.musichallSong.PlayLyricInfo", "method": "GetPlayLyricInfo", "param": param });
    let body = json!({ "comm": { "ct": 24, "cv": 0 }, "req": request });
    let reply = client.post_json("https://u.y.qq.com/cgi-bin/musicu.fcg", REFERER, &body).await;
    if let Some(lyric) =
        reply.ok().map(|root| decode_lyric(&root["req"]["data"])).filter(|lyric| !lyric.original.is_empty())
    {
        return Ok(lyric);
    }
    // 旧接口没有译文，但限制访问的情况较少
    let url = format!(
        "https://c.y.qq.com/lyric/fcgi-bin/fcg_query_lyric_new.fcg?songmid={}&g_tk=5381&loginUin=0&hostUin=0&format=json\
         &inCharset=utf8&outCharset=utf-8&platform=yqq",
        encode(&id)
    );
    client.get_json(&url, REFERER).await.map(|root| decode_lyric(&root))
}

fn decode_lyric(raw: &Value) -> LyricText {
    let decoded = |name| base64_text(&text(raw, &[name]));
    LyricText {
        original: decoded("lyric"),
        translation: decoded("trans"),
        romanization: decoded("roma"),
        word_timed: String::new(),
    }
}

fn song(raw: &Value) -> Song {
    let (file, album) = (&raw["file"], &raw["album"]);
    let mid = text(raw, &["mid", "songmid"]);
    let id = text(raw, &["id", "songid"]);
    let album_mid = or(text(album, &["mid", "albummid"]), &text(raw, &["albummid", "albumMid"]));
    let name = text(raw, &["name", "title", "songname"]);
    let mut song = SongFields::new(MusicPlatform::Qq, &mid, name, names(&raw["singer"]));
    song.set("id", or(id.clone(), &mid));
    song.set("songId", id);
    song.set("albumName", or(text(album, &["name"]), &text(raw, &["albumname"])));
    song.set("albumId", text(album, &["id"]));
    song.set("albumMid", album_mid.as_str());
    song.set("strMediaMid", or(text(file, &["media_mid"]), &text(raw, &["strMediaMid", "media_mid"])));
    let cover = match album_mid.as_str() {
        "" => String::new(),
        mid => format!("https://y.gtimg.cn/music/photo_new/T002R500x500M000{mid}.jpg"),
    };
    song.set("img", cover);
    song.set("interval", duration(number(raw, &["interval"])));
    let sizes: [(&str, &Value, &[&str]); 7] = [
        ("128k", file, &["size_128mp3", "size_128"]),
        ("320k", file, &["size_320mp3", "size_320"]),
        ("flac", file, &["size_flac"]),
        ("flac24bit", file, &["size_hires"]),
        ("128k", raw, &["size128"]),
        ("320k", raw, &["size320"]),
        ("flac", raw, &["sizeflac"]),
    ];
    for (code, object, names) in sizes {
        song.quality_of_size(code, number(object, names), "");
    }
    if !song.has_quality() {
        song.quality("128k", "", "");
    }
    song.finish()
}

fn playlist(raw: &Value) -> Option<Playlist> {
    let fields = PlaylistFields {
        platform: MusicPlatform::Qq,
        id: text(raw, &["tid"]),
        name: text(raw, &["title"]),
        cover: text(raw, &["cover_url_medium", "cover_url_big"]),
        description: plain(&text(raw, &["desc"])),
        creator: text(&raw["creator_info"], &["nick"]),
        song_count: items(&raw["song_ids"]).len() as i64,
        play_count: number(raw, &["access_num"]).into(),
    };
    fields.finish(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::tests::Recording;

    #[tokio::test]
    async fn search_posts_the_keyword_and_maps_songs() {
        let reply = r#"{"req":{"data":{"body":{"item_song":[{"id":9,"mid":"M1","name":"歌","singer":[{"name":"甲"}],"interval":225,
            "album":{"id":3,"mid":"A1","name":"专辑"},"file":{"media_mid":"F1","size_128mp3":1048576,"size_flac":2097152}}]}}}}"#;
        let (client, recording) = Recording::client(&[reply]);
        let song = search(&client, "歌 名", 2, 30).await.unwrap().remove(0);

        let sent = &recording.sent()[0];
        assert_eq!(sent.body["req"]["param"]["query"], "歌 名");
        assert_eq!((&sent.body["req"]["param"]["page_num"], &sent.body["comm"]["ct"]), (&json!(2), &json!("11")));
        assert_eq!(sent.headers[0].1, "QQMusic 14090508(android 12)");
        assert_eq!((song.songmid().unwrap(), &song.as_json()["songId"]), ("M1".into(), &json!("9")));
        assert_eq!(song.as_json()["strMediaMid"], "F1");
        assert!(song.cover_url().unwrap().ends_with("T002R500x500M000A1.jpg"));
        assert_eq!(song.declared_qualities(), ["128k", "flac"]);
    }

    #[tokio::test]
    async fn ranks_are_read_in_batches_with_the_older_field_names() {
        let (client, recording) = Recording::client(&[
            r#"{"total_song_num":3,"songlist":[{"data":{"songid":9,"songmid":"M1","songname":"歌","albumname":"专辑","size320":1}},{}]}"#,
            r#"{"total_song_num":3,"songlist":[{"data":{"songmid":"M2"}}]}"#,
        ]);
        let found = board_songs(&client, "26").await.unwrap();
        assert_eq!((found.len(), recording.sent().len()), (2, 2));
        assert!(recording.sent()[1].url.contains("&song_begin=2&"));
        assert_eq!((found[0].album().unwrap(), found[0].declared_qualities()), ("专辑".into(), vec!["320k"]));
    }

    #[tokio::test]
    async fn playlist_and_lyric_are_decoded() {
        let (client, recording) = Recording::client(&[
            r#"{"cdlist":[{"dissname":"歌单","desc":"一<br>二","songlist":[{"mid":"M1"}]}]}"#,
            "{}",
            r#"{"lyric":"WzAwOjAxXeatjA==","trans":""}"#,
            r#"{"req":{"data":{"lyric":"WzAwOjAxXeatjA==","trans":"WzAwOjAxXeivkQ=="}}}"#,
            r#"{"playlist":{"data":{"total":100,"v_playlist":[{"tid":8,"title":"广场","song_ids":[1,2]}]}}}"#,
        ]);
        let playlist = playlist_detail(&client, "42").await.unwrap().unwrap();
        assert_eq!((playlist.name().unwrap(), playlist.description().unwrap()), ("歌单".into(), "一\n二".into()));
        assert_eq!(recording.sent()[0].headers[1].1, "https://y.qq.com/n/yqq/playsquare/42.html");
        let song = playlist.songs.unwrap().remove(0);
        assert_eq!(lyric(&client, &song).await.unwrap().original, "[00:01]歌");
        assert_eq!(lyric(&client, &song).await.unwrap().translation, "[00:01]译");
        assert_eq!(recording.sent()[3].body["req"]["param"]["songMID"], "M1");
        let page = playlists(&client, 2).await.unwrap();
        assert!(page.has_more && recording.sent()[4].url.contains("%22sin%22%3A36%2C"));
        assert_eq!(page.playlists[0].song_count(), 2);
    }
}
