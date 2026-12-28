package com.google.androidgamesdk;

import android.app.Activity;
import android.content.pm.ActivityInfo;
import android.os.Build;
import android.view.MotionEvent;
import android.view.View;
import android.view.WindowManager;
import androidx.core.graphics.Insets;
import androidx.core.view.ViewCompat;
import androidx.core.view.WindowCompat;
import androidx.core.view.WindowInsetsCompat;
import androidx.core.view.WindowInsetsControllerCompat;

/**
 * The screen the program's canvas declares: which way the phone turns and whether its bars show. The native host calls
 * {@link #apply}; bars that show keep the page clear of them.
 */
public final class OrbitalScreen {
    private static final int BARS = WindowInsetsCompat.Type.systemBars() | WindowInsetsCompat.Type.displayCutout();

    private static Activity activity;
    private static View page;
    private static boolean barsHidden;

    private OrbitalScreen() {}

    public static native void nativeInstall();

    public static void install(Activity host, View surface) {
        activity = host;
        page = (View) surface.getParent();
        ViewCompat.setOnApplyWindowInsetsListener(page, (view, insets) -> {
            Insets clear = barsHidden ? Insets.NONE : insets.getInsets(BARS);
            view.setPadding(clear.left, clear.top, clear.right, clear.bottom);
            return insets;
        });
        nativeInstall();
    }

    public static void apply(String orientation, boolean hidden) {
        Activity host = activity;
        if (host == null) return;
        host.runOnUiThread(() -> {
            barsHidden = hidden;
            host.setRequestedOrientation(requested(orientation));
            showBars();
            ViewCompat.requestApplyInsets(page);
        });
    }

    private static int requested(String orientation) {
        switch (orientation) {
            case "landscape": return ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE;
            case "portrait": return ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT;
            default: return ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED;
        }
    }

    /** Applied again when the window gets the focus back: a dialog or the keyboard brings hidden bars with it. */
    public static void showBars() {
        if (activity == null) return;
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            WindowManager.LayoutParams window = activity.getWindow().getAttributes();
            window.layoutInDisplayCutoutMode = barsHidden
                ? WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
                : WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_DEFAULT;
            activity.getWindow().setAttributes(window);
        }
        WindowInsetsControllerCompat bars = WindowCompat.getInsetsController(activity.getWindow(), activity.getWindow().getDecorView());
        if (barsHidden) {
            bars.setSystemBarsBehavior(WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
            bars.hide(WindowInsetsCompat.Type.systemBars());
        } else {
            bars.show(WindowInsetsCompat.Type.navigationBars());
        }
    }

    /** A touch in the page's own coordinates: the padding that clears the bars moves the page inside the window. */
    public static void intoPage(MotionEvent event) {
        if (page != null) event.offsetLocation(-page.getPaddingLeft(), -page.getPaddingTop());
    }
}
