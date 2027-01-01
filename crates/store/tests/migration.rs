#![allow(clippy::unwrap_used)]

mod legacy;

use std::fs;

use legacy::{LegacyApp, escape, sample_library};
use model::{BackendMode, Quality};
use store::{BrowseMotion, Store, StoreNotice, keys};

fn library_json(store: &Store) -> serde_json::Value {
    serde_json::to_value(store.library().load().unwrap()).unwrap()
}

#[test]
fn moves_every_list_without_changing_order_or_dropping_fields() {
    let app = LegacyApp::new();
    app.library(&sample_library().to_string());

    let opened = Store::open(app.path()).unwrap();

    assert!(opened.notices.is_empty());
    assert_eq!(library_json(&opened.store), sample_library());
    let lists = opened.store.library().load().unwrap();
    assert_eq!(lists.default_list[0].name().unwrap(), "第一首");
    assert_eq!(lists.user_list[0].name().unwrap(), "歌单二");
}

#[test]
fn reads_changes_that_only_exist_in_the_wal_file() {
    let app = LegacyApp::new();
    app.library_with_pending_wal("{\"loveList\":[]}", &sample_library().to_string());

    let opened = Store::open(app.path()).unwrap();

    assert_eq!(library_json(&opened.store), sample_library());
}

#[test]
fn leaves_every_old_file_untouched() {
    let app = LegacyApp::new();
    app.library_with_pending_wal("{}", &sample_library().to_string());
    app.prefs("LxMusicPrefs.xml", "<string name=\"quality\">flac</string>");
    app.source_script("s", "lx.on()");
    let before = app.snapshot();

    drop(Store::open(app.path()).unwrap());

    assert_eq!(app.snapshot(), before);
    assert_eq!(fs::read_dir(app.path().join("cache")).unwrap().count(), 0);
}

#[test]
fn starts_empty_when_there_is_no_old_data() {
    let app = LegacyApp::new();

    let opened = Store::open(app.path()).unwrap();

    assert!(opened.notices.is_empty());
    assert!(opened.store.library().load().unwrap().is_empty());
    assert_eq!(opened.store.settings().get(&keys::PREFERRED_QUALITY).unwrap(), Quality::K320);
    assert!(opened.store.settings().get(&keys::BACKGROUND_PLAYBACK).unwrap());
    assert_eq!(opened.store.credentials().backend_mode().unwrap(), None);
}

#[test]
fn does_not_import_again_after_the_user_changes_the_library() {
    let app = LegacyApp::new();
    app.library(&sample_library().to_string());
    let store = Store::open(app.path()).unwrap().store;
    store.library().update(|lists| lists.love_list.clear()).unwrap();
    store.settings().set(&keys::PREFERRED_QUALITY, &Quality::K128).unwrap();
    drop(store);

    let store = Store::open(app.path()).unwrap().store;

    assert!(store.library().load().unwrap().love_list.is_empty());
    assert_eq!(store.settings().get(&keys::PREFERRED_QUALITY).unwrap(), Quality::K128);
}

#[test]
fn clearing_every_list_does_not_bring_the_old_library_back() {
    let app = LegacyApp::new();
    app.library(&sample_library().to_string());
    let store = Store::open(app.path()).unwrap().store;
    store.library().update(|lists| *lists = Default::default()).unwrap();
    drop(store);

    assert!(Store::open(app.path()).unwrap().store.library().load().unwrap().is_empty());
}

#[test]
fn reports_an_unreadable_old_library_and_retries_next_time() {
    let app = LegacyApp::new();
    app.library("{\"loveList\": [{\"id\":");
    app.prefs("MugglesAppSettings.xml", "<string name=\"preferred_quality\">flac</string>");

    let opened = Store::open(app.path()).unwrap();
    assert_eq!(opened.notices, [StoreNotice::LegacyLibraryUnreadable]);
    assert_eq!(opened.store.settings().get(&keys::PREFERRED_QUALITY).unwrap(), Quality::Lossless);
    drop(opened);

    app.library(&sample_library().to_string());
    let opened = Store::open(app.path()).unwrap();
    assert!(opened.notices.is_empty());
    assert_eq!(library_json(&opened.store), sample_library());
}

#[test]
fn finishes_a_migration_that_stopped_half_way() {
    let app = LegacyApp::new();
    app.library(&sample_library().to_string());
    let unreadable = app.path().join("shared_prefs/LyricTimingPrefs.xml");
    fs::create_dir(&unreadable).unwrap();
    assert!(Store::open(app.path()).is_err());

    fs::remove_dir(&unreadable).unwrap();
    app.prefs("LyricTimingPrefs.xml", "<long name=\"lyric_timing_kw_1\" value=\"5\" />");
    let store = Store::open(app.path()).unwrap().store;

    assert_eq!(library_json(&store), sample_library());
    assert_eq!(store.settings().lyric_offset_ms("kw", "1").unwrap(), 5);
}

#[test]
fn a_late_retry_never_overwrites_songs_added_in_the_new_version() {
    let app = LegacyApp::new();
    fs::write(app.path().join("databases/muggles-v2.db"), b"not a database, just some bytes").unwrap();
    let store = Store::open(app.path()).unwrap().store;
    let added = serde_json::from_str(r#"{"id":"new"}"#).unwrap();
    store.library().update(|lists| lists.love_list.push(added)).unwrap();
    drop(store);
    fs::remove_file(app.path().join("databases/muggles-v2.db")).unwrap();
    app.library(&sample_library().to_string());

    let lists = Store::open(app.path()).unwrap().store.library().load().unwrap();

    assert_eq!(lists.love_list.len(), 1);
    assert!(lists.default_list.is_empty());
}

#[test]
fn moves_settings_login_and_lyric_offsets() {
    let app = LegacyApp::new();
    app.prefs(
        "MugglesAppSettings.xml",
        r#"<int name="schema_version" value="1" />
           <string name="preferred_quality">flac</string>
           <boolean name="background_playback" value="false" />
           <boolean name="skip_failed_tracks" value="false" />
           <boolean name="keep_screen_on" value="false" />
           <boolean name="lyric_translation" value="false" />
           <string name="browse_motion">STILL</string>"#,
    );
    app.prefs(
        "LxMusicPrefs.xml",
        r#"<string name="server_url">http://music.example:9527</string>
           <string name="username">测试&amp;用户</string>
           <string name="password">p&lt;w&#10;2</string>
           <string name="x-user-token">token-1</string>
           <string name="last_playlist_name">我的收藏</string>"#,
    );
    app.prefs("XiaoMusicPrefs.xml", "<string name=\"current_song_name\">某首歌</string>");
    app.prefs(
        "LyricTimingPrefs.xml",
        r#"<long name="lyric_timing_kw_123" value="500" />
           <long name="lyric_timing_tx_a_b" value="-250" />
           <string name="lyric_timing_kw_bad">x</string>
           <long name="unrelated" value="3" />"#,
    );
    app.prefs("MugglesBackendPrefs.xml", "<string name=\"mode\">LXSERVER</string>");

    let store = Store::open(app.path()).unwrap().store;

    let settings = store.settings();
    assert_eq!(settings.get(&keys::PREFERRED_QUALITY).unwrap(), Quality::Lossless);
    assert!(!settings.get(&keys::BACKGROUND_PLAYBACK).unwrap());
    assert!(!settings.get(&keys::SKIP_FAILED_TRACKS).unwrap());
    assert!(!settings.get(&keys::KEEP_SCREEN_ON).unwrap());
    assert!(!settings.get(&keys::LYRIC_TRANSLATION).unwrap());
    assert_eq!(settings.get(&keys::BROWSE_MOTION).unwrap(), BrowseMotion::Still);
    assert_eq!(settings.get(&keys::LAST_PLAYLIST_NAME).unwrap(), "我的收藏");
    assert_eq!(settings.get(&keys::LAST_SONG_NAME).unwrap(), "某首歌");
    assert_eq!(settings.lyric_offset_ms("kw", "123").unwrap(), 500);
    assert_eq!(settings.lyric_offset_ms("tx", "a_b").unwrap(), -250);
    assert_eq!(settings.lyric_offset_ms("kw", "bad").unwrap(), 0);
    let account = store.credentials().account().unwrap();
    assert_eq!(account.server_url, "http://music.example:9527");
    assert_eq!(account.username, "测试&用户");
    assert_eq!(account.password, "p<w\n2");
    assert_eq!(account.token, "token-1");
    assert_eq!(store.credentials().backend_mode().unwrap(), Some(BackendMode::LxServer));
}

#[test]
fn reads_settings_from_before_the_settings_file_existed() {
    let app = LegacyApp::new();
    app.prefs(
        "LxMusicPrefs.xml",
        "<string name=\"quality\">128k</string><boolean name=\"background_play\" value=\"false\" />",
    );

    let store = Store::open(app.path()).unwrap().store;

    assert_eq!(store.settings().get(&keys::PREFERRED_QUALITY).unwrap(), Quality::K128);
    assert!(!store.settings().get(&keys::BACKGROUND_PLAYBACK).unwrap());
}

#[test]
fn prefers_the_backup_left_by_an_interrupted_settings_write() {
    let app = LegacyApp::new();
    app.prefs("MugglesAppSettings.xml.bak", "<string name=\"preferred_quality\">flac</string>");
    fs::write(app.path().join("shared_prefs/MugglesAppSettings.xml"), "<?xml version='1.0'?><map><str").unwrap();

    let store = Store::open(app.path()).unwrap().store;

    assert_eq!(store.settings().get(&keys::PREFERRED_QUALITY).unwrap(), Quality::Lossless);
}

#[test]
fn damaged_settings_fall_back_to_defaults_like_the_old_version() {
    let app = LegacyApp::new();
    fs::write(app.path().join("shared_prefs/MugglesAppSettings.xml"), "<map><broken").unwrap();
    app.prefs("LyricTimingPrefs.xml", "<long name=\"lyric_timing_kw_1\" value=\"5\" />");

    let store = Store::open(app.path()).unwrap().store;

    assert_eq!(store.settings().get(&keys::PREFERRED_QUALITY).unwrap(), Quality::K320);
    assert_eq!(store.settings().lyric_offset_ms("kw", "1").unwrap(), 5);
}

#[test]
fn moves_the_active_and_previous_source_scripts() {
    let app = LegacyApp::new();
    let active = escape(&app.source_script("current", "// 当前音源\nlx.on()"));
    let previous = escape(&app.source_script("older", "// 上一个"));
    app.prefs(
        "MugglesSourcePrefs.xml",
        &format!(
            "<string name=\"active_source\">{active}</string><string name=\"previous_source\">{previous}</string>"
        ),
    );

    let store = Store::open(app.path()).unwrap().store;

    let active = store.credentials().active_source().unwrap().unwrap();
    assert_eq!(active.name, "current");
    assert_eq!(active.script, "// 当前音源\nlx.on()");
    assert_eq!(active.import_url.as_deref(), Some("https://example.test/a.js"));
    assert!(active.capabilities_json.contains("320k"));
    assert_eq!(store.credentials().previous_source().unwrap().unwrap().name, "older");
    assert_eq!(store.credentials().backend_mode().unwrap(), Some(BackendMode::DirectSource));
}

#[test]
fn ignores_a_source_whose_script_was_altered() {
    let app = LegacyApp::new();
    let active = app.source_script("current", "original");
    let path = serde_json::from_str::<serde_json::Value>(&active).unwrap()["scriptPath"].as_str().unwrap().to_owned();
    fs::write(path, "tampered").unwrap();
    app.prefs("MugglesSourcePrefs.xml", &format!("<string name=\"active_source\">{}</string>", escape(&active)));
    app.prefs("MugglesBackendPrefs.xml", "<string name=\"mode\">DIRECT_SOURCE</string>");

    let store = Store::open(app.path()).unwrap().store;

    assert!(store.credentials().active_source().unwrap().is_none());
    assert_eq!(store.credentials().backend_mode().unwrap(), None);
}

#[test]
fn an_unconfigured_saved_mode_falls_back_to_the_configured_one() {
    let app = LegacyApp::new();
    app.prefs("MugglesBackendPrefs.xml", "<string name=\"mode\">DIRECT_SOURCE</string>");
    app.prefs("LxMusicPrefs.xml", "<string name=\"server_url\">music.example</string>");

    let store = Store::open(app.path()).unwrap().store;

    assert_eq!(store.credentials().backend_mode().unwrap(), Some(BackendMode::LxServer));
}
