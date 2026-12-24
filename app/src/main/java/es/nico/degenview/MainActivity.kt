package es.nico.degenview

import android.Manifest
import android.app.Activity
import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.view.KeyEvent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import com.google.androidgamesdk.GameActivity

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

    // GameActivity builds the surface its input connection lives on; the one here wraps that
    // connection so the keyboard's selection menu (Cut, Copy, Paste, Select all) reaches the
    // app instead of being dropped by GameTextInput's no-op handler.
    override fun createSurfaceView(): GameActivity.InputEnabledSurfaceView {
        return MenuActions.surface(this)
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
