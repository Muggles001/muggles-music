package top.boluofan.musictv;

import android.app.ActivityManager;
import android.content.Context;
import android.os.ParcelFileDescriptor;
import java.net.InetSocketAddress;
import java.net.Proxy;
import java.net.ProxySelector;
import java.net.URI;
import java.net.URISyntaxException;

/** Java 与 Rust 之间唯一的接触点，与 crates/platform/src/bridge.rs 一一对应。 */
final class NativeBridge {
    private static Context context;
    private static SourceConnection source;

    static {
        System.loadLibrary("muggles");
        attach();
    }

    private NativeBridge() {}

    static void initialize(Context applicationContext) {
        context = applicationContext;
    }

    private static native void attach();

    /** 接管 socket，在当前进程运行音源脚本，结束后退出进程。 */
    static native void runSource(int socket);

    /** 接管 socket，并交给一个新的脚本进程。 */
    private static synchronized boolean startSource(int socket) {
        ParcelFileDescriptor descriptor = ParcelFileDescriptor.adoptFd(socket);
        if (source != null) {
            source.close();
        }
        source = new SourceConnection(context, descriptor);
        return source.open();
    }

    private static String proxyFor(String url) throws URISyntaxException {
        for (Proxy proxy : ProxySelector.getDefault().select(new URI(url))) {
            if (proxy.type() == Proxy.Type.DIRECT) {
                return null;
            }
            if (proxy.type() == Proxy.Type.HTTP && proxy.address() instanceof InetSocketAddress) {
                InetSocketAddress address = (InetSocketAddress) proxy.address();
                return new URI("http", null, address.getHostString(), address.getPort(), null, null, null).toString();
            }
        }
        return null;
    }

    /** 依次为：是否低内存设备、支持的 OpenGL ES 版本、总内存字节数。 */
    private static long[] deviceInfo() {
        ActivityManager manager = context.getSystemService(ActivityManager.class);
        ActivityManager.MemoryInfo memory = new ActivityManager.MemoryInfo();
        manager.getMemoryInfo(memory);
        return new long[] {
            manager.isLowRamDevice() ? 1 : 0, manager.getDeviceConfigurationInfo().reqGlEsVersion, memory.totalMem
        };
    }
}
