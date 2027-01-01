package top.boluofan.musictv;

import android.app.Service;
import android.content.Intent;
import android.os.Binder;
import android.os.IBinder;
import android.os.Parcel;
import android.os.ParcelFileDescriptor;

/** 在独立进程中运行音源脚本。一个进程只运行一次，之后随连接断开而退出。 */
public final class SourceService extends Service {
    static final int RUN = IBinder.FIRST_CALL_TRANSACTION;

    private final Binder binder = new Binder() {
        @Override
        protected boolean onTransact(int code, Parcel data, Parcel reply, int flags) {
            if (code != RUN) {
                return false;
            }
            ParcelFileDescriptor socket = data.readFileDescriptor();
            NativeBridge.runSource(socket.detachFd());
            return true;
        }
    };

    @Override
    public IBinder onBind(Intent intent) {
        return binder;
    }
}
