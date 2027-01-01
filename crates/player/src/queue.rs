use std::{collections::HashSet, sync::Arc};

use model::Song;

/// 播放模式。循环键按列表循环、随机、单曲循环的顺序切换。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum PlayMode {
    #[default]
    RepeatAll,
    Shuffle,
    RepeatOne,
}

impl PlayMode {
    pub fn following(self) -> Self {
        match self {
            Self::RepeatAll => Self::Shuffle,
            Self::Shuffle => Self::RepeatOne,
            Self::RepeatOne => Self::RepeatAll,
        }
    }

    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::RepeatAll => "repeat_all",
            Self::Shuffle => "shuffle",
            Self::RepeatOne => "repeat_one",
        }
    }

    pub(crate) fn from_code(code: &str) -> Self {
        [Self::RepeatAll, Self::Shuffle, Self::RepeatOne]
            .into_iter()
            .find(|mode| mode.code() == code)
            .unwrap_or_default()
    }
}

/// 播放队列。歌曲按原顺序保存，随机播放另存一份播放顺序。
#[derive(Default)]
pub(crate) struct Queue {
    songs: Arc<[Song]>,
    current: usize,
    mode: PlayMode,
    /// 随机模式下的播放顺序，以当前歌曲开头；其他模式为空。
    shuffled: Vec<usize>,
    failed: HashSet<usize>,
}

impl Queue {
    /// 没有来源或编号的歌曲无法播放，会被去掉；`start` 是它在 `songs` 中的位置。
    /// 指定的歌曲被去掉时从它后面的第一首开始。
    pub fn replace(&mut self, songs: Vec<Song>, start: usize) {
        let has_text = |text: Option<std::borrow::Cow<'_, str>>| text.is_some_and(|text| !text.trim().is_empty());
        let is_playable = |song: &Song| has_text(song.source()) && has_text(song.songmid());
        let skipped = songs.iter().take(start).filter(|song| !is_playable(song)).count();
        self.songs = songs.into_iter().filter(is_playable).collect();
        self.current = start.saturating_sub(skipped);
        if self.current >= self.songs.len() {
            self.current = 0;
        }
        self.failed.clear();
        self.shuffle();
    }

    pub fn songs(&self) -> &Arc<[Song]> {
        &self.songs
    }

    pub fn current(&self) -> Option<usize> {
        (!self.songs.is_empty()).then_some(self.current)
    }

    pub fn current_song(&self) -> Option<&Song> {
        self.songs.get(self.current)
    }

    pub fn mode(&self) -> PlayMode {
        self.mode
    }

    pub fn set_mode(&mut self, mode: PlayMode) {
        if self.mode != mode {
            self.mode = mode;
            self.shuffle();
        }
    }

    /// 跳到指定歌曲。位置无效时不变并返回 `false`。
    pub fn select(&mut self, index: usize) -> bool {
        let is_valid = index < self.songs.len();
        if is_valid {
            self.current = index;
        }
        is_valid
    }

    /// 用户按下一首时的目标。单曲循环时也会换歌。
    pub fn next(&self) -> Option<usize> {
        self.neighbour(1)
    }

    pub fn previous(&self) -> Option<usize> {
        self.neighbour(self.songs.len().checked_sub(1)?)
    }

    /// 当前歌曲自然播完后的目标。
    pub fn after_finish(&self) -> Option<usize> {
        if self.mode == PlayMode::RepeatOne { self.current() } else { self.next() }
    }

    /// 记录当前歌曲无法播放，返回列表中下一首还没失败过的歌曲；全部失败时返回 `None`。
    pub fn after_failure(&mut self) -> Option<usize> {
        let count = self.songs.len();
        self.failed.insert(self.current);
        (1..count).map(|offset| (self.current + offset) % count).find(|index| !self.failed.contains(index))
    }

    /// 有歌曲成功播放后，以前的失败不再计入。
    pub fn clear_failures(&mut self) {
        self.failed.clear();
    }

    fn neighbour(&self, offset: usize) -> Option<usize> {
        let count = self.songs.len();
        if count == 0 {
            return None;
        }
        if self.shuffled.is_empty() {
            return Some((self.current + offset) % count);
        }
        let place = self.shuffled.iter().position(|index| *index == self.current)?;
        self.shuffled.get((place + offset) % count).copied()
    }

    fn shuffle(&mut self) {
        self.shuffled.clear();
        if self.mode != PlayMode::Shuffle || self.songs.is_empty() {
            return;
        }
        self.shuffled.extend(0..self.songs.len());
        self.shuffled.swap(0, self.current);
        let mut random = Random::new();
        for last in (2..self.shuffled.len()).rev() {
            self.shuffled.swap(last, 1 + random.below(last));
        }
    }
}

/// SplitMix64。只用来打乱顺序，不用于安全用途。
struct Random(u64);

impl Random {
    fn new() -> Self {
        // 取不到随机数时退回固定顺序，仍能播放
        Self(getrandom::u64().unwrap_or_default())
    }

    fn below(&mut self, limit: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((value ^ (value >> 31)) % limit.max(1) as u64) as usize
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    fn song(source: &str, id: &str) -> Song {
        serde_json::from_value(serde_json::json!({ "source": source, "songmid": id })).unwrap()
    }

    fn queue(count: usize, start: usize, mode: PlayMode) -> Queue {
        let mut queue = Queue::default();
        queue.set_mode(mode);
        queue.replace((0..count).map(|id| song("wy", &format!("s{id}"))).collect(), start);
        queue
    }

    fn walk(queue: &mut Queue, steps: usize, pick: impl Fn(&Queue) -> Option<usize>) -> Vec<usize> {
        (0..steps)
            .map(|_| {
                let next = pick(queue).unwrap();
                assert!(queue.select(next));
                next
            })
            .collect()
    }

    #[test]
    fn unplayable_songs_are_dropped_and_the_start_follows_the_chosen_song() {
        let songs = vec![song("", "x"), song("wy", "a"), song("wy", "  "), song("wy", "b"), song("kw", "c")];
        let mut queue = Queue::default();
        queue.replace(songs.clone(), 3);
        assert_eq!(queue.current_song().unwrap().songmid().unwrap(), "b");
        queue.replace(songs.clone(), 2);
        assert_eq!(queue.current_song().unwrap().songmid().unwrap(), "b");
        queue.replace(songs, 99);
        assert_eq!(queue.current(), Some(0));
        queue.replace(vec![song("", "")], 0);
        assert_eq!((queue.current(), queue.next(), queue.previous(), queue.after_finish()), (None, None, None, None));
    }

    #[test]
    fn repeating_the_list_wraps_in_both_directions() {
        let mut queue = queue(3, 1, PlayMode::RepeatAll);
        assert_eq!(walk(&mut queue, 3, Queue::after_finish), [2, 0, 1]);
        assert_eq!(walk(&mut queue, 3, Queue::previous), [0, 2, 1]);
    }

    #[test]
    fn repeating_one_song_still_lets_the_user_skip() {
        let queue = queue(3, 2, PlayMode::RepeatOne);
        assert_eq!(queue.after_finish(), Some(2));
        assert_eq!(queue.next(), Some(0));
        assert_eq!(queue.previous(), Some(1));
    }

    #[test]
    fn shuffle_plays_every_song_once_and_previous_retraces() {
        let mut queue = queue(20, 7, PlayMode::Shuffle);
        let forward = walk(&mut queue, 20, Queue::after_finish);
        assert_eq!(forward.iter().copied().collect::<BTreeSet<_>>().len(), 20);
        assert_eq!(forward.last(), Some(&7));
        assert_ne!(forward, (8..20).chain(0..8).collect::<Vec<_>>());
        let back = walk(&mut queue, 19, Queue::previous);
        assert_eq!(back, forward[..19].iter().rev().copied().collect::<Vec<_>>());
    }

    #[test]
    fn leaving_shuffle_continues_in_list_order() {
        let mut queue = queue(10, 4, PlayMode::Shuffle);
        queue.set_mode(PlayMode::RepeatAll);
        assert_eq!(queue.next(), Some(5));
    }

    #[test]
    fn failures_move_on_until_every_song_was_tried() {
        let mut queue = queue(3, 0, PlayMode::RepeatAll);
        assert_eq!(queue.after_failure(), Some(1));
        queue.select(1);
        assert_eq!(queue.after_failure(), Some(2));
        queue.select(2);
        assert_eq!(queue.after_failure(), None);
    }

    #[test]
    fn successful_playback_forgets_earlier_failures() {
        let mut queue = queue(2, 0, PlayMode::RepeatAll);
        queue.after_failure();
        queue.clear_failures();
        queue.select(1);
        assert_eq!(queue.after_failure(), Some(0));
        assert_eq!(self::queue(1, 0, PlayMode::RepeatAll).after_failure(), None);
    }

    #[test]
    fn modes_cycle_and_survive_saving() {
        let mut mode = PlayMode::default();
        for expected in [PlayMode::Shuffle, PlayMode::RepeatOne, PlayMode::RepeatAll] {
            mode = mode.following();
            assert_eq!(mode, expected);
            assert_eq!(PlayMode::from_code(mode.code()), mode);
        }
        assert_eq!(PlayMode::from_code("unknown"), PlayMode::RepeatAll);
    }
}
