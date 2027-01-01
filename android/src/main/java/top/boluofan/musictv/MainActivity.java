package top.boluofan.musictv;

import android.app.NativeActivity;
import android.os.Bundle;

public final class MainActivity extends NativeActivity {
    @Override
    protected void onCreate(Bundle state) {
        // 父类会启动 Rust 主线程，在那之前必须准备好
        NativeBridge.initialize(getApplicationContext());
        super.onCreate(state);
    }
}
