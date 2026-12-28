package {{APP_PACKAGE}};

import android.view.ContextMenu;
import android.view.GestureDetector;
import android.view.InputDevice;
import android.view.MenuItem;
import android.view.MotionEvent;
import android.view.View;
import android.util.Log;
import android.view.inputmethod.EditorInfo;

import com.google.androidgamesdk.GameActivity;
import com.google.androidgamesdk.OrbitalTextInput;
import com.google.androidgamesdk.OrbitalFirstFrame;
import com.google.androidgamesdk.OrbitalMotion;
import com.google.androidgamesdk.OrbitalScreen;
import com.google.androidgamesdk.OrbitalSignIn;
import com.google.androidgamesdk.gametextinput.InputConnection;

public final class MainActivity extends GameActivity {
    private GestureDetector textMenuGesture;

    static {
        System.loadLibrary("orbital_android_native_gpu");
    }

    @Override
    protected void onCreate(android.os.Bundle savedInstanceState) {
        environmentFromLaunch();
        super.onCreate(savedInstanceState);
        OrbitalFirstFrame.install(this);
        OrbitalMotion.install(this);
        OrbitalSignIn.install(this);
    }

    /** The string extras a debuggable build is launched with are its environment, as a terminal gives a desktop program. */
    private void environmentFromLaunch() {
        boolean debuggable = (getApplicationInfo().flags & android.content.pm.ApplicationInfo.FLAG_DEBUGGABLE) != 0;
        android.os.Bundle extras = getIntent().getExtras();
        if (!debuggable || extras == null) return;
        for (String name : extras.keySet()) {
            String value = extras.getString(name);
            if (value == null || !name.startsWith("ORBITAL_")) continue;
            try {
                android.system.Os.setenv(name, value, true);
            } catch (android.system.ErrnoException e) {
                Log.e("almadar", name + " not set", e);
            }
        }
    }

    @Override
    protected void onCreateSurfaceView() {
        super.onCreateSurfaceView();
        OrbitalTextInput.install(this, mSurfaceView);
        OrbitalScreen.install(this, mSurfaceView);
        registerForContextMenu(mSurfaceView);
        mSurfaceView.setLongClickable(false);
        textMenuGesture = new GestureDetector(this, new GestureDetector.SimpleOnGestureListener() {
            @Override
            public void onLongPress(MotionEvent event) {
                if (OrbitalTextInput.nativeIsEditableAt(event.getX(), event.getY())) {
                    openContextMenu(mSurfaceView);
                }
            }
        });
    }

    @Override
    protected void onDestroy() {
        OrbitalMotion.clear(this);
        super.onDestroy();
    }

    @Override
    protected void onResume() {
        super.onResume();
        OrbitalMotion.refresh(this);
    }

    @Override
    public void onWindowFocusChanged(boolean focused) {
        super.onWindowFocusChanged(focused);
        if (focused) OrbitalScreen.showBars();
    }

    @Override
    public boolean onTouchEvent(MotionEvent event) {
        OrbitalScreen.intoPage(event);
        // GameActivity's native filter (android-activity 0.6.0) takes only an exact touchscreen source; a stylus or
        // mouse press is a pointer too, as on the web.
        if (event.isFromSource(InputDevice.SOURCE_CLASS_POINTER)) event.setSource(InputDevice.SOURCE_TOUCHSCREEN);
        if (textMenuGesture != null) textMenuGesture.onTouchEvent(event);
        return super.onTouchEvent(event);
    }

    @Override
    public void onCreateContextMenu(ContextMenu menu, View view, ContextMenu.ContextMenuInfo info) {
        super.onCreateContextMenu(menu, view, info);
        InputConnection input = mSurfaceView.onCreateInputConnection(new EditorInfo());
        CharSequence selected = input == null ? null : input.getSelectedText(0);
        boolean hasSelection = selected != null && selected.length() > 0;
        Log.i("OrbitalTextInput", "Menu selection length=" + (selected == null ? -1 : selected.length()));
        menu.add(0, android.R.id.copy, 0, "Copy").setEnabled(hasSelection);
        menu.add(0, android.R.id.cut, 1, "Cut").setEnabled(hasSelection);
        menu.add(0, android.R.id.paste, 2, "Paste");
        menu.add(0, android.R.id.selectAll, 3, "Select all");
    }

    @Override
    public boolean onContextItemSelected(MenuItem item) {
        InputConnection input = mSurfaceView.onCreateInputConnection(new EditorInfo());
        if (input == null) return super.onContextItemSelected(item);
        int id = item.getItemId();
        if (id == android.R.id.copy || id == android.R.id.cut || id == android.R.id.paste || id == android.R.id.selectAll) {
            boolean handled = input.performContextMenuAction(id);
            if (handled && id == android.R.id.selectAll) {
                mSurfaceView.post(() -> openContextMenu(mSurfaceView));
            }
            return handled;
        }
        return super.onContextItemSelected(item);
    }
}
