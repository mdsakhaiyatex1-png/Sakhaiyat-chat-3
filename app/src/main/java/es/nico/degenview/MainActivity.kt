package es.nico.degenview

import android.Manifest
import android.app.Activity
import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.text.Editable
import android.view.KeyEvent
import android.view.View
import android.view.inputmethod.CompletionInfo
import android.view.inputmethod.CorrectionInfo
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.ExtractedText
import android.view.inputmethod.ExtractedTextRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import com.google.androidgamesdk.GameActivity
import com.google.androidgamesdk.gametextinput.InputConnection as GtiInputConnection
import com.google.androidgamesdk.gametextinput.Settings as GtiSettings

class MainActivity : GameActivity() {

    companion object {
        init {
            System.loadLibrary("degenview")
        }
    }

    private var pendingPickRequestId: Long = 0L

    private val openFileLauncher = registerForActivityResult(
        ActivityResultContracts.StartActivityForResult()
    ) { result ->
        val reqId = pendingPickRequestId
        pendingPickRequestId = 0L
        if (reqId != 0L) {
            val uri = if (result.resultCode == Activity.RESULT_OK) result.data?.data else null
            DegenViewBridge.completePickedFile(reqId, uri)
        }
    }

    private val notificationPermissionLauncher = registerForActivityResult(
        ActivityResultContracts.RequestPermission()
    ) { granted ->
        DegenViewBridge.onNotificationPermissionResult(granted)
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        DegenViewBridge.initialize(applicationContext)
        DegenViewBridge.attachActivity(this)
        WindowCompat.setDecorFitsSystemWindows(window, false)
        super.onCreate(savedInstanceState)

        ViewCompat.setOnApplyWindowInsetsListener(window.decorView) { _, windowInsets ->
            val bars = windowInsets.getInsets(
                WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout()
            )
            val ime = windowInsets.getInsets(WindowInsetsCompat.Type.ime())
            val bottom = maxOf(bars.bottom, ime.bottom)
            DegenViewBridge.nativeUpdateInsets(
                bars.left.toFloat(),
                bars.top.toFloat(),
                bars.right.toFloat(),
                bottom.toFloat(),
            )
            windowInsets
        }
        ViewCompat.requestApplyInsets(window.decorView)
    }

    // GameTextInput's connection inherits BaseInputConnection's performContextMenuAction,
    // which does nothing: the keyboard's selection menu (Cut, Copy, Paste, Select all) was
    // sent and dropped, so Cut never cut and a paste suggestion could put text in the field
    // on its own. The surface view is protected to GameActivity's subclasses, so the
    // connection is built here: the one handed to the keyboard hears the menu action and
    // turns it into the code Rust's frame turns into the event the focused field already
    // understands, while every other edit travels to the connection GameTextInput keeps.
    override fun createSurfaceView(): GameActivity.InputEnabledSurfaceView {
        return object : GameActivity.InputEnabledSurfaceView(this@MainActivity) {
            override fun onCreateInputConnection(outAttrs: EditorInfo): GtiInputConnection? {
                val base = super.onCreateInputConnection(outAttrs) ?: return null
                val scratch = View(this@MainActivity)
                return object : GtiInputConnection(
                    this@MainActivity,
                    scratch,
                    GtiSettings(EditorInfo(), true),
                ) {
                    override fun performContextMenuAction(id: Int): Boolean {
                        val action = when (id) {
                            android.R.id.cut -> 1
                            android.R.id.copy -> 2
                            android.R.id.paste -> 3
                            android.R.id.selectAll -> 4
                            else -> 0
                        }
                        if (action == 0) {
                            return false
                        }
                        DegenViewBridge.nativeContextMenuAction(action)
                        return true
                    }

                    // Everything else reaches the connection GameTextInput listens to, so
                    // one buffer stays the truth: edits, readings and the state push back.
                    override fun getEditable(): Editable? = base.getEditable()
                    override fun setSelection(a: Int, b: Int): Boolean = base.setSelection(a, b)
                    override fun setComposingText(t: CharSequence, n: Int): Boolean =
                        base.setComposingText(t, n)

                    override fun setComposingRegion(a: Int, b: Int): Boolean =
                        base.setComposingRegion(a, b)

                    override fun finishComposingText(): Boolean = base.finishComposingText()
                    override fun beginBatchEdit(): Boolean = base.beginBatchEdit()
                    override fun endBatchEdit(): Boolean = base.endBatchEdit()
                    override fun commitCompletion(c: CompletionInfo): Boolean = base.commitCompletion(c)
                    override fun commitCorrection(c: CorrectionInfo): Boolean = base.commitCorrection(c)
                    override fun commitText(t: CharSequence, n: Int): Boolean = base.commitText(t, n)
                    override fun deleteSurroundingText(a: Int, b: Int): Boolean =
                        base.deleteSurroundingText(a, b)

                    override fun deleteSurroundingTextInCodePoints(a: Int, b: Int): Boolean =
                        base.deleteSurroundingTextInCodePoints(a, b)

                    override fun clearMetaKeyStates(modes: Int): Boolean = base.clearMetaKeyStates(modes)
                    override fun sendKeyEvent(e: KeyEvent): Boolean = base.sendKeyEvent(e)
                    override fun getSelectedText(flags: Int): CharSequence? = base.getSelectedText(flags)
                    override fun getTextAfterCursor(n: Int, flags: Int): CharSequence? =
                        base.getTextAfterCursor(n, flags)

                    override fun getTextBeforeCursor(n: Int, flags: Int): CharSequence? =
                        base.getTextBeforeCursor(n, flags)

                    override fun getCursorCapsMode(req: Int): Int = base.getCursorCapsMode(req)
                    override fun getExtractedText(r: ExtractedTextRequest, flags: Int): ExtractedText? =
                        base.getExtractedText(r, flags)

                    override fun requestCursorUpdates(flags: Int): Boolean =
                        base.requestCursorUpdates(flags)

                    override fun closeConnection() {
                        base.closeConnection()
                    }

                    override fun setImeConsumesInput(b: Boolean): Boolean = base.setImeConsumesInput(b)
                    override fun performPrivateCommand(a: String, b: Bundle?): Boolean =
                        base.performPrivateCommand(a, b)

                    override fun performEditorAction(action: Int): Boolean =
                        base.performEditorAction(action)

                    override fun restartInput() {
                        base.restartInput()
                    }

                    override fun isSoftwareKeyboardVisible(): Boolean = base.isSoftwareKeyboardVisible()
                    override fun onKey(v: View?, keyCode: Int, event: KeyEvent?): Boolean =
                        base.onKey(v, keyCode, event)

                    override fun reportFullscreenMode(enabled: Boolean): Boolean =
                        base.reportFullscreenMode(enabled)
                }
            }
        }
    }

    override fun onResume() {
        super.onResume()
        DegenViewBridge.attachActivity(this)
        ViewCompat.requestApplyInsets(window.decorView)
    }

    // GameActivity's native input queue eats KEYCODE_BACK before it can reach
    // onBackPressed, so the press is taken at the door: the app goes back one step, or
    // leaves when there is nothing left to close.
    override fun dispatchKeyEvent(event: KeyEvent): Boolean {
        if (event.keyCode == KeyEvent.KEYCODE_BACK) {
            if (event.action == KeyEvent.ACTION_DOWN && event.repeatCount == 0) {
                if (!DegenViewBridge.nativeBackPressed()) {
                    finish()
                }
            }
            return true
        }
        return super.dispatchKeyEvent(event)
    }

    @Suppress("DEPRECATION")
    override fun onBackPressed() {
        if (!DegenViewBridge.nativeBackPressed()) {
            super.onBackPressed()
        }
    }

    override fun onDestroy() {
        DegenViewBridge.detachActivity(this)
        super.onDestroy()
    }

    fun launchDocumentPicker(requestId: Long, title: String, mimeTypes: Array<String>) {
        runOnUiThread {
            if (pendingPickRequestId != 0L) {
                DegenViewBridge.nativeDeliverPickedFile(pendingPickRequestId, null)
            }
            pendingPickRequestId = requestId
            val primaryMime = if (mimeTypes.size == 1) mimeTypes[0] else "*/*"
            val intent = Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
                addCategory(Intent.CATEGORY_OPENABLE)
                type = primaryMime
                if (mimeTypes.size > 1) {
                    putExtra(Intent.EXTRA_MIME_TYPES, mimeTypes)
                }
                if (title.isNotBlank()) {
                    putExtra(Intent.EXTRA_TITLE, title)
                }
            }
            try {
                openFileLauncher.launch(intent)
            } catch (_: Throwable) {
                pendingPickRequestId = 0L
                DegenViewBridge.nativeDeliverPickedFile(requestId, null)
            }
        }
    }

    fun requestPostNotificationsPermission() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            runOnUiThread {
                try {
                    notificationPermissionLauncher.launch(Manifest.permission.POST_NOTIFICATIONS)
                } catch (_: Throwable) {
                }
            }
        }
    }
}
