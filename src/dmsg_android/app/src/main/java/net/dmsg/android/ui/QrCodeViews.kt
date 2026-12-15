package net.dmsg.android.ui

import net.dmsg.android.ui.kit.*
import net.dmsg.android.R
import net.dmsg.android.platform.str
import android.Manifest
import android.content.ActivityNotFoundException
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.provider.Settings
import android.util.Base64
import android.util.Size
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.camera.core.CameraSelector
import androidx.camera.core.ImageAnalysis
import androidx.camera.view.CameraController
import androidx.camera.view.LifecycleCameraController
import androidx.camera.view.PreviewView
import androidx.compose.foundation.Image
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.*
import net.dmsg.android.core.ClientController
import net.dmsg.android.core.QrRequest
import net.dmsg.android.core.QrStep
import net.dmsg.core.qrPng
import net.dmsg.core.scanQrLuma
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean

@OptIn(ExperimentalMaterial3Api::class)
@Composable fun QrCode(text: String, description: String = str(R.string.text_device_request_qr_code_34cd075)) {
    var bitmap by remember(text) { mutableStateOf<ImageBitmap?>(null) }
    var zoomed by remember(text) { mutableStateOf(false) }
    LaunchedEffect(text) {
        bitmap = withContext(Dispatchers.Default) {
            runCatching {
                val data = qrPng(text).removePrefix("data:image/png;base64,")
                val bytes = Base64.decode(data, Base64.DEFAULT)
                try { android.graphics.BitmapFactory.decodeByteArray(bytes, 0, bytes.size)?.asImageBitmap() }
                finally { bytes.fill(0) }
            }.getOrNull()
        }
    }
    bitmap?.let { image ->
        val enlargeLabel = str(R.string.qr_tap_to_enlarge)
        DetailCard {
            Box(
                Modifier
                    .fillMaxWidth()
                    .clickable(role = Role.Button, onClickLabel = enlargeLabel) { zoomed = true },
                contentAlignment = Alignment.Center,
            ) {
                Surface(shape = MaterialTheme.shapes.small, color = Color.White) {
                    Image(
                        bitmap = image,
                        contentDescription = description,
                        modifier = Modifier
                            .sizeIn(maxWidth = 260.dp, maxHeight = 260.dp)
                            .fillMaxWidth()
                            .aspectRatio(1f)
                            .padding(8.dp),
                        contentScale = ContentScale.Fit,
                        filterQuality = FilterQuality.None,
                    )
                }
            }
        }
        if (zoomed) {
            Dialog(
                onDismissRequest = { zoomed = false },
                properties = DialogProperties(usePlatformDefaultWidth = false, decorFitsSystemWindows = false),
            ) {
                SyncSystemBars()
                Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.page) {
                    Column(Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.safeDrawing)) {
                        TopAppBar(
                            title = { Text(description, maxLines = 2, overflow = TextOverflow.Ellipsis) },
                            navigationIcon = {
                                IconButton(onClick = { zoomed = false }) {
                                    Icon(Icons.Outlined.Close, str(R.string.text_close_6cf4a77))
                                }
                            },
                            colors = TopAppBarDefaults.topAppBarColors(containerColor = MaterialTheme.colorScheme.page),
                        )
                        BoxWithConstraints(
                            Modifier
                                .weight(1f)
                                .fillMaxWidth()
                                .padding(horizontal = pageMargin(), vertical = 16.dp),
                            contentAlignment = Alignment.Center,
                        ) {
                            val side = minOf(maxWidth, maxHeight)
                            Surface(shape = MaterialTheme.shapes.medium, color = Color.White) {
                                Image(
                                    bitmap = image,
                                    contentDescription = description,
                                    modifier = Modifier.size(side).padding(16.dp),
                                    contentScale = ContentScale.Fit,
                                    filterQuality = FilterQuality.None,
                                )
                            }
                        }
                    }
                }
            }
        }
    } ?: Notice(str(R.string.text_the_text_is_available_to_copy_while_the_qr_code_is_prepared_large_bc7825e))
}

/** Keep the launcher registered while its scanner is concealed or reading the selected image. */
@Composable internal fun QrScannerHost(client: ClientController, concealed: Boolean) {
    val state by client.qr.state.collectAsStateWithLifecycle()
    val request = state as? QrRequest ?: return
    val context = LocalContext.current
    key(client, request.id) {
        val picker = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
            client.qr.image(context, request.id, uri)
        }
        if (request.scanning && !concealed) {
            QrScanner(requestPermission = request.step == QrStep.CAMERA, beforePermission = { client.qr.permission(request.id) },
                readImage = {
                    if (client.qr.chooseImage(request.id)) {
                        try { picker.launch(arrayOf("image/*")) }
                        catch (_: ActivityNotFoundException) {
                            client.qr.image(context, request.id, null)
                            client.showError("FILE_UNAVAILABLE")
                        }
                    }
                }, close = client.qr::clear, decoded = { client.qr.cameraResult(request.id, it) })
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable private fun QrScanner(requestPermission: Boolean, beforePermission: () -> Unit, readImage: () -> Unit, close: () -> Unit, decoded: (String) -> Unit) {
    val context = LocalContext.current
    val lifecycle = LocalLifecycleOwner.current
    var allowed by remember { mutableStateOf(ContextCompat.checkSelfPermission(context, Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) }
    var cameraUnavailable by remember { mutableStateOf(false) }
    var front by remember { mutableStateOf(false) }
    val receive by rememberUpdatedState(decoded)
    val permission = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { allowed = it }
    LaunchedEffect(Unit) { if (!allowed && requestPermission) { beforePermission(); permission.launch(Manifest.permission.CAMERA) } }
    DisposableEffect(lifecycle, context) {
        val observer = LifecycleEventObserver { _, event -> if (event == Lifecycle.Event.ON_RESUME) allowed = ContextCompat.checkSelfPermission(context, Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED }
        lifecycle.lifecycle.addObserver(observer)
        onDispose { lifecycle.lifecycle.removeObserver(observer) }
    }
    Dialog(onDismissRequest = close, properties = DialogProperties(usePlatformDefaultWidth = false)) {
        SyncSystemBars()
        Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.page) {
            Column(Modifier.fillMaxSize()) {
                TopAppBar(
                    title = { Text(str(R.string.text_scan_a_qr_code_bbd1380), maxLines = 1, overflow = TextOverflow.Ellipsis) },
                    navigationIcon = {
                        IconButton(onClick = close) {
                            Icon(Icons.Outlined.Close, str(R.string.text_close_6cf4a77))
                        }
                    },
                    actions = {
                        IconButton(onClick = { front = !front }) {
                            Icon(Icons.Outlined.Cameraswitch, str(R.string.text_switch_camera_01e5df0))
                        }
                    },
                    colors = TopAppBarDefaults.topAppBarColors(containerColor = MaterialTheme.colorScheme.page),
                )
                Column(Modifier.weight(1f).fillMaxWidth().padding(pagePadding()), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    if (cameraUnavailable) Notice(str(R.string.text_the_camera_could_not_start_choose_an_image_or_paste_the_text_0883aee), true)
                    else Notice(str(R.string.text_scanning_only_reads_the_request_review_the_account_device_and_per_4f5b558))
                    if (allowed) {
                        val controller = remember(context, front) {
                            LifecycleCameraController(context).apply {
                                cameraSelector = if (front) CameraSelector.DEFAULT_FRONT_CAMERA else CameraSelector.DEFAULT_BACK_CAMERA
                                setEnabledUseCases(CameraController.IMAGE_ANALYSIS)
                                imageAnalysisBackpressureStrategy = ImageAnalysis.STRATEGY_KEEP_ONLY_LATEST
                                imageAnalysisTargetSize = CameraController.OutputSize(Size(1280, 720))
                            }
                        }
                        DisposableEffect(controller, lifecycle) {
                            val alive = AtomicBoolean(true)
                            val accepted = AtomicBoolean(false)
                            val executor = Executors.newSingleThreadExecutor()
                            val main = ContextCompat.getMainExecutor(context)
                            var last = 0L
                            var reusable = ByteArray(0)
                            controller.setImageAnalysisAnalyzer(executor) { frame ->
                                try {
                                    val now = android.os.SystemClock.elapsedRealtime()
                                    if (!alive.get() || accepted.get() || now - last < 300) return@setImageAnalysisAnalyzer
                                    last = now
                                    val width = frame.width; val height = frame.height
                                    if (width <= 0 || height <= 0 || width.toLong() * height > 4_000_000) return@setImageAnalysisAnalyzer
                                    val plane = frame.planes[0]; val buffer = plane.buffer.duplicate(); val origin = buffer.position()
                                    val rowStride = plane.rowStride; val pixelStride = plane.pixelStride
                                    val end = origin.toLong() + (height - 1L) * rowStride + (width - 1L) * pixelStride
                                    if (end >= buffer.limit()) return@setImageAnalysisAnalyzer
                                    val total = width * height
                                    if (reusable.size != total) reusable = ByteArray(total)
                                    val pixels = reusable
                                    val found = try {
                                        if (pixelStride == 1) {
                                            if (rowStride == width) {
                                                buffer.position(origin)
                                                buffer.get(pixels, 0, total)
                                            } else {
                                                for (y in 0 until height) {
                                                    buffer.position(origin + y * rowStride)
                                                    buffer.get(pixels, y * width, width)
                                                }
                                            }
                                        } else {
                                            for (y in 0 until height) for (x in 0 until width) pixels[y * width + x] = buffer.get(origin + y * rowStride + x * pixelStride)
                                        }
                                        runCatching { scanQrLuma(width.toUInt(), height.toUInt(), pixels) }.getOrNull()
                                    } finally { pixels.fill(0) }
                                    if (found != null && alive.get() && accepted.compareAndSet(false, true)) main.execute {
                                        if (alive.get() && lifecycle.lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED)) receive(found)
                                        else accepted.set(false)
                                    }
                                } finally { frame.close() }
                            }
                            cameraUnavailable = runCatching { controller.bindToLifecycle(lifecycle) }.isFailure
                            onDispose { alive.set(false); controller.clearImageAnalysisAnalyzer(); controller.unbind(); executor.shutdownNow() }
                        }
                        Surface(Modifier.fillMaxWidth().weight(1f), shape = MaterialTheme.shapes.large) {
                            AndroidView(factory = { PreviewView(it).apply { implementationMode = PreviewView.ImplementationMode.COMPATIBLE; this.controller = controller } }, update = { it.controller = controller }, modifier = Modifier.fillMaxSize())
                        }
                    } else Box(Modifier.weight(1f).fillMaxWidth(), contentAlignment = Alignment.Center) {
                        DetailCard {
                            Text(str(R.string.text_camera_access_is_unavailable_paste_the_code_choose_an_image_or_al_224dd63), style = MaterialTheme.typography.bodyMedium)
                            OutlinedButton(
                                onClick = { beforePermission(); runCatching { context.startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:" + context.packageName))) } },
                                modifier = Modifier.fillMaxWidth(),
                            ) {
                                Icon(Icons.Outlined.Settings, null); Spacer(Modifier.width(8.dp)); Text(str(R.string.text_open_settings_214dbbf))
                            }
                        }
                    }
                }
                BottomActionBar {
                    OutlinedButton(onClick = readImage, modifier = Modifier.fillMaxWidth()) {
                        Icon(Icons.Outlined.Image, null); Spacer(Modifier.width(8.dp)); Text(str(R.string.text_read_from_an_image_2e25ed4))
                    }
                    TextButton(onClick = close, modifier = Modifier.fillMaxWidth()) { Text(str(R.string.text_use_pasted_text_0909f6d)) }
                }
            }
        }
    }
}
