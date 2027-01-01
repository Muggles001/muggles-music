#![allow(clippy::unwrap_used)]

use std::{fs, path::Path};

use model::{BackendMode, FailureKind, Playlist, Song, UserLists};
use rusqlite::Connection;
use sha2::{Digest, Sha256};
use store::{Account, SavedSession, SourceScript, Store, StoreNotice, keys};
use tempfile::tempdir;

fn song(id: &str) -> Song {
    serde_json::from_str(&format!(r#"{{"id":"{id}"}}"#)).unwrap()
}

fn love(store: &Store, id: &str) {
    store.library().update(|lists| lists.love_list.push(song(id))).unwrap();
}

fn loved(lists: &UserLists) -> Vec<String> {
    lists.love_list.iter().map(|song| song.songmid().unwrap().into_owned()).collect()
}

fn damage(path: &Path) {
    for suffix in ["-wal", "-shm"] {
        let _ = fs::remove_file(format!("{}{suffix}", path.display()));
    }
    fs::write(path, vec![0x5a; 8192]).unwrap();
}

#[test]
fn library_changes_survive_reopening() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap().store;
    let add = |id: &str| store.library().update(|lists| lists.user_list.push(Playlist::new(id, id))).unwrap();
    ["a", "b", "c"].into_iter().for_each(add);
    store.library().update(|lists| lists.user_list.remove(0)).unwrap();
    store.library().update(|lists| lists.user_list[1].set_name("改名")).unwrap();
    drop(store);

    let lists = Store::open(dir.path()).unwrap().store.library().load().unwrap();

    let names: Vec<_> = lists.user_list.iter().map(|list| list.name().unwrap().into_owned()).collect();
    assert_eq!(names, ["b", "改名"]);
}

#[test]
fn a_change_that_cannot_be_saved_leaves_everything_as_it_was() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap().store;
    love(&store, "kept");
    Connection::open(dir.path().join("databases/muggles-v3.db"))
        .unwrap()
        .execute_batch("CREATE TRIGGER fail BEFORE INSERT ON library WHEN NEW.part = 'userList' BEGIN SELECT RAISE(ABORT, 'x'); END;")
        .unwrap();

    let result = store.library().update(|lists| {
        lists.love_list.clear();
        lists.user_list.push(Playlist::new("a", "a"));
    });

    assert!(result.is_err());
    assert_eq!(loved(&store.library().load().unwrap()), ["kept"]);
}

#[test]
fn a_damaged_library_is_kept_aside_and_restored_from_backup() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap().store;
    love(&store, "first");
    love(&store, "second");
    drop(store);
    let path = dir.path().join("databases/muggles-v3.db");
    damage(&path);

    let opened = Store::open(dir.path()).unwrap();

    assert!(matches!(opened.notices[..], [StoreNotice::LibraryRestored { saved_at: Some(_) }]));
    assert_eq!(loved(&opened.store.library().load().unwrap()), ["first"]);
    assert!(dir.path().join("databases/muggles-v3.db.damaged-1").exists());
    drop(opened);
    assert!(Store::open(dir.path()).unwrap().notices.is_empty());
}

#[test]
fn restoring_resumes_after_power_loss() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap().store;
    love(&store, "first");
    love(&store, "second");
    drop(store);
    // 损坏的文件已改名、备份还没写回时断电
    for entry in fs::read_dir(dir.path().join("databases")).unwrap() {
        fs::remove_file(entry.unwrap().path()).unwrap();
    }

    let opened = Store::open(dir.path()).unwrap();

    assert!(matches!(opened.notices[..], [StoreNotice::LibraryRestored { saved_at: Some(_) }]));
    assert_eq!(loved(&opened.store.library().load().unwrap()), ["first"]);
}

#[test]
fn damage_without_a_backup_is_reported() {
    let dir = tempdir().unwrap();
    drop(Store::open(dir.path()).unwrap());
    damage(&dir.path().join("databases/muggles-v3.db"));
    damage(&dir.path().join("no_backup/muggles-v3-private.db"));

    let opened = Store::open(dir.path()).unwrap();

    assert_eq!(opened.notices, [StoreNotice::LibraryRestored { saved_at: None }, StoreNotice::PrivateDataLost]);
}

#[test]
fn refuses_data_written_by_a_newer_version() {
    let dir = tempdir().unwrap();
    drop(Store::open(dir.path()).unwrap());
    let path = dir.path().join("databases/muggles-v3.db");
    Connection::open(&path).unwrap().pragma_update(None, "user_version", 999).unwrap();

    let error = Store::open(dir.path()).err().unwrap();

    assert_eq!(error.kind(), FailureKind::NeedsUser);
    assert!(!dir.path().join("databases/muggles-v3.db.damaged-1").exists());
}

#[test]
fn an_unknown_saved_value_reads_as_the_default() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap().store;
    Connection::open(dir.path().join("databases/muggles-v3.db"))
        .unwrap()
        .execute("INSERT OR REPLACE INTO entry VALUES ('keep_screen_on', 'maybe')", [])
        .unwrap();

    assert!(store.settings().get(&keys::KEEP_SCREEN_ON).unwrap());
}

#[test]
fn lyric_offsets_are_separate_per_source_and_zero_removes_them() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap().store;
    let settings = store.settings();
    settings.set_lyric_offset_ms("tx", "same", -750).unwrap();
    settings.set_lyric_offset_ms("kw", "same", 250).unwrap();
    assert_eq!(settings.lyric_offset_ms("tx", "same").unwrap(), -750);
    assert_eq!(settings.lyric_offset_ms("kw", "same").unwrap(), 250);

    settings.set_lyric_offset_ms("tx", "same", 0).unwrap();
    assert_eq!(settings.lyric_offset_count().unwrap(), 1);
    settings.clear_lyric_offsets().unwrap();
    assert_eq!(settings.lyric_offset_count().unwrap(), 0);
}

#[test]
fn signing_out_keeps_the_server_address() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap().store;
    let account = Account {
        server_url: "https://music.example/".to_owned(),
        username: "u".to_owned(),
        password: "p".to_owned(),
        token: "t".to_owned(),
    };
    store.credentials().save_account(&account).unwrap();
    store.credentials().set_backend_mode(BackendMode::LxServer).unwrap();

    store.credentials().sign_out().unwrap();

    let expected = Account { server_url: account.server_url.clone(), ..Account::default() };
    assert_eq!(store.credentials().account().unwrap(), expected);
    assert_eq!(store.credentials().backend_mode().unwrap(), Some(BackendMode::LxServer));
    assert!(!format!("{account:?}").contains("music"));
}

fn source(script: &str) -> SourceScript {
    let sha256 = Sha256::digest(script).iter().map(|byte| format!("{byte:02x}")).collect();
    SourceScript { name: script.to_owned(), sha256, script: script.to_owned(), ..SourceScript::default() }
}

#[test]
fn activating_a_source_keeps_the_one_before_it() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap().store;
    let credentials = store.credentials();
    assert_eq!(credentials.restore_previous_source().unwrap(), None);

    credentials.activate_source(&source("A")).unwrap();
    credentials.activate_source(&source("B")).unwrap();
    credentials.activate_source(&source("B")).unwrap();
    assert_eq!(credentials.previous_source().unwrap().unwrap().name, "A");

    assert_eq!(credentials.restore_previous_source().unwrap().unwrap().name, "A");
    assert_eq!(credentials.active_source().unwrap().unwrap().name, "A");
    assert_eq!(credentials.previous_source().unwrap().unwrap().name, "B");
}

#[test]
fn a_damaged_previous_source_is_not_restored() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap().store;
    store.credentials().activate_source(&source("A")).unwrap();
    store.credentials().activate_source(&source("B")).unwrap();
    Connection::open(dir.path().join("no_backup/muggles-v3-private.db"))
        .unwrap()
        .execute("UPDATE source_script SET script = 'x' WHERE slot = 'previous'", [])
        .unwrap();

    assert_eq!(store.credentials().restore_previous_source().unwrap(), None);
    assert_eq!(store.credentials().active_source().unwrap().unwrap().name, "B");
}

#[test]
fn removing_sources_also_clears_the_mode() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap().store;
    store.credentials().activate_source(&source("A")).unwrap();
    store.credentials().set_backend_mode(BackendMode::DirectSource).unwrap();

    store.credentials().remove_sources().unwrap();

    assert_eq!(store.credentials().active_source().unwrap(), None);
    assert_eq!(store.credentials().backend_mode().unwrap(), None);
}

#[test]
fn playback_resumes_where_it_stopped() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap().store;
    assert_eq!(store.session().load().unwrap(), None);
    store.session().save_queue(&["a", "b", "c"].map(song)).unwrap();
    store.session().save_queue(&["d", "e"].map(song)).unwrap();
    store.session().save_progress(1, 61_500, "shuffle").unwrap();
    drop(store);

    let saved = Store::open(dir.path()).unwrap().store.session().load().unwrap().unwrap();
    let expected =
        SavedSession { songs: vec![song("d"), song("e")], current: 1, position_ms: 61_500, mode: "shuffle".to_owned() };
    assert_eq!(saved, expected);
}

#[test]
fn saved_position_outside_the_queue_is_corrected() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap().store;
    store.session().save_progress(9, 0, "").unwrap();
    assert_eq!(store.session().load().unwrap(), None);
    store.session().save_queue(&["a", "b"].map(song)).unwrap();
    assert_eq!(store.session().load().unwrap().unwrap().current, 1);
}
