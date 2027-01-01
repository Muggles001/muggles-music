//! 用虚构内容造出 v2.0.3 在电视上留下的文件。
use std::{collections::BTreeMap, fs, path::Path};

use rusqlite::Connection;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

pub struct LegacyApp {
    pub dir: TempDir,
}

impl LegacyApp {
    pub fn new() -> Self {
        let dir = TempDir::new().unwrap();
        for sub in ["databases", "shared_prefs", "files/sources", "cache"] {
            fs::create_dir_all(dir.path().join(sub)).unwrap();
        }
        Self { dir }
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    pub fn library(&self, json: &str) {
        let db = Connection::open(self.path().join("databases/muggles-v2.db")).unwrap();
        create_table(&db);
        put(&db, json);
    }

    /// 旧版被系统结束时，最后一次修改往往只在 WAL 文件里，主文件仍是旧内容。
    pub fn library_with_pending_wal(&self, checkpointed: &str, latest: &str) {
        let building = TempDir::new().unwrap();
        let path = building.path().join("muggles-v2.db");
        let db = Connection::open(&path).unwrap();
        db.pragma_update(None, "journal_mode", "WAL").unwrap();
        create_table(&db);
        put(&db, checkpointed);
        db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(())).unwrap();
        db.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
        put(&db, latest);
        for suffix in ["", "-wal", "-shm"] {
            let name = format!("muggles-v2.db{suffix}");
            fs::copy(building.path().join(&name), self.path().join("databases").join(&name)).unwrap();
        }
    }

    pub fn prefs(&self, name: &str, entries: &str) {
        let xml = format!("<?xml version='1.0' encoding='utf-8' standalone='yes' ?>\n<map>\n{entries}\n</map>\n");
        fs::write(self.path().join(format!("shared_prefs/{name}")), xml).unwrap();
    }

    /// 写入一份音源脚本，返回旧版存进设置的描述。
    pub fn source_script(&self, name: &str, script: &str) -> String {
        let sha256: String = Sha256::digest(script).iter().map(|byte| format!("{byte:02x}")).collect();
        let path = self.path().join(format!("files/sources/{sha256}.js"));
        fs::write(&path, script).unwrap();
        json!({
            "id": name, "name": name, "description": "", "version": "1.0", "author": "", "homepage": "",
            "sha256": sha256, "importUrl": "https://example.test/a.js", "scriptPath": path,
            "capabilitiesJson": "{\"kw\":{\"qualitys\":[\"320k\"]}}"
        })
        .to_string()
    }

    /// 全部旧文件的内容，用来确认迁移没有改动它们。
    pub fn snapshot(&self) -> BTreeMap<String, Vec<u8>> {
        let mut files = BTreeMap::new();
        for sub in ["databases", "shared_prefs", "files/sources"] {
            for entry in fs::read_dir(self.path().join(sub)).unwrap() {
                let entry = entry.unwrap();
                let name = entry.file_name().into_string().unwrap();
                if !name.starts_with("muggles-v3") {
                    files.insert(format!("{sub}/{name}"), fs::read(entry.path()).unwrap());
                }
            }
        }
        files
    }
}

fn create_table(db: &Connection) {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS `local_library` (`id` INTEGER NOT NULL, `json` TEXT, `updatedAt` INTEGER NOT NULL, PRIMARY KEY(`id`));",
    )
    .unwrap();
}

fn put(db: &Connection, json: &str) {
    db.execute("INSERT OR REPLACE INTO local_library VALUES (1, ?1, 0)", [json]).unwrap();
}

pub fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('"', "&quot;")
}

pub fn sample_library() -> Value {
    json!({
        "defaultList": [
            {"id": "kw_1", "songName": "第一首", "artist": "甲", "source": "kw", "songmid": "1", "picUrl": "a.jpg"},
            {"id": "tx_2", "name": "第二首", "singer": "乙", "source": "tx", "meta": {"songId": "2", "strange": [1, {"x": null}]}}
        ],
        "loveList": [{"id": "l3", "name": "丙"}, {"id": "l1", "name": "甲"}, {"id": "l2", "name": "乙"}],
        "userList": [
            {"id": "u2", "name": "歌单二", "locationUpdateTime": 1735660800000_i64, "list": [{"id": "b"}, {"id": "a"}]},
            {"id": "u1", "name": "歌单一", "list": []}
        ],
        "tempList": [{"id": "t", "name": "临时"}],
        "someFutureField": {"kept": true}
    })
}
