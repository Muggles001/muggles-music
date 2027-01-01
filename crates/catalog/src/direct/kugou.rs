use model::{LyricText, MusicPlatform, Playlist, Song};
use serde_json::Value;

use super::{Boards, krc};
use crate::{
    CatalogError, PlaylistPage,
    client::Client,
    has_more,
    read::{
        PlaylistFields, SongFields, bare_id, base64, duration, encode, items, names, number, or, plain, seconds, songs,
        text,
    },
};

pub(super) const BOARDS: Boards = &[
    ("8888", "TOP500"),
    ("6666", "飙升榜"),
    ("59703", "流行音乐榜"),
    ("52144", "抖音热歌榜"),
    ("24971", "DJ热歌榜"),
    ("23784", "网络红歌榜"),
    ("31308", "内地榜"),
    ("33160", "电音榜"),
    ("31310", "欧美榜"),
    ("33162", "ACG新歌榜"),
];

const MOBILE: &str = "Mozilla/5.0 (Linux; Android 14) AppleWebKit/537.36";

pub(super) async fn search(client: &Client, keyword: &str, page: u32, limit: u32) -> Result<Vec<Song>, CatalogError> {
    let url = format!(
        "http://mobilecdn.kugou.com/api/v3/search/song?format=json&keyword={}&page={page}&pagesize={limit}&showtype=1",
        encode(keyword)
    );
    Ok(songs(items(&client.get_json(&url, &[]).await?["data"]["info"]), song))
}

pub(super) async fn board_songs(client: &Client, id: &str) -> Result<Vec<Song>, CatalogError> {
    let url = format!(
        "http://mobilecdnbj.kugou.com/api/v3/rank/song?version=9108&ranktype=1&plat=0&pagesize=100&area_code=1&page=1\
         &rankid={}&with_res_tag=0&show_portrait_mv=1",
        encode(id)
    );
    Ok(songs(items(&client.get_json(&url, &[]).await?["data"]["info"]), song))
}

pub(super) async fn playlists(client: &Client, page: u32) -> Result<PlaylistPage, CatalogError> {
    let url = format!("http://www2.kugou.kugou.com/yueku/v9/special/getSpecial?is_ajax=1&cdn=cdn&t=5&c=&p={page}");
    let root = client.get_json(&url, &[]).await?;
    let playlists: Vec<Playlist> = items(&root["special_db"]).iter().filter_map(playlist).collect();
    Ok(PlaylistPage { has_more: has_more(page, 20, number(&root["data"], &["total"]), playlists.len()), playlists })
}

/// 新版分享链接使用 `gcid_` 编号，页面结构与数字编号的歌单不同。
pub(super) async fn playlist_detail(client: &Client, id: &str) -> Result<Option<Playlist>, CatalogError> {
    let mut fields = PlaylistFields {
        platform: MusicPlatform::Kugou,
        id: String::new(),
        name: "酷狗歌单".to_owned(),
        cover: String::new(),
        description: String::new(),
        creator: String::new(),
        song_count: 0,
        play_count: Value::Null,
    };
    let found = if let Some(gcid) = shared_id(id) {
        let url = format!("https://m.kugou.com/songlist/{gcid}/");
        let headers = [("User-Agent", MOBILE), ("Referer", "https://m.kugou.com/")];
        let page = client.get_text(&url, &headers).await?;
        let info = &assigned(&page, "window.$output").ok_or(CatalogError::InvalidResponse)?["info"];
        let about = &info["listinfo"];
        fields.id = gcid.to_owned();
        fields.name = or(text(about, &["name"]), &fields.name);
        fields.cover = text(about, &["pic", "img"]);
        fields.description = text(about, &["intro"]);
        fields.creator = text(about, &["list_create_username", "nickname"]);
        songs(items(&info["songs"]), song)
    } else {
        fields.id = bare_id(id).to_owned();
        let url = format!("http://www2.kugou.kugou.com/yueku/v9/special/single/{}-5-9999.html", encode(&fields.id));
        let page = client.get_text(&url, &[]).await?;
        songs(items(&assigned(&page, "global.data").ok_or(CatalogError::InvalidResponse)?), song)
    };
    fields.song_count = found.len() as i64;
    Ok(fields.finish(Some(found)))
}

fn shared_id(id: &str) -> Option<&str> {
    let start = id.find("gcid_")?;
    let length = id[start..].bytes().take_while(|byte| byte.is_ascii_alphanumeric() || *byte == b'_').count();
    Some(&id[start..start + length])
}

/// 取出网页脚本中 `name = ...` 右侧的 JSON。
fn assigned(page: &str, name: &str) -> Option<Value> {
    page.match_indices(name).find_map(|(index, _)| {
        let value = page[index + name.len()..].trim_start().strip_prefix('=')?;
        serde_json::Deserializer::from_str(value).into_iter().next()?.ok()
    })
}

pub(super) async fn lyric(client: &Client, song: &Song) -> Result<LyricText, CatalogError> {
    let millis = seconds(&song.duration_text().unwrap_or_default()).saturating_mul(1000).min(i64::from(i32::MAX));
    let hash = song.as_json().get("hash").and_then(Value::as_str).unwrap_or_default();
    let url = format!(
        "http://lyrics.kugou.com/search?ver=1&man=yes&client=pc&keyword={}&hash={}&timelength={millis}&lrctxt=1",
        encode(&song.name().unwrap_or_default()),
        encode(hash)
    );
    let root = client.get_json(&url, &[]).await?;
    let Some(candidate) = items(&root["candidates"]).first() else { return Ok(LyricText::default()) };
    let (id, key) = (encode(&text(candidate, &["id"])), encode(&text(candidate, &["accesskey"])));
    let download = async |format: &str| {
        let url = format!(
            "http://lyrics.kugou.com/download?ver=1&client=pc&id={id}&accesskey={key}&fmt={format}&charset=utf8"
        );
        client.get_json(&url, &[]).await.map(|root| base64(&text(&root, &["content"])))
    };
    // 逐字歌词不可用时仍有普通歌词
    if let Some(lyric) = download("krc").await.ok().and_then(|content| krc::read(&content)) {
        return Ok(lyric);
    }
    let original = String::from_utf8_lossy(&download("lrc").await?).into_owned();
    Ok(LyricText { original, ..LyricText::default() })
}

fn song(raw: &Value) -> Song {
    let id = text(raw, &["Audioid", "audio_id", "songmid", "songid"]);
    let singer = or(plain(&text(raw, &["SingerName", "singername"])), &names(&raw["singerinfo"]));
    let mut name = plain(&text(raw, &["SongName", "songname", "name"]));
    // 部分接口把歌名写成“歌手 - 歌名”
    if let Some(title) = name.strip_prefix(&singer).and_then(|rest| rest.strip_prefix(" - ")) {
        name = title.to_owned();
    }
    let hash = text(raw, &["FileHash", "hash"]);
    let cover = or(text(raw, &["Image", "album_sizable_cover", "cover"]), &text(&raw["trans_param"], &["union_cover"]));
    let mut length = number(raw, &["Duration", "duration", "timelen"]);
    // 有的接口给出毫秒
    if length > 10_000 {
        length /= 1000;
    }
    let mut song = SongFields::new(MusicPlatform::Kugou, &id, name, singer);
    song.set("albumName", plain(&text(raw, &["AlbumName", "album_name", "remark"])));
    song.set("albumId", text(raw, &["AlbumID", "album_id"]));
    song.set("hash", hash.as_str());
    song.set("img", cover.replace("{size}", "400"));
    song.set("_interval", length);
    song.set("interval", duration(length));
    let variants: [(&str, &[&str], &[&str]); 4] = [
        ("128k", &["FileSize", "filesize", "size"], &["FileHash", "hash"]),
        ("320k", &["HQFileSize", "320filesize", "filesize_320"], &["HQFileHash", "320hash", "hash_320"]),
        ("flac", &["SQFileSize", "sqfilesize", "filesize_flac"], &["SQFileHash", "sqhash", "hash_flac"]),
        ("flac24bit", &["ResFileSize", "filesize_high"], &["ResFileHash", "hash_high"]),
    ];
    for (code, sizes, hashes) in variants {
        song.quality_of_size(code, number(raw, sizes), &text(raw, hashes));
    }
    for item in items(&raw["relate_goods"]) {
        let code = match number(item, &["bitrate"]) {
            900.. => "flac",
            300.. => "320k",
            _ => "128k",
        };
        song.quality_of_size(code, number(item, &["size"]), &text(item, &["hash"]));
    }
    if !song.has_quality() {
        song.quality("128k", "", &hash);
    }
    song.finish()
}

fn playlist(raw: &Value) -> Option<Playlist> {
    let fields = PlaylistFields {
        platform: MusicPlatform::Kugou,
        id: text(raw, &["specialid"]),
        name: plain(&text(raw, &["specialname"])),
        cover: text(raw, &["img", "imgurl"]),
        description: plain(&text(raw, &["intro"])),
        creator: text(raw, &["nickname", "author"]),
        song_count: number(raw, &["songcount"]),
        play_count: text(raw, &["total_play_count", "play_count"]).into(),
    };
    fields.finish(None)
}

#[cfg(test)]
mod tests {
    use base64::{Engine, engine::general_purpose::STANDARD};

    use super::*;
    use crate::client::tests::Recording;

    #[tokio::test]
    async fn search_maps_hashes_for_each_quality() {
        let reply = r#"{"data":{"info":[{"audio_id":15,"songname":"甲 - 歌","singername":"甲","album_name":"专辑",
            "hash":"H1","filesize":4194304,"320filesize":0,"sqhash":"H3","sqfilesize":31457280,"duration":225,
            "trans_param":{"union_cover":"http://i/{size}/a.jpg"}}]}}"#;
        let (client, recording) = Recording::client(&[reply]);
        let found = search(&client, "歌", 1, 20).await.unwrap();

        assert!(recording.url().contains("keyword=%E6%AD%8C&page=1&pagesize=20"));
        let song = &found[0];
        assert_eq!((song.name().unwrap(), song.singer().unwrap()), ("歌".into(), "甲".into()));
        assert_eq!(song.cover_url().unwrap(), "http://i/400/a.jpg");
        assert_eq!(song.declared_qualities(), ["128k", "flac"]);
        assert_eq!(song.as_json()["_types"]["flac"], serde_json::json!({ "size": "30.00 MB", "hash": "H3" }));
    }

    #[tokio::test]
    async fn rank_songs_may_give_milliseconds_and_related_qualities() {
        let reply = r#"{"data":{"info":[{"audio_id":"1","songname":"歌","singerinfo":[{"name":"甲"},{"name":"乙"}],"hash":"H",
            "timelen":225000,"trans_param":{"union_cover":"http://c"},"relate_goods":[{"bitrate":320,"size":1,"hash":"R"}]}]}}"#;
        let (client, recording) = Recording::client(&[reply]);
        let song = board_songs(&client, "8888").await.unwrap().remove(0);
        assert!(recording.url().contains("&rankid=8888&"));
        assert_eq!((song.singer().unwrap(), song.duration_text().unwrap()), ("甲、乙".into(), "03:45".into()));
        assert_eq!((song.cover_url().unwrap(), song.declared_qualities()), ("http://c".into(), vec!["320k"]));
    }

    #[tokio::test]
    async fn playlist_pages_are_read_from_the_web_page() {
        let (client, recording) = Recording::client(&[
            r#"<script>global.data = [{"audio_id":1,"songname":"a];b","hash":"H"}]; other = 1</script>"#,
            r#"<script>window.$output = {"info":{"listinfo":{"name":"分享","pic":"p"},"songs":[{"audio_id":2,"name":"歌"}]}} ;</script>"#,
            "<html>",
        ]);
        let numbered = playlist_detail(&client, "id_42").await.unwrap().unwrap();
        assert_eq!((numbered.id().unwrap(), numbered.song_count()), ("42".into(), 1));
        assert_eq!(numbered.songs.unwrap()[0].name().unwrap(), "a];b");

        let shared = playlist_detail(&client, "https://m.kugou.com/songlist/gcid_3zab/?x=1").await.unwrap().unwrap();
        assert_eq!((shared.id().unwrap(), shared.name().unwrap()), ("gcid_3zab".into(), "分享".into()));
        assert_eq!(recording.sent()[1].url, "https://m.kugou.com/songlist/gcid_3zab/");

        assert!(matches!(playlist_detail(&client, "1").await, Err(CatalogError::InvalidResponse)));
    }

    #[tokio::test]
    async fn lyric_is_found_then_downloaded() {
        let found = r#"{"candidates":[{"id":7,"accesskey":"K"}]}"#;
        let word_timed = STANDARD.encode(krc::tests::pack("[10,20]<0,10,0>歌"));
        let word_timed = serde_json::json!({ "content": word_timed }).to_string();
        let plain = r#"{"content":"WzAwOjAxXeatjA=="}"#;
        let (client, recording) = Recording::client(&[found, &word_timed, found, "{}", plain, "{}"]);
        let song = r#"{"source":"kg","name":"歌","hash":"H","interval":"03:45"}"#;
        let song = Song::from_json(serde_json::from_str(song).unwrap());
        assert_eq!(lyric(&client, &song).await.unwrap().word_timed, "[10,20]<0,10,0>歌");
        assert!(recording.url().ends_with("&hash=H&timelength=225000&lrctxt=1"));
        assert!(recording.sent()[1].url.contains("id=7&accesskey=K&fmt=krc"));
        assert_eq!(lyric(&client, &song).await.unwrap().original, "[00:01]歌");
        assert!(recording.sent()[4].url.contains("&fmt=lrc"));
        assert_eq!(lyric(&client, &song).await.unwrap(), LyricText::default());
    }
}
