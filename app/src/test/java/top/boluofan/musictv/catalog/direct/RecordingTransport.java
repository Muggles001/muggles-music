package top.boluofan.musictv.catalog.direct;

import static org.junit.Assert.assertFalse;

import java.util.ArrayDeque;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Deque;
import java.util.List;
import okhttp3.MediaType;
import okhttp3.OkHttpClient;
import okhttp3.Protocol;
import okhttp3.Request;
import okhttp3.Response;
import okhttp3.ResponseBody;

/** 依次返回预设内容并记录请求，不访问网络。 */
final class RecordingTransport {
    final List<Request> requests = new ArrayList<>();
    final DirectHttpTransport transport;

    RecordingTransport(String... replies) {
        Deque<String> pending = new ArrayDeque<>(Arrays.asList(replies));
        transport = new DirectHttpTransport(new OkHttpClient.Builder()
                .addInterceptor(chain -> {
                    requests.add(chain.request());
                    assertFalse("多余的请求：" + chain.request().url(), pending.isEmpty());
                    return new Response.Builder()
                            .request(chain.request())
                            .protocol(Protocol.HTTP_1_1)
                            .code(200)
                            .message("OK")
                            .body(ResponseBody.create(
                                    MediaType.parse("application/json"), pending.remove()))
                            .build();
                })
                .build());
    }

    String query(int request, String name) {
        return requests.get(request).url().queryParameter(name);
    }

    String address(int request) {
        return requests.get(request).url().newBuilder().query(null).build().toString();
    }
}
