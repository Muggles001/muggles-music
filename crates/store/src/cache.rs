use std::{
    fs::{self, File},
    path::PathBuf,
    time::SystemTime,
};

use sha2::{Digest, Sha256};

use crate::StoreError;

const ARTWORK_LIMIT: u64 = 100 * 1024 * 1024;
/// 超出上限时清到这个比例，不必每存一张都清理。
const KEEP_PERCENT: u64 = 80;

/// 保存下载过的文件，超出上限时先删除最久没用的。内容随时可能被系统清除。
#[derive(Clone)]
pub struct FileCache {
    dir: PathBuf,
    limit: u64,
}

impl FileCache {
    pub(crate) fn artwork(cache_dir: PathBuf) -> Self {
        Self { dir: cache_dir.join("artwork"), limit: ARTWORK_LIMIT }
    }

    /// 没有保存过时为空。
    pub fn get(&self, key: &str) -> Option<Vec<u8>> {
        let path = self.path(key);
        let content = fs::read(&path).ok()?;
        // 修改时间用作最近使用时间，更新失败只影响清理顺序
        let _ = File::options().write(true).open(&path).and_then(|file| file.set_modified(SystemTime::now()));
        Some(content)
    }

    pub fn put(&self, key: &str, content: &[u8]) -> Result<(), StoreError> {
        fs::create_dir_all(&self.dir)?;
        let path = self.path(key);
        // 先写到旁边再改名，中途断电不会留下半个文件
        let partial = path.with_extension("partial");
        fs::write(&partial, content)?;
        fs::rename(&partial, &path)?;
        self.trim()
    }

    pub fn remove(&self, key: &str) {
        let _ = fs::remove_file(self.path(key));
    }

    fn trim(&self) -> Result<(), StoreError> {
        let mut files = Vec::new();
        for entry in fs::read_dir(&self.dir)?.flatten() {
            if let Ok(about) = entry.metadata() {
                files.push((about.modified().unwrap_or(SystemTime::UNIX_EPOCH), about.len(), entry.path()));
            }
        }
        let mut total: u64 = files.iter().map(|(_, size, _)| size).sum();
        if total <= self.limit {
            return Ok(());
        }
        files.sort();
        for (_, size, path) in files {
            if total <= self.limit / 100 * KEEP_PERCENT {
                break;
            }
            if fs::remove_file(path).is_ok() {
                total -= size;
            }
        }
        Ok(())
    }

    /// 地址可能带有个人信息，只用它的摘要作文件名。
    fn path(&self, key: &str) -> PathBuf {
        let name: String = Sha256::digest(key.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect();
        self.dir.join(name)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn cache(limit: u64) -> (tempfile::TempDir, FileCache) {
        let dir = tempfile::tempdir().unwrap();
        let cache = FileCache { limit, ..FileCache::artwork(dir.path().to_owned()) };
        (dir, cache)
    }

    #[test]
    fn saved_files_come_back_until_removed() {
        let (_dir, cache) = cache(1000);
        assert_eq!(cache.get("https://a/1.jpg"), None);
        cache.put("https://a/1.jpg", b"one").unwrap();
        cache.put("https://a/1.jpg", b"two").unwrap();
        assert_eq!(cache.get("https://a/1.jpg").unwrap(), b"two");
        cache.remove("https://a/1.jpg");
        assert_eq!(cache.get("https://a/1.jpg"), None);
    }

    #[test]
    fn the_least_recently_used_files_go_first() {
        let (_dir, cache) = cache(1000);
        for (age, key) in [(3, "a"), (2, "b"), (1, "c")] {
            cache.put(key, &[0; 300]).unwrap();
            let used = SystemTime::now() - Duration::from_secs(age * 60);
            File::options().write(true).open(cache.path(key)).unwrap().set_modified(used).unwrap();
        }
        assert!(cache.get("a").is_some());
        cache.put("d", &[0; 300]).unwrap();
        let kept: Vec<_> = ["a", "b", "c", "d"].into_iter().filter(|key| cache.path(key).exists()).collect();
        assert_eq!(kept, ["a", "d"]);
    }

    #[test]
    fn file_names_do_not_reveal_the_address() {
        let (dir, cache) = cache(1000);
        cache.put("https://private.example/cover?token=secret", b"x").unwrap();
        let name = fs::read_dir(dir.path().join("artwork")).unwrap().next().unwrap().unwrap().file_name();
        assert!(name.to_str().unwrap().bytes().all(|byte| byte.is_ascii_hexdigit()));
    }
}
