package com.rc.android.state

import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.ClipData
import android.content.ClipboardManager
import android.content.ContentResolver
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.provider.MediaStore
import android.provider.OpenableColumns
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.media.AudioManager
import android.media.AudioTrack
import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.net.NetworkCapabilities
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.util.Log
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.Surface
import androidx.compose.ui.graphics.asImageBitmap
import androidx.core.app.NotificationCompat
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import com.rc.android.MainActivity
import com.rc.android.R
import com.rc.android.audio.AudioPlayer
import com.rc.android.input.ExternalMouseState
import com.rc.android.input.GamepadController
import com.rc.android.input.KbmBlankTapMode
import com.rc.android.input.KbmCameraMode
import com.rc.android.input.KbmControl
import com.rc.android.input.KbmGyroMode
import com.rc.android.input.KbmImportResult
import com.rc.android.input.KbmPillPos
import com.rc.android.input.KbmPillPositions
import com.rc.android.input.KbmProfile
import com.rc.android.input.VirtualKbmCodec
import com.rc.android.input.VirtualKbmStore
import com.rc.android.input.VirtualKbmTemplates
import com.rc.android.model.AppLanguage
import com.rc.android.model.AppLayer
import com.rc.android.model.AudioState
import com.rc.android.model.CursorGlyph
import com.rc.android.model.DeviceItem
import com.rc.android.model.FeedbackPrefs
import com.rc.android.model.GDRIVER_FAILED
import com.rc.android.model.GDRIVER_INSTALLED
import com.rc.android.model.GDRIVER_NOT_INSTALLED
import com.rc.android.model.GDRIVER_UNKNOWN
import com.rc.android.model.FullscreenOrientation
import com.rc.android.model.GamepadState
import com.rc.android.model.HINT_NO_DISPLAY
import com.rc.android.model.HostCursor
import com.rc.android.model.CursorVisualState
import com.rc.android.model.HubAssetsState
import androidx.compose.ui.graphics.ImageBitmap
import com.rc.android.ui.DockIconAsset
import com.rc.android.model.LiveStats
import com.rc.android.model.MonitorInfo
import com.rc.android.model.NetworkCheckItem
import com.rc.android.model.NetworkCheckLevel
import com.rc.android.model.NetworkCheckPhase
import com.rc.android.model.NetworkCheckReport
import com.rc.android.model.OwnRelay
import com.rc.android.model.PasteFeedback
import com.rc.android.model.PhoneDisplaySpec
import com.rc.android.model.QualityPrefs
import com.rc.android.model.RcUiState
import com.rc.android.model.RunningWindowItem
import com.rc.android.model.SessionPhase
import com.rc.android.model.StreamMeta
import com.rc.android.model.ThemeMode
import com.rc.android.model.TouchMode
import com.rc.android.ui.DockIconNormalizer
import com.rc.android.ui.RcStrings
import com.rc.android.ui.resolveRcStrings
import com.rc.android.model.VDRIVER_INSTALLED
import com.rc.android.model.VdisplayPref
import com.rc.android.model.normalizePhoneDisplaySpec
import com.rc.android.nativebridge.NativeCallback
import com.rc.android.nativebridge.RcNative
import com.rc.android.update.AppUpdater
import com.rc.android.video.VideoDecoder
import androidx.core.content.IntentCompat
import kotlin.coroutines.coroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.combine
import java.io.File
import java.lang.ref.WeakReference
import java.nio.file.Files
import java.nio.file.LinkOption
import java.util.UUID
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch
import kotlinx.coroutines.flow.update
import org.json.JSONArray
import com.rc.android.model.EasyTierOp
import com.rc.android.model.EasyTierRoom
import com.rc.android.model.EasyTierState
import org.json.JSONObject
import java.net.Inet4Address
import java.net.Inet6Address
import java.nio.ByteBuffer
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong

internal data class EasyTierPublicPeer(
    val labelZh: String,
    val labelEn: String,
    val url: String,
)

internal val EASYTIER_PUBLIC_PEERS = listOf(
    EasyTierPublicPeer("浙江电信", "ZJ Telecom", "tcp://ros.scpsl.com.cn:11010"),
    EasyTierPublicPeer("张家口", "Zhangjiakou", "tcp://boi.de5.net:11010"),
    EasyTierPublicPeer("厦门唯爱", "Xiamen", "tcp://easytier.weiai.org.cn:11010"),
    EasyTierPublicPeer("海波", "Haibo", "tcp://225284.xyz:11010"),
)

internal data class PendingFiles(
    val batch: String, val count: Int, val bytes: Long, val confirm: Boolean,
    val textCount: Int, val textPreview: String?,
)
internal data class SavedFile(val name: String, val uri: Uri)
internal data class SharedItems(val files: List<Uri>, val text: String?)
internal data class ReceivedText(val peer: String, val job: String, val id: String, val text: String) {
    val token = UUID.randomUUID().toString()
    val notificationTag get() = job + id
    val isLink = isWebLink(text)
}

@Suppress("UNUSED_PARAMETER")
internal fun shouldNotifyText(inForeground: Boolean, layer: AppLayer): Boolean =
    !inForeground

internal fun List<ReceivedText>.notificationText(token: String?, keyguardLocked: Boolean?): ReceivedText? =
    if (keyguardLocked == false) firstOrNull { it.token == token } else null

private data class FileStage(val peer: String, val dir: File?, val batch: String?, val selection: SendSelection? = null) {
    val pull get() = batch != null
}

internal fun isWebLink(text: String): Boolean {
    val uri = try { java.net.URI(text) } catch (_: java.net.URISyntaxException) { return false }
    return (uri.scheme.equals("https", true) || uri.scheme.equals("http", true)) &&
        !uri.host.isNullOrEmpty() && uri.rawUserInfo == null && !uri.rawAuthority.endsWith(':') &&
        uri.port != 0 && uri.port <= 65535 && text.none { it.isWhitespace() || it.isISOControl() }
}

internal fun validTransferText(text: String): Boolean =
    text.isNotBlank() && '\u0000' !in text && text.length <= 65536 &&
        text.toByteArray().size <= 64 * 1024 && Charsets.UTF_8.newEncoder().canEncode(text)

internal fun sharedText(action: String?, hasStreams: Boolean, extra: Any?, clip: List<CharSequence>): String? {
    if (hasStreams || (action != Intent.ACTION_SEND && action != Intent.ACTION_SEND_MULTIPLE)) return null
    val lines = when {
        extra is CharSequence -> listOf(extra)
        action == Intent.ACTION_SEND_MULTIPLE && extra is List<*> -> extra.filterIsInstance<CharSequence>()
        else -> emptyList()
    }.ifEmpty { clip }
    return lines.takeIf { it.isNotEmpty() }?.joinToString("\n")
}

internal fun fileMime(name: String): String =
    if (name.endsWith(".apk", ignoreCase = true)) "application/vnd.android.package-archive"
    else android.webkit.MimeTypeMap.getSingleton()
        .getMimeTypeFromExtension(name.substringAfterLast('.', "").lowercase()) ?: "application/octet-stream"

internal fun transferFileName(displayName: String?): String {
    val base = displayName?.substringAfterLast('/')?.substringAfterLast('\\').orEmpty()
    val name = buildString(base.length) {
        for (ch in base) append(if (ch == ':' || ch.isISOControl()) '_' else ch)
    }
    return name.takeUnless { it.isBlank() || it == "." || it == ".." } ?: "file"
}

internal fun clearTransferCache(directory: File, idle: Boolean) {
    val root = directory.toPath()
    if (!idle || !Files.isDirectory(root, LinkOption.NOFOLLOW_LINKS)) return
    Files.walk(root).use { paths ->
        paths.skip(1).sorted(Comparator.reverseOrder()).forEach { Files.deleteIfExists(it) }
    }
}

internal suspend fun publishReceivedFiles(
    paths: List<String>,
    saved: MutableList<String>,
    publish: suspend (String) -> Unit,
    onFailure: (Exception) -> Unit,
) {
    for (path in paths) {
        try {
            publish(path)
            saved += path
        } catch (e: Exception) {
            if (e is kotlinx.coroutines.CancellationException) throw e
            onFailure(e)
        }
    }
}

private suspend fun copyStream(src: java.io.InputStream, out: java.io.OutputStream) {
    val buffer = ByteArray(64 * 1024)
    while (true) {
        coroutineContext.ensureActive()
        val count = src.read(buffer)
        if (count < 0) break
        out.write(buffer, 0, count)
    }
}

internal suspend fun publishWithRollback(
    copy: suspend () -> Unit,
    commit: () -> Boolean,
    delete: () -> Int,
    onDeleteFailed: () -> Unit = {},
) {
    try {
        copy()
        coroutineContext.ensureActive()
        check(commit())
    } catch (e: Exception) {
        try {
            if (delete() != 1) onDeleteFailed()
        } catch (cleanup: Exception) {
            e.addSuppressed(cleanup)
        }
        throw e
    }
}

internal inline fun acknowledgeAndCleanup(
    sendReceipt: () -> Boolean,
    cleanup: () -> Unit,
    onError: (Exception) -> Unit = {},
): Boolean = try {
    sendReceipt()
} catch (e: Exception) {
    onError(e)
    false
} finally {
    cleanup()
}

internal fun isUiForeground(
    ownerPresent: Boolean,
    ownerInForeground: Boolean,
    selfInForeground: Boolean,
    selfCleared: Boolean,
): Boolean = if (ownerPresent) ownerInForeground else (selfInForeground && !selfCleared)

private suspend fun publishFile(resolver: ContentResolver, file: File): Uri {
    val mime = fileMime(file.name)
    // Keep one copy. MediaStore indexes the original MIME type in Downloads for gallery apps.
    val uri = requireNotNull(resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, ContentValues().apply {
        put(MediaStore.MediaColumns.DISPLAY_NAME, file.name)
        put(MediaStore.MediaColumns.MIME_TYPE, mime)
        put(MediaStore.MediaColumns.RELATIVE_PATH, "Download/RemoteControl/")
        put(MediaStore.MediaColumns.IS_PENDING, 1)
    }))
    publishWithRollback(
        copy = {
            file.inputStream().use { src ->
                requireNotNull(resolver.openOutputStream(uri)).use { out -> copyStream(src, out) }
            }
        },
        commit = {
            resolver.update(uri, ContentValues().apply { put(MediaStore.MediaColumns.IS_PENDING, 0) }, null, null) == 1
        },
        delete = { resolver.delete(uri, null, null) },
        onDeleteFailed = { Log.w("RcViewModel", "Failed to delete rolled-back MediaStore entry") },
    )
    return uri
}

internal fun RcUiState.withDecodedFrame(activeToken: Long, frameToken: Long, width: Int, height: Int): RcUiState =
    if (frameToken != activeToken) this
    else copy(hasFirstFrame = true, streamMeta = streamMeta.copy(width = width, height = height))

data class ImeTargetEvent(val seq: Long, val field: Long)

class RcViewModel : ViewModel(), NativeCallback {
    private val _ui = MutableStateFlow(RcUiState())
    val ui: StateFlow<RcUiState> = _ui.asStateFlow()

    // Updated at 4–60 Hz, so they live outside [ui]: only the views showing them recompose.
    private val _devices = MutableStateFlow<List<DeviceItem>>(emptyList())
    val devices = _devices.asStateFlow()
    private val _hubAssets = MutableStateFlow(HubAssetsState())
    val hubAssets = _hubAssets.asStateFlow()
    private val _cursorVisual = MutableStateFlow(CursorVisualState())
    val cursorVisual = _cursorVisual.asStateFlow()
    private val _liveStats = MutableStateFlow(LiveStats())
    val liveStats: StateFlow<LiveStats> = _liveStats.asStateFlow()
    private val _hostCursor = MutableStateFlow(HostCursor())
    val hostCursor: StateFlow<HostCursor> = _hostCursor.asStateFlow()
    private val _virtualKbmProfiles = MutableStateFlow(VirtualKbmTemplates.builtinProfiles())
    val virtualKbmProfiles: StateFlow<List<KbmProfile>> = _virtualKbmProfiles.asStateFlow()
    private val _virtualKbmPillPositions = MutableStateFlow(KbmPillPositions())
    val virtualKbmPillPositions: StateFlow<KbmPillPositions> = _virtualKbmPillPositions.asStateFlow()
    private val _deletedKbmProfileName = MutableStateFlow<String?>(null)
    val deletedKbmProfileName: StateFlow<String?> = _deletedKbmProfileName.asStateFlow()
    private var kbmStore: VirtualKbmStore? = null
    @Volatile
    private var kbmReleaseHook: ((Boolean) -> Unit)? = null
    private val clearDeletedKbmName = Runnable { _deletedKbmProfileName.value = null }

    private val mainHandler = Handler(Looper.getMainLooper())
    private val ioExecutor = Executors.newCachedThreadPool { r ->
        Thread(r, "rc-ui-io").apply { isDaemon = true }
    }
    /** Foreground/background reach the engine in the order they happened. */
    private val lifecycleExecutor = Executors.newSingleThreadExecutor { r ->
        Thread(r, "rc-lifecycle").apply { isDaemon = true }
    }
    /** Serializes audio control JNI calls so rapid volume drags and option taps stay ordered. */
    private val audioExecutor = Executors.newSingleThreadExecutor { r ->
        Thread(r, "rc-audio-ctrl").apply { isDaemon = true }
    }
    /** Serializes session/view control JNI calls so connect/disconnect, focus, watch-windows, and quality stay ordered. */
    private val sessionCtrlExecutor = Executors.newSingleThreadExecutor { r ->
        Thread(r, "rc-session-ctrl").apply { isDaemon = true }
    }
    /** Decodes icon/thumbnail PNGs: the native thread that delivers them also forwards input. */
    private val imageExecutor = Executors.newSingleThreadExecutor { r ->
        Thread(r, "rc-image-decode").apply { isDaemon = true }
    }

    // Mutable caches stay under this lock; Compose receives immutable snapshots.
    private val visualLock = Any()
    private val glyphs = LinkedHashMap<Int, CursorGlyph>(64, 0.75f, true)
    private val icons = LinkedHashMap<String, ImageBitmap>(64, 0.75f, true)
    private val docks = LinkedHashMap<String, DockIconAsset>(64, 0.75f, true)
    private val thumbs = LinkedHashMap<Long, ImageBitmap>(32, 0.75f, true)
    private val pendingThumbs = LinkedHashMap<Long, ByteArray>()
    private var thumbWorkerActive = false
    private var decodingThumb: Long? = null
    private var cursorSelection = 0L
    private var localCursorOverride = false

    private fun <K, V> LinkedHashMap<K, V>.putLimited(key: K, value: V, limit: Int) {
        put(key, value)
        if (size > limit) keys.iterator().run { next(); remove() }
    }

    private fun beginSessionGeneration(): Long = synchronized(visualLock) {
        val token = sessionGen.incrementAndGet()
        mainHandler.removeCallbacks(privacyTimeout)
        glyphs.clear()
        icons.clear()
        docks.clear()
        thumbs.clear()
        pendingThumbs.clear()
        thumbWorkerActive = false
        decodingThumb = null
        localCursorOverride = false
        _cursorVisual.value = CursorVisualState()
        _hubAssets.value = HubAssetsState()
        token
    }

    internal fun trackpadRevealedCursor() = synchronized(visualLock) {
        localCursorOverride = !_cursorVisual.value.cursorVisible
    }

    private fun decodeImage(block: () -> Unit) {
        synchronized(visualLock) {
            if (!cleared) imageExecutor.execute(block)
        }
    }

    private val audioPlayer = AudioPlayer()
    private val pendingLiveVolume = AtomicInteger(-1)
    private val pendingLiveHostVolume = AtomicInteger(-1)
    private val sessionGen = AtomicLong(0L)
    private val imeTargetEvents = MutableSharedFlow<ImeTargetEvent>()
    val imeTargets = imeTargetEvents.asSharedFlow()

    // Called on the UI thread only. Zero is reserved for the viewer's local route reset.
    fun sendImeTapUp(): Long? {
        val st = _ui.value
        if (!appInForeground || st.layer != AppLayer.Fullscreen || st.sessionPhase != SessionPhase.Connected) return null
        imeSeq = if (imeSeq == 0xffff_ffffL) 1L else imeSeq + 1
        RcNative.nativeImeTapUp(sessionGen.get(), imeSeq)
        return imeSeq
    }

    fun sendImeProbe(x: Float, y: Float): Long? {
        val st = _ui.value
        if (!appInForeground || st.layer != AppLayer.Fullscreen || st.sessionPhase != SessionPhase.Connected) return null
        imeSeq = if (imeSeq >= Int.MAX_VALUE.toLong()) 1L else imeSeq + 1
        RcNative.nativeImeProbe(sessionGen.get(), imeSeq.toInt(), x, y)
        return imeSeq
    }

    override fun onImeTarget(sessionToken: Long, seq: Long, field: Long) {
        if (sessionGen.get() != sessionToken) return
        viewModelScope.launch(Dispatchers.Main.immediate) {
            if (sessionGen.get() == sessionToken) imeTargetEvents.emit(ImeTargetEvent(seq, field))
        }
    }

    private var clipboardSync: ClipboardSyncManager? = null

    private fun canSendClipboard(token: Long) =
        sessionGen.get() == token && appInForeground && _ui.value.sessionPhase == SessionPhase.Connected

    fun clipboardFocus(focused: Boolean) { clipboardSync?.focus(focused) }

    override fun onClipboard(sessionToken: Long, format: Int, data: ByteArray) {
        if (sessionGen.get() != sessionToken) return
        mainHandler.post {
            if (sessionGen.get() == sessionToken) clipboardSync?.remote(sessionToken, format, data)
        }
    }

    @Volatile
    private var appInForeground = true
    // UI monitor selection is optimistic; do not touch it until the host confirms the target.
    @Volatile private var confirmedTouchMonitor = -1

    @Volatile
    private var initialized = false

    private var appContext: Context? = null
    private var appUpdater: AppUpdater? = null

    internal val sharedItems = MutableStateFlow<SharedItems?>(null)
    internal val pendingFiles = MutableStateFlow<Map<String, PendingFiles>>(emptyMap())
    internal val receivingFiles = MutableStateFlow<Set<String>>(emptySet())
    internal val lastReceivedFile = MutableStateFlow<SavedFile?>(null)
    internal val textPreview = MutableStateFlow<ReceivedText?>(null)
    private val fileStrings get() = resolveRcStrings(ui.value.appLanguage)

    @Suppress("DEPRECATION")
    fun handleTransferIntent(context: Context, intent: Intent) {
        when (intent.action) {
            SessionService.VIEW_TEXT, SessionService.COPY_TEXT, SessionService.OPEN_TEXT -> {
                if (intent.component?.className != "${context.packageName}.TextAction") return
                val item = receivedTexts.value.notificationText(
                    intent.identifier, context.getSystemService(android.app.KeyguardManager::class.java)?.isKeyguardLocked,
                ) ?: return
                if (intent.action == SessionService.VIEW_TEXT) textPreview.value = item
                else useText(context, item, open = intent.action == SessionService.OPEN_TEXT)
                return
            }
            Intent.ACTION_SEND, Intent.ACTION_SEND_MULTIPLE -> Unit
            else -> return
        }
        sharedItems.value = null
        val share = try {
            val streams = if (intent.action == Intent.ACTION_SEND) {
                listOfNotNull(IntentCompat.getParcelableExtra(intent, Intent.EXTRA_STREAM, Uri::class.java))
            } else IntentCompat.getParcelableArrayListExtra(intent, Intent.EXTRA_STREAM, Uri::class.java).orEmpty()
            val clip = intent.clipData?.let { data -> List(data.itemCount) { data.getItemAt(it) } }.orEmpty()
            val supplied = streams.ifEmpty { clip.mapNotNull { it.uri } }
            val files = supplied.filter {
                it.scheme == "content" && it.authority?.substringAfterLast('@') != "${context.packageName}.update"
            }.distinct()
            val hasStreams = streams.isNotEmpty() || supplied.any { it.scheme == "content" }
            val text = sharedText(intent.action, hasStreams, intent.extras?.get(Intent.EXTRA_TEXT), clip.mapNotNull {
                it.text ?: it.uri?.toString()?.takeIf(::isWebLink)
            })
            SharedItems(files, text)
        } catch (_: RuntimeException) {
            showToast(fileStrings.fileUnreadable)
            return
        }
        when {
            share.text != null && !validTransferText(share.text) -> showToast(fileStrings.textInvalid)
            share.text == null && share.files.isEmpty() -> showToast(fileStrings.fileNoItems)
            else -> sharedItems.value = share
        }
    }

    internal fun useText(context: Context, item: ReceivedText, open: Boolean) {
        if (item !in receivedTexts.value || (open && !item.isLink)) return
        try {
            if (open) {
                context.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(item.text).normalizeScheme()))
            } else {
                requireNotNull(context.getSystemService(ClipboardManager::class.java)).setPrimaryClip(ClipData.newPlainText("text", item.text))
            }
        } catch (_: RuntimeException) {
            showToast(fileStrings.textActionFailed)
            return
        }
        receivedTexts.value -= item
        if (textPreview.value == item) textPreview.value = null
        SessionService.cancelText(context, item.notificationTag)
        fileScope.launch {
            val sent = withContext(Dispatchers.IO) {
                RcNative.nativeAcceptFiles(JSONObject().put("peer", item.peer).put("id", item.job)
                    .put("paths", JSONArray()).put("texts", JSONArray().put(item.id)).toString())
            }
            if (!sent) {
                queueReceivedTexts(listOf(item))
                showToast(fileStrings.textReceiptFailed)
            }
        }
    }

    internal fun dismissText(context: Context, item: ReceivedText) {
        if (item !in receivedTexts.value) return
        receivedTexts.value -= item
        if (textPreview.value?.id == item.id) textPreview.value = null
        SessionService.cancelText(context, item.notificationTag)
        fileScope.launch(Dispatchers.IO) {
            RcNative.nativeAcceptFiles(JSONObject().put("peer", item.peer).put("id", item.job)
                .put("paths", JSONArray()).put("texts", JSONArray().put(item.id)).toString())
        }
    }

    override fun onFilePending(json: String) {
        val value = JSONObject(json)
        val peer = value.getString("peer")
        val count = value.getInt("count")
        mainHandler.post {
            val previous = pendingFiles.value[peer]
            if (previous?.textPreview != null && previous.confirm) appContext?.let { SessionService.cancelText(it, previous.batch) }
            if (count == 0) {
                pendingFiles.value -= peer
                return@post
            }
            val offer = PendingFiles(value.getString("batch"), count, value.getLong("bytes"), value.getBoolean("confirm"),
                value.getInt("textCount"), value.optString("textPreview").takeIf { value.has("textPreview") })
            pendingFiles.value += peer to offer
            if (offer.textCount > 0) {
                if (!offer.confirm) receiveFiles(peer, offer, textOnly = true)
                else if (!activeUiForeground()) notifyText(peer, offer.batch, null)
            }
        }
    }

    private fun activeUiForeground(): Boolean {
        val owner = fileOwner?.get()
        return isUiForeground(owner != null, owner?.let { it.appInForeground && !it.cleared } == true, appInForeground, cleared)
    }

    private fun queueReceivedTexts(items: List<ReceivedText>) {
        receivedTexts.value += items
        val layer = fileUi?.ui?.value?.layer ?: ui.value.layer
        if (shouldNotifyText(activeUiForeground(), layer)) {
            items.forEach { notifyText(it.peer, it.notificationTag, it) }
        }
    }

    private fun notifyText(peer: String, tag: String, item: ReceivedText?) {
        val name = devices.value.firstOrNull { it.id == peer }?.name ?: peer.take(8)
        appContext?.let { SessionService.notifyText(it, fileStrings, name, tag, item) }
    }

    internal fun receiveFiles(peer: String, offer: PendingFiles, textOnly: Boolean = offer.textCount == offer.count) {
        if (pendingFiles.value[peer]?.batch != offer.batch || peer in receivingFiles.value) return
        if (offer.confirm && offer.textCount > 0) appContext?.let { SessionService.cancelText(it, offer.batch) }
        receivingFiles.value += peer
        startFiles(peer, batch = offer.batch, textOnly = textOnly) { _, dir, req ->
            req.put("batch", offer.batch).put("dest", dir?.absolutePath)
            null
        }
    }

    internal fun declineFiles(peer: String, offer: PendingFiles) {
        if (pendingFiles.value[peer]?.batch != offer.batch) return
        pendingFiles.value -= peer
        if (offer.textCount > 0) appContext?.let { SessionService.cancelText(it, offer.batch) }
        fileScope.launch(Dispatchers.IO) {
            RcNative.nativeDeclineFiles(JSONObject().put("peer", peer).put("batch", offer.batch).toString())
        }
    }

    internal fun sendText(peer: String, text: String): Boolean {
        val dev = devices.value.firstOrNull { it.id == peer }
        if (dev == null || !dev.isOnline) {
            showToast(fileStrings.fileTargetUnavailable(dev?.status ?: "offline"))
            return false
        }
        startFiles(peer, textOnly = true) { _, _, request -> request.put("text", text); null }
        return true
    }

    internal fun sendFiles(peer: String, items: List<Uri>) {
        if (items.isEmpty()) return
        val dev = devices.value.firstOrNull { it.id == peer }
        if (dev == null || !dev.isOnline) {
            showToast(fileStrings.fileTargetUnavailable(dev?.status ?: "offline"))
            return
        }
        startFiles(peer) { ctx, stage, request ->
            requireNotNull(stage)
            val sources = JSONArray()
            val selection = stageFileSelection(items, onSkip = { e ->
                Log.w(TAG, "File staging skipped an item: ${e.javaClass.simpleName}")
            }) { uri ->
                val displayName = ctx.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)
                    ?.use { if (it.moveToFirst()) it.getString(0) else null }
                val name = transferFileName(displayName)
                var copy = File(stage, name)
                var n = 1
                while (!copy.createNewFile()) {
                    val ext = File(name).extension.let { if (it.isEmpty()) "" else ".$it" }
                    copy = File(stage, "${name.removeSuffix(ext)} (${n++})$ext")
                }
                requireNotNull(ctx.contentResolver.openInputStream(uri)).use { src ->
                    copy.outputStream().use { out -> copyStream(src, out) }
                }
                sources.put(copy.absolutePath)
            }
            check(selection.staged > 0) { fileStrings.fileUnreadable }
            request.put("sources", sources)
            selection
        }
    }

    private fun startFiles(
        peer: String, batch: String? = null, textOnly: Boolean = false,
        prepare: suspend (Context, File?, JSONObject) -> SendSelection?,
    ) {
        val ctx = appContext ?: return
        val id = UUID.randomUUID().toString().replace("-", "")
        val stage = if (textOnly) null else File(ctx.cacheDir, "transfer/$id")
        fileStages[id] = FileStage(peer, stage, batch)
        if (stage != null) fileProgress.value += id to FileTransferProgress(
            peer, receiving = batch != null, phase = FileTransferPhase.Preparing,
        )
        fileWork.value++
        fileScope.launch {
            try {
                if (stage != null) cacheCleanup?.join()
                val dispatcher = if (batch == null && !textOnly) fileIo else Dispatchers.IO
                val (json, selection) = withContext(dispatcher) {
                    check(stage == null || stage.mkdirs()) { fileStrings.fileCacheError }
                    val request = JSONObject().put("peer", peer).put("id", id)
                    val counts = prepare(ctx, stage, request)
                    request.toString() to counts
                }
                // Publish the selection on Main before native can emit even an immediate receipt.
                if (selection != null) fileStages[id] = FileStage(peer, stage, batch, selection)
                val accepted = withContext(Dispatchers.IO) {
                    when {
                        batch != null -> RcNative.nativePullFiles(json)
                        textOnly -> RcNative.nativeSendFileText(json)
                        else -> RcNative.nativeSendFiles(json)
                    }
                }
                check(accepted) { fileStrings.fileStartError }
            } catch (e: Exception) {
                fileStages.remove(id)
                fileProgress.value -= id
                if (batch != null) receivingFiles.value -= peer
                finishFileWork()
                if (e !is kotlinx.coroutines.CancellationException) {
                    reportFileFailure("start (${e.javaClass.simpleName})", fileStrings.fileTransferError(e.message))
                }
                withContext(NonCancellable + Dispatchers.IO) { stage?.deleteRecursively() }
            }
        }
    }

    private fun reportFileFailure(operation: String, message: String) {
        Log.w(TAG, "File transfer failed: $operation")
        fileUi?.let {
            it.showToast(message)
            return
        }
        val ctx = appContext ?: return
        val manager = ctx.getSystemService(NotificationManager::class.java) ?: return
        if (!manager.areNotificationsEnabled()) return
        val channel = "transfer_failure"
        val title = fileStrings.fileFailed
        manager.createNotificationChannel(NotificationChannel(channel, title, NotificationManager.IMPORTANCE_DEFAULT))
        val open = PendingIntent.getActivity(
            ctx, 0, Intent(ctx, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        val notice = NotificationCompat.Builder(ctx, channel)
            .setSmallIcon(R.drawable.ic_stat_rc)
            .setContentTitle(title)
            .setVisibility(NotificationCompat.VISIBILITY_SECRET)
            .setAutoCancel(true)
            .setContentIntent(open)
            .build()
        try {
            manager.notify(7845, notice)
        } catch (e: SecurityException) {
            Log.w(TAG, "Cannot post transfer failure notification", e)
        }
    }

    private fun notifyFileComplete(id: String, title: String) {
        val ctx = appContext ?: return
        val manager = ctx.getSystemService(NotificationManager::class.java) ?: return
        if (!manager.areNotificationsEnabled()) return
        val en = fileStrings.isEn
        val channel = "file_transfer_success"
        val open = PendingIntent.getActivity(
            ctx, 0, Intent(ctx, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        try {
            manager.createNotificationChannel(NotificationChannel(
                channel, if (en) "File transfers" else "文件传输", NotificationManager.IMPORTANCE_DEFAULT,
            ))
            manager.notify("file_transfer:$id", 7846, NotificationCompat.Builder(ctx, channel)
                .setSmallIcon(R.drawable.ic_stat_rc)
                .setContentTitle(title)
                .setVisibility(NotificationCompat.VISIBILITY_SECRET)
                .setAutoCancel(true)
                .setContentIntent(open)
                .build())
        } catch (e: SecurityException) {
            Log.w(TAG, "Cannot post transfer completion notification", e)
        }
    }

    override fun onFileTransfersUpdated(json: String) {
        val data = JSONObject(json)
        val peer = data.getString("peer")
        val jobs = data.getJSONArray("jobs").let { a -> (0 until a.length()).map { a.getJSONObject(it) } }
        mainHandler.post {
            for (job in jobs) {
                val id = job.getString("id")
                val state = job.getString("state")
                val stage = fileStages[id]?.takeIf { it.peer == peer } ?: continue
                if (state == "queued" || state == "running") {
                    if (stage.dir != null) {
                        val done = job.optLong("bytesDone", -1).takeIf { it >= 0 }
                        val previous = fileProgress.value[id]
                        val previousDone = previous?.bytesDone
                        val sample = when {
                            done == null || (previousDone != null && done < previousDone) -> null
                            previousDone == null || done > previousDone -> android.os.SystemClock.elapsedRealtime()
                            else -> previous.lastByteChangeMs
                        }
                        fileProgress.value += id to FileTransferProgress(
                            peer = peer,
                            receiving = stage.pull,
                            phase = if (state == "queued") FileTransferPhase.Queued else FileTransferPhase.Transferring,
                            bytesDone = done,
                            bytesTotal = job.optLong("bytesTotal", -1).takeIf { it > 0 },
                            bytesPerSecond = job.optLong("bytesPerSecond", -1).takeIf { it >= 0 },
                            lastByteChangeMs = sample,
                        )
                    }
                    continue
                }
                if (state != "completed" && state != "failed" && state != "canceled") continue
                fileStages.remove(id)
                if (stage.pull && stage.dir != null && state == "completed") {
                    fileProgress.value[id]?.let { fileProgress.value += id to it.copy(phase = FileTransferPhase.Saving) }
                } else {
                    fileProgress.value -= id
                }
                fileScope.launch {
                    val saved = mutableListOf<String>()
                    try {
                        var failed = 0
                        if (stage.pull && stage.dir != null) {
                            val paths = job.optJSONArray("paths")?.let { a ->
                                List(a.length()) { a.getString(it) }
                            }.orEmpty()
                            val ctx = requireNotNull(appContext)
                            var first: SavedFile? = null
                            withContext(fileIo) {
                                val root = stage.dir.canonicalFile
                                publishReceivedFiles(paths, saved, publish = { path ->
                                    val file = File(path)
                                    check(file.parentFile?.canonicalFile == root && !java.nio.file.Files.isSymbolicLink(file.toPath()))
                                    val uri = publishFile(ctx.contentResolver, file)
                                    if (first == null) first = SavedFile(file.name, uri)
                                }, onFailure = { error ->
                                    Log.w(TAG, "File save failed: ${error.javaClass.simpleName}")
                                    failed++
                                })
                            }
                            if (first != null) lastReceivedFile.value = first
                        }
                        val error = job.optString("error").takeUnless { it.isEmpty() || it == "null" }
                        val notice = fileCompletionNotice(
                            state = state, fileJob = stage.dir != null, receiving = stage.pull,
                            transferError = error != null, saveFailures = failed, savedFiles = saved.size,
                            selection = stage.selection,
                        )
                        val noticeTitle = notice?.title(fileStrings.isEn)
                        if (noticeTitle != null) notifyFileComplete(id, noticeTitle)
                        when {
                            state == "failed" || (state != "canceled" && error != null) ->
                                reportFileFailure(if (stage.pull) "receive" else "send", fileStrings.fileTransferError(error))
                            failed > 0 -> reportFileFailure("save", fileStrings.fileSaveError(fileStrings.fileSkipped(failed)))
                            notice is FileCompletionNotice.PartialSend -> fileUi?.showToast(notice.title(fileStrings.isEn))
                            state == "completed" -> fileUi?.let { vm ->
                                if (!stage.pull || vm.ui.value.layer != AppLayer.Devices) vm.showToast(vm.fileStrings.fileComplete)
                            }
                        }
                    } finally {
                        val acknowledged = withContext(NonCancellable + Dispatchers.IO) {
                            acknowledgeAndCleanup(
                                sendReceipt = {
                                    !stage.pull || stage.dir == null || RcNative.nativeAcceptFiles(
                                        JSONObject().put("peer", peer).put("id", id).put("paths", JSONArray(saved)).toString(),
                                    )
                                },
                                cleanup = { stage.dir?.deleteRecursively() },
                                onError = { e -> Log.w(TAG, "File receipt failed: ${e.javaClass.simpleName}") },
                            )
                        }
                        if (stage.pull) {
                            val texts = job.optJSONArray("texts")
                            if (texts != null) {
                                val items = List(texts.length()) { index ->
                                    val entry = texts.getJSONObject(index)
                                    ReceivedText(peer, id, entry.getString("id"), entry.getString("text"))
                                }
                                queueReceivedTexts(items)
                            }
                            receivingFiles.value -= peer
                            val next = pendingFiles.value[peer]
                            if (next != null && next.batch != stage.batch && !next.confirm && next.textCount > 0) {
                                receiveFiles(peer, next, textOnly = true)
                            }
                        }
                        if (!acknowledged) reportFileFailure("receipt", fileStrings.textReceiptFailed)
                        fileProgress.value -= id
                        finishFileWork()
                    }
                }
            }
        }
    }

    private fun finishFileWork() {
        fileWork.value--
        if (cleared && fileWork.value == 0 && serviceDeviceName(ui.value) == null) {
            appContext?.let { SessionService.stopOrphaned(it) }
        }
    }

    /** Lives with the ViewModel so a download keeps going across activity recreation. */
    fun updater(context: Context): AppUpdater =
        appUpdater ?: AppUpdater(context).also { appUpdater = it }

    val decoder = VideoDecoder(
        sessionGen = sessionGen,
        onKeyOutput = { token, ticket -> RcNative.nativeKeyOutput(token, ticket) },
        onRequestKeyframe = { RcNative.nativeRequestKeyframe() },
        onOutputSizeChanged = { token, width, height ->
            mainHandler.post {
                _ui.update { it.withDecodedFrame(sessionGen.get(), token, width, height) }
            }
        },
        onDecodeError = { token, msg ->
            mainHandler.post { if (sessionGen.get() == token) showToast(msg) }
        },
        onHevcInitFailed = { token ->
            sessionCtrlExecutor.execute {
                if (sessionGen.get() == token && !RcNative.nativeFallbackToH264(token)) {
                    mainHandler.post {
                        if (sessionGen.get() == token) showToast(resolveRcStrings(ui.value.appLanguage).hevcRetryConnection)
                    }
                }
            }
        },
    )

    private var gamepadController: GamepadController? = null
    @Volatile
    private var autoUnlockSent: Boolean = false

    fun ensureInitialized(context: Context) {
        val appCtx = context.applicationContext
        appContext = appCtx
        _ui.update { it.copy(unlockVaultMeta = UnlockVault.listMeta(appCtx)) }
        if (gamepadController == null) {
            gamepadController = GamepadController(
                context = appCtx,
                onSendState = { gs -> sendGamepadState(gs) },
                onPhysicalCountChanged = { count ->
                    _ui.update { if (it.physicalGamepadCount == count) it else it.copy(physicalGamepadCount = count) }
                },
            ).also { it.start() }
        }
        if (kbmStore == null) {
            val store = VirtualKbmStore(appCtx)
            kbmStore = store
            _virtualKbmProfiles.value = store.profiles
            _virtualKbmPillPositions.value = store.pillPositions()
            _ui.update {
                it.copy(
                    virtualKbmActiveProfileId = store.currentProfile.id,
                    virtualKbmRiskNoticeAcknowledged = store.riskNoticeAcknowledged,
                )
            }
        }
        if (initialized) {
            scheduleLaunchScan()
            return
        }
        initialized = true
        if (cacheCleanup == null) {
            val idle = fileStages.isEmpty()
            cacheCleanup = fileScope.launch(Dispatchers.IO) {
                try {
                    clearTransferCache(File(appCtx.cacheDir, "transfer"), idle)
                } catch (e: Exception) {
                    Log.w(TAG, "Transfer cache cleanup failed: ${e.javaClass.simpleName}")
                }
            }
        }
        val savedShowStatsHud = loadShowStatsHud(appCtx)
        val modelName = buildDeviceName()
        val sp = appCtx.getSharedPreferences(SETTINGS_PREFS, Context.MODE_PRIVATE)
        clipboardSync = ClipboardSyncManager(appCtx, viewModelScope, ::canSendClipboard, { token, payload, _ ->
            sessionCtrlExecutor.execute {
                if (canSendClipboard(token)) {
                    RcNative.nativeSendClipboard(payload.format, payload.bytes)
                }
            }
        }, {}).also { it.enabled(true) }
        val customName = sp.getString("device_name", "").orEmpty()
        val themeMode = ThemeMode.fromPref(sp.getString("theme_mode", null))
        val appLanguage = AppLanguage.fromPref(sp.getString("app_language", null))
        val touchMode = TouchMode.fromPref(sp.getString("touch_mode", null))
        val fullscreenOrientation = FullscreenOrientation.fromPref(sp.getString("fullscreen_orientation", null))
        val feedbackPrefs = loadFeedbackPrefs(appCtx)
        _ui.update {
            it.copy(
                quality = QualityPrefs(showStatsHud = savedShowStatsHud),
                customName = customName,
                modelName = modelName,
                themeMode = themeMode,
                appLanguage = appLanguage,
                feedbackPrefs = feedbackPrefs,
                touchMode = touchMode,
                nativeMultiTouch = sp.getBoolean("native_multi_touch", false),
                fullscreenOrientation = fullscreenOrientation,
            )
        }
        val deviceName = customName.ifEmpty { modelName }
        val selfForm = if (appCtx.resources.configuration.smallestScreenWidthDp >= 600) 4 else 3
        updateMulticastLock(appCtx)
        lifecycleExecutor.execute {
            syncNativeLanguage()
            val initialKey = queryActiveNetwork(appCtx).key
            val err = RcNative.nativeInit(appCtx, appCtx.filesDir.absolutePath, deviceName, this)
            if (err.isNotEmpty()) {
                Log.e(TAG, "nativeInit failed: $err")
                _ui.update { it.copy(initError = err) }
                return@execute
            }
            val roomCode = sp.getString("et_room", "").orEmpty()
            val room = if (roomCode.isEmpty()) null else decodeRoom(roomCode)
            val installed = EasyTierPluginInstaller.installed(appCtx.filesDir)
            val enabled = installed && room != null && sp.getBoolean("et_enabled", false)
            RcNative.nativeSetEasyTier(if (enabled) roomCode else "")
            _ui.update { it.copy(easyTier = EasyTierState(installed, enabled, room = room)) }
            RcNative.nativeSetSelfForm(selfForm)
            val nativeRate = runCatching {
                AudioTrack.getNativeOutputSampleRate(AudioManager.STREAM_MUSIC)
            }.getOrDefault(48_000).takeIf { it > 0 } ?: 48_000
            RcNative.nativeSetAudioDeviceRate(nativeRate)
            // Only the fingerprint predates nativeInit. Never publish a pre-init snapshot.
            lastNetworkKey = initialKey
            refreshNetwork(appCtx, force = true)
        }
        scheduleLaunchScan()
        viewModelScope.launch {
            combine(
                ui.map { it.layer == AppLayer.Fullscreen && it.sessionPhase == SessionPhase.Connected }.distinctUntilChanged(),
                liveStats.map { it.pathKind == "direct" }.distinctUntilChanged(),
            ) { fullscreen, direct -> fullscreen && direct }
                .distinctUntilChanged().collect { updateMulticastLock(appCtx) }
        }
        watchNetwork(appCtx)
        watchSessionService(appCtx)
    }

    /** Set by the activity: asks for the notification permission (Android 13+) once a session starts. */
    var askNotificationPermission: (() -> Unit)? = null

    /** What 断开 in the notification does while this view model lives. */
    private val serviceDisconnect: () -> Unit = { mainHandler.post { disconnectAndReturnToDevices() } }

    /** Set once the activity is gone for good (e.g. swiped away); a session may still go on. */
    @Volatile
    private var cleared = false

    private fun watchSessionService(appCtx: Context) {
        SessionService.onDisconnect = serviceDisconnect
        viewModelScope.launch {
            combine(ui.map { serviceDeviceName(it) }, fileWork) { name, count ->
                name to (count > 0)
            }.distinctUntilChanged().collectLatest { (name, transferring) ->
                if (name != null || transferring) {
                    if (appInForeground) askNotificationPermission?.invoke()
                    SessionService.start(appCtx, name, transferring)
                } else {
                    // Keep the network a moment longer: in the background Android blocks it
                    // as soon as the service stops, and the session's close would be lost
                    // (the computer then waits for a timeout and keeps the permission).
                    delay(SessionService.STOP_DELAY_MS)
                    SessionService.stop(appCtx)
                }
            }
        }
    }

    /** The computer the foreground service is for, or null when no session is live. */
    private fun serviceDeviceName(st: RcUiState): String? {
        val live = st.sessionPhase == SessionPhase.Connecting ||
            st.sessionPhase == SessionPhase.WaitingConsent ||
            st.sessionPhase == SessionPhase.Connected ||
            st.sessionPhase == SessionPhase.Paused
        return st.activeDevice?.name?.takeIf { live }
    }

    /** The phone tells the native engine itself when the network changes (netwatch on Android can't). */
    private var networkCallback: ConnectivityManager.NetworkCallback? = null
    private var multicastLock: WifiManager.MulticastLock? = null
    private var lastNetworkKey: String? = null
    // onResume also scans, but must run nativeOnForeground to resume a retained engine.
    private val launchScan = Runnable { appContext?.let(::triggerScan) }
    private fun scheduleLaunchScan() {
        mainHandler.removeCallbacks(launchScan)
        mainHandler.postDelayed(launchScan, 300L)
    }

    private fun updateMulticastLock(ctx: Context) {
        val st = ui.value
        if (!appInForeground || (st.layer == AppLayer.Fullscreen &&
                st.sessionPhase == SessionPhase.Connected && liveStats.value.pathKind == "direct")) {
            releaseMulticastLock()
        } else {
            acquireMulticastLock(ctx)
        }
    }

    private val networkSettled = Runnable { onNetworkSettled() }

    /** Needed while in foreground so Wi-Fi hardware delivers Windows's UDP 47821 discovery queries. */
    private fun acquireMulticastLock(context: Context) {
        try {
            val lock = multicastLock ?: run {
                val wm = context.applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager
                    ?: return
                wm.createMulticastLock("rc-lan-discovery").apply { setReferenceCounted(false) }
                    .also { multicastLock = it }
            }
            if (!lock.isHeld) lock.acquire()
        } catch (e: Throwable) {
            Log.w(TAG, "acquireMulticastLock failed: ${e.message}")
        }
    }

    private fun releaseMulticastLock() {
        try {
            multicastLock?.takeIf { it.isHeld }?.release()
        } catch (e: RuntimeException) {
            Log.w(TAG, "releaseMulticastLock failed", e)
        }
    }

    private fun watchNetwork(appCtx: Context) {
        if (networkCallback != null) return
        val cm = appCtx.getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager ?: return
        val cb = object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) = networkMaybeChanged()
            override fun onLost(network: Network) = networkMaybeChanged()
            override fun onCapabilitiesChanged(network: Network, caps: NetworkCapabilities) =
                networkMaybeChanged()
            override fun onLinkPropertiesChanged(network: Network, props: LinkProperties) =
                networkMaybeChanged()
        }
        try {
            cm.registerDefaultNetworkCallback(cb, mainHandler)
            networkCallback = cb
        } catch (e: Throwable) {
            Log.w(TAG, "registerDefaultNetworkCallback failed: ${e.message}")
        }
    }

    /** Callbacks come in bursts during a switch; act once it has settled. */
    private fun networkMaybeChanged() {
        mainHandler.removeCallbacks(networkSettled)
        mainHandler.postDelayed(networkSettled, NETWORK_SETTLE_MS)
    }

    private fun onNetworkSettled() {
        val ctx = appContext ?: return
        lifecycleExecutor.execute { refreshNetwork(ctx) }
    }

    // Init, callbacks, foreground and manual refresh all read and publish on lifecycleExecutor.
    private fun refreshNetwork(ctx: Context, force: Boolean = false): Boolean {
        val net = queryActiveNetwork(ctx)
        _ui.update { if (it.proxyVpnActive == net.proxyVpnActive) it else it.copy(proxyVpnActive = net.proxyVpnActive) }
        val changed = net.key != lastNetworkKey
        if (!changed && !force) return false
        val (broadcasts, subnets) = collectLanBroadcastsAndSubnets(net.props)
        RcNative.nativeSetBroadcasts(broadcasts.joinToString(","))
        RcNative.nativeSetLocalSubnets(subnets.joinToString(","))
        lastNetworkKey = net.key
        if (changed) RcNative.nativeNetworkChanged()
        return changed
    }

    private class ActiveNetworkQuery(
        val props: LinkProperties?,
        val key: String,
        val proxyVpnActive: Boolean = false,
    )

    private fun isDefaultRouteVpn(caps: NetworkCapabilities?, props: LinkProperties?): Boolean {
        if (caps?.hasTransport(NetworkCapabilities.TRANSPORT_VPN) != true) return false
        if (props == null) return true
        val hasZeroDefault = props.routes.any { it.isDefaultRoute }
        val slash1V4 = props.routes
            .filter { it.destination.prefixLength == 1 && it.destination.address is Inet4Address }
            .mapNotNull { it.destination.address.hostAddress }
            .toSet()
        val slash1V6 = props.routes
            .filter { it.destination.prefixLength == 1 && it.destination.address is Inet6Address }
            .mapNotNull { it.destination.address.hostAddress }
            .toSet()
        return hasZeroDefault || slash1V4.size >= 2 || slash1V6.size >= 2
    }

    private fun queryActiveNetwork(context: Context): ActiveNetworkQuery {
        return try {
            val cm = context.getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager
                ?: return ActiveNetworkQuery(props = null, key = "")
            val active = cm.activeNetwork
                ?: return ActiveNetworkQuery(props = null, key = "none")
            val props = runCatching { cm.getLinkProperties(active) }
                .onFailure { Log.w(TAG, "getLinkProperties error: ${it.message}") }
                .getOrNull()
            val caps = runCatching { cm.getNetworkCapabilities(active) }
                .onFailure { Log.w(TAG, "getNetworkCapabilities error: ${it.message}") }
                .getOrNull()
            val isCellularOnly = caps != null &&
                caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) &&
                !caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) &&
                !caps.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET)
            val transports = listOf(
                NetworkCapabilities.TRANSPORT_WIFI,
                NetworkCapabilities.TRANSPORT_CELLULAR,
                NetworkCapabilities.TRANSPORT_ETHERNET,
                NetworkCapabilities.TRANSPORT_VPN,
            ).filter { caps?.hasTransport(it) == true }
            val addrs = props?.linkAddresses.orEmpty()
                .map { "${it.address.hostAddress}/${it.prefixLength}" }
                .sorted()
            val key = "$active|$transports|${props?.interfaceName}|$addrs"
            val lan = isActiveLan(props?.interfaceName, caps?.hasTransport(NetworkCapabilities.TRANSPORT_VPN) == true, isCellularOnly)
            ActiveNetworkQuery(
                props = props.takeIf { lan },
                key = key,
                proxyVpnActive = isDefaultRouteVpn(caps, props),
            )
        } catch (e: Throwable) {
            Log.w(TAG, "queryActiveNetwork error: ${e.message}")
            ActiveNetworkQuery(props = null, key = "")
        }
    }

    /** The app came back to the foreground: computers waiting out a redial backoff are tried now. */
    fun onForeground(context: Context) {
        appInForeground = true
        fileOwner = WeakReference(this)
        val appCtx = context.applicationContext
        mainHandler.removeCallbacks(launchScan)
        updateMulticastLock(appCtx)
        lifecycleExecutor.execute {
            refreshNetwork(appCtx, force = true)
            RcNative.nativeOnForeground()
        }
    }

    /** The app left the screen: the picture pauses; after 3 minutes the engine ends the session. */
    fun onBackground() {
        appInForeground = false
        mainHandler.removeCallbacks(launchScan)
        if (_ui.value.hostSupportsMultiTouch) sendTouchFrame(IntArray(0))
        onGamepadPause()
        releaseVirtualKbm(true)
        releaseMulticastLock()
        audioPlayer.stopAndRelease()
        lifecycleExecutor.execute { RcNative.nativeOnBackground() }
    }

    fun triggerScan(context: Context) {
        val appCtx = context.applicationContext
        lifecycleExecutor.execute {
            if (!refreshNetwork(appCtx, force = true)) RcNative.nativeTriggerScan()
        }
    }

    fun pasteCode(raw: String, showToastResult: Boolean = false) {
        val text = raw.trim()
        if (text.isEmpty()) {
            _ui.update { it.copy(pasteFeedback = PasteFeedback(false, fileStrings.pasteEmptyError)) }
            return
        }
        _ui.update { it.copy(pasteBusy = true, pasteFeedback = null) }
        ioExecutor.execute {
            val json = RcNative.nativePasteCode(text)
            val parsed = runCatching { JSONObject(json) }.getOrNull()
            val ok = parsed?.optBoolean("ok", false) ?: false
            val rawMsg = parsed?.optString("message", "").orEmpty()
            val msg = if (rawMsg.isEmpty()) fileStrings.pasteParseError else fileStrings.localizeNativeMessage(rawMsg)
            _ui.update {
                it.copy(
                    pasteBusy = false,
                    pasteFeedback = if (showToastResult) null else PasteFeedback(ok, msg),
                )
            }
            if (showToastResult) {
                showToast(msg)
            }
        }
    }

    fun clearPasteFeedback() {
        _ui.update { it.copy(pasteFeedback = null) }
    }

    /** Blank resets to the phone model. Takes effect on computers right away. */
    fun setDeviceName(raw: String) {
        val name = raw.replace(Regex("[\\t\\r\\n]"), " ").trim().take(MAX_NAME_LEN)
        val st = _ui.value
        val custom = if (name == st.modelName) "" else name
        if (custom == st.customName) return
        _ui.update { it.copy(customName = custom) }
        appContext?.getSharedPreferences(SETTINGS_PREFS, Context.MODE_PRIVATE)
            ?.edit()?.putString("device_name", custom)?.apply()
        val shown = custom.ifEmpty { st.modelName }
        ioExecutor.execute { RcNative.nativeSetDeviceName(shown) }
    }

    fun setThemeMode(mode: ThemeMode) {
        if (_ui.value.themeMode == mode) return
        _ui.update { it.copy(themeMode = mode) }
        appContext?.getSharedPreferences(SETTINGS_PREFS, Context.MODE_PRIVATE)
            ?.edit()?.putString("theme_mode", mode.prefValue)?.apply()
    }

    fun setAppLanguage(lang: AppLanguage) {
        if (_ui.value.appLanguage == lang) return
        _ui.update { it.copy(appLanguage = lang) }
        appContext?.getSharedPreferences(SETTINGS_PREFS, Context.MODE_PRIVATE)
            ?.edit()?.putString("app_language", lang.prefValue)?.apply()
        ioExecutor.execute { syncNativeLanguage() }
    }

    // Init and settings run on a cached pool. Always apply the latest choice in order.
    @Synchronized
    private fun syncNativeLanguage() {
        val lang = _ui.value.appLanguage
        RcNative.nativeSetLanguage(if (resolveRcStrings(lang).isEn) "en" else "zh")
    }

    fun rememberDevice(idHex: String) {
        ioExecutor.execute { RcNative.nativeRememberDevice(idHex) }
    }

    fun agreeRemember(idHex: String) {
        ioExecutor.execute { RcNative.nativeAgreeRemember(idHex) }
    }

    fun refuseRemember(idHex: String) {
        ioExecutor.execute { RcNative.nativeRefuseRemember(idHex) }
    }

    fun cancelRemember(idHex: String) {
        ioExecutor.execute { RcNative.nativeCancelRemember(idHex) }
    }

    fun forgetDevice(idHex: String) {
        ioExecutor.execute { RcNative.nativeForgetDevice(idHex) }
    }

    fun retryDevice(idHex: String) {
        ioExecutor.execute { RcNative.nativeRetryDevice(idHex) }
    }

    /** Sets a local display alias for a computer on this device; blank restores its original name. */
    fun renameDevice(idHex: String, alias: String) {
        val cleaned = alias.replace(Regex("[\\t\\r\\n]"), " ").trim().take(64)
        ioExecutor.execute { RcNative.nativeRenameDevice(idHex, cleaned) }
    }

    fun decodeRoom(code: String): EasyTierRoom? {
        val decoded = RcNative.nativeDecodeRoom(code)
        if (decoded.isEmpty()) return null
        val json = JSONObject(decoded)
        val p = json.getJSONArray("p")
        return EasyTierRoom(json.getString("n"), json.getString("s"), List(p.length()) { p.getString(it) })
    }

    fun saveRoom(room: EasyTierRoom, enable: Boolean): Boolean {
        val ctx = appContext ?: return false
        val normalized = room.copy(
            name = room.name.trim(),
            peers = room.peers.map(String::trim).filter(String::isNotEmpty).distinct(),
        )
        val json = JSONObject().put("n", normalized.name).put("s", normalized.password)
            .put("p", org.json.JSONArray(normalized.peers)).toString()
        val code = "rcet1:" + java.util.Base64.getUrlEncoder().withoutPadding().encodeToString(json.toByteArray())
        val valid = decodeRoom(code) != null
        val prefs = ctx.getSharedPreferences(SETTINGS_PREFS, Context.MODE_PRIVATE)
        if (!enable) {
            if (!RcNative.nativeSetEasyTier("")) return false
            prefs.edit().apply {
                if (valid) putString("et_room", code)
                putBoolean("et_enabled", false)
            }.apply()
            _ui.update { it.copy(easyTier = it.easyTier.copy(enabled = false, room = if (valid) normalized else it.easyTier.room)) }
            return true
        }
        if (!valid) return false
        prefs.edit().putString("et_room", code).apply()
        if (EasyTierPluginInstaller.installed(ctx.filesDir)) {
            if (!RcNative.nativeSetEasyTier(code)) return false
            prefs.edit().putBoolean("et_enabled", true).apply()
            _ui.update { it.copy(easyTier = it.easyTier.copy(installed = true, enabled = true, room = normalized)) }
            return true
        }
        if (_ui.value.easyTier.busy) return true
        _ui.update { it.copy(easyTier = it.easyTier.copy(op = EasyTierOp.Installing, error = null, room = normalized)) }
        viewModelScope.launch(Dispatchers.IO) {
            try {
                EasyTierPluginInstaller.install(ctx.filesDir)
                check(RcNative.nativeSetEasyTier(code))
                prefs.edit().putBoolean("et_enabled", true).apply()
                _ui.update { it.copy(easyTier = it.easyTier.copy(installed = true, enabled = true, op = EasyTierOp.Idle, error = null, room = normalized)) }
            } catch (e: Exception) {
                prefs.edit().putBoolean("et_enabled", false).apply()
                val exists = EasyTierPluginInstaller.installed(ctx.filesDir)
                val msg = if (_ui.value.appLanguage == com.rc.android.model.AppLanguage.En)
                    "EasyTier download or verification failed." else "EasyTier 插件下载或校验失败，请检查网络。"
                _ui.update { it.copy(easyTier = it.easyTier.copy(installed = exists, enabled = false, op = EasyTierOp.Idle, error = msg)) }
                showToast(msg)
            }
        }
        return true
    }

    fun installRoomPlugin(install: Boolean) {
        val ctx = appContext ?: return
        if (_ui.value.easyTier.busy) return
        val op = if (install) EasyTierOp.Installing else EasyTierOp.Uninstalling
        _ui.update { it.copy(easyTier = it.easyTier.copy(op = op, error = null)) }
        viewModelScope.launch(Dispatchers.IO) {
            try {
                if (install) {
                    EasyTierPluginInstaller.install(ctx.filesDir)
                    showToast(if (_ui.value.appLanguage == com.rc.android.model.AppLanguage.En)
                        "EasyTier plugin installed" else "EasyTier 插件已安装")
                } else {
                    check(RcNative.nativeSetEasyTier(""))
                    ctx.getSharedPreferences(SETTINGS_PREFS, Context.MODE_PRIVATE).edit().putBoolean("et_enabled", false).apply()
                    _ui.update { it.copy(easyTier = it.easyTier.copy(enabled = false)) }
                    EasyTierPluginInstaller.uninstall(ctx.filesDir)
                    showToast(if (_ui.value.appLanguage == com.rc.android.model.AppLanguage.En)
                        "EasyTier plugin uninstalled" else "EasyTier 插件已卸载")
                }
            } catch (e: Exception) {
                val msg = if (_ui.value.appLanguage == com.rc.android.model.AppLanguage.En)
                    if (install) "EasyTier download or verification failed." else "EasyTier uninstall failed."
                else
                    if (install) "EasyTier 插件下载或校验失败，请检查网络。" else "EasyTier 插件卸载失败。"
                _ui.update { it.copy(easyTier = it.easyTier.copy(error = msg)) }
                showToast(msg)
            } finally {
                val exists = EasyTierPluginInstaller.installed(ctx.filesDir)
                _ui.update { it.copy(easyTier = it.easyTier.copy(installed = exists, op = EasyTierOp.Idle)) }
            }
        }
    }

    /** `url` = "" clears the primary relay. */
    fun setPrimaryRelay(url: String) {
        ioExecutor.execute { RcNative.nativeSetPrimaryRelay(url) }
    }

    fun runNetworkCheck(context: Context, appVersion: String) {
        if (_ui.value.networkCheck is NetworkCheckPhase.Running) return
        val appCtx = context.applicationContext
        _ui.update { it.copy(networkCheck = NetworkCheckPhase.Running) }
        ioExecutor.execute {
            try {
                val envJson = collectNetworkEnvJson(appCtx, appVersion)
                val raw = RcNative.nativeDiagnoseNetwork(envJson)
                val report = parseNetworkCheckReport(raw)
                _ui.update { it.copy(networkCheck = NetworkCheckPhase.Done(report)) }
            } catch (e: Throwable) {
                Log.w(TAG, "runNetworkCheck failed", e)
                _ui.update {
                    it.copy(networkCheck = NetworkCheckPhase.Failed(e.message ?: "未知错误"))
                }
            }
        }
    }

    fun copyNetworkReport(context: Context) {
        val done = _ui.value.networkCheck as? NetworkCheckPhase.Done ?: return
        val text = done.report.plainText
        if (text.isBlank()) return
        val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
        cm?.setPrimaryClip(ClipData.newPlainText("network-report", text))
        showToast("已复制网络检测报告")
    }

    fun setNativeMultiTouch(enabled: Boolean) {
        _ui.update { it.copy(nativeMultiTouch = enabled) }
        appContext?.getSharedPreferences(SETTINGS_PREFS, Context.MODE_PRIVATE)
            ?.edit()?.putBoolean("native_multi_touch", enabled)?.apply()
    }

    fun setTouchMode(mode: TouchMode) {
        _ui.update { it.copy(touchMode = mode) }
        appContext?.getSharedPreferences(SETTINGS_PREFS, Context.MODE_PRIVATE)
            ?.edit()?.putString("touch_mode", mode.prefValue)?.apply()
    }

    fun setFullscreenOrientation(pref: FullscreenOrientation) {
        _ui.update { it.copy(fullscreenOrientation = pref) }
        appContext?.getSharedPreferences(SETTINGS_PREFS, Context.MODE_PRIVATE)
            ?.edit()?.putString("fullscreen_orientation", pref.prefValue)?.apply()
    }

    fun updateFeedbackPrefs(transform: (FeedbackPrefs) -> FeedbackPrefs) {
        var next = FeedbackPrefs()
        _ui.update { st ->
            next = transform(st.feedbackPrefs)
            if (next == st.feedbackPrefs) st else st.copy(feedbackPrefs = next)
        }
        appContext?.let { saveFeedbackPrefs(it, next) }
    }

    fun resetFeedbackPrefs() {
        updateFeedbackPrefs { FeedbackPrefs() }
    }

    private fun loadFeedbackPrefs(ctx: Context): FeedbackPrefs {
        val sp = ctx.getSharedPreferences(FeedbackPrefs.PREFS_NAME, Context.MODE_PRIVATE)
        return FeedbackPrefs.fromPrefReader(
            readBool = { key, default -> sp.getBoolean(key, default) },
            readString = { key -> sp.getString(key, null) },
        )
    }

    private fun saveFeedbackPrefs(ctx: Context, prefs: FeedbackPrefs) {
        ctx.getSharedPreferences(FeedbackPrefs.PREFS_NAME, Context.MODE_PRIVATE).edit()
            .putBoolean(FeedbackPrefs.KEY_TRACKPAD_RIPPLE, prefs.trackpadRipple)
            .putBoolean(FeedbackPrefs.KEY_TRACKPAD_HOLD_RING, prefs.trackpadHoldRing)
            .putString(FeedbackPrefs.KEY_TRACKPAD_HAPTIC, prefs.trackpadHaptic.prefValue)
            .putBoolean(FeedbackPrefs.KEY_DIRECT_RIPPLE, prefs.directRipple)
            .putBoolean(FeedbackPrefs.KEY_DIRECT_HOLD_RING, prefs.directHoldRing)
            .putString(FeedbackPrefs.KEY_DIRECT_HAPTIC, prefs.directHaptic.prefValue)
            .putString(FeedbackPrefs.KEY_NATIVE_TOUCH_HAPTIC, prefs.nativeTouchHaptic.prefValue)
            .putString(FeedbackPrefs.KEY_KEYBOARD_WHEEL_HAPTIC, prefs.keyboardWheelHaptic.prefValue)
            .putString(FeedbackPrefs.KEY_UI_HAPTIC, prefs.uiHaptic.prefValue)
            .putBoolean(FeedbackPrefs.KEY_SHOW_SCROLL_WHEEL, prefs.showScrollWheel)
            .putBoolean(FeedbackPrefs.KEY_SHOW_PAN_WHEEL, prefs.showPanWheel)
            .putBoolean(FeedbackPrefs.KEY_THREE_FINGER_AUTO_IME, prefs.threeFingerAutoIme)
            .putBoolean(FeedbackPrefs.KEY_TAP_TEXT_AUTO_IME, prefs.tapTextAutoIme)
            .apply()
    }

    fun connectToDevice(
        device: DeviceItem,
        screenWidthPx: Int,
        screenHeightPx: Int,
        screenHz: Int = 60,
    ) {
        autoUnlockSent = false
        val gen = beginSessionGeneration()
        clipboardSync?.session(null)
        decoder.resetSession(gen)
        audioPlayer.stopAndRelease()
        val phoneSpec = normalizePhoneDisplaySpec(screenWidthPx, screenHeightPx, screenHz)
        // Mobile users routinely zoom in to inspect desktop text: start at native resolution
        // up to 4K (avoiding blurry non-integer downscaling like 2560x1440 -> 2260x1272) while
        // keeping fit_w/fit_h > 0 so the host's AutoSize can still step down on slow links.
        val initFitW = 3840
        val initFitH = 2160
        val showStatsHud = _ui.value.quality.showStatsHud
        val devQuality = appContext?.let { loadDeviceQualityPrefs(it, device.id, showStatsHud) }
            ?: QualityPrefs(showStatsHud = showStatsHud)
        decoder.setActiveLayer(AppLayer.Hub.ordinal)
        _ui.update {
            it.withoutSession().copy(
                layer = AppLayer.Hub,
                activeDevice = device,
                sessionPhase = SessionPhase.Connecting,
                sessionMessage = "正在连接 ${device.name}…",
                phoneSpec = phoneSpec,
                quality = devQuality,
                // The host's Info says for sure; until then, what it was last time (no Windows UI flash for a Mac).
                hostMac = appContext?.let { loadHostMacHint(it, device.id) } ?: false,
            )
        }
        _liveStats.value = LiveStats()
        _hostCursor.value = HostCursor()
        val initRelayOnly = devQuality.relayOnly
        sessionCtrlExecutor.execute {
            val supportsHevc = VideoDecoder.supportsHevcDecoding()
            if (sessionGen.get() != gen) return@execute
            RcNative.nativeSetHevcSupported(supportsHevc)
            val err = RcNative.nativeConnect(
                device.id,
                initFitW,
                initFitH,
                60,
                initRelayOnly,
                screenWidthPx,
                screenHeightPx,
                screenHz,
                gen,
            )
            if (err.isEmpty()) {
                // Before the handshake goes out: the Hub preview starts at its low preset.
                sendHostQualityNow()
            } else {
                _ui.update { st ->
                    if (sessionGen.get() != gen) {
                        st
                    } else {
                        st.copy(
                            sessionPhase = SessionPhase.Error,
                            sessionMessage = err,
                        )
                    }
                }
            }
        }
    }

    fun reconnectActive(screenWidthPx: Int, screenHeightPx: Int, screenHz: Int = 60) {
        val dev = _ui.value.activeDevice ?: return
        connectToDevice(devices.value.firstOrNull { it.id == dev.id } ?: dev, screenWidthPx, screenHeightPx, screenHz)
    }

    fun enterFullscreen() {
        val st = _ui.value
        if (st.layer == AppLayer.Hub) {
            val needClearFocus = st.activeWindow != null
            decoder.setActiveLayer(AppLayer.Fullscreen.ordinal)
            _ui.update {
                it.copy(
                    layer = AppLayer.Fullscreen,
                    activeWindow = null,
                )
            }
            sessionCtrlExecutor.execute {
                if (needClearFocus) {
                    RcNative.nativeFocusWindow(0L)
                }
                sendWatchWindowsNow()
            }
            syncHostQuality()
        }
    }

    fun returnToHub() {
        val st = _ui.value
        if (st.layer == AppLayer.Fullscreen) {
            releaseVirtualKbm(false)
            val needRestore = st.activeWindow != null
            decoder.setActiveLayer(AppLayer.Hub.ordinal)
            _ui.update {
                it.copy(
                    layer = AppLayer.Hub,
                    activeWindow = null,
                )
            }
            sessionCtrlExecutor.execute {
                RcNative.nativeReleaseAll()
                if (needRestore) {
                    RcNative.nativeFocusWindow(0L)
                }
                sendWatchWindowsNow()
            }
            syncHostQuality()
        }
    }

    fun disconnectAndReturnToDevices() {
        val gen = beginSessionGeneration()
        clipboardSync?.session(null)
        releaseVirtualKbm(false)
        gamepadController?.disconnectAll()
        decoder.setActiveLayer(AppLayer.Devices.ordinal)
        decoder.resetSession(gen)
        audioPlayer.stopAndRelease()
        pendingLiveVolume.set(-1)
        pendingLiveHostVolume.set(-1)
        _ui.update { it.withoutSession() }
        _liveStats.value = LiveStats()
        _hostCursor.value = HostCursor()
        sessionCtrlExecutor.execute { RcNative.nativeDisconnect() }
    }

    fun openCreateVirtualDisplay(forNoDisplay: Boolean = false) {
        if (_ui.value.hostMac) return // A Mac host has no virtual displays.
        _ui.update {
            it.copy(
                createDisplayOpen = true,
                createDisplayForNoDisplay = forNoDisplay,
                vdisplayError = null,
            )
        }
    }

    fun dismissCreateVirtualDisplay() {
        _ui.update { st ->
            st.copy(
                createDisplayOpen = false,
                noDisplayDismissed = if (st.createDisplayForNoDisplay) true else st.noDisplayDismissed,
            )
        }
    }

    fun createVirtualDisplay(
        followController: Boolean,
        customWidth: Int,
        customHeight: Int,
        customHz: Int,
    ) {
        val st = _ui.value
        val devId = st.activeDevice?.id ?: return
        val spec = if (followController) {
            st.phoneSpec
        } else {
            PhoneDisplaySpec(
                width = (customWidth and 1.inv()).coerceAtLeast(2),
                height = (customHeight and 1.inv()).coerceAtLeast(2),
                hz = customHz.coerceIn(60, 240),
            )
        }
        val forNoDisp = st.createDisplayForNoDisplay
        _ui.update {
            it.copy(
                createDisplayOpen = false,
                vdisplayError = null,
                noDisplayDismissed = false,
            )
        }
        ioExecutor.execute {
            RcNative.nativeCreateVirtualDisplay(
                devId,
                followController,
                spec.width,
                spec.height,
                spec.hz,
                forNoDisp,
                forNoDisp,
            )
        }
    }

    fun closeVirtualDisplay(id: String) {
        if (id.isEmpty()) return
        _ui.update { it.copy(vdisplayError = null) }
        ioExecutor.execute { RcNative.nativeCloseVirtualDisplay(id) }
    }

    fun installVirtualDisplayDriver() {
        _ui.update { it.copy(vdisplayError = null) }
        ioExecutor.execute { RcNative.nativeInstallVirtualDisplayDriver() }
    }

    private val privacyTimeout = Runnable {
        val st = _ui.value
        if (st.pendingPrivacy != null) {
            _ui.update { it.copy(pendingPrivacy = null, privacyNotice = com.rc.android.ui.resolveRcStrings(st.appLanguage).privacyTimeout) }
        }
    }

    fun togglePrivacyScreen() {
        val token = sessionGen.get()
        val st = _ui.value
        if (st.sessionPhase != SessionPhase.Connected || !st.privacyAllowed || st.pendingPrivacy != null) return
        val next = !st.privacyScreen
        _ui.update { it.copy(privacyNotice = "", pendingPrivacy = next) }
        mainHandler.removeCallbacks(privacyTimeout)
        mainHandler.postDelayed(privacyTimeout, 15_000L)
        sessionCtrlExecutor.execute {
            if (sessionGen.get() == token) RcNative.nativeSetPrivacyScreen(next)
        }
    }

    fun toggleAutoPrivacy() {
        val token = sessionGen.get()
        val st = _ui.value
        if (!st.privacyAllowed) return
        val devId = st.activeDevice?.id ?: return
        val next = !st.vdisplayPref.autoPrivacy
        _ui.update { it.copy(vdisplayPref = it.vdisplayPref.copy(autoPrivacy = next)) }
        sessionCtrlExecutor.execute { RcNative.nativeSetAutoPrivacy(devId, token, next) }
    }

    fun setPrivacyOverlay(overlay: Boolean) {
        val token = sessionGen.get()
        val st = _ui.value
        if (st.hostMac || !st.privacyAllowed || st.privacyScreen || st.pendingPrivacy != null || st.vdisplayPref.privacyOverlay == overlay) return
        val devId = st.activeDevice?.id ?: return
        _ui.update { it.copy(vdisplayPref = it.vdisplayPref.copy(privacyOverlay = overlay)) }
        sessionCtrlExecutor.execute { RcNative.nativeSetPrivacyOverlay(devId, token, overlay) }
    }

    fun toggleLockOnDisconnect() {
        val token = sessionGen.get()
        val st = _ui.value
        if (!st.privacyAllowed || st.privacyScreen) return
        val devId = st.activeDevice?.id ?: return
        val next = !st.vdisplayPref.lockOnDisconnect
        _ui.update { it.copy(vdisplayPref = it.vdisplayPref.copy(lockOnDisconnect = next)) }
        sessionCtrlExecutor.execute { RcNative.nativeSetLockOnDisconnect(devId, token, next) }
    }

    fun setMonitorDpi(id: String, dpi: Int) {
        _ui.update { st ->
            val next = if (dpi == 0) st.sessionMonitorDpi - id else st.sessionMonitorDpi + (id to dpi)
            st.copy(sessionMonitorDpi = next)
        }
        val generation = sessionGen.get()
        sessionCtrlExecutor.execute {
            if (sessionGen.get() == generation) RcNative.nativeSetMonitorDpi(id, dpi)
        }
    }

    fun toggleRememberMonitorDpi() {
        val token = sessionGen.get()
        val st = _ui.value
        val devId = st.activeDevice?.id ?: return
        val next = !st.vdisplayPref.rememberMonitorDpi
        _ui.update { cur ->
            val nextSession = if (next) {
                cur.sessionMonitorDpi
            } else {
                cur.vdisplayPref.monitorDpi.filterValues { it != 0 } + cur.sessionMonitorDpi
            }
            val updatedDpi = if (next) {
                cur.vdisplayPref.monitorDpi + cur.sessionMonitorDpi.filterValues { it != 0 }
            } else {
                emptyMap()
            }
            cur.copy(
                sessionMonitorDpi = nextSession,
                vdisplayPref = cur.vdisplayPref.copy(
                    rememberMonitorDpi = next,
                    monitorDpi = updatedDpi,
                )
            )
        }
        sessionCtrlExecutor.execute { RcNative.nativeSetRememberMonitorDpi(devId, token, next) }
    }

    fun selectMonitor(index: Int) {
        if (_ui.value.currentMonitorIndex != index) {
            if (_ui.value.hostSupportsMultiTouch) sendTouchFrame(IntArray(0))
            decoder.markStreamSwitch(sessionGen.get())
        }
        _ui.update { it.copy(currentMonitorIndex = index, activeWindow = null) }
        ioExecutor.execute { RcNative.nativeSelectMonitor(index) }
    }

    fun focusWindow(window: RunningWindowItem) {
        val stNow = _ui.value
        val alreadyPreviewing = stNow.layer == AppLayer.Hub && stNow.activeWindow?.hwnd == window.hwnd
        if (window.monitor in stNow.monitors.indices && window.monitor != stNow.currentMonitorIndex) {
            if (stNow.hostSupportsMultiTouch) sendTouchFrame(IntArray(0))
            decoder.markStreamSwitch(sessionGen.get())
        }
        _ui.update { st ->
            val nextMonitor = if (window.monitor in st.monitors.indices) {
                window.monitor
            } else {
                st.currentMonitorIndex
            }
            // First tap brings the window to front for live preview in the Hub TV;
            // tapping the selected card again (or double-tapping) enters Fullscreen.
            val nextLayer = if (alreadyPreviewing && st.sessionPhase == SessionPhase.Connected) {
                AppLayer.Fullscreen
            } else {
                st.layer
            }
            st.copy(
                activeWindow = window,
                currentMonitorIndex = nextMonitor,
                layer = nextLayer,
            )
        }
        val inFullscreen = _ui.value.layer == AppLayer.Fullscreen
        decoder.setActiveLayer(_ui.value.layer.ordinal)
        sessionCtrlExecutor.execute {
            RcNative.nativeFocusWindow(window.hwnd)
            if (inFullscreen) {
                sendWatchWindowsNow()
            }
        }
        syncHostQuality()
    }

    fun moveWindowToMonitor(window: RunningWindowItem, monitorIndex: Int) {
        val targetIdx = monitorIndex.coerceIn(0, 255)
        _ui.update { st ->
            st.copy(
                windows = st.windows.map { w ->
                    if (w.hwnd == window.hwnd) w.copy(monitor = targetIdx, minimized = false) else w
                },
            )
        }
        sessionCtrlExecutor.execute {
            RcNative.nativeMoveWindowToMonitor(window.hwnd, targetIdx)
        }
    }

    fun setQuality(transform: (QualityPrefs) -> QualityPrefs) {
        val st = _ui.value
        val prev = st.quality
        val next = transform(prev)
        if (next == prev) return
        _ui.update { it.copy(quality = next) }
        appContext?.let { ctx ->
            if (next.showStatsHud != prev.showStatsHud) {
                saveShowStatsHud(ctx, next.showStatsHud)
            }
            val devId = st.activeDevice?.id
            if (!devId.isNullOrEmpty() && (
                    next.resPreset != prev.resPreset ||
                        next.fpsPreset != prev.fpsPreset ||
                        next.mbpsPreset != prev.mbpsPreset ||
                        next.yuv444 != prev.yuv444 ||
                        next.relayOnly != prev.relayOnly
                    )
            ) {
                saveDeviceQualityPrefs(ctx, devId, next)
            }
        }
        if (next.relayOnly != prev.relayOnly) {
            ioExecutor.execute { RcNative.nativeSetRelayOnly(next.relayOnly) }
        }
        if (next.resPreset != prev.resPreset ||
            next.fpsPreset != prev.fpsPreset ||
            next.mbpsPreset != prev.mbpsPreset ||
            next.yuv444 != prev.yuv444
        ) {
            syncHostQuality()
        }
    }

    fun toggleAudioEnabled() {
        val cur = _ui.value.audio
        val currentlyActive = cur.enabled && cur.volume > 0
        val nextEnabled = !currentlyActive
        val nextVol = if (nextEnabled) {
            if (cur.volume > 0) cur.volume else cur.lastNonzeroVol.coerceIn(1, 100)
        } else {
            cur.volume
        }
        _ui.update { st ->
            st.copy(audio = st.audio.copy(enabled = nextEnabled, volume = nextVol))
        }
        if (!nextEnabled) {
            audioPlayer.stopAndRelease()
        }
        audioExecutor.execute { RcNative.nativeToggleAudioEnabled() }
    }

    fun setAudioVolume(volume: Int, commit: Boolean) {
        val v = volume.coerceIn(0, 100)
        _ui.update { st ->
            val cur = st.audio
            val nextEnabled = v > 0
            val nextLastNz = if (v > 0) v else cur.lastNonzeroVol
            st.copy(
                audio = cur.copy(
                    enabled = nextEnabled,
                    volume = v,
                    lastNonzeroVol = nextLastNz,
                ),
            )
        }
        if (v == 0) {
            audioPlayer.stopAndRelease()
        }
        if (commit) {
            pendingLiveVolume.set(-1)
            audioExecutor.execute { RcNative.nativeSetAudioVolume(v, true) }
        } else {
            pendingLiveVolume.set(v)
            // One task per drag step on the FIFO executor: it sends the latest value, or
            // nothing when an earlier task already sent it.
            audioExecutor.execute {
                val latest = pendingLiveVolume.getAndSet(-1)
                if (latest >= 0) RcNative.nativeSetAudioVolume(latest, false)
            }
        }
    }

    fun setHostAudioVolume(volume: Int, commit: Boolean) {
        val v = volume.coerceIn(0, 100)
        _ui.update { st ->
            val cur = st.audio
            val nextLastNz = if (v > 0) v else cur.hostLastNonzeroVol
            st.copy(
                audio = cur.copy(
                    hostVolume = v,
                    hostLastNonzeroVol = nextLastNz,
                ),
            )
        }
        if (commit) {
            pendingLiveHostVolume.set(-1)
            audioExecutor.execute { RcNative.nativeSetHostAudioVolume(v, true) }
        } else {
            pendingLiveHostVolume.set(v)
            audioExecutor.execute {
                val latest = pendingLiveHostVolume.getAndSet(-1)
                if (latest >= 0) RcNative.nativeSetHostAudioVolume(latest, false)
            }
        }
    }

    fun toggleHostAudioMute() {
        pendingLiveHostVolume.set(-1)
        _ui.update { st ->
            val cur = st.audio
            val curDisp = cur.displayHostVolume
            if (curDisp > 0) {
                st.copy(
                    audio = cur.copy(
                        hostVolume = 0,
                        hostLastNonzeroVol = curDisp,
                    ),
                )
            } else {
                val restore = cur.hostLastNonzeroVol.coerceIn(1, 100)
                st.copy(
                    audio = cur.copy(
                        hostVolume = restore,
                        hostLastNonzeroVol = restore,
                    ),
                )
            }
        }
        audioExecutor.execute { RcNative.nativeToggleHostAudioMute() }
    }

    fun setAudioLossless(lossless: Boolean) {
        val cur = _ui.value.audio
        if (cur.lossless == lossless) return
        val next = cur.copy(lossless = lossless)
        _ui.update { it.copy(audio = next) }
        audioExecutor.execute { RcNative.nativeSetAudioOptions(next.lossless, next.channels) }
    }

    fun setAudioChannels(channels: Int) {
        val ch = if (channels == 1) 1 else 2
        val cur = _ui.value.audio
        if (cur.channels == ch) return
        val next = cur.copy(channels = ch)
        _ui.update { it.copy(audio = next) }
        audioExecutor.execute { RcNative.nativeSetAudioOptions(next.lossless, next.channels) }
    }

    private val watchWindowsLock = Any()

    /**
     * Keeps the host's window-thumbnail subscription aligned with the current layer:
     * Hub previews need full thumbnails, while Fullscreen turns them off. Reads the state
     * when it runs (under a lock) on [sessionCtrlExecutor] so rapid toggles converge cleanly.
     */
    private fun syncWatchWindows() {
        sessionCtrlExecutor.execute { sendWatchWindowsNow() }
    }

    private fun sendWatchWindowsNow() {
        synchronized(watchWindowsLock) {
            val mode = if (_ui.value.layer == AppLayer.Hub) {
                RcNative.WIN_WATCH_FULL
            } else {
                RcNative.WIN_WATCH_OFF
            }
            RcNative.nativeSetWatchWindows(mode)
        }
    }

    private val hostQualityLock = Any()

    /**
     * Tells the host which picture to stream for the current layer: the Hub's small live
     * preview gets a fixed low preset, Fullscreen gets the user's choice. Reads the state
     * when it runs (under a lock) so quick Hub/Fullscreen toggles always end on the latest.
     */
    private fun syncHostQuality() {
        sessionCtrlExecutor.execute { sendHostQualityNow() }
    }

    private fun sendHostQualityNow() {
        synchronized(hostQualityLock) {
            val st = _ui.value
            if (st.layer == AppLayer.Hub) {
                RcNative.nativeSetQuality(0, 0, HUB_PREVIEW_SHORT, HUB_PREVIEW_FPS, HUB_PREVIEW_KBPS, false, false)
                return
            }
            val q = st.quality
            val (fitW, fitH, shortSide) = when (q.resPreset) {
                0 -> Triple(3840, 2160, 0) // 自动：默认原生清晰度（上限 4K），弱网时电脑自动降档
                1 -> Triple(0, 0, 0)       // 原生：锁定原始分辨率不降档
                else -> Triple(0, 0, q.resPreset.coerceIn(480, 2160))
            }
            val autoFps = q.fpsPreset == 0
            val fps = if (autoFps) 60 else q.fpsPreset.coerceIn(15, 240)
            val kbps = if (q.mbpsPreset <= 0) 0 else q.mbpsPreset * 1000
            RcNative.nativeSetQuality(fitW, fitH, shortSide, fps, kbps, q.yuv444, autoFps)
        }
    }

    private fun loadShowStatsHud(ctx: Context): Boolean =
        ctx.getSharedPreferences(QUALITY_PREFS, Context.MODE_PRIVATE)
            .getBoolean("show_stats_hud", false)

    private fun saveShowStatsHud(ctx: Context, show: Boolean) {
        ctx.getSharedPreferences(QUALITY_PREFS, Context.MODE_PRIVATE).edit()
            .putBoolean("show_stats_hud", show)
            .apply()
    }

    private fun loadDeviceQualityPrefs(ctx: Context, deviceId: String, showStatsHud: Boolean): QualityPrefs {
        val sp = ctx.getSharedPreferences(QUALITY_PREFS, Context.MODE_PRIVATE)
        val prefix = deviceQualityPrefix(deviceId)
        val rawRes = sp.getInt("${prefix}res", 0)
        val rawFps = sp.getInt("${prefix}fps", 0)
        val rawMbps = sp.getInt("${prefix}mbps", 0)
        val rawYuv444 = sp.getBoolean("${prefix}yuv444", false)
        val rawRelayOnly = sp.getBoolean("${prefix}relay_only", false)
        return QualityPrefs(
            resPreset = if (rawRes in setOf(0, 1, 1440, 1080, 720)) rawRes else 0,
            fpsPreset = if (rawFps in setOf(0, 30, 60, 90, 120, 144)) rawFps else 0,
            mbpsPreset = if (rawMbps in setOf(0, 5, 10, 20, 40, 80)) rawMbps else 0,
            yuv444 = rawYuv444,
            relayOnly = rawRelayOnly,
            showStatsHud = showStatsHud,
        )
    }

    private fun saveDeviceQualityPrefs(ctx: Context, deviceId: String, q: QualityPrefs) {
        val prefix = deviceQualityPrefix(deviceId)
        ctx.getSharedPreferences(QUALITY_PREFS, Context.MODE_PRIVATE).edit()
            .putInt("${prefix}res", q.resPreset)
            .putInt("${prefix}fps", q.fpsPreset)
            .putInt("${prefix}mbps", q.mbpsPreset)
            .putBoolean("${prefix}yuv444", q.yuv444)
            .putBoolean("${prefix}relay_only", q.relayOnly)
            .apply()
    }

    /** Local input moves the cursor: draw the phone's own until the computer reports again. */
    internal fun hideHostCursor() {
        _hostCursor.update { it.copy(visible = false) }
    }

    fun sendMouseMove(normX: Float, normY: Float) {
        hideHostCursor()
        val x = (normX.coerceIn(0f, 1f) * 65535f).toInt()
        val y = (normY.coerceIn(0f, 1f) * 65535f).toInt()
        RcNative.nativeSendMouseMove(x, y)
    }

    fun sendMouseDelta(dx: Int, dy: Int) {
        if (dx != 0 || dy != 0) {
            hideHostCursor()
            RcNative.nativeSendMouseDelta(dx, dy)
        }
    }

    val externalMouseState = ExternalMouseState()

    fun sendMouseButton(button: Int, down: Boolean) {
        RcNative.nativeSendMouseButton(button, down)
    }

    fun recordMouseSecondaryOrBackMotion(nowMs: Long) {
        externalMouseState.recordSecondaryOrBackMotion(nowMs)
    }

    fun recordMouseForwardMotion(nowMs: Long) {
        externalMouseState.recordForwardMotion(nowMs)
    }

    fun handleMouseBackKey(isDown: Boolean, isRepeat: Boolean, nowMs: Long): Boolean =
        externalMouseState.handleMouseBackKey(isDown, isRepeat, nowMs, ::sendMouseButton)

    fun handleMouseForwardKey(isDown: Boolean, isRepeat: Boolean, nowMs: Long): Boolean =
        externalMouseState.handleMouseForwardKey(isDown, isRepeat, nowMs, ::sendMouseButton)

    private fun nativeTouchAllowed(st: RcUiState) = st.hostSupportsMultiTouch && appInForeground &&
        st.sessionPhase == SessionPhase.Connected && confirmedTouchMonitor >= 0 && confirmedTouchMonitor == st.currentMonitorIndex &&
        st.nativeMultiTouch && st.touchMode == TouchMode.Direct && st.layer == AppLayer.Fullscreen

    fun sendTouchFrame(words: IntArray) {
        val st = _ui.value
        if (!st.hostSupportsMultiTouch || (words.isNotEmpty() && !nativeTouchAllowed(st))) return
        RcNative.nativeSendTouchFrame(words)
    }

    fun sendPen(
        phase: Int,
        normX: Float,
        normY: Float,
        pressure: Float,
        tiltXDeg: Int = 0,
        tiltYDeg: Int = 0,
        flags: Int = 0,
    ) {
        hideHostCursor()
        val x = (normX.coerceIn(0f, 1f) * 65535f).toInt()
        val y = (normY.coerceIn(0f, 1f) * 65535f).toInt()
        val p = (pressure.coerceIn(0f, 1f) * 1024f).toInt()
        RcNative.nativeSendPen(phase, x, y, p, tiltXDeg, tiltYDeg, flags)
    }

    fun sendGamepadState(state: GamepadState) {
        if (_ui.value.gamepadDriverStatus == GDRIVER_UNKNOWN) return
        RcNative.nativeSendGamepadState(
            state.slot,
            state.activeMask,
            state.buttons,
            state.lt,
            state.rt,
            state.lx,
            state.ly,
            state.rx,
            state.ry,
        )
    }

    fun installGamepadDriver() {
        _ui.update { it.copy(gamepadDriverBannerDismissed = false) }
        ioExecutor.execute { RcNative.nativeInstallGamepadDriver() }
    }

    fun dismissGamepadDriverBanner() {
        _ui.update { it.copy(gamepadDriverBannerDismissed = true) }
    }

    fun setVirtualGamepadOpen(open: Boolean) {
        if (open && _ui.value.gamepadDriverStatus == GDRIVER_UNKNOWN) {
            val strings = com.rc.android.ui.resolveRcStrings(_ui.value.appLanguage)
            val isEn = strings.gamepadDriverInstalled.any { it in 'a'..'z' }
            showToast(
                if (isEn) "Remote PC is on an older version; update it to use gamepad"
                else "对方电脑版本较旧，请先更新电脑端以支持手柄"
            )
            return
        }
        if (open && _ui.value.virtualKbmOpen) {
            releaseVirtualKbm(true)
        }
        _ui.update {
            it.copy(
                virtualGamepadOpen = open,
                virtualKbmOpen = if (open) false else it.virtualKbmOpen,
            )
        }
        gamepadController?.setVirtualActive(open)
    }

    fun registerKbmReleaseHook(hook: ((Boolean) -> Unit)?) {
        kbmReleaseHook = hook
    }

    fun releaseVirtualKbm(sendWireReleaseAll: Boolean = true) {
        kbmReleaseHook?.invoke(sendWireReleaseAll)
    }

    private fun requireKbmStore(): VirtualKbmStore =
        kbmStore ?: VirtualKbmStore(appContext).also { kbmStore = it }

    private fun syncKbmStore(store: VirtualKbmStore) {
        _virtualKbmProfiles.value = store.profiles
        _ui.update { it.copy(virtualKbmActiveProfileId = store.currentProfile.id) }
    }

    fun acknowledgeVirtualKbmRiskNotice() {
        requireKbmStore().acknowledgeRiskNotice()
        _ui.update { it.copy(virtualKbmRiskNoticeAcknowledged = true) }
    }

    fun setVirtualKbmOpen(open: Boolean) {
        if (!open) {
            releaseVirtualKbm(true)
        } else if (_ui.value.virtualGamepadOpen) {
            gamepadController?.setVirtualActive(false)
        }
        _ui.update {
            it.copy(
                virtualKbmOpen = open,
                virtualGamepadOpen = if (open) false else it.virtualGamepadOpen,
            )
        }
    }

    fun selectKbmProfile(id: String) {
        releaseVirtualKbm(true)
        val store = requireKbmStore()
        store.select(id)
        syncKbmStore(store)
    }

    fun setKbmCameraMode(mode: KbmCameraMode) {
        releaseVirtualKbm(true)
        val store = requireKbmStore()
        val cur = store.currentProfile
        store.updateSettings(cur.id, mode, cur.sensitivity, cur.opacity)
        syncKbmStore(store)
    }

    fun setVirtualKbmBlankTapMode(mode: KbmBlankTapMode) {
        releaseVirtualKbm(true)
        val store = requireKbmStore()
        store.updateBlankTapMode(mode)
        syncKbmStore(store)
    }

    fun saveVirtualKbmPillPos(isPortrait: Boolean, pos: KbmPillPos) {
        val store = requireKbmStore()
        store.savePillPos(isPortrait, pos)
        _virtualKbmPillPositions.value = store.pillPositions()
    }

    fun setKbmSensitivity(sensitivity: Float) {
        val store = requireKbmStore()
        val cur = store.currentProfile
        store.updateSettings(cur.id, cur.cameraMode, sensitivity, cur.opacity)
        syncKbmStore(store)
    }

    fun setKbmOpacity(opacity: Float) {
        val store = requireKbmStore()
        val cur = store.currentProfile
        store.updateSettings(cur.id, cur.cameraMode, cur.sensitivity, opacity)
        syncKbmStore(store)
    }

    fun setVirtualKbmGyro(mode: KbmGyroMode, sensitivity: Float) {
        val store = requireKbmStore()
        store.updateGyro(mode, sensitivity)
        syncKbmStore(store)
    }

    fun setKbmGyroMode(mode: KbmGyroMode) {
        val store = requireKbmStore()
        setVirtualKbmGyro(mode, store.currentProfile.gyroSensitivity)
    }

    fun setKbmGyroSensitivity(sensitivity: Float) {
        val store = requireKbmStore()
        setVirtualKbmGyro(store.currentProfile.gyroMode, sensitivity)
    }

    fun saveKbmLayout(isPortrait: Boolean, controls: List<KbmControl>) {
        val store = requireKbmStore()
        val suffix = resolveRcStrings(_ui.value.appLanguage).kbmStrings.customSuffix
        store.updateLayout(store.currentProfile.id, isPortrait, controls, suffix)
        syncKbmStore(store)
    }

    fun createKbmProfile() {
        val store = requireKbmStore()
        val s = resolveRcStrings(_ui.value.appLanguage).kbmStrings
        val idx = store.profiles.count { !it.builtin } + 1
        store.create("${s.newProfile} $idx")
        syncKbmStore(store)
    }

    fun renameKbmProfile(id: String, name: String) {
        val store = requireKbmStore()
        store.rename(id, name)
        syncKbmStore(store)
    }

    fun duplicateKbmProfile(id: String) {
        val store = requireKbmStore()
        val suffix = resolveRcStrings(_ui.value.appLanguage).kbmStrings.customSuffix
        store.duplicate(id, suffix)
        syncKbmStore(store)
    }

    fun deleteKbmProfile(id: String) {
        val store = requireKbmStore()
        val targetName = store.profiles.find { it.id == id }?.name ?: return
        if (store.currentProfile.id == id) releaseVirtualKbm(true)
        if (store.delete(id)) {
            syncKbmStore(store)
            _deletedKbmProfileName.value = targetName
            mainHandler.removeCallbacks(clearDeletedKbmName)
            mainHandler.postDelayed(clearDeletedKbmName, 3000L)
        }
    }

    fun undoDeleteKbmProfile() {
        val store = requireKbmStore()
        mainHandler.removeCallbacks(clearDeletedKbmName)
        _deletedKbmProfileName.value = null
        if (store.undoDelete()) {
            syncKbmStore(store)
        }
    }

    fun exportKbmShareCode(profile: KbmProfile): String = VirtualKbmCodec.encodeShareCode(profile)

    fun importKbmShareCode(raw: String): KbmImportResult {
        val store = requireKbmStore()
        val result = store.importShareCode(raw)
        if (result is KbmImportResult.Success) {
            releaseVirtualKbm(true)
            syncKbmStore(store)
        }
        return result
    }

    fun updateVirtualGamepad(
        buttons: Int,
        lt: Int,
        rt: Int,
        lx: Int,
        ly: Int,
        rx: Int,
        ry: Int,
    ) {
        gamepadController?.updateVirtualState(buttons, lt, rt, lx, ly, rx, ry)
    }

    fun handleGamepadKeyEvent(event: KeyEvent): Boolean {
        val st = _ui.value
        if (st.layer != AppLayer.Fullscreen || st.sessionPhase != SessionPhase.Connected) return false
        return gamepadController?.onKeyEvent(event) == true
    }

    fun handleGamepadMotionEvent(event: MotionEvent): Boolean {
        val st = _ui.value
        if (st.layer != AppLayer.Fullscreen || st.sessionPhase != SessionPhase.Connected) return false
        return gamepadController?.onGenericMotionEvent(event) == true
    }

    fun onGamepadPause() {
        gamepadController?.disconnectAll()
        _ui.update { if (it.virtualGamepadOpen) it.copy(virtualGamepadOpen = false) else it }
    }

    fun sendWheel(delta: Int, horizontal: Boolean = false) {
        RcNative.nativeSendWheel(delta, horizontal)
    }

    // Input calls only queue a message: they run right here so keys, text and
    // sticky-modifier releases reach the host in the order they were made.
    fun releaseAllInput() {
        releaseVirtualKbm(false)
        externalMouseState.releaseAll(::sendMouseButton)
        RcNative.nativeReleaseAll()
    }

    fun sendText(text: String) {
        if (text.isNotEmpty()) {
            RcNative.nativeSendText(text)
        }
    }

    fun saveUnlockCredential(hostId: String, secret: String, isPin: Boolean, auto: Boolean): Boolean {
        val ctx = appContext ?: return false
        val en = _ui.value.appLanguage == com.rc.android.model.AppLanguage.En
        val ok = UnlockVault.save(ctx, hostId, secret, isPin, auto)
        if (ok) {
            _ui.update { it.copy(unlockVaultMeta = UnlockVault.listMeta(ctx)) }
            showToast(if (en) "Unlock credential saved securely" else "已加密保存解锁凭据")
        } else {
            showToast(if (en) "Failed to save unlock credential" else "保存解锁凭据失败")
        }
        return ok
    }

    fun setUnlockAuto(hostId: String, auto: Boolean) {
        val ctx = appContext ?: return
        if (UnlockVault.setAuto(ctx, hostId, auto)) {
            _ui.update { it.copy(unlockVaultMeta = UnlockVault.listMeta(ctx)) }
        }
    }

    fun clearUnlockCredential(hostId: String) {
        val ctx = appContext ?: return
        val en = _ui.value.appLanguage == com.rc.android.model.AppLanguage.En
        if (UnlockVault.remove(ctx, hostId)) {
            _ui.update { it.copy(unlockVaultMeta = UnlockVault.listMeta(ctx)) }
            showToast(if (en) "Unlock credential cleared" else "已清除解锁凭据")
        }
    }

    fun requestManualUnlock() {
        val ctx = appContext ?: return
        val en = _ui.value.appLanguage == com.rc.android.model.AppLanguage.En
        val devId = _ui.value.activeDevice?.id ?: return
        val entry = UnlockVault.decrypt(ctx, devId)
        if (entry == null) {
            showToast(if (en) "No unlock credential saved for this device" else "尚未为该设备保存解锁凭据")
            return
        }
        val (secret, meta) = entry
        sessionCtrlExecutor.execute {
            RcNative.nativeSendUnlock(secret, meta.isPin, false)
        }
    }

    fun sendKey(scan: Int, down: Boolean) {
        RcNative.nativeSendKey(scan, down)
    }

    fun tapKey(scan: Int) {
        RcNative.nativeSendKey(scan, true)
        RcNative.nativeSendKey(scan, false)
    }

    fun tapChord(modScan: Int, keyScan: Int) {
        RcNative.nativeSendKey(modScan, true)
        RcNative.nativeSendKey(keyScan, true)
        RcNative.nativeSendKey(keyScan, false)
        RcNative.nativeSendKey(modScan, false)
    }

    fun attachSurface(layer: AppLayer, surface: Surface) {
        decoder.attachSurface(layer.ordinal, surface)
    }

    fun detachSurface(layer: AppLayer, surface: Surface) {
        decoder.detachSurface(layer.ordinal, surface)
    }

    fun showToast(message: String) {
        _ui.update { it.copy(toastMessage = message) }
        mainHandler.removeCallbacks(clearToastRunnable)
        mainHandler.postDelayed(clearToastRunnable, 2400L)
    }

    private val clearToastRunnable = Runnable {
        _ui.update { it.copy(toastMessage = null) }
    }

    // ---- NativeCallback (invoked from Rust Tokio/worker threads) ----

    override fun onDevicesUpdated(devicesJson: String) {
        val parsed = runCatching { JSONObject(devicesJson) }.getOrNull() ?: return
        val localId = parsed.optString("device_id", "")
        val ownRelayCount = parsed.optInt("own_relay_count", 0)
        val relayArr = parsed.optJSONArray("own_relays") ?: JSONArray()
        val ownRelays = (0 until relayArr.length()).mapNotNull { i ->
            relayArr.optJSONObject(i)?.let { OwnRelay(it.optString("url"), it.optString("host"), it.optBoolean("primary")) }
        }
        val arr = parsed.optJSONArray("devices") ?: JSONArray()
        val list = ArrayList<DeviceItem>(arr.length())
        for (i in 0 until arr.length()) {
            val o = arr.optJSONObject(i) ?: continue
            list.add(
                DeviceItem(
                    id = o.optString("id"),
                    shortId = o.optString("short_id"),
                    name = o.optString("name"),
                    form = o.optString("form", ""),
                    status = o.optString("status"),
                    rttMs = o.optInt("rtt_ms"),
                    path = o.optString("path"),
                    onLan = o.optBoolean("on_lan"),
                    remembered = o.optBoolean("remembered"),
                    hasSelfHostedRelay = o.optBoolean("has_self_hosted_relay", false),
                    ask = o.optString("ask", "none"),
                    error = o.optString("error"),
                ),
            )
        }
        _devices.value = list
        _ui.update { st ->
            // Lobby RTT/status churn belongs to devices; session UI only follows these attributes.
            val updatedActive = st.activeDevice?.let { cur ->
                val fresh = list.find { it.id == cur.id }
                if (fresh != null && (fresh.name != cur.name || fresh.hasSelfHostedRelay != cur.hasSelfHostedRelay)) fresh else cur
            }
            st.copy(
                localDeviceId = localId,
                ownRelayCount = ownRelayCount,
                ownRelays = ownRelays,
                activeDevice = updatedActive,
            )
        }
    }

    private fun maybeAutoOpenNoDisplay(st: RcUiState): RcUiState {
        val shouldOpen = st.sessionPhase == SessionPhase.Connected &&
            !st.hostMac &&
            st.hintCode == HINT_NO_DISPLAY &&
            st.vdriverStatus == VDRIVER_INSTALLED &&
            !st.vdisplayPref.hasAuto &&
            !st.noDisplayDismissed &&
            !st.createDisplayOpen
        return if (shouldOpen) {
            st.copy(createDisplayOpen = true, createDisplayForNoDisplay = true)
        } else {
            st
        }
    }

    override fun onSessionState(sessionToken: Long, state: String, message: String) {
        if (sessionGen.get() != sessionToken) return
        val phase = when (state) {
            "connecting" -> SessionPhase.Connecting
            "waiting_consent" -> SessionPhase.WaitingConsent
            "connected" -> SessionPhase.Connected
            "paused" -> SessionPhase.Paused
            "disconnected" -> SessionPhase.Disconnected
            "error" -> SessionPhase.Error
            else -> SessionPhase.Idle
        }
        // Fullscreen shows nothing about a lost session: the hub says why and offers to reconnect.
        val leave = (phase == SessionPhase.Disconnected || phase == SessionPhase.Error) &&
            _ui.value.layer == AppLayer.Fullscreen
        val resetGamepad = phase != SessionPhase.Connected && phase != SessionPhase.Paused
        if (resetGamepad) confirmedTouchMonitor = -1
        if (phase == SessionPhase.Paused && _ui.value.hostSupportsMultiTouch) sendTouchFrame(IntArray(0))
        _ui.update { st ->
            maybeAutoOpenNoDisplay(
                st.copy(
                    sessionPhase = phase,
                    hostSupportsMultiTouch = if (phase == SessionPhase.Connected || phase == SessionPhase.Paused) st.hostSupportsMultiTouch else false,
                    pendingPrivacy = if (phase == SessionPhase.Connected) st.pendingPrivacy else null,
                    sessionMessage = message,
                    layer = if (leave) AppLayer.Hub else st.layer,
                    activeWindow = if (leave) null else st.activeWindow,
                    virtualGamepadOpen = if (resetGamepad) false else st.virtualGamepadOpen,
                    virtualKbmOpen = if (resetGamepad) false else st.virtualKbmOpen,
                    gamepadDriverStatus = if (resetGamepad) GDRIVER_UNKNOWN else st.gamepadDriverStatus,
                    gamepadDriverError = if (resetGamepad) "" else st.gamepadDriverError,
                    remoteRelativeMouse = if (phase == SessionPhase.Connected) st.remoteRelativeMouse else false,
                ),
            )
        }
        mainHandler.post {
            if (phase != SessionPhase.Connected) releaseVirtualKbm(false)
            if (sessionGen.get() == sessionToken) {
                clipboardSync?.session(sessionToken.takeIf {
                    phase == SessionPhase.Connected || phase == SessionPhase.Paused
                })
                if (phase == SessionPhase.Connected) clipboardSync?.resume()
            }
        }
        if (leave && !cleared) {
            runCatching { decoder.setActiveLayer(AppLayer.Hub.ordinal) }
        }
        if (phase != SessionPhase.Connected && phase != SessionPhase.Paused) {
            _liveStats.value = LiveStats()
        }
        if (cleared) {
            // Nothing shows this session any more: once it ends, only its service is left.
            if (serviceDeviceName(_ui.value) == null) {
                appContext?.let { SessionService.stopOrphaned(it) }
            }
            return
        }
        if (phase == SessionPhase.Connected) {
            syncHostQuality()
            syncWatchWindows()
        } else {
            audioPlayer.stopAndRelease()
        }
    }

    override fun onStreamInfo(sessionToken: Long, width: Int, height: Int, encoder: String, fps: Int, maxKbps: Int) {
        if (sessionGen.get() != sessionToken) return
        decoder.onStreamInfo(sessionToken)
        _ui.update { st ->
            if (sessionGen.get() != sessionToken) return@update st
            // Once video is live, let VideoDecoder.onOutputSizeChanged drive rendered width/height
            // atomically when the new monitor's decoded frame hits SurfaceTexture (prevents
            // stretching the previous monitor's frame to the new monitor's aspect ratio).
            val nextW = if (st.hasFirstFrame) st.streamMeta.width else width.coerceAtLeast(1)
            val nextH = if (st.hasFirstFrame) st.streamMeta.height else height.coerceAtLeast(1)
            st.copy(
                streamMeta = StreamMeta(
                    width = nextW,
                    height = nextH,
                    encoder = encoder,
                    fps = fps,
                    maxKbps = maxKbps,
                ),
            )
        }
    }

    override fun onMonitors(sessionToken: Long, monitorsJson: String, currentIndex: Int) {
        if (sessionGen.get() != sessionToken) return
        val arr = runCatching { JSONArray(monitorsJson) }.getOrNull() ?: return
        val list = ArrayList<MonitorInfo>(arr.length())
        for (i in 0 until arr.length()) {
            val o = arr.optJSONObject(i) ?: continue
            list.add(
                MonitorInfo(
                    index = o.optInt("index", i),
                    name = o.optString("name"),
                    id = o.optString("id"),
                    x = o.optInt("x"),
                    y = o.optInt("y"),
                    width = o.optInt("width"),
                    height = o.optInt("height"),
                    primary = o.optBoolean("primary"),
                    rotation = o.optInt("rotation"),
                    hz = o.optInt("hz", 60),
                    isVirtual = o.optBoolean("is_virtual", false),
                    kind = o.optInt("kind", 0),
                    slot = o.optInt("slot", 0),
                    dpiPercent = o.optInt("dpi_percent"),
                    dpiSteps = o.optJSONArray("dpi_steps")?.let { steps ->
                        List(steps.length()) { steps.getInt(it) }
                    }.orEmpty(),
                ),
            )
        }
        val clamped = currentIndex.coerceIn(0, (list.size - 1).coerceAtLeast(0))
        confirmedTouchMonitor = if (list.isEmpty()) -1 else clamped
        val prevState = _ui.value
        val prevId = prevState.monitors.getOrNull(prevState.currentMonitorIndex)?.id
        val nextId = list.getOrNull(clamped)?.id
        if (prevState.hasFirstFrame && prevId != null && nextId != null && prevId != nextId) {
            decoder.markStreamSwitch(sessionToken)
        }
        _ui.update {
            if (sessionGen.get() != sessionToken) return@update it
            it.copy(
                monitors = list,
                currentMonitorIndex = clamped,
            )
        }
    }

    override fun onWindows(sessionToken: Long, windowsJson: String) {
        if (sessionGen.get() != sessionToken) return
        val arr = runCatching { JSONArray(windowsJson) }.getOrNull() ?: return
        val list = ArrayList<RunningWindowItem>(arr.length())
        for (i in 0 until arr.length()) {
            val o = arr.optJSONObject(i) ?: continue
            val hwnd = o.optLong("hwnd", 0L)
            list.add(
                RunningWindowItem(
                    hwnd = hwnd,
                    id = hwnd.toString(),
                    appKey = o.optString("app_key"),
                    appName = o.optString("app_name"),
                    title = o.optString("title"),
                    monitor = o.optInt("monitor", 0),
                    minimized = o.optBoolean("minimized", false),
                    rx = o.optDouble("rx", 0.0).toFloat().coerceIn(0f, 1f),
                    ry = o.optDouble("ry", 0.0).toFloat().coerceIn(0f, 1f),
                    rw = o.optDouble("rw", 0.0).toFloat().coerceIn(0f, 1f),
                    rh = o.optDouble("rh", 0.0).toFloat().coerceIn(0f, 1f),
                ),
            )
        }
        val liveHwnds = list.mapTo(HashSet(list.size)) { it.hwnd }
        synchronized(visualLock) {
            if (sessionGen.get() != sessionToken) return
            pendingThumbs.keys.retainAll(liveHwnds)
            if (decodingThumb !in liveHwnds) decodingThumb = null
            if (thumbs.keys.retainAll(liveHwnds)) {
                _hubAssets.value = _hubAssets.value.copy(windowThumbs = thumbs.toMap())
            }
        }
        _ui.update { st ->
            if (sessionGen.get() != sessionToken) return@update st
            val nextActiveWindow = st.activeWindow?.let { cur ->
                list.firstOrNull { it.hwnd == cur.hwnd }
            }
            st.copy(
                windows = list,
                activeWindow = nextActiveWindow,
            )
        }
    }

    override fun onAppIcon(sessionToken: Long, appKey: String, pngBytes: ByteArray) {
        if (pngBytes.isEmpty() || sessionGen.get() != sessionToken) return
        decodeImage {
            if (sessionGen.get() != sessionToken || _ui.value.activeDevice == null) return@decodeImage
            val decoded = runCatching {
                val rawBmp = BitmapFactory.decodeByteArray(pngBytes, 0, pngBytes.size) ?: return@runCatching null
                rawBmp.asImageBitmap() to DockIconNormalizer.normalize(rawBmp)
            }.getOrNull() ?: return@decodeImage
            synchronized(visualLock) {
                if (sessionGen.get() != sessionToken || _ui.value.activeDevice == null) return@decodeImage
                icons.putLimited(appKey, decoded.first, 128)
                docks.putLimited(appKey, decoded.second, 128)
                _hubAssets.value = _hubAssets.value.copy(appIcons = icons.toMap(), dockIcons = docks.toMap())
            }
        }
    }

    override fun onWindowThumb(sessionToken: Long, hwnd: Long, pngBytes: ByteArray) {
        if (pngBytes.isEmpty()) return
        synchronized(visualLock) {
            if (sessionGen.get() != sessionToken || _ui.value.activeDevice == null || cleared) return
            pendingThumbs.putLimited(hwnd, pngBytes, 64)
            if (!thumbWorkerActive) {
                thumbWorkerActive = true
                imageExecutor.execute { decodeThumb(sessionToken) }
            }
        }
    }

    private fun decodeThumb(token: Long) {
        val (hwnd, bytes) = synchronized(visualLock) {
            if (token != sessionGen.get() || cleared) return
            val entry = pendingThumbs.entries.firstOrNull()
            if (entry == null) {
                thumbWorkerActive = false
                return
            }
            decodingThumb = entry.key
            (entry.key to entry.value).also { pendingThumbs.remove(entry.key) }
        }
        try {
            val bmp = runCatching {
                BitmapFactory.decodeByteArray(bytes, 0, bytes.size)?.asImageBitmap()
            }.getOrNull()
            if (bmp != null) {
                synchronized(visualLock) {
                    if (token == sessionGen.get() && !cleared && decodingThumb == hwnd) {
                        thumbs.putLimited(hwnd, bmp, 64)
                        _hubAssets.value = _hubAssets.value.copy(windowThumbs = thumbs.toMap())
                    }
                }
            }
        } finally {
            synchronized(visualLock) {
                if (token == sessionGen.get() && !cleared) {
                    decodingThumb = null
                    thumbWorkerActive = pendingThumbs.isNotEmpty()
                    if (thumbWorkerActive) imageExecutor.execute { decodeThumb(token) }
                }
            }
        }
    }

    override fun onStats(sessionToken: Long, fps: Int, kbps: Int, rttMs: Int, pathKind: String) {
        if (sessionGen.get() != sessionToken) return
        _liveStats.value = LiveStats(fps = fps, kbps = kbps, rttMs = rttMs, pathKind = pathKind)
    }

    override fun onHint(sessionToken: Long, code: Int, message: String) {
        if (sessionGen.get() != sessionToken) return
        _ui.update { st ->
            val cleared = code != HINT_NO_DISPLAY
            val next = st.copy(
                hintCode = code,
                hintMessage = message,
                noDisplayDismissed = if (cleared) false else st.noDisplayDismissed,
                createDisplayOpen = if (cleared && st.createDisplayForNoDisplay) false else st.createDisplayOpen,
                createDisplayForNoDisplay = if (cleared) false else st.createDisplayForNoDisplay,
            )
            maybeAutoOpenNoDisplay(next)
        }
    }

    override fun onNotice(sessionToken: Long, message: String) {
        if (sessionToken != 0L && sessionGen.get() != sessionToken) return
        if (message.isNotEmpty()) {
            mainHandler.post { showToast(message) }
        }
    }

    private fun CursorVisualState.withArrow(): CursorVisualState =
        if (cursorMetaKind == 3 && cursorVisible) {
            val g = cursorGlyphs[currentCursorId]
            if (g != null && g != arrowGlyph) copy(arrowGlyph = g) else this
        } else this

    override fun onCursorShape(
        sessionToken: Long,
        id: Int,
        width: Int,
        height: Int,
        dispWidth: Int,
        dispHeight: Int,
        hotX: Int,
        hotY: Int,
        rgba: ByteArray,
    ) {
        if (sessionGen.get() != sessionToken) return
        if (width <= 0 || height <= 0 || width.toLong() * height > rgba.size / 4) return
        val selection = synchronized(visualLock) {
            if (sessionGen.get() != sessionToken || cleared) return
            ++cursorSelection
        }
        decodeImage {
            if (sessionGen.get() != sessionToken) return@decodeImage
            val bmp = runCatching {
                Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888).apply {
                    copyPixelsFromBuffer(ByteBuffer.wrap(rgba))
                }
            }.getOrNull() ?: return@decodeImage
            val glyph = CursorGlyph(
                bmp.asImageBitmap(), width, height,
                if (dispWidth > 0) dispWidth else width, if (dispHeight > 0) dispHeight else height,
                hotX.coerceIn(0, width - 1), hotY.coerceIn(0, height - 1),
            )
            synchronized(visualLock) {
                if (sessionGen.get() != sessionToken || cleared) return@decodeImage
                glyphs.putLimited(id, glyph, 64)
                val st = _cursorVisual.value
                // A subsequent Use/Hidden takes precedence over the asynchronous decode.
                _cursorVisual.value = (if (selection == cursorSelection) {
                    localCursorOverride = false
                    st.copy(cursorGlyphs = glyphs.toMap(), currentCursorId = id, cursorVisible = true)
                } else st.copy(cursorGlyphs = glyphs.toMap())).withArrow()
            }
        }
    }

    override fun onCursorUse(sessionToken: Long, id: Int) {
        synchronized(visualLock) {
            if (sessionGen.get() != sessionToken) return
            cursorSelection++
            localCursorOverride = false
            glyphs[id] // refresh LRU order on reuse
            val st = _cursorVisual.value
            val next = if (st.currentCursorId != id || !st.cursorVisible) {
                st.copy(currentCursorId = id, cursorVisible = true)
            } else st
            val updated = next.withArrow()
            if (updated !== st) _cursorVisual.value = updated
        }
    }

    override fun onCursorHidden(sessionToken: Long) {
        synchronized(visualLock) {
            if (sessionGen.get() != sessionToken) return
            cursorSelection++
            val pos = _hostCursor.value
            if (pos.visible) _hostCursor.value = pos.copy(visible = false)
            val st = _cursorVisual.value
            if (st.cursorVisible || st.cursorMetaKind != 0 || localCursorOverride) {
                localCursorOverride = false
                _cursorVisual.value = st.copy(cursorVisible = false, cursorHiddenSeq = st.cursorHiddenSeq + 1, cursorMetaKind = 0)
            }
        }
    }

    override fun onCursorMeta(sessionToken: Long, kind: Int) {
        synchronized(visualLock) {
            if (sessionGen.get() != sessionToken) return
            val st = _cursorVisual.value
            val next = if (st.cursorMetaKind != kind) st.copy(cursorMetaKind = kind) else st
            val updated = next.withArrow()
            if (updated !== st) _cursorVisual.value = updated
        }
    }

    override fun onCursorPos(sessionToken: Long, visible: Boolean, x: Int, y: Int) {
        if (sessionGen.get() != sessionToken) return
        // Position precedes CursorUse/Shape on recovery. Store it immediately; visibility is a draw decision.
        _hostCursor.value = HostCursor(visible, x, y)
    }

    override fun onTouchCapability(sessionToken: Long, supported: Boolean) {
        if (sessionGen.get() != sessionToken) return
        if (!supported) confirmedTouchMonitor = -1
        _ui.update { if (sessionGen.get() == sessionToken) it.copy(hostSupportsMultiTouch = supported) else it }
    }

    override fun onHostMac(sessionToken: Long, mac: Boolean) {
        if (sessionGen.get() != sessionToken) return
        _ui.update { if (sessionGen.get() == sessionToken && it.hostMac != mac) it.copy(hostMac = mac) else it }
        val devId = _ui.value.activeDevice?.id
        val ctx = appContext
        if (sessionGen.get() == sessionToken && !devId.isNullOrEmpty() && ctx != null) saveHostMacHint(ctx, devId, mac)
    }

    /** Whether this device was a Mac host last time (`host_mac_<id>`; only Macs are stored). */
    private fun loadHostMacHint(ctx: Context, deviceId: String): Boolean =
        ctx.getSharedPreferences(SETTINGS_PREFS, Context.MODE_PRIVATE).getBoolean(HOST_MAC_PREFIX + deviceId, false)

    private fun saveHostMacHint(ctx: Context, deviceId: String, mac: Boolean) {
        val sp = ctx.getSharedPreferences(SETTINGS_PREFS, Context.MODE_PRIVATE)
        val key = HOST_MAC_PREFIX + deviceId
        if (sp.getBoolean(key, false) == mac) return
        if (mac) sp.edit().putBoolean(key, true).apply() else sp.edit().remove(key).apply()
    }

    override fun onRelativeMouse(sessionToken: Long, active: Boolean) {
        if (sessionGen.get() == sessionToken && active) {
            _hostCursor.value = _hostCursor.value.copy(visible = false)
        }
        _ui.update { st ->
            if (sessionGen.get() != sessionToken || st.remoteRelativeMouse == active) st
            else st.copy(remoteRelativeMouse = active)
        }
    }

    override fun onVdriverStatus(sessionToken: Long, status: Int, error: String) {
        if (sessionGen.get() != sessionToken) return
        _ui.update { st ->
            maybeAutoOpenNoDisplay(
                st.copy(
                    vdriverStatus = status,
                    vdriverError = error,
                ),
            )
        }
    }

    override fun onVdisplayError(sessionToken: Long, message: String) {
        if (sessionGen.get() != sessionToken) return
        if (message.isNotEmpty()) {
            _ui.update { it.copy(vdisplayError = message) }
            mainHandler.post { showToast(message) }
        }
    }

    override fun onGamepadRumble(sessionToken: Long, slot: Int, largeMotor: Int, smallMotor: Int) {
        if (sessionGen.get() != sessionToken) return
        gamepadController?.onRumble(slot, largeMotor, smallMotor)
    }

    override fun onGamepadDriverStatus(sessionToken: Long, status: Int, error: String) {
        if (sessionGen.get() != sessionToken) return
        val prevStatus = _ui.value.gamepadDriverStatus
        val strings = com.rc.android.ui.resolveRcStrings(_ui.value.appLanguage)
        _ui.update {
            it.copy(
                gamepadDriverStatus = status,
                gamepadDriverError = error,
                gamepadDriverBannerDismissed = if (status == GDRIVER_NOT_INSTALLED || status == GDRIVER_FAILED) {
                    false
                } else {
                    it.gamepadDriverBannerDismissed
                },
            )
        }
        when (status) {
            GDRIVER_INSTALLED -> {
                if (prevStatus != GDRIVER_UNKNOWN && prevStatus != GDRIVER_INSTALLED) {
                    mainHandler.post { showToast(strings.gamepadDriverInstalled) }
                }
            }
            GDRIVER_FAILED -> mainHandler.post {
                val msg = if (error.isNotBlank()) "${strings.gamepadDriverFailed}：$error" else strings.gamepadDriverFailed
                showToast(msg)
            }
        }
    }

    override fun onPrivacyScreenState(sessionToken: Long, on: Boolean, error: String, allowed: Boolean, physical: Boolean) {
        if (sessionGen.get() != sessionToken) return
        mainHandler.post {
            if (sessionGen.get() != sessionToken) return@post
            mainHandler.removeCallbacks(privacyTimeout)
            _ui.update { it.copy(privacyScreen = on, privacyPhysical = on && physical, privacyAllowed = allowed, pendingPrivacy = null, privacyNotice = error) }
        }
        if (allowed) {
            val devId = _ui.value.activeDevice?.id ?: return
            sessionCtrlExecutor.execute {
                val lockOn = _ui.value.vdisplayPref.lockOnDisconnect
                if (sessionGen.get() == sessionToken) {
                    RcNative.nativeSendLockOnDisconnect(devId, sessionToken, lockOn)
                }
            }
        }
    }

    override fun onLockState(sessionToken: Long, locked: Boolean, canUnlock: Boolean) {
        if (sessionGen.get() != sessionToken) return
        _ui.update {
            if (sessionGen.get() != sessionToken) it
            else it.copy(remoteLocked = locked, remoteCanUnlock = canUnlock)
        }
        if (!locked) {
            autoUnlockSent = false
            return
        }
        if (canUnlock && !autoUnlockSent) {
            val ctx = appContext ?: return
            val devId = _ui.value.activeDevice?.id ?: return
            val entry = UnlockVault.decrypt(ctx, devId) ?: return
            val (secret, meta) = entry
            if (meta.auto) {
                autoUnlockSent = true
                sessionCtrlExecutor.execute {
                    if (sessionGen.get() == sessionToken) {
                        RcNative.nativeSendUnlock(secret, meta.isPin, true)
                    }
                }
            }
        }
    }

    override fun onUnlockResult(sessionToken: Long, ok: Boolean, reason: Int) {
        if (sessionGen.get() != sessionToken) return
        if (!ok) {
            val en = _ui.value.appLanguage == com.rc.android.model.AppLanguage.En
            val msg = when (reason) {
                2 -> if (en) "Host does not support remote auto-unlock (requires background service)" else "被控端不支持远程自动解锁（需安装后台服务）"
                3 -> if (en) "Unlock rate-limited, try again shortly" else "解锁尝试过于频繁，请稍后重试"
                4 -> if (en) "Lock screen did not respond in time" else "等待锁屏输入框超时"
                5 -> if (en) "Unlock failed — check your PIN or password" else "自动解锁未成功，请核对 PIN 或密码"
                else -> if (en) "Unlock failed" else "远程解锁失败"
            }
            mainHandler.post { if (sessionGen.get() == sessionToken) showToast(msg) }
        }
    }

    override fun onVdisplayPref(sessionToken: Long, prefJson: String) {
        if (sessionGen.get() != sessionToken) return
        val o = runCatching { JSONObject(prefJson) }.getOrNull() ?: return
        val pref = VdisplayPref(
            lastDisplayId = o.optString("last_display_id"),
            hasAuto = o.optBoolean("has_auto", false),
            autoMode = o.optBoolean("auto_mode", true),
            customW = o.optInt("custom_w", 1920),
            customH = o.optInt("custom_h", 1080),
            customHz = o.optInt("custom_hz", 60),
            autoPrivacy = o.optBoolean("auto_privacy", false),
            privacyOverlay = o.optBoolean("privacy_overlay", true),
            lockOnDisconnect = o.optBoolean("lock_on_disconnect", false),
            rememberMonitorDpi = o.optBoolean("remember_monitor_dpi", false),
            monitorDpi = o.optJSONObject("monitor_dpi")?.let { values ->
                values.keys().asSequence().associateWith { values.getInt(it) }
            }.orEmpty(),
        )
        _ui.update { st ->
            if (sessionGen.get() == sessionToken) maybeAutoOpenNoDisplay(st.copy(vdisplayPref = pref)) else st
        }
    }

    override fun onRouteChanged(sessionToken: Long, relayOnly: Boolean) {
        if (sessionGen.get() != sessionToken) return
        mainHandler.post {
            if (sessionGen.get() != sessionToken) return@post
            val st = _ui.value
            val prev = st.quality
            if (prev.relayOnly != relayOnly) {
                val next = prev.copy(relayOnly = relayOnly)
                _ui.update { it.copy(quality = next) }
                val devId = st.activeDevice?.id
                if (!devId.isNullOrEmpty()) {
                    appContext?.let { saveDeviceQualityPrefs(it, devId, next) }
                }
            }
        }
    }

    // Optional JNI method; old libraries keep calling onVideoFrame. A ticket belongs
    // only to this key and is never attached to a cached/replayed picture.
    fun onKeyVideoFrame(sessionToken: Long, codec: Int, width: Int, height: Int, hostUs: Long, data: ByteBuffer, ticket: Long) {
        if (sessionGen.get() != sessionToken) return
        decoder.submitFrame(sessionToken, codec, true, width, height, data, hostUs, ticket)
    }

    override fun onVideoFrame(
        sessionToken: Long,
        codec: Int,
        key: Boolean,
        width: Int,
        height: Int,
        hostUs: Long,
        data: ByteBuffer,
    ) {
        if (sessionGen.get() != sessionToken) return
        // The shown size follows the decoder (onOutputSizeChanged), not the
        // packet, so a new monitor's aspect never stretches the old picture.
        decoder.submitFrame(sessionToken, codec, key, width, height, data, hostUs)
    }

    override fun onAudioState(sessionToken: Long, audioJson: String) {
        if (sessionGen.get() != sessionToken) return
        val o = runCatching { JSONObject(audioJson) }.getOrNull() ?: return
        val enabled = o.optBoolean("enabled", true)
        val volume = o.optInt("volume", 100).coerceIn(0, 100)
        val lastNonzeroVol = o.optInt("lastNonzeroVol", 100).coerceIn(1, 100)
        val channels = if (o.optInt("channels", 2) == 1) 1 else 2
        val lossless = o.optBoolean("lossless", false)
        val activeRateHz = o.optInt("activeRateHz", 48_000).coerceAtLeast(0)
        val hostVolume = o.optInt("hostVolume", 100).coerceIn(0, 100)
        val hostLastNonzeroVol = o.optInt("hostLastNonzeroVol", 100).coerceIn(1, 100)
        val next = AudioState(
            enabled = enabled,
            volume = volume,
            lastNonzeroVol = lastNonzeroVol,
            channels = channels,
            lossless = lossless,
            activeRateHz = activeRateHz,
            hostVolume = hostVolume,
            hostLastNonzeroVol = hostLastNonzeroVol,
        )
        _ui.update { it.copy(audio = next) }
        if (!enabled || volume <= 0) {
            audioPlayer.stopAndRelease()
        }
    }

    override fun onAudioPcm(sessionToken: Long, sampleRate: Int, channels: Int, pcm16: ByteBuffer) {
        val gen = audioPlayer.currentGeneration()
        if (sessionGen.get() != sessionToken) return
        val st = _ui.value
        if (appInForeground &&
            st.sessionPhase == SessionPhase.Connected &&
            st.audio.enabled &&
            st.audio.volume > 0
        ) {
            audioPlayer.writePcm(sampleRate, channels, pcm16, gen)
        }
    }

    override fun onCleared() {
        super.onCleared()
        clipboardSync?.close()
        clipboardSync = null
        // The activity is gone for good, but a session in the background goes on until the
        // engine ends it (3 minutes) or 断开 in the notification does: both then stop the
        // service without this view model. With no session left the service stops now
        // (its watcher ended with viewModelScope).
        cleared = true
        if (SessionService.onDisconnect === serviceDisconnect) SessionService.onDisconnect = null
        if (serviceDeviceName(_ui.value) == null) {
            appContext?.let { SessionService.stopOrphaned(it) }
        }
        mainHandler.removeCallbacks(networkSettled)
        networkCallback?.let { cb ->
            val cm = appContext?.getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager
            runCatching { cm?.unregisterNetworkCallback(cb) }
        }
        networkCallback = null
        mainHandler.removeCallbacks(privacyTimeout)
        mainHandler.removeCallbacks(launchScan)
        releaseMulticastLock()
        gamepadController?.disconnectAll()
        gamepadController?.stop()
        gamepadController = null
        audioPlayer.stopAndRelease()
        decoder.destroy()
        ioExecutor.shutdown()
        lifecycleExecutor.shutdown()
        audioExecutor.shutdown()
        sessionCtrlExecutor.shutdown()
        synchronized(visualLock) { imageExecutor.shutdown() }
    }

    private fun buildDeviceName(): String {
        val brand = Build.BRAND.orEmpty().trim()
        val model = Build.MODEL.orEmpty().trim()
        return when {
            model.startsWith(brand, ignoreCase = true) && model.isNotEmpty() -> model
            brand.isNotEmpty() && model.isNotEmpty() -> "$brand $model"
            model.isNotEmpty() -> model
            else -> "Android 手机"
        }
    }

    private fun collectNetworkEnvJson(context: Context, appVersion: String): String {
        var transport = "none"
        var hasVpn = false
        var vpnDefaultRoute: Boolean? = null
        var hasInternet = false
        val localV4 = LinkedHashSet<String>()
        val localV6 = LinkedHashSet<String>()

        fun transportOf(caps: NetworkCapabilities): String = when {
            caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) -> "wifi"
            caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) -> "cellular"
            caps.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET) -> "ethernet"
            else -> "other"
        }

        fun collectAddrs(props: LinkProperties?) {
            props?.linkAddresses?.forEach { la ->
                val addr = la.address
                when (addr) {
                    is Inet4Address -> {
                        if (!addr.isLoopbackAddress && !addr.isLinkLocalAddress) {
                            addr.hostAddress?.let { localV4.add(it) }
                        }
                    }
                    is Inet6Address -> {
                        if (!addr.isLoopbackAddress &&
                            !addr.isLinkLocalAddress &&
                            !addr.isSiteLocalAddress &&
                            !addr.isMulticastAddress
                        ) {
                            val b0 = addr.address.firstOrNull()?.toInt()?.and(0xFF) ?: 0
                            val isUla = (b0 and 0xFE) == 0xFC
                            if (!isUla) {
                                addr.hostAddress?.substringBefore('%')?.let { localV6.add(it) }
                            }
                        }
                    }
                }
            }
        }

        try {
            val cm = context.getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager
            val active = cm?.activeNetwork
            val activeCaps = if (active != null) cm.getNetworkCapabilities(active) else null
            if (active != null && activeCaps != null) {
                hasInternet = activeCaps.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
                hasVpn = activeCaps.hasTransport(NetworkCapabilities.TRANSPORT_VPN)
                transport = transportOf(activeCaps)
                val activeProps = cm.getLinkProperties(active)
                if (hasVpn && activeProps != null) {
                    val hasZeroDefault = activeProps.routes.any { it.isDefaultRoute }
                    val slash1V4 = activeProps.routes
                        .filter { it.destination.prefixLength == 1 && it.destination.address is Inet4Address }
                        .mapNotNull { it.destination.address.hostAddress }
                        .toSet()
                    val slash1V6 = activeProps.routes
                        .filter { it.destination.prefixLength == 1 && it.destination.address is Inet6Address }
                        .mapNotNull { it.destination.address.hostAddress }
                        .toSet()
                    val hasHalfSpaceDefault =
                        (slash1V4.size >= 2) || (slash1V6.size >= 2)
                    vpnDefaultRoute = hasZeroDefault || hasHalfSpaceDefault
                }
                collectAddrs(activeProps)
                // Only inspect underlying networks when the active default network for this app
                // is itself a VPN tunnel (so we can report the physical transport & local IPs).
                // When activeNetwork is not a VPN (including split-tunnel bypass), do not mark
                // hasVpn=true or pull addresses from unrelated/connecting networks.
                if (hasVpn) {
                    @Suppress("DEPRECATION")
                    val all = runCatching { cm.allNetworks }.getOrNull().orEmpty()
                    for (net in all) {
                        val caps = cm.getNetworkCapabilities(net) ?: continue
                        if (caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN)) continue
                        if (!caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)) continue
                        val props = cm.getLinkProperties(net)
                        if (props?.linkAddresses.isNullOrEmpty()) continue
                        if (transport == "none" || transport == "other") {
                            val t = transportOf(caps)
                            if (t != "other") transport = t
                        }
                        collectAddrs(props)
                    }
                }
            } else {
                // No active default network right now (offline or mid-switch while e.g. 5G is
                // still CONNECTING). Keep hasInternet=false; only peek at allNetworks to tell
                // the doctor which transport is currently connecting.
                @Suppress("DEPRECATION")
                val all = runCatching { cm?.allNetworks }.getOrNull().orEmpty()
                for (net in all) {
                    val caps = cm?.getNetworkCapabilities(net) ?: continue
                    if (caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN)) continue
                    if (caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)) {
                        val t = transportOf(caps)
                        if (t != "other") {
                            transport = t
                            break
                        }
                    }
                }
            }
        } catch (e: Throwable) {
            Log.w(TAG, "collectNetworkEnvJson error: ${e.message}")
        }

        return JSONObject().apply {
            put("transport", transport)
            put("has_vpn", hasVpn)
            if (vpnDefaultRoute != null) put("vpn_default_route", vpnDefaultRoute)
            put("has_internet", hasInternet)
            put("local_v4", JSONArray(localV4.toList()))
            put("local_v6", JSONArray(localV6.toList()))
            put("device_model", buildDeviceName())
            put("android_version", Build.VERSION.RELEASE ?: Build.VERSION.SDK_INT.toString())
            put("app_version", appVersion)
            put("lang", if (fileStrings.isEn) "en" else "zh")
        }.toString()
    }

    private fun parseNetworkCheckReport(raw: String): NetworkCheckReport {
        val obj = JSONObject(raw)
        fun parseLevel(s: String): NetworkCheckLevel = when (s) {
            "ok" -> NetworkCheckLevel.Ok
            "info" -> NetworkCheckLevel.Info
            "warn" -> NetworkCheckLevel.Warn
            else -> NetworkCheckLevel.Error
        }
        val arr = obj.optJSONArray("checks") ?: JSONArray()
        val checks = ArrayList<NetworkCheckItem>(arr.length())
        for (i in 0 until arr.length()) {
            val item = arr.optJSONObject(i) ?: continue
            checks.add(
                NetworkCheckItem(
                    id = item.optString("id"),
                    level = parseLevel(item.optString("level")),
                    title = item.optString("title"),
                    value = item.optString("value"),
                    detail = item.optString("detail"),
                ),
            )
        }
        return NetworkCheckReport(
            ok = obj.optBoolean("ok", false),
            level = parseLevel(obj.optString("level")),
            summary = obj.optString("summary", "检测完成"),
            elapsedMs = obj.optLong("elapsed_ms", 0L),
            checks = checks,
            plainText = obj.optString("plain_text", ""),
        )
    }

    // Only cache the default LAN. Rust reads live getifaddrs for hotspot, tethering and
    // Wi-Fi under a VPN; those interfaces can disappear without a default-network callback.
    private fun collectLanBroadcastsAndSubnets(props: LinkProperties?): Pair<List<String>, List<String>> {
        val broadcasts = LinkedHashSet<String>()
        val subnets = LinkedHashSet<String>()

        fun addIpv4(addr: Inet4Address, prefix: Int) {
            if (addr.isLoopbackAddress || addr.isLinkLocalAddress) return
            val host = addr.hostAddress ?: return
            if (prefix in 1..31) {
                val ipInt = addr.address.fold(0) { acc, b -> (acc shl 8) or (b.toInt() and 0xFF) }
                val mask = (-1) shl (32 - prefix)
                val bcast = ipInt or mask.inv()
                broadcasts.add(
                    "${(bcast ushr 24) and 0xFF}.${(bcast ushr 16) and 0xFF}.${(bcast ushr 8) and 0xFF}.${bcast and 0xFF}",
                )
            }
            subnets.add("$host/$prefix")
        }

        props?.linkAddresses?.forEach { la ->
            val addr = la.address
            if (addr is Inet4Address) addIpv4(addr, la.prefixLength)
        }

        return broadcasts.toList() to subnets.toList()
    }

    companion object {
        private var imeSeq = 0L // Main thread; survives ViewModel replacement in this process.
        // The Rust queue and its staging files survive activity teardown within this process.
        @OptIn(kotlinx.coroutines.ExperimentalCoroutinesApi::class)
        private val fileIo = Dispatchers.IO.limitedParallelism(2)
        private val fileScope = kotlinx.coroutines.CoroutineScope(Dispatchers.Main.immediate + kotlinx.coroutines.SupervisorJob())
        private val fileStages = mutableMapOf<String, FileStage>()
        private var cacheCleanup: kotlinx.coroutines.Job? = null
        private var fileOwner: WeakReference<RcViewModel>? = null
        private val fileUi get() = fileOwner?.get()?.takeIf { it.appInForeground && !it.cleared }
        // Pending text is held for exactly as long as the engine remembers its receipt IDs.
        internal val receivedTexts = MutableStateFlow<List<ReceivedText>>(emptyList())
        internal val fileProgress = MutableStateFlow<Map<String, FileTransferProgress>>(emptyMap())
        internal val fileWork = MutableStateFlow(0)

        private const val TAG = "RcViewModel"
        internal const val SETTINGS_PREFS = "rc_settings"
        private const val HOST_MAC_PREFIX = "host_mac_"
        private const val QUALITY_PREFS = "rc_quality_prefs"
        const val MAX_NAME_LEN = 32
        private const val NETWORK_SETTLE_MS = 1000L

        // Hub live preview: about the size the TV frame shows it at, kept cheap on the
        // phone's WiFi and battery. Fullscreen switches back to the user's choice.
        private const val HUB_PREVIEW_SHORT = 720
        private const val HUB_PREVIEW_FPS = 15
        private const val HUB_PREVIEW_KBPS = 1500
    }
}

private val NON_LAN_IFACE_PREFIXES = arrayOf(
    "rmnet", "r_rmnet", "ccmni", "pdp", "wwan", "seth_lte", "clat", "v4-",
    "tun", "tap", "ppp", "wg", "tailscale", "dummy", "epdg", "ims",
)

internal fun isActiveLan(name: String?, vpn: Boolean, cellularOnly: Boolean): Boolean =
    !vpn && !cellularOnly && name != null && isLanInterfaceName(name)

/** Whether an OS interface name can carry local LAN / hotspot / USB-tether traffic. */
internal fun isLanInterfaceName(name: String): Boolean {
    val low = name.lowercase()
    if (low.isEmpty() || low == "lo") return false
    return NON_LAN_IFACE_PREFIXES.none { low.startsWith(it) }
}

internal fun deviceQualityPrefix(deviceId: String): String = "dev_${deviceId.trim()}_"
