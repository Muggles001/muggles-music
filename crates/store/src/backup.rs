use std::{
    fs,
    io::Write,
    path::PathBuf,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use model::UserLists;

use crate::StoreError;

const KEEP: usize = 3;
const INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

/// 歌单的定期备份。文件名为 `library-<序号>-<秒>.json`：
/// 电视的时间可能不准，因此用序号判断新旧。
pub(crate) struct Backups {
    dir: PathBuf,
}

pub(crate) struct Backup {
    pub lists: UserLists,
    pub saved_at: SystemTime,
}

struct Entry {
    number: u64,
    saved_at: SystemTime,
    path: PathBuf,
}

impl Backups {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// 距上次备份满一天才保存。时间倒退也视为到期。
    pub fn save_if_due(&self, lists: &UserLists, now: SystemTime) -> Result<(), StoreError> {
        let entries = self.entries();
        let latest = entries.first();
        if latest.is_some_and(|entry| now.duration_since(entry.saved_at).is_ok_and(|age| age < INTERVAL)) {
            return Ok(());
        }
        fs::create_dir_all(&self.dir)?;
        let number = latest.map_or(1, |entry| entry.number + 1);
        let seconds = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        let pending = self.dir.join("pending");
        let mut file = fs::File::create(&pending)?;
        file.write_all(&serde_json::to_vec(lists)?)?;
        file.sync_all()?;
        fs::rename(&pending, self.dir.join(format!("library-{number}-{seconds}.json")))?;
        for old in entries.iter().skip(KEEP - 1) {
            fs::remove_file(&old.path)?;
        }
        Ok(())
    }

    /// 最近一份能读出来的备份。
    pub fn latest(&self) -> Option<Backup> {
        self.entries().into_iter().find_map(|entry| {
            let lists = serde_json::from_slice(&fs::read(&entry.path).ok()?).ok()?;
            Some(Backup { lists, saved_at: entry.saved_at })
        })
    }

    /// 从新到旧。
    fn entries(&self) -> Vec<Entry> {
        let Ok(files) = fs::read_dir(&self.dir) else { return Vec::new() };
        let mut entries: Vec<Entry> = files
            .filter_map(|file| {
                let path = file.ok()?.path();
                let name = path.file_name()?.to_str()?;
                let (number, seconds) = name.strip_prefix("library-")?.strip_suffix(".json")?.split_once('-')?;
                let saved_at = UNIX_EPOCH.checked_add(Duration::from_secs(seconds.parse().ok()?))?;
                Some(Entry { number: number.parse().ok()?, saved_at, path })
            })
            .collect();
        entries.sort_by_key(|entry| std::cmp::Reverse(entry.number));
        entries
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = 24 * 60 * 60;

    fn at(seconds: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(seconds)
    }

    fn lists(id: &str) -> UserLists {
        serde_json::from_str(&format!(r#"{{"loveList":[{{"id":"{id}"}}]}}"#)).unwrap()
    }

    fn latest_id(backups: &Backups) -> String {
        backups.latest().unwrap().lists.love_list[0].songmid().unwrap().into_owned()
    }

    #[test]
    fn saves_at_most_once_a_day_and_keeps_three() {
        let dir = tempfile::tempdir().unwrap();
        let backups = Backups::new(dir.path().join("b"));
        for (id, time) in [("a", 0), ("skipped", DAY - 1), ("b", DAY), ("c", 2 * DAY), ("d", 3 * DAY)] {
            backups.save_if_due(&lists(id), at(time)).unwrap();
        }
        assert_eq!(latest_id(&backups), "d");
        assert_eq!(backups.entries().iter().map(|entry| entry.number).collect::<Vec<_>>(), [4, 3, 2]);
    }

    #[test]
    fn newest_backup_survives_a_clock_that_went_backwards() {
        let dir = tempfile::tempdir().unwrap();
        let backups = Backups::new(dir.path().to_owned());
        backups.save_if_due(&lists("before"), at(100 * DAY)).unwrap();
        backups.save_if_due(&lists("after"), at(DAY)).unwrap();
        assert_eq!(latest_id(&backups), "after");
    }

    #[test]
    fn skips_a_damaged_backup() {
        let dir = tempfile::tempdir().unwrap();
        let backups = Backups::new(dir.path().to_owned());
        backups.save_if_due(&lists("good"), at(0)).unwrap();
        fs::write(dir.path().join("library-2-90000.json"), "{").unwrap();
        assert_eq!(latest_id(&backups), "good");
    }
}
