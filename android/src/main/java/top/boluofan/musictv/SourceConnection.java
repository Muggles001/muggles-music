package top.boluofan.musictv;

import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.ServiceConnection;
import android.os.IBinder;
import android.os.Parcel;
import android.os.ParcelFileDescriptor;
import android.os.RemoteException;
import java.io.IOException;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

/** 与一个脚本进程的绑定：连接后把套接字交过去，此后只用来保持该进程的优先级。 */
final class SourceConnection implements ServiceConnection {
    private static final long EXIT_TIMEOUT_SECONDS = 1;

    private final Context context;
    private final CountDownLatch exited = new CountDownLatch(1);
    private ParcelFileDescriptor socket;
    private boolean isBound;
    private boolean isRunning;

    SourceConnection(Context context, ParcelFileDescriptor socket) {
        this.context = context;
        this.socket = socket;
    }

    synchronized boolean open() {
        isBound = true;
        if (!context.bindService(new Intent(context, SourceService.class), this, Context.BIND_AUTO_CREATE)) {
            unbind();
        }
        return isBound;
    }

    /** 等进程真正退出后才返回，否则下一次绑定会连到正在退出的进程。 */
    void close() {
        boolean wasRunning;
        synchronized (this) {
            unbind();
            wasRunning = isRunning;
        }
        if (!wasRunning) {
            return;
        }
        try {
            exited.await(EXIT_TIMEOUT_SECONDS, TimeUnit.SECONDS);
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
        }
    }

    @Override
    public synchronized void onServiceConnected(ComponentName name, IBinder service) {
        if (!isBound || socket == null) {
            return;
        }
        Parcel data = Parcel.obtain();
        try {
            service.linkToDeath(exited::countDown, 0);
            data.writeFileDescriptor(socket.getFileDescriptor());
            service.transact(SourceService.RUN, data, null, IBinder.FLAG_ONEWAY);
            isRunning = true;
        } catch (RemoteException e) {
            unbind();
        } finally {
            data.recycle();
            closeSocket();
        }
    }

    /** 不解除绑定的话，系统会自动重启进程；是否重启由 Rust 一侧决定。 */
    @Override
    public synchronized void onServiceDisconnected(ComponentName name) {
        unbind();
    }

    private void unbind() {
        closeSocket();
        if (isBound) {
            isBound = false;
            context.unbindService(this);
        }
    }

    private void closeSocket() {
        if (socket == null) {
            return;
        }
        try {
            socket.close();
        } catch (IOException ignored) {
            // 关闭失败也已不可再用
        }
        socket = null;
    }
}
