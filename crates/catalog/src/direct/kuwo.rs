use model::{LyricText, MusicPlatform, Playlist, Song};
use serde_json::Value;

use super::Boards;
use crate::{
    CatalogError, PlaylistPage,
    client::Client,
    has_more,
    read::{PlaylistFields, SongFields, duration, encode, items, number, or, plain, songs, text},
};

pub(super) const BOARDS: Boards = &[
    ("93", "飙升榜"),
    ("17", "新歌榜"),
    ("16", "热歌榜"),
    ("158", "抖音热歌榜"),
    ("284", "热评榜"),
    ("290", "ACG新歌榜"),
    ("187", "流行趋势榜"),
    ("26", "经典怀旧榜"),
    ("104", "华语榜"),
    ("22", "欧美榜"),
];

pub(super) async fn search(client: &Client, keyword: &str, page: u32, limit: u32) -> Result<Vec<Song>, CatalogError> {
    let url = format!(
        "https://search.kuwo.cn/r.s?client=kt&all={}&pn={}&rn={limit}&uid=794762570&ver=kwplayer_ar_9.2.2.1&vipver=1\
         &show_copyright_off=1&newver=1&ft=music&cluster=0&strategy=2012&encoding=utf8&rformat=json&vermerge=1&mobi=1\
         &issubtitle=1",
        encode(keyword),
        page.saturating_sub(1)
    );
    Ok(songs(items(&client.get_json(&url, &[]).await?["abslist"]), song))
}

pub(super) async fn board_songs(client: &Client, id: &str) -> Result<Vec<Song>, CatalogError> {
    let url = format!(
        "https://kbangserver.kuwo.cn/ksong.s?from=pc&fmt=json&pn=0&rn=100&type=bang&data=content&id={}\
         &show_copyright_off=0&pcmp4=1&isbang=1",
        encode(id)
    );
    Ok(songs(items(&client.get_json(&url, &[]).await?["musiclist"]), song))
}

pub(super) async fn playlists(client: &Client, page: u32) -> Result<PlaylistPage, CatalogError> {
    let url = format!(
        "https://wapi.kuwo.cn/api/pc/classify/playlist/getRcmPlayList?loginUid=0&loginSid=0&appUid=76039576&pn={page}\
         &rn=36&order=hot"
    );
    let data = &client.get_json(&url, &[]).await?["data"];
    let playlists: Vec<Playlist> = items(&data["data"]).iter().filter_map(playlist).collect();
    Ok(PlaylistPage { has_more: has_more(page, 36, number(data, &["total"]), playlists.len()), playlists })
}

pub(super) async fn playlist_detail(client: &Client, id: &str, page: u32) -> Result<Option<Playlist>, CatalogError> {
    let url = format!(
        "https://nplserver.kuwo.cn/pl.svc?op=getlistinfo&pid={}&pn={}&rn=1000&encode=utf8&keyset=pl2012&identity=kuwo\
         &pcmp4=1&vipver=MUSIC_9.0.5.0_W1&newver=1",
        encode(id),
        page.saturating_sub(1)
    );
    let root = client.get_json(&url, &[]).await?;
    let fields = PlaylistFields {
        platform: MusicPlatform::Kuwo,
        id: id.to_owned(),
        name: or(text(&root, &["title"]), "酷我歌单"),
        cover: text(&root, &["pic"]),
        description: text(&root, &["info"]),
        creator: text(&root, &["uname"]),
        song_count: number(&root, &["total"]),
        play_count: Value::Null,
    };
    Ok(fields.finish(Some(songs(items(&root["musiclist"]), song))))
}

pub(super) async fn lyric(client: &Client, song: &Song) -> Result<LyricText, CatalogError> {
    let id = song.songmid().unwrap_or_default();
    let url = format!("https://kuwo.cn/openapi/v1/www/lyric/getlyric?musicId={}&httpsStatus=1", encode(&id));
    let root = client.get_json(&url, &[("Referer", "https://kuwo.cn/")]).await?;
    let lines = items(&root["data"]["lrclist"]).iter();
    let lines = lines.map(|line| (time_tag(&line["time"]), text(line, &["lineLyric"])));
    let (original, translation) = split_translation(lines.filter(|(_, text)| !text.trim().is_empty()).collect());
    let join = |lines: Vec<TimedText>| lines.into_iter().map(|(time, text)| time + &text + "\n").collect();
    Ok(LyricText { original: join(original), translation: join(translation), ..LyricText::default() })
}

/// 时间标签和文字。
type TimedText = (String, String);

/// 有译文的歌曲把译文放在每句原文之后，标的却是下一句原文的时间。
fn split_translation(lines: Vec<TimedText>) -> (Vec<TimedText>, Vec<TimedText>) {
    let repeated = lines.windows(2).filter(|pair| pair[0].0 == pair[1].0).count();
    if repeated * 4 < lines.len() {
        return (lines, Vec::new());
    }
    let (mut original, mut translation) = (Vec::<TimedText>::new(), Vec::new());
    let mut take_translation = |original: &mut Vec<TimedText>| {
        if let [.., (time, _), _] = &original[..] {
            let time = time.clone();
            translation.extend(original.pop().map(|(_, text)| (time, text)));
        }
    };
    let mut follows_translated = false;
    for line in lines {
        follows_translated = original.last().is_some_and(|last| last.0 == line.0);
        if follows_translated {
            take_translation(&mut original);
        }
        original.push(line);
    }
    // 最后一句译文之后没有原文
    if !follows_translated {
        take_translation(&mut original);
    }
    (original, translation)
}

fn time_tag(time: &Value) -> String {
    let seconds = time.as_f64().or_else(|| time.as_str()?.parse().ok()).unwrap_or(0.0).max(0.0);
    let hundredths = (seconds * 100.0).round() as u64;
    format!("[{:02}:{:02}.{:02}]", hundredths / 6000, hundredths / 100 % 60, hundredths % 100)
}

fn song(raw: &Value) -> Song {
    let id = text(raw, &["MUSICRID", "id", "songmid"]).replace("MUSIC_", "");
    let singer = plain(&text(raw, &["ARTIST", "artist"])).replace('&', "、");
    let mut song = SongFields::new(MusicPlatform::Kuwo, &id, plain(&text(raw, &["SONGNAME", "name"])), singer);
    song.set("albumName", plain(&text(raw, &["ALBUM", "album"])));
    song.set("albumId", text(raw, &["ALBUMID", "albumid", "albumId"]));
    // 搜索结果只给出以尺寸开头的路径，例如 `120/a/b.jpg`
    let cover = match text(raw, &["web_albumpic_short"]).as_str() {
        "" => text(raw, &["prob_albumpic", "albumpic", "pic"]),
        path => format!("https://img3.kuwo.cn/star/albumcover/{path}"),
    };
    song.set("img", large_cover(&cover));
    song.set("interval", duration(number(raw, &["DURATION", "duration", "song_duration"])));
    for (bitrate, size) in text(raw, &["N_MINFO", "n_minfo", "MINFO"]).split(';').filter_map(quality) {
        let code = match bitrate {
            "4000" => "flac24bit",
            "2000" => "flac",
            "320" => "320k",
            "128" => "128k",
            _ => continue,
        };
        song.quality(code, size, "");
    }
    if !song.has_quality() {
        song.quality("128k", "", "");
        song.quality("320k", "", "");
        if text(raw, &["formats", "FORMATS"]).contains("FLAC") {
            song.quality("flac", "", "");
        }
    }
    song.finish()
}

/// 形如 `level:ff,bitrate:2000,format:flac,size:30.5Mb`。
fn quality(text: &str) -> Option<(&str, &str)> {
    let field = |name| text.split(',').find_map(|field| field.strip_prefix(name)).filter(|value| !value.is_empty());
    Some((field("bitrate:")?, field("size:")?))
}

fn playlist(raw: &Value) -> Option<Playlist> {
    let fields = PlaylistFields {
        platform: MusicPlatform::Kuwo,
        id: text(raw, &["id"]),
        name: plain(&text(raw, &["name"])),
        cover: large_cover(&text(raw, &["img"])),
        description: plain(&text(raw, &["desc"])),
        creator: text(raw, &["uname"]),
        song_count: number(raw, &["total"]),
        play_count: number(raw, &["listencnt"]).into(),
    };
    fields.finish(None)
}

/// 把地址里的图片尺寸换成 1000。
fn large_cover(url: &str) -> String {
    let mut url = url.to_owned();
    for marker in ["/star/albumcover/", "pictype=", "size="] {
        let Some(start) = url.find(marker).map(|index| index + marker.len()) else { continue };
        let digits = url[start..].bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 {
            url.replace_range(start..start + digits, "1000");
        }
    }
    url
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::tests::Recording;

    const SONG: &str = r#"{"MUSICRID":"MUSIC_15","SONGNAME":"歌&amp;名","ARTIST":"甲&乙","ALBUM":"专辑","ALBUMID":"9",
        "DURATION":"225","web_albumpic_short":"120/a/b.jpg",
        "N_MINFO":"level:ff,bitrate:2000,format:flac,size:30.5Mb;level:p,bitrate:320,format:mp3,size:8Mb;bitrate:48,format:aac,size:1Mb"}"#;

    #[tokio::test]
    async fn search_maps_songs_and_drops_repeats() {
        let (client, recording) =
            Recording::client(&[&format!(r#"{{"abslist":[{SONG},{SONG},{{"SONGNAME":"无编号"}}]}}"#)]);
        let found = search(&client, "a b&c", 2, 30).await.unwrap();

        assert!(
            recording.url().starts_with("https://search.kuwo.cn/r.s?client=kt&all=a%20b%26c&pn=1&rn=30&uid=794762570")
        );
        assert_eq!(found.len(), 1);
        let song = &found[0];
        assert_eq!((song.songmid().unwrap(), song.name().unwrap()), ("15".into(), "歌&名".into()));
        assert_eq!((song.singer().unwrap(), song.duration_text().unwrap()), ("甲、乙".into(), "03:45".into()));
        assert_eq!(song.cover_url().unwrap(), "https://img3.kuwo.cn/star/albumcover/1000/a/b.jpg");
        assert_eq!(song.declared_qualities(), ["flac", "320k"]);
        assert_eq!(song.as_json()["_types"]["flac"]["size"], "30.5Mb");
    }

    #[tokio::test]
    async fn lyric_lines_become_time_tags() {
        let (client, _) = Recording::client(&[
            r#"{"data":{"lrclist":[{"time":"61.5","lineLyric":"一"},{"time":0,"lineLyric":"零"}]}}"#,
        ]);
        let song = Song::from_json(serde_json::from_str(r#"{"source":"kw","songmid":"15"}"#).unwrap());
        assert_eq!(lyric(&client, &song).await.unwrap().original, "[01:01.50]一\n[00:00.00]零\n");
    }

    #[test]
    fn mixed_translations_are_separated_from_the_original() {
        let lines = |raw: &[(&str, &str)]| raw.iter().map(|(time, text)| ((*time).into(), (*text).into())).collect();
        let mixed = [("0", "作词"), ("1", "A"), ("2", "甲"), ("2", "B"), ("3", "乙"), ("3", "C"), ("4", "丙")];
        let (original, translation) = split_translation(lines(&mixed));
        assert_eq!(original, lines(&[("0", "作词"), ("1", "A"), ("2", "B"), ("3", "C")]));
        assert_eq!(translation, lines(&[("1", "甲"), ("2", "乙"), ("3", "丙")]));

        let duet = [("1", "A"), ("2", "B"), ("3", "C"), ("3", "D"), ("4", "E")];
        assert_eq!(split_translation(lines(&duet)), (lines(&duet), Vec::new()));
    }

    #[tokio::test]
    async fn playlists_report_whether_another_page_exists() {
        let reply = r#"{"data":{"total":"37","data":[{"id":7,"name":"歌单","img":"http://i/a?size=90","total":12,"listencnt":5}]}}"#;
        let (client, _) = Recording::client(&[reply, reply]);
        let page = playlists(&client, 1).await.unwrap();
        assert!(page.has_more && !playlists(&client, 2).await.unwrap().has_more);
        let playlist = &page.playlists[0];
        assert_eq!((playlist.id().unwrap(), playlist.song_count()), ("7".into(), 12));
        assert_eq!(playlist.cover_url().unwrap(), "http://i/a?size=1000");
        assert!(playlist.songs.is_none());
    }
}
