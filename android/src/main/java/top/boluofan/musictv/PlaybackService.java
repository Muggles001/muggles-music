package top.boluofan.musictv;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.ServiceInfo;
import android.graphics.drawable.Icon;
import android.media.AudioAttributes;
import android.media.AudioFocusRequest;
import android.media.AudioManager;
import android.media.MediaMetadata;
import android.media.session.MediaSession;
import android.media.session.PlaybackState;
import android.net.wifi.WifiManager;
import android.os.Build;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.PowerManager;
import android.util.Log;

/**
 * 让系统知道正在播放：保持进程存活，提供播放面板和媒体键，并管理音频焦点。
 *
 * <p>只显示 Rust 一侧给出的状态，所有操作都转交给它。除 {@link #show} 和 {@link #hide} 外都在主线程运行。
 */
public final class PlaybackService extends Service {
    private static final String TAG = "muggles";
    private static final String CHANNEL = "playback";
    private static final int NOTIFICATION_ID = 1;
    private static final String EXTRA_EVENT = "event";
    private static final long PAUSED_LIMIT_MS = 10 * 60 * 1000;
    private static final Handler MAIN = new Handler(Looper.getMainLooper());

    private static PlaybackService running;
    /** 为空表示不应显示。 */
    private static PlaybackInfo latest;

    private final AudioManager.OnAudioFocusChangeListener focusListener = this::onFocusChanged;
    private final Runnable stopAfterLongPause = () -> NativeBridge.sendMediaEvent(NativeBridge.STOP);
    private final BroadcastReceiver outputRemoved = new BroadcastReceiver() {
        @Override
        public void onReceive(Context context, Intent intent) {
            NativeBridge.sendMediaEvent(NativeBridge.OUTPUT_REMOVED);
        }
    };

    private AudioManager audioManager;
    private AudioFocusRequest focusRequest;
    private PowerManager.WakeLock wakeLock;
    private WifiManager.WifiLock wifiLock;
    private MediaSession session;
    private boolean isPlaying;
    private boolean hasFocus;
    /** 被短暂打断。期间保留焦点请求，否则收不到恢复通知。 */
    private boolean isInterrupted;

    static void show(Context context, PlaybackInfo info) {
        MAIN.post(() -> {
            latest = info;
            if (running != null) {
                running.update(info);
                return;
            }
            try {
                context.startForegroundService(new Intent(context, PlaybackService.class));
            } catch (IllegalStateException e) {
                // 应用在后台时系统不允许启动，下次状态变化时再试
                Log.w(TAG, "系统暂时不允许显示播放状态", e);
            }
        });
    }

    static void hide() {
        MAIN.post(() -> {
            latest = null;
            if (running != null) {
                running.stopSelf();
            }
        });
    }

    @Override
    public void onCreate() {
        NativeBridge.initialize(getApplicationContext());
        audioManager = getSystemService(AudioManager.class);
        AudioAttributes music = new AudioAttributes.Builder()
                .setUsage(AudioAttributes.USAGE_MEDIA)
                .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC)
                .build();
        focusRequest = new AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
                .setAudioAttributes(music)
                .setOnAudioFocusChangeListener(focusListener, MAIN)
                .build();
        wakeLock = getSystemService(PowerManager.class).newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "muggles:playback");
        wakeLock.setReferenceCounted(false);
        wifiLock = getSystemService(WifiManager.class)
                .createWifiLock(WifiManager.WIFI_MODE_FULL_HIGH_PERF, "muggles:playback");
        wifiLock.setReferenceCounted(false);
        getSystemService(NotificationManager.class)
                .createNotificationChannel(new NotificationChannel(
                        CHANNEL, getString(R.string.playback_channel), NotificationManager.IMPORTANCE_LOW));
        session = new MediaSession(this, TAG);
        session.setCallback(new SessionCallback(), MAIN);
        session.setSessionActivity(openApp());
        running = this;
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        // 启动后必须先进入前台，即使随后就要停止
        PlaybackInfo info = latest != null ? latest : new PlaybackInfo("", "", -1, 0, false, false);
        enterForeground(info);
        if (latest == null) {
            stopSelf();
            return START_NOT_STICKY;
        }
        if (intent != null && intent.hasExtra(EXTRA_EVENT)) {
            NativeBridge.sendMediaEvent(intent.getIntExtra(EXTRA_EVENT, NativeBridge.PAUSE));
        }
        update(info);
        return START_NOT_STICKY;
    }

    @Override
    public void onTaskRemoved(Intent rootIntent) {
        NativeBridge.sendMediaEvent(NativeBridge.TASK_REMOVED);
    }

    @Override
    public void onDestroy() {
        running = null;
        setPlaying(false);
        MAIN.removeCallbacks(stopAfterLongPause);
        releaseFocus();
        session.release();
        // 停止期间又开始播放时，需要重新启动
        if (latest != null) {
            show(getApplicationContext(), latest);
        }
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }

    private void update(PlaybackInfo info) {
        showInSession(info);
        setPlaying(info.isPlaying);
        getSystemService(NotificationManager.class).notify(NOTIFICATION_ID, notification(info));
    }

    private void enterForeground(PlaybackInfo info) {
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                startForeground(
                        NOTIFICATION_ID, notification(info), ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK);
            } else {
                startForeground(NOTIFICATION_ID, notification(info));
            }
        } catch (IllegalStateException e) {
            Log.w(TAG, "系统不允许在后台播放", e);
        }
    }

    private void setPlaying(boolean shouldPlay) {
        if (shouldPlay == isPlaying) {
            return;
        }
        isPlaying = shouldPlay;
        if (shouldPlay) {
            MAIN.removeCallbacks(stopAfterLongPause);
            wakeLock.acquire();
            wifiLock.acquire();
            registerReceiver(outputRemoved, new IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY));
            requestFocus();
        } else {
            MAIN.postDelayed(stopAfterLongPause, PAUSED_LIMIT_MS);
            wakeLock.release();
            wifiLock.release();
            unregisterReceiver(outputRemoved);
            if (!isInterrupted) {
                releaseFocus();
            }
        }
    }

    private void requestFocus() {
        isInterrupted = false;
        if (hasFocus) {
            return;
        }
        hasFocus = audioManager.requestAudioFocus(focusRequest) == AudioManager.AUDIOFOCUS_REQUEST_GRANTED;
        if (!hasFocus) {
            NativeBridge.sendMediaEvent(NativeBridge.FOCUS_LOST);
        }
    }

    private void releaseFocus() {
        isInterrupted = false;
        hasFocus = false;
        audioManager.abandonAudioFocusRequest(focusRequest);
    }

    /** 其他应用只是压低音量时由系统自动处理，不会进入这里。 */
    private void onFocusChanged(int change) {
        switch (change) {
            case AudioManager.AUDIOFOCUS_GAIN:
                hasFocus = true;
                isInterrupted = false;
                NativeBridge.sendMediaEvent(NativeBridge.FOCUS_RETURNED);
                break;
            case AudioManager.AUDIOFOCUS_LOSS_TRANSIENT:
                hasFocus = false;
                isInterrupted = true;
                NativeBridge.sendMediaEvent(NativeBridge.FOCUS_PAUSED);
                break;
            case AudioManager.AUDIOFOCUS_LOSS:
                hasFocus = false;
                isInterrupted = false;
                NativeBridge.sendMediaEvent(NativeBridge.FOCUS_LOST);
                break;
            default:
                break;
        }
    }

    private void showInSession(PlaybackInfo info) {
        session.setMetadata(new MediaMetadata.Builder()
                .putString(MediaMetadata.METADATA_KEY_TITLE, info.title)
                .putString(MediaMetadata.METADATA_KEY_ARTIST, info.artist)
                .putLong(MediaMetadata.METADATA_KEY_DURATION, info.durationMs)
                .build());
        int state = PlaybackState.STATE_PAUSED;
        if (info.isPlaying) {
            state = info.isBuffering ? PlaybackState.STATE_BUFFERING : PlaybackState.STATE_PLAYING;
        }
        session.setPlaybackState(new PlaybackState.Builder()
                .setActions(PlaybackState.ACTION_PLAY
                        | PlaybackState.ACTION_PAUSE
                        | PlaybackState.ACTION_PLAY_PAUSE
                        | PlaybackState.ACTION_SKIP_TO_NEXT
                        | PlaybackState.ACTION_SKIP_TO_PREVIOUS
                        | PlaybackState.ACTION_SEEK_TO
                        | PlaybackState.ACTION_STOP)
                .setState(state, info.positionMs, state == PlaybackState.STATE_PLAYING ? 1 : 0)
                .build());
        session.setActive(true);
    }

    private Notification notification(PlaybackInfo info) {
        Notification.Action toggle = info.isPlaying
                ? action(android.R.drawable.ic_media_pause, R.string.playback_pause, NativeBridge.PAUSE)
                : action(android.R.drawable.ic_media_play, R.string.playback_play, NativeBridge.PLAY);
        return new Notification.Builder(this, CHANNEL)
                .setSmallIcon(android.R.drawable.ic_media_play)
                .setContentTitle(info.title)
                .setContentText(info.artist)
                .setContentIntent(openApp())
                .setOngoing(info.isPlaying)
                .setShowWhen(false)
                .setVisibility(Notification.VISIBILITY_PUBLIC)
                .addAction(action(
                        android.R.drawable.ic_media_previous, R.string.playback_previous, NativeBridge.PREVIOUS))
                .addAction(toggle)
                .addAction(action(android.R.drawable.ic_media_next, R.string.playback_next, NativeBridge.NEXT))
                .setStyle(new Notification.MediaStyle()
                        .setMediaSession(session.getSessionToken())
                        .setShowActionsInCompactView(0, 1, 2))
                .build();
    }

    private Notification.Action action(int icon, int label, int event) {
        Intent intent = new Intent(this, PlaybackService.class).putExtra(EXTRA_EVENT, event);
        PendingIntent send = PendingIntent.getForegroundService(this, event, intent, PendingIntent.FLAG_IMMUTABLE);
        return new Notification.Action.Builder(Icon.createWithResource(this, icon), getString(label), send).build();
    }

    private PendingIntent openApp() {
        return PendingIntent.getActivity(
                this, 0, new Intent(this, MainActivity.class), PendingIntent.FLAG_IMMUTABLE);
    }

    /** 媒体键也会转换成这些操作。 */
    private static final class SessionCallback extends MediaSession.Callback {
        @Override
        public void onPlay() {
            NativeBridge.sendMediaEvent(NativeBridge.PLAY);
        }

        @Override
        public void onPause() {
            NativeBridge.sendMediaEvent(NativeBridge.PAUSE);
        }

        @Override
        public void onSkipToNext() {
            NativeBridge.sendMediaEvent(NativeBridge.NEXT);
        }

        @Override
        public void onSkipToPrevious() {
            NativeBridge.sendMediaEvent(NativeBridge.PREVIOUS);
        }

        @Override
        public void onStop() {
            NativeBridge.sendMediaEvent(NativeBridge.STOP);
        }

        @Override
        public void onSeekTo(long positionMs) {
            NativeBridge.onMediaEvent(NativeBridge.SEEK, positionMs);
        }
    }
}
