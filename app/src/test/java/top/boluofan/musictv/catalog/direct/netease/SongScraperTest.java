package top.boluofan.musictv.catalog.direct.netease;

import static org.junit.Assert.assertEquals;

import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import org.junit.Test;

public class SongScraperTest {
    @Test
    public void artistComesFromCloudSearchFields() {
        assertEquals("甲", SongScraper.getArtistFromJson(
                json("{\"ar\":[{\"name\":\"甲\"},{\"name\":\"乙\"}],\"al\":{\"name\":\"专辑\"}}")));
        assertEquals("", SongScraper.getArtistFromJson(json("{\"ar\":[]}")));
    }

    private static JsonObject json(String value) {
        return new JsonParser().parse(value).getAsJsonObject();
    }
}
