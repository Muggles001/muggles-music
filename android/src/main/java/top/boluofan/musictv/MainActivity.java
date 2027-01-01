package top.boluofan.musictv;

import android.app.NativeActivity;
import android.os.Bundle;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowManager.LayoutParams;

public final class MainActivity extends NativeActivity {
    @Override
    protected void onCreate(Bundle state) {
        // 父类会启动 Rust 主线程，在那之前必须准备好
        NativeBridge.initialize(getApplicationContext());
        super.onCreate(state);
        // 父类会覆盖清单里的键盘设置，只能在这之后设
        getWindow().setSoftInputMode(LayoutParams.SOFT_INPUT_STATE_ALWAYS_HIDDEN | LayoutParams.SOFT_INPUT_ADJUST_NOTHING);
        // 界面库的隐藏输入框会抢走焦点，输入法随即接管返回键；让画面先占住焦点
        View content = ((ViewGroup) findViewById(android.R.id.content)).getChildAt(0);
        content.setFocusable(true);
        content.setFocusableInTouchMode(true);
        content.requestFocus();
    }
}
