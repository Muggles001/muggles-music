package top.boluofan.musictv.catalog.direct;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertThrows;
import static org.junit.Assert.assertTrue;

import com.google.gson.JsonElement;
import java.io.IOException;
import java.util.Collections;
import java.util.List;
import org.junit.Test;
import top.boluofan.musictv.catalog.direct.kg.KgCatalog;
import top.boluofan.musictv.catalog.direct.kw.KwCatalog;
import top.boluofan.musictv.catalog.direct.mg.MgCatalog;
import top.boluofan.musictv.catalog.direct.tx.TxCatalog;
import top.boluofan.musictv.catalog.model.LyricInfo;
import top.boluofan.musictv.catalog.model.MusicInfo;
import top.boluofan.musictv.catalog.model.Playlist;

public class DirectPlatformEndpointsTest {
    @Test
    public void kugouSearchMapsHashesAndCover() throws IOException {
        RecordingTransport http = new RecordingTransport("{\"data\":{\"info\":[{"
                + "\"audio_id\":15,\"hash\":\"H1\",\"filesize\":1048576,"
                + "\"320hash\":\"H2\",\"320filesize\":2097152,"
                + "\"sqhash\":\"H3\",\"sqfilesize\":0,\"duration\":225,"
                + "\"trans_param\":{\"union_cover\":\"http://img.example/{size}/a.jpg\"}}]}}");

        List<MusicInfo> songs = new KgCatalog(http.transport).search("测试 a&b", 2, 30);

        assertEquals("http://mobilecdn.kugou.com/api/v3/search/song", http.address(0));
        assertEquals("测试 a&b", http.query(0, "keyword"));
        assertEquals("2", http.query(0, "page"));
        assertEquals("30", http.query(0, "pagesize"));
        assertEquals(1, songs.size());
        MusicInfo song = songs.get(0);
        assertEquals("15", song.getSongmid());
        assertEquals("H1", song.getHash());
        assertEquals("03:45", song.getInterval());
        assertEquals("http://img.example/400/a.jpg", song.getPicUrl());
        assertEquals(2, song.getTypes().size());
        assertEquals("H2", song.get_types().get("320k").getHash());
    }

    @Test
    public void miguSearchReadsTranslatedLyricAddress() throws IOException {
        RecordingTransport http = new RecordingTransport("[{\"songId\":\"1\","
                + "\"img3\":\"/a.webp\",\"duration\":225,\"lrcUrl\":\"http://lyric.example/1\","
                + "\"ext\":{\"trcUrl\":\"http://lyric.example/2\"},"
                + "\"audioFormats\":[{\"formatType\":\"SQ\",\"asize\":\"1048576\"}]}]");

        MusicInfo song = new MgCatalog(http.transport).search("测试", 1, 8).get(0);

        assertEquals("https://app.c.nf.migu.cn/pc/resource/song/item/search/v1.0",
                http.address(0));
        assertEquals("测试", http.query(0, "text"));
        assertEquals("http://lyric.example/1", song.getLrcUrl());
        assertEquals("http://lyric.example/2", song.getTrcUrl());
        assertEquals("https://d.musicapp.migu.cn/a.webp", song.getPicUrl());
        assertEquals("03:45", song.getInterval());
        assertEquals("1.00 MB", song.get_types().get("flac").getSize());
    }

    @Test
    public void miguSearchFillsRequestedPagesFromFixedSizeBatches() throws IOException {
        RecordingTransport first = new RecordingTransport(miguSongs(1, 20), miguSongs(21, 20));
        assertIds(new MgCatalog(first.transport).search("测试", 1, 30), 1, 30);
        assertEquals("1", first.query(0, "pageNo"));
        assertEquals("2", first.query(1, "pageNo"));

        RecordingTransport second = new RecordingTransport(miguSongs(21, 20), miguSongs(41, 20));
        assertIds(new MgCatalog(second.transport).search("测试", 2, 30), 31, 30);
        assertEquals("2", second.query(0, "pageNo"));
        assertEquals("3", second.query(1, "pageNo"));
    }

    @Test
    public void miguSearchStopsAtTheLastBatch() throws IOException {
        RecordingTransport partial = new RecordingTransport(miguSongs(1, 7));
        assertIds(new MgCatalog(partial.transport).search("测试", 1, 30), 1, 7);

        RecordingTransport empty = new RecordingTransport("[]");
        assertTrue(new MgCatalog(empty.transport).search("测试", 9, 30).isEmpty());
    }

    @Test
    public void miguSearchRejectsUnexpectedReply() {
        RecordingTransport http = new RecordingTransport("{\"code\":\"000000\"}");

        assertThrows(IOException.class,
                () -> new MgCatalog(http.transport).search("测试", 1, 30));
    }

    @Test
    public void miguPlaylistReadsBatchesUntilTheTotal() throws IOException {
        RecordingTransport http = new RecordingTransport(
                miguPlaylistBatch(60, 1, 50), miguPlaylistBatch(60, 51, 10),
                "{\"data\":{\"title\":\"测试歌单\"}}");

        Playlist playlist = new MgCatalog(http.transport).playlistDetail("mg__7", 1);

        assertEquals("1", http.query(0, "pageNo"));
        assertEquals("2", http.query(1, "pageNo"));
        assertEquals("50", http.query(1, "pageSize"));
        assertEquals("7", http.query(1, "playlistId"));
        assertEquals(3, http.requests.size());
        assertEquals("测试歌单", playlist.getName());
        assertEquals(60, playlist.getSongCount());
        assertIds(playlist.getSongs(), 1, 60);
    }

    @Test
    public void miguBoardsLeaveOutTheRetiredOne() {
        for (JsonElement board : new DirectCatalogProvider().boards("mg")) {
            assertFalse("mg__19190036".equals(
                    board.getAsJsonObject().get("id").getAsString()));
        }
    }

    @Test
    public void tencentBoardReadsBatchesUntilTheTotal() throws IOException {
        RecordingTransport http = new RecordingTransport(
                tencentBoardBatch(120, 1, 50), tencentBoardBatch(120, 51, 50),
                tencentBoardBatch(120, 101, 20));

        List<MusicInfo> songs = new TxCatalog(http.transport).boardSongs("26", 1);

        assertIds(songs, 1, 120);
        assertEquals("26", http.query(0, "topid"));
        assertEquals("0", http.query(0, "song_begin"));
        assertEquals("50", http.query(1, "song_begin"));
        assertEquals("100", http.query(2, "song_begin"));
        assertEquals("50", http.query(2, "song_num"));
    }

    @Test
    public void tencentBoardStopsWhenABatchIsEmpty() throws IOException {
        RecordingTransport http = new RecordingTransport(
                tencentBoardBatch(100, 1, 50), "{\"total_song_num\":100,\"songlist\":[]}");

        assertIds(new TxCatalog(http.transport).boardSongs("26", 1), 1, 50);
    }

    @Test
    public void kuwoSearchBuildsCoverFromShortPath() throws IOException {
        RecordingTransport http = new RecordingTransport("{\"abslist\":["
                + "{\"MUSICRID\":\"MUSIC_1\",\"web_albumpic_short\":\"120/a/b.jpg\"},"
                + "{\"MUSICRID\":\"MUSIC_2\",\"web_albumpic_short\":\"120/a/b.jpg\","
                + "\"albumpic\":\"https://img.example/star/albumcover/300/c.jpg\"},"
                + "{\"MUSICRID\":\"MUSIC_3\"}]}");

        List<MusicInfo> songs = new KwCatalog(http.transport).search("测试", 1, 30);

        assertEquals("https://img3.kuwo.cn/star/albumcover/1000/a/b.jpg",
                songs.get(0).getPicUrl());
        assertEquals("https://img.example/star/albumcover/1000/c.jpg",
                songs.get(1).getPicUrl());
        assertEquals("", songs.get(2).getPicUrl());
    }

    @Test
    public void kuwoLyricUsesTheWebEndpoint() throws IOException {
        RecordingTransport http = new RecordingTransport("{\"data\":{\"lrclist\":["
                + "{\"time\":\"0.0\",\"lineLyric\":\"第一行\"},"
                + "{\"time\":\"62.25\",\"lineLyric\":\"第二行\"}]}}");

        LyricInfo lyric = new KwCatalog(http.transport)
                .lyric(Collections.singletonMap("songmid", "15"));

        assertEquals("https://kuwo.cn/openapi/v1/www/lyric/getlyric", http.address(0));
        assertEquals("15", http.query(0, "musicId"));
        assertEquals("1", http.query(0, "httpsStatus"));
        assertEquals("https://kuwo.cn/", http.requests.get(0).header("Referer"));
        assertEquals("[00:00.00]第一行\n[01:02.25]第二行\n", lyric.getLyric());
    }

    private static void assertIds(List<MusicInfo> songs, int first, int count) {
        assertEquals(count, songs.size());
        for (int i = 0; i < count; i++) {
            assertEquals(String.valueOf(first + i), songs.get(i).getSongmid());
        }
    }

    private static String miguSongs(int first, int count) {
        return entries("{\"songId\":\"%d\"}", first, count);
    }

    private static String miguPlaylistBatch(int total, int first, int count) {
        return "{\"data\":{\"totalCount\":" + total + ",\"songList\":"
                + miguSongs(first, count) + "}}";
    }

    private static String tencentBoardBatch(int total, int first, int count) {
        return "{\"total_song_num\":" + total + ",\"songlist\":"
                + entries("{\"data\":{\"songmid\":\"%d\"}}", first, count) + "}";
    }

    private static String entries(String format, int first, int count) {
        StringBuilder result = new StringBuilder("[");
        for (int i = 0; i < count; i++) {
            if (i > 0) result.append(',');
            result.append(String.format(format, first + i));
        }
        return result.append(']').toString();
    }
}
