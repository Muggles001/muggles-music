package top.boluofan.musictv;

/** 当前播放的内容，与 Rust 的 NowPlaying 对应。 */
final class PlaybackInfo {
    final String title;
    final String artist;
    /** 未知时为 -1。 */
    final long durationMs;
    final long positionMs;
    final boolean isPlaying;
    final boolean isBuffering;

    PlaybackInfo(
            String title, String artist, long durationMs, long positionMs, boolean isPlaying, boolean isBuffering) {
        this.title = title;
        this.artist = artist;
        this.durationMs = durationMs;
        this.positionMs = positionMs;
        this.isPlaying = isPlaying;
        this.isBuffering = isBuffering;
    }
}
