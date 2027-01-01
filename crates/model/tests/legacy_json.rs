//! 旧版的 JSON 读取规则，逐条对应 v2.0.3 的 `CatalogWireModelTest` 等测试。
#![allow(clippy::unwrap_used)]

use model::{MusicPlatform, Playlist, Quality, ServerUrl, Song, UserLists};
use serde_json::{Value, json};

fn song(value: Value) -> Song {
    serde_json::from_value(value).unwrap()
}

fn playlist(value: Value) -> Playlist {
    serde_json::from_value(value).unwrap()
}

#[test]
fn playlist_uses_nested_info_before_top_level_fields() {
    let list = playlist(json!({
        "id": "p1", "name": "top", "picUrl": "top.jpg", "creator": "top-author", "desc": "top-desc",
        "info": {"name": "nested", "img": "nested.jpg", "author": "nested-author", "desc": "nested-desc"}
    }));
    assert_eq!(list.name().unwrap(), "nested");
    assert_eq!(list.cover_url().unwrap(), "nested.jpg");
    assert_eq!(list.creator().unwrap(), "nested-author");
    assert_eq!(list.description().unwrap(), "nested-desc");
}

#[test]
fn renaming_a_playlist_wins_over_nested_info() {
    let mut list = playlist(json!({"name": "a", "info": {"name": "b", "img": "x.jpg"}}));
    list.set_name("c");
    assert_eq!(list.name().unwrap(), "c");
    assert_eq!(list.cover_url().unwrap(), "x.jpg");
}

#[test]
fn playlist_falls_back_to_total_and_first_cover() {
    let list = playlist(json!({"total": "2", "list": [{"img": "first.jpg"}, {"img": "second.jpg"}]}));
    assert_eq!(list.song_count(), 2);
    assert_eq!(list.cover_url().unwrap(), "first.jpg");
    assert_eq!(playlist(json!({"total": "bad", "list": [{}]})).song_count(), 0);
    assert_eq!(playlist(json!({"list": [{}, {}, {}]})).song_count(), 3);
}

#[test]
fn song_falls_back_from_empty_fields_to_meta() {
    let item = song(json!({
        "id": "fallback-id", "songmid": "", "songId": "", "img": "", "albumName": "",
        "meta": {"songId": "nested-id", "picUrl": "nested.jpg", "albumName": "nested-album"}
    }));
    assert_eq!(item.songmid().unwrap(), "nested-id");
    assert_eq!(item.cover_url().unwrap(), "nested.jpg");
    assert_eq!(item.album().unwrap(), "nested-album");
    assert_eq!(song(json!({"id": "only-id"})).songmid().unwrap(), "only-id");
}

#[test]
fn song_reads_old_aliases_and_numeric_ids() {
    let item = song(json!({
        "songName": "歌", "artist": "人", "picUrl": "c.jpg", "album": "辑", "songmid": 12345, "source": "kw"
    }));
    assert_eq!(item.name().unwrap(), "歌");
    assert_eq!(item.singer().unwrap(), "人");
    assert_eq!(item.cover_url().unwrap(), "c.jpg");
    assert_eq!(item.album().unwrap(), "辑");
    assert_eq!(item.songmid().unwrap(), "12345");
    assert_eq!(item.platform(), Some(MusicPlatform::Kuwo));
}

#[test]
fn identity_needs_the_same_source_and_id() {
    let a = song(json!({"source": "kw", "songmid": "1", "name": "x"}));
    assert!(a.is_same_song(&song(json!({"source": "kw", "songmid": " 1 ", "name": "y"}))));
    assert!(!a.is_same_song(&song(json!({"source": "tx", "songmid": "1", "name": "x"}))));
}

#[test]
fn identity_uses_name_and_singer_when_an_id_is_missing() {
    let a = song(json!({"source": "kw", "name": "x", "singer": "s"}));
    assert!(a.is_same_song(&song(json!({"source": "kw", "songmid": "1", "name": "x", "singer": "s"}))));
    assert!(!a.is_same_song(&song(json!({"source": "kw", "name": "x", "singer": "t"}))));
}

#[test]
fn user_lists_round_trip_without_losing_unknown_fields_or_order() {
    let original = json!({
        "defaultList": [{"id": "d", "future": {"deep": [1, 2.5, null]}}],
        "loveList": [{"id": "l2"}, {"id": "l1"}],
        "userList": [{"id": "u", "isDefault": false, "locationUpdateTime": 1735660800000_i64, "list": [{"id": "s"}]}],
        "tempList": [],
        "unknownRoot": "kept"
    });
    let lists: UserLists = serde_json::from_value(original.clone()).unwrap();
    assert_eq!(serde_json::to_value(&lists).unwrap(), original);
    assert_eq!(lists.love_list[0].songmid().unwrap(), "l2");
}

#[test]
fn null_lists_and_null_entries_are_skipped() {
    let lists: UserLists =
        serde_json::from_value(json!({"loveList": null, "defaultList": [null, {"id": "a"}]})).unwrap();
    assert!(lists.love_list.is_empty());
    assert_eq!(lists.default_list.len(), 1);
    assert_eq!(playlist(json!({"list": null})).songs, None);
}

#[test]
fn quality_choice_matches_the_old_policy() {
    assert_eq!(Quality::Lossless.choose(["128k", "320k"]), "320k");
    assert_eq!(Quality::Lossless.choose(["128k"]), "128k");
    assert_eq!(Quality::K320.choose(["flac", "128k"]), "128k");
    assert_eq!(Quality::K128.choose(["flac", "320k"]), "flac");
    assert_eq!(Quality::K320.choose(["flac24bit"]), "flac24bit");
    assert_eq!(Quality::Lossless.choose([" LOSSLESS ", "320000"]), "flac");
    assert_eq!(Quality::K320.choose([]), "320k");
}

#[test]
fn declared_qualities_come_from_types_or_meta() {
    assert_eq!(song(json!({"types": [{"type": "320k"}, {"type": "flac"}]})).declared_qualities(), ["320k", "flac"]);
    assert_eq!(song(json!({"meta": {"qualitys": [{"type": "128k"}]}})).declared_qualities(), ["128k"]);
}

#[test]
fn server_url_is_normalized_like_before() {
    let parse = |text| ServerUrl::parse(text).map(|url| url.as_str().to_owned());
    assert_eq!(parse("example.com").unwrap(), "https://example.com/");
    assert_eq!(parse(" http://example.com/base?token=x#part ").unwrap(), "http://example.com/base/");
    assert_eq!(parse("HTTPS://example.com/base/").unwrap(), "https://example.com/base/");
    assert_eq!(parse("192.0.2.1:9527").unwrap(), "https://192.0.2.1:9527/");
    assert_eq!(parse("  "), None);
    assert_eq!(parse("http://"), None);
}

#[test]
fn server_url_is_hidden_in_debug_output() {
    assert!(!format!("{:?}", ServerUrl::parse("secret.example").unwrap()).contains("secret"));
}
