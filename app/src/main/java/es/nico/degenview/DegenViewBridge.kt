package es.nico.degenview

import android.Manifest
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.ClipData
import android.content.ClipboardManager
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.media.AudioManager
import android.media.RingtoneManager
import android.media.ToneGenerator
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.os.Handler
import android.os.Looper
import android.provider.MediaStore
import android.provider.OpenableColumns
import android.provider.Settings
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import android.util.Log
import android.view.inputmethod.InputMethodManager
import android.widget.Toast
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import androidx.core.content.FileProvider
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.lang.ref.WeakReference
import java.security.KeyStore
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * JNI bridge between DegenView's Rust services (`src/service/system/android.rs` and `src/lib.rs`)
 * and the Android OS SDK.
 */
object DegenViewBridge {

    private const val TAG = "DegenView"
    private const val KEYSTORE_PROVIDER = "AndroidKeyStore"
    private const val MASTER_KEY_ALIAS = "es.nico.degenview.master_aes_256_gcm"
    private const val SECRETS_PREFS = "degenview_keystore_secrets"
    private const val RUNTIME_PREFS = "degenview_runtime_prefs"
    private const val KEY_BG_SERVICE_ENABLED = "bg_alert_service_enabled"
    private const val KEY_NOTIF_ASKED = "notif_permission_asked"

    const val ALERT_CHANNEL_ID = "degenview_alerts_sound"
    const val ALERT_SILENT_CHANNEL_ID = "degenview_alerts_silent"
    const val SERVICE_CHANNEL_ID = "degenview_background_service"

    private val initialized = AtomicBoolean(false)
    private val mainHandler = Handler(Looper.getMainLooper())

    @Volatile
    private lateinit var appContext: Context

    @Volatile
    private var currentActivity: WeakReference<MainActivity>? = null

    @Volatile
    private var pendingPermLatch: CountDownLatch? = null

    init {
        System.loadLibrary("degenview")
    }

    // -------------------------------------------------------------------------
    // Native Rust entry points (`src/service/system/android.rs` & `src/lib.rs`)
    // -------------------------------------------------------------------------

    @JvmStatic
    external fun nativeInit(dataDir: String, cacheDir: String, downloadsDir: String)

    @JvmStatic
    external fun nativeUpdateInsets(leftPx: Float, topPx: Float, rightPx: Float, bottomPx: Float)

    @JvmStatic
    external fun nativeDeliverPickedFile(requestId: Long, localPath: String?)

    @JvmStatic
    external fun nativeStartAlertAgent()

    // The system back button: whether the app had something to go back to.
    external fun nativeBackPressed(): Boolean

    // The keyboard's selection menu action:1 cut, 2 copy, 3 paste, 4 select all, 0 other.
    // Sent from the wrapped input connection on the IME's thread; the frame loop takes it.
    @JvmStatic
    external fun nativeContextMenuAction(action: Int)

    // -------------------------------------------------------------------------
    // Lifecycle setup
    // -------------------------------------------------------------------------

    fun initialize(context: Context) {
        val ctx = context.applicationContext
        appContext = ctx
        if (initialized.compareAndSet(false, true)) {
            val dataDir = File(ctx.filesDir, "data").apply { mkdirs() }
            val cacheDir = ctx.cacheDir.apply { mkdirs() }
            val downloadsBase = ctx.getExternalFilesDir(Environment.DIRECTORY_DOWNLOADS)
                ?: File(ctx.filesDir, "Downloads")
            downloadsBase.mkdirs()
            ensureNotificationChannels(ctx)
            nativeInit(
                dataDir.absolutePath,
                cacheDir.absolutePath,
                downloadsBase.absolutePath,
            )
        }
    }

    fun attachActivity(activity: MainActivity) {
        currentActivity = WeakReference(activity)
    }

    fun detachActivity(activity: MainActivity) {
        if (currentActivity?.get() === activity) {
            currentActivity = null
        }
    }

    fun ensureNotificationChannels(context: Context) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return
        val manager = context.getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager
            ?: return

        val soundChannel = NotificationChannel(
            ALERT_CHANNEL_ID,
            context.getString(R.string.alert_channel_name),
            NotificationManager.IMPORTANCE_HIGH,
        ).apply {
            description = context.getString(R.string.alert_channel_description)
            enableVibration(true)
        }

        val silentChannel = NotificationChannel(
            ALERT_SILENT_CHANNEL_ID,
            "${context.getString(R.string.alert_channel_name)} (Silent)",
            NotificationManager.IMPORTANCE_DEFAULT,
        ).apply {
            description = context.getString(R.string.alert_channel_description)
            setSound(null, null)
            enableVibration(false)
        }

        val serviceChannel = NotificationChannel(
            SERVICE_CHANNEL_ID,
            context.getString(R.string.service_channel_name),
            NotificationManager.IMPORTANCE_LOW,
        ).apply {
            description = context.getString(R.string.service_channel_description)
            setShowBadge(false)
        }

        manager.createNotificationChannels(listOf(soundChannel, silentChannel, serviceChannel))
    }

    // -------------------------------------------------------------------------
    // 1. Hardware-backed AndroidKeyStore AES-256-GCM Secret Storage
    // -------------------------------------------------------------------------

    private fun secretStorageKey(service: String, account: String): String =
        "$service::$account"

    @Synchronized
    private fun getOrCreateMasterKey(): SecretKey {
        val keyStore = KeyStore.getInstance(KEYSTORE_PROVIDER).apply { load(null) }
        val existing = keyStore.getEntry(MASTER_KEY_ALIAS, null) as? KeyStore.SecretKeyEntry
        if (existing != null) {
            return existing.secretKey
        }
        val keyGenerator = KeyGenerator.getInstance(
            KeyProperties.KEY_ALGORITHM_AES,
            KEYSTORE_PROVIDER,
        )
        val spec = KeyGenParameterSpec.Builder(
            MASTER_KEY_ALIAS,
            KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
        )
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .setKeySize(256)
            .build()
        keyGenerator.init(spec)
        return keyGenerator.generateKey()
    }

    @JvmStatic
    @Synchronized
    fun secretExists(service: String, account: String): Boolean {
        return try {
            val prefs = appContext.getSharedPreferences(SECRETS_PREFS, Context.MODE_PRIVATE)
            prefs.contains(secretStorageKey(service, account))
        } catch (err: Throwable) {
            logError("secretExists failed: ${err.message}")
            false
        }
    }

    @JvmStatic
    @Synchronized
    fun secretRead(service: String, account: String): String? {
        return try {
            val prefs = appContext.getSharedPreferences(SECRETS_PREFS, Context.MODE_PRIVATE)
            val encoded = prefs.getString(secretStorageKey(service, account), null) ?: return null
            val parts = encoded.split(":", limit = 2)
            if (parts.size != 2) return null
            val iv = Base64.decode(parts[0], Base64.NO_WRAP)
            val cipherBytes = Base64.decode(parts[1], Base64.NO_WRAP)
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(Cipher.DECRYPT_MODE, getOrCreateMasterKey(), GCMParameterSpec(128, iv))
            String(cipher.doFinal(cipherBytes), Charsets.UTF_8)
        } catch (err: Throwable) {
            logError("secretRead failed for $service/$account: ${err.message}")
            null
        }
    }

    @JvmStatic
    @Synchronized
    fun secretWrite(service: String, account: String, secret: String): Boolean {
        return try {
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(Cipher.ENCRYPT_MODE, getOrCreateMasterKey())
            val iv = cipher.iv
            val cipherBytes = cipher.doFinal(secret.toByteArray(Charsets.UTF_8))
            val payload = Base64.encodeToString(iv, Base64.NO_WRAP) + ":" +
                Base64.encodeToString(cipherBytes, Base64.NO_WRAP)
            val prefs = appContext.getSharedPreferences(SECRETS_PREFS, Context.MODE_PRIVATE)
            prefs.edit().putString(secretStorageKey(service, account), payload).commit()
        } catch (err: Throwable) {
            logError("secretWrite failed for $service/$account: ${err.message}")
            false
        }
    }

    @JvmStatic
    @Synchronized
    fun secretDelete(service: String, account: String): Boolean {
        return try {
            val prefs = appContext.getSharedPreferences(SECRETS_PREFS, Context.MODE_PRIVATE)
            prefs.edit().remove(secretStorageKey(service, account)).commit()
        } catch (err: Throwable) {
            logError("secretDelete failed for $service/$account: ${err.message}")
            false
        }
    }

    // -------------------------------------------------------------------------
    // 2. Notifications, Alert Sound & Foreground Background Service
    // -------------------------------------------------------------------------

    /**
     * Maps Android notification permission into DegenView's codes:
     * `0 = Unknown, 1 = NotDetermined, 2 = Denied, 3 = Authorized`.
     */
    @JvmStatic
    fun notificationPermission(): Int {
        return try {
            val nm = NotificationManagerCompat.from(appContext)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                val granted = ContextCompat.checkSelfPermission(
                    appContext,
                    Manifest.permission.POST_NOTIFICATIONS,
                ) == PackageManager.PERMISSION_GRANTED
                if (granted) {
                    if (nm.areNotificationsEnabled()) 3 else 2
                } else {
                    val prefs = appContext.getSharedPreferences(RUNTIME_PREFS, Context.MODE_PRIVATE)
                    if (prefs.getBoolean(KEY_NOTIF_ASKED, false)) 2 else 1
                }
            } else {
                if (nm.areNotificationsEnabled()) 3 else 2
            }
        } catch (_: Throwable) {
            0
        }
    }

    fun onNotificationPermissionResult(granted: Boolean) {
        appContext.getSharedPreferences(RUNTIME_PREFS, Context.MODE_PRIVATE)
            .edit()
            .putBoolean(KEY_NOTIF_ASKED, true)
            .apply()
        pendingPermLatch?.countDown()
        val _unused = granted
    }

    @JvmStatic
    fun requestNotificationPermission(): Int {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) {
            return notificationPermission()
        }
        val current = notificationPermission()
        if (current == 3) return 3
        val activity = currentActivity?.get() ?: return current
        val latch = CountDownLatch(1)
        pendingPermLatch = latch
        activity.requestPostNotificationsPermission()
        if (Looper.myLooper() != Looper.getMainLooper()) {
            try {
                latch.await(15, TimeUnit.SECONDS)
            } catch (_: InterruptedException) {
            }
        }
        pendingPermLatch = null
        return notificationPermission()
    }

    @JvmStatic
    fun postNotification(
        identifier: String,
        title: String,
        body: String,
        playSound: Boolean,
    ): Boolean {
        return try {
            if (notificationPermission() != 3) return false
            ensureNotificationChannels(appContext)
            val openIntent = Intent(appContext, MainActivity::class.java).apply {
                addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP)
            }
            val pendingIntent = PendingIntent.getActivity(
                appContext,
                identifier.hashCode(),
                openIntent,
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
            )
            val channel = if (playSound) ALERT_CHANNEL_ID else ALERT_SILENT_CHANNEL_ID
            val builder = NotificationCompat.Builder(appContext, channel)
                .setSmallIcon(R.drawable.ic_stat_alert)
                .setContentTitle(title)
                .setContentText(body)
                .setStyle(NotificationCompat.BigTextStyle().bigText(body))
                .setAutoCancel(true)
                .setContentIntent(pendingIntent)
                .setPriority(
                    if (playSound) NotificationCompat.PRIORITY_HIGH
                    else NotificationCompat.PRIORITY_DEFAULT
                )
            NotificationManagerCompat.from(appContext).notify(identifier.hashCode(), builder.build())
            true
        } catch (err: SecurityException) {
            logError("postNotification security error: ${err.message}")
            false
        } catch (err: Throwable) {
            logError("postNotification failed: ${err.message}")
            false
        }
    }

    @JvmStatic
    fun isBackgroundServiceEnabled(): Boolean {
        val prefs = appContext.getSharedPreferences(RUNTIME_PREFS, Context.MODE_PRIVATE)
        return prefs.getBoolean(KEY_BG_SERVICE_ENABLED, false)
    }

    @JvmStatic
    fun setBackgroundServiceEnabled(enabled: Boolean): Boolean {
        return try {
            val prefs = appContext.getSharedPreferences(RUNTIME_PREFS, Context.MODE_PRIVATE)
            prefs.edit().putBoolean(KEY_BG_SERVICE_ENABLED, enabled).commit()
            if (enabled) {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
                    notificationPermission() == 1
                ) {
                    currentActivity?.get()?.requestPostNotificationsPermission()
                }
                AlertForegroundService.start(appContext)
            } else {
                AlertForegroundService.stop(appContext)
            }
            true
        } catch (err: Throwable) {
            logError("setBackgroundServiceEnabled($enabled) failed: ${err.message}")
            false
        }
    }

    @JvmStatic
    fun openSystemNotificationSettings() {
        try {
            val intent = Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS).apply {
                putExtra(Settings.EXTRA_APP_PACKAGE, appContext.packageName)
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            appContext.startActivity(intent)
        } catch (_: Throwable) {
            try {
                val fallback = Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS).apply {
                    data = Uri.fromParts("package", appContext.packageName, null)
                    addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                }
                appContext.startActivity(fallback)
            } catch (_: Throwable) {
            }
        }
    }

    @JvmStatic
    fun playAlertSound() {
        try {
            val uri = RingtoneManager.getDefaultUri(RingtoneManager.TYPE_NOTIFICATION)
            val ringtone = RingtoneManager.getRingtone(appContext, uri)
            if (ringtone != null) {
                ringtone.play()
                return
            }
        } catch (_: Throwable) {
        }
        try {
            ToneGenerator(AudioManager.STREAM_NOTIFICATION, 85)
                .startTone(ToneGenerator.TONE_PROP_BEEP, 180)
        } catch (_: Throwable) {
        }
    }

    // -------------------------------------------------------------------------
    // 3. Storage Access Framework (SAF) File Picker & MediaStore / Share Export
    // -------------------------------------------------------------------------

    @JvmStatic
    fun requestOpenFile(requestId: Long, title: String, mimeTypesCsv: String): Boolean {
        val activity = currentActivity?.get() ?: return false
        val mimeTypes = mimeTypesCsv
            .split(",")
            .map { it.trim() }
            .filter { it.isNotEmpty() }
            .ifEmpty { listOf("*/*") }
            .toTypedArray()
        activity.launchDocumentPicker(requestId, title, mimeTypes)
        return true
    }

    fun completePickedFile(requestId: Long, uri: Uri?) {
        if (uri == null) {
            nativeDeliverPickedFile(requestId, null)
            return
        }
        Thread {
            val copiedPath = try {
                copyContentUriToCache(uri)
            } catch (err: Throwable) {
                logError("Failed to read picked URI $uri: ${err.message}")
                null
            }
            nativeDeliverPickedFile(requestId, copiedPath)
        }.start()
    }

    private fun copyContentUriToCache(uri: Uri): String? {
        val resolver = appContext.contentResolver
        var displayName = "imported_file"
        resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { cursor ->
            if (cursor.moveToFirst()) {
                val idx = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                if (idx >= 0 && !cursor.isNull(idx)) {
                    displayName = cursor.getString(idx)
                }
            }
        }
        val safeName = displayName.replace(Regex("[^A-Za-z0-9._-]"), "_")
        val destDir = File(appContext.cacheDir, "picked").apply { mkdirs() }
        val destFile = File(destDir, "${System.currentTimeMillis()}_$safeName")
        resolver.openInputStream(uri)?.use { input ->
            FileOutputStream(destFile).use { output ->
                input.copyTo(output)
            }
        } ?: return null
        return destFile.absolutePath
    }

    @JvmStatic
    fun exportFile(
        sourcePath: String,
        fileName: String,
        mimeType: String,
        shareSheet: Boolean,
    ): Boolean {
        val src = File(sourcePath)
        if (!src.isFile) return false
        return if (shareSheet) {
            shareFileViaChooser(src, fileName, mimeType)
        } else {
            saveFileToMediaStore(src, fileName, mimeType)
        }
    }

    private fun shareFileViaChooser(src: File, fileName: String, mimeType: String): Boolean {
        return try {
            val sharedDir = File(appContext.cacheDir, "shared").apply { mkdirs() }
            val safeName = fileName.ifBlank { src.name }
            val sharedCopy = File(sharedDir, safeName)
            if (src.canonicalPath != sharedCopy.canonicalPath) {
                src.copyTo(sharedCopy, overwrite = true)
            }
            val uri = FileProvider.getUriForFile(
                appContext,
                "${appContext.packageName}.fileprovider",
                sharedCopy,
            )
            mainHandler.post {
                try {
                    val sendIntent = Intent(Intent.ACTION_SEND).apply {
                        type = mimeType
                        putExtra(Intent.EXTRA_STREAM, uri)
                        addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                    }
                    val chooser = Intent.createChooser(sendIntent, safeName).apply {
                        addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                    }
                    val host = currentActivity?.get()
                    if (host != null) {
                        host.startActivity(Intent.createChooser(sendIntent, safeName))
                    } else {
                        appContext.startActivity(chooser)
                    }
                } catch (err: Throwable) {
                    logError("shareFileViaChooser startActivity failed: ${err.message}")
                }
            }
            true
        } catch (err: Throwable) {
            logError("shareFileViaChooser failed: ${err.message}")
            false
        }
    }

    private fun saveFileToMediaStore(src: File, fileName: String, mimeType: String): Boolean {
        return try {
            val resolver = appContext.contentResolver
            val isImage = mimeType.startsWith("image/")
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                val collection = if (isImage) {
                    MediaStore.Images.Media.getContentUri(MediaStore.VOLUME_EXTERNAL_PRIMARY)
                } else {
                    MediaStore.Downloads.getContentUri(MediaStore.VOLUME_EXTERNAL_PRIMARY)
                }
                val relativeDir = if (isImage) {
                    "${Environment.DIRECTORY_PICTURES}/DegenView"
                } else {
                    "${Environment.DIRECTORY_DOWNLOADS}/DegenView"
                }
                val values = ContentValues().apply {
                    put(MediaStore.MediaColumns.DISPLAY_NAME, fileName)
                    put(MediaStore.MediaColumns.MIME_TYPE, mimeType)
                    put(MediaStore.MediaColumns.RELATIVE_PATH, relativeDir)
                    put(MediaStore.MediaColumns.IS_PENDING, 1)
                }
                val itemUri = resolver.insert(collection, values) ?: return false
                resolver.openOutputStream(itemUri)?.use { out ->
                    FileInputStream(src).use { input -> input.copyTo(out) }
                } ?: return false
                values.clear()
                values.put(MediaStore.MediaColumns.IS_PENDING, 0)
                resolver.update(itemUri, values, null, null)
            } else {
                @Suppress("DEPRECATION")
                val baseDir = Environment.getExternalStoragePublicDirectory(
                    if (isImage) Environment.DIRECTORY_PICTURES else Environment.DIRECTORY_DOWNLOADS
                )
                val targetDir = File(baseDir, "DegenView").apply { mkdirs() }
                src.copyTo(File(targetDir, fileName), overwrite = true)
            }
            mainHandler.post {
                Toast.makeText(appContext, "Saved $fileName", Toast.LENGTH_SHORT).show()
            }
            true
        } catch (err: Throwable) {
            logError("saveFileToMediaStore failed, falling back to share sheet: ${err.message}")
            shareFileViaChooser(src, fileName, mimeType)
        }
    }

    // -------------------------------------------------------------------------
    // 4. Clipboard (Text & Chart PNG Images)
    // -------------------------------------------------------------------------

    @JvmStatic
    fun clipboardGetText(): String? {
        return try {
            val cm = appContext.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                ?: return null
            val clip = cm.primaryClip ?: return null
            if (clip.itemCount == 0) return null
            clip.getItemAt(0).coerceToText(appContext)?.toString()
        } catch (_: Throwable) {
            null
        }
    }

    // Whether the connection data would go out on is WiFi: the Offline page's "WiFi only"
    // switch reads this before starting a download, so mobile data never carries one.
    @JvmStatic
    fun isWifiConnected(): Boolean {
        return try {
            val cm = appContext.getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager
                ?: return false
            val network = cm.activeNetwork ?: return false
            val caps = cm.getNetworkCapabilities(network) ?: return false
            caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI)
        } catch (_: Throwable) {
            false
        }
    }

    @JvmStatic
    fun clipboardSetText(text: String) {
        mainHandler.post {
            try {
                val cm = appContext.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                    ?: return@post
                cm.setPrimaryClip(ClipData.newPlainText("DegenView", text))
            } catch (err: Throwable) {
                logError("clipboardSetText failed: ${err.message}")
            }
        }
    }

    @JvmStatic
    fun clipboardGetImageBytes(): ByteArray? {
        return try {
            val cm = appContext.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                ?: return null
            val clip = cm.primaryClip ?: return null
            if (clip.itemCount == 0) return null
            val uri = clip.getItemAt(0).uri ?: return null
            appContext.contentResolver.openInputStream(uri)?.use { it.readBytes() }
        } catch (_: Throwable) {
            null
        }
    }

    @JvmStatic
    fun clipboardSetImagePng(pngBytes: ByteArray) {
        try {
            val sharedDir = File(appContext.cacheDir, "shared").apply { mkdirs() }
            val pngFile = File(sharedDir, "degenview_chart_clipboard.png")
            FileOutputStream(pngFile).use { it.write(pngBytes) }
            val uri = FileProvider.getUriForFile(
                appContext,
                "${appContext.packageName}.fileprovider",
                pngFile,
            )
            mainHandler.post {
                try {
                    val cm = appContext.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                        ?: return@post
                    cm.setPrimaryClip(ClipData.newUri(appContext.contentResolver, "Chart Snapshot", uri))
                    Toast.makeText(appContext, "Chart copied to clipboard", Toast.LENGTH_SHORT).show()
                } catch (err: Throwable) {
                    logError("clipboardSetImagePng setPrimaryClip failed: ${err.message}")
                }
            }
        } catch (err: Throwable) {
            logError("clipboardSetImagePng failed: ${err.message}")
        }
    }

    // -------------------------------------------------------------------------
    // 5. Soft Keyboard (IME), Browser Links & Diagnostics
    // -------------------------------------------------------------------------

    @JvmStatic
    fun setSoftKeyboardVisible(visible: Boolean) {
        val activity = currentActivity?.get() ?: return
        activity.runOnUiThread {
            try {
                val controller = WindowCompat.getInsetsController(activity.window, activity.window.decorView)
                if (visible) {
                    controller.show(WindowInsetsCompat.Type.ime())
                    val imm = activity.getSystemService(Context.INPUT_METHOD_SERVICE) as? InputMethodManager
                    imm?.showSoftInput(activity.window.decorView, InputMethodManager.SHOW_IMPLICIT)
                } else {
                    controller.hide(WindowInsetsCompat.Type.ime())
                }
            } catch (_: Throwable) {
            }
        }
    }

    @JvmStatic
    fun openUrl(url: String) {
        mainHandler.post {
            try {
                val intent = Intent(Intent.ACTION_VIEW, Uri.parse(url)).apply {
                    addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                }
                appContext.startActivity(intent)
            } catch (err: Throwable) {
                logError("openUrl($url) failed: ${err.message}")
            }
        }
    }

    @JvmStatic
    fun logError(message: String) {
        Log.e(TAG, message)
    }
}
