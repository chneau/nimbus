package dev.nimbus.nimbus;

import android.Manifest;
import android.app.NativeActivity;
import android.app.PictureInPictureParams;
import android.content.pm.PackageManager;
import android.content.res.Configuration;
import android.os.Build;
import android.os.Bundle;
import android.util.Rational;

public class MainActivity extends NativeActivity {
    private static volatile boolean pipEnabled;
    private static volatile boolean inPip;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        inPip = false;
        super.onCreate(savedInstanceState);
    }

    public void setPipEnabled(boolean enabled) {
        pipEnabled = enabled;
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            try {
                setPictureInPictureParams(buildPipParams());
            } catch (RuntimeException ignored) {
            }
        }
    }

    public void enterPip() {
        runOnUiThread(this::enterPipNow);
    }

    public boolean isPipActive() {
        return inPip || isInPictureInPictureMode();
    }

    public boolean hasMicPermission() {
        return checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED;
    }

    public void requestMicPermission() {
        runOnUiThread(() -> {
            if (!hasMicPermission()) {
                requestPermissions(new String[] { Manifest.permission.RECORD_AUDIO }, 7001);
            }
        });
    }

    private PictureInPictureParams buildPipParams() {
        PictureInPictureParams.Builder builder = new PictureInPictureParams.Builder()
                .setAspectRatio(new Rational(16, 9));
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            builder.setAutoEnterEnabled(pipEnabled);
        }
        return builder.build();
    }

    private void enterPipNow() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O || isInPictureInPictureMode()) {
            return;
        }
        try {
            inPip = true;
            if (!enterPictureInPictureMode(buildPipParams())) {
                inPip = false;
            }
        } catch (IllegalStateException | IllegalArgumentException ignored) {
            inPip = false;
        }
    }

    @Override
    protected void onUserLeaveHint() {
        if (pipEnabled && Build.VERSION.SDK_INT < Build.VERSION_CODES.S) {
            enterPipNow();
        }
        super.onUserLeaveHint();
    }

    @Override
    public void onPictureInPictureModeChanged(boolean isInPictureInPictureMode, Configuration config) {
        inPip = isInPictureInPictureMode;
        super.onPictureInPictureModeChanged(isInPictureInPictureMode, config);
    }
}
