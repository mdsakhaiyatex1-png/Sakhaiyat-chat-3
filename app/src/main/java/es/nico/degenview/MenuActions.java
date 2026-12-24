package es.nico.degenview;

import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputConnection;
import android.view.inputmethod.InputConnectionWrapper;

import com.google.androidgamesdk.GameActivity;
import com.google.androidgamesdk.GameActivity.InputEnabledSurfaceView;

/**
 * The surface view GameActivity builds its input connection on, handing the keyboard a
 * wrapper that hears the editing actions of its selection menu.
 *
 * GameTextInput's own connection inherits BaseInputConnection's performContextMenuAction,
 * which does nothing: Gboard's Cut, Copy, Paste and Select all were sent and dropped, so
 * the menu sat there and (for paste suggestions riding the same path) put text in the field
 * without a cut ever happening. The wrapper forwards the action to Rust, which turns it into
 * the event the focused field already understands; everything else passes through untouched.
 */
public final class MenuActions {
    private MenuActions() {}

    /** The view GameActivity keeps as its surface, with the wrapping connection on it. */
    public static GameActivity.InputEnabledSurfaceView surface(GameActivity activity) {
        return activity.new InputEnabledSurfaceView(activity) {
            @Override
            public InputConnection onCreateInputConnection(EditorInfo outAttrs) {
                InputConnection base = super.onCreateInputConnection(outAttrs);
                if (base == null) {
                    return null;
                }
                return new InputConnectionWrapper(base, true) {
                    @Override
                    public boolean performContextMenuAction(int id) {
                        int action =
                            id == android.R.id.cut ? 1
                                : id == android.R.id.copy ? 2
                                : id == android.R.id.paste ? 3
                                : id == android.R.id.selectAll ? 4
                                : 0;
                        if (action == 0) {
                            return super.performContextMenuAction(id);
                        }
                        DegenViewBridge.nativeContextMenuAction(action);
                        return true;
                    }
                };
            }
        };
    }
}
