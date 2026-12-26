package net.dmsg.android.ui

import net.dmsg.android.ui.kit.*
import net.dmsg.android.R
import net.dmsg.android.platform.extractLumaPlane
import net.dmsg.android.platform.rankQrAnalysisSizes
import net.dmsg.android.platform.str
import android.Manifest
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
import androidx.camera.core.TorchState
import androidx.camera.core.resolutionselector.AspectRatioStrategy
import androidx.camera.core.resolutionselector.ResolutionSelector
import androidx.camera.core.resolutionselector.ResolutionStrategy
import androidx.camera.view.CameraController
import androidx.camera.view.LifecycleCameraController
import androidx.camera.view.PreviewView
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathFillType
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.Observer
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
            FullScreenDialog(
                title = description,
                onDismiss = { zoomed = false },
                titleMaxLines = 2,
                decorFitsSystemWindows = false,
            ) {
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
            QrScanner(
                target = request.target,
                requestPermission = request.step == QrStep.CAMERA,
                launchPermission = { launch -> if (client.launchExternal(launch = launch)) client.qr.permission(request.id) },
                readImage = {
                    if (client.qr.chooseImage(request.id)) {
                        client.launchExternal("FILE_UNAVAILABLE", onFailure = { client.qr.image(context, request.id, null) }) {
                            picker.launch(arrayOf("image/*"))
                        }
                    }
                },
                close = client.qr::clear,
                decoded = { client.qr.cameraResult(request.id, it) },
            )
        }
    }
}

internal fun qrScannerNotice(target: String): Int? = when {
    target.startsWith("otp:") -> R.string.text_scanned_input_stays_in_this_draft_until_you_review_and_save_it_821789c
    target in setOf("pair-approval", "handover-review", "join-account", "login-bind") ->
        R.string.text_scanning_only_reads_the_request_review_the_account_device_and_per_4f5b558
    else -> null
}

/** Dimmed overlay with a centred rounded square cutout and corner brackets for aiming a QR code. */
@Composable internal fun QrViewfinderOverlay(modifier: Modifier = Modifier) {
    val maskColor = MaterialTheme.colorScheme.scrim.copy(alpha = 0.52f)
    val frameColor = MaterialTheme.colorScheme.onViewerBackdrop.copy(alpha = 0.4f)
    val cornerColor = MaterialTheme.colorScheme.onViewerBackdrop
    Canvas(modifier.testTag("qr-viewfinder")) {
        val side = minOf(minOf(size.width, size.height) * 0.72f, 320.dp.toPx())
        if (side <= 0f) return@Canvas
        val left = (size.width - side) / 2f
        val top = (size.height - side) / 2f
        val right = left + side
        val bottom = top + side
        val radius = minOf(16.dp.toPx(), side * 0.12f)
        val cutout = Path().apply {
            fillType = PathFillType.EvenOdd
            addRect(Rect(0f, 0f, size.width, size.height))
            addRoundRect(RoundRect(left, top, right, bottom, CornerRadius(radius, radius)))
        }
        drawPath(cutout, color = maskColor)
        drawRoundRect(
            color = frameColor,
            topLeft = Offset(left, top),
            size = androidx.compose.ui.geometry.Size(side, side),
            cornerRadius = CornerRadius(radius, radius),
            style = Stroke(width = 1.5.dp.toPx()),
        )
        val arm = maxOf(minOf(28.dp.toPx(), side * 0.2f), radius + 8.dp.toPx())
        val stroke = Stroke(width = 3.5.dp.toPx(), cap = StrokeCap.Round)
        val brackets = Path().apply {
            // Top-left
            moveTo(left, top + arm); lineTo(left, top + radius)
            quadraticTo(left, top, left + radius, top); lineTo(left + arm, top)
            // Top-right
            moveTo(right - arm, top); lineTo(right - radius, top)
            quadraticTo(right, top, right, top + radius); lineTo(right, top + arm)
            // Bottom-right
            moveTo(right, bottom - arm); lineTo(right, bottom - radius)
            quadraticTo(right, bottom, right - radius, bottom); lineTo(right - arm, bottom)
            // Bottom-left
            moveTo(left + arm, bottom); lineTo(left + radius, bottom)
            quadraticTo(left, bottom, left, bottom - radius); lineTo(left, bottom - arm)
        }
        drawPath(brackets, color = cornerColor, style = stroke)
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable private fun QrScanner(
    target: String,
    requestPermission: Boolean,
    launchPermission: (() -> Unit) -> Unit,
    readImage: () -> Unit,
    close: () -> Unit,
    decoded: (String) -> Unit,
) {
    val context = LocalContext.current
    val lifecycle = LocalLifecycleOwner.current
    var allowed by remember { mutableStateOf(ContextCompat.checkSelfPermission(context, Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) }
    var cameraUnavailable by remember { mutableStateOf(false) }
    var front by remember { mutableStateOf(false) }
    var hasFlash by remember { mutableStateOf(false) }
    var torchOn by remember { mutableStateOf(false) }
    var activeController by remember { mutableStateOf<LifecycleCameraController?>(null) }
    val receive by rememberUpdatedState(decoded)
    val permission = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { allowed = it }
    LaunchedEffect(Unit) { if (!allowed && requestPermission) launchPermission { permission.launch(Manifest.permission.CAMERA) } }
    DisposableEffect(lifecycle, context) {
        val observer = LifecycleEventObserver { _, event -> if (event == Lifecycle.Event.ON_RESUME) allowed = ContextCompat.checkSelfPermission(context, Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED }
        lifecycle.lifecycle.addObserver(observer)
        onDispose { lifecycle.lifecycle.removeObserver(observer) }
    }
    FullScreenDialog(
        title = str(R.string.text_scan_a_qr_code_bbd1380),
        onDismiss = close,
        actions = {
            if (allowed && hasFlash && !cameraUnavailable) {
                IconButton(
                    onClick = { activeController?.enableTorch(!torchOn) },
                    modifier = Modifier.testTag("qr-torch-toggle"),
                ) {
                    Icon(
                        if (torchOn) Icons.Outlined.FlashlightOff else Icons.Outlined.FlashlightOn,
                        str(if (torchOn) R.string.qr_torch_off else R.string.qr_torch_on),
                    )
                }
            }
            IconButton(onClick = { front = !front }) {
                Icon(Icons.Outlined.Cameraswitch, str(R.string.text_switch_camera_01e5df0))
            }
        },
    ) {
        Column(Modifier.weight(1f).fillMaxWidth().padding(pagePadding()), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            if (cameraUnavailable) Notice(str(R.string.text_the_camera_could_not_start_choose_an_image_or_paste_the_text_0883aee), true)
            else qrScannerNotice(target)?.let { Notice(str(it)) }
            if (allowed) {
                val controller = remember(context, front) {
                    LifecycleCameraController(context).apply {
                        cameraSelector = if (front) CameraSelector.DEFAULT_FRONT_CAMERA else CameraSelector.DEFAULT_BACK_CAMERA
                        setEnabledUseCases(CameraController.IMAGE_ANALYSIS)
                        imageAnalysisBackpressureStrategy = ImageAnalysis.STRATEGY_KEEP_ONLY_LATEST
                        imageAnalysisResolutionSelector = ResolutionSelector.Builder()
                            .setAspectRatioStrategy(AspectRatioStrategy.RATIO_4_3_FALLBACK_AUTO_STRATEGY)
                            .setResolutionStrategy(
                                ResolutionStrategy(
                                    Size(1280, 960),
                                    ResolutionStrategy.FALLBACK_RULE_CLOSEST_HIGHER_THEN_LOWER,
                                ),
                            )
                            .setResolutionFilter { supportedSizes, _ ->
                                rankQrAnalysisSizes(supportedSizes.map { it.width to it.height }).map { supportedSizes[it] }
                            }
                            .build()
                    }
                }
                DisposableEffect(controller, lifecycle) {
                    val alive = AtomicBoolean(true)
                    val accepted = AtomicBoolean(false)
                    val executor = Executors.newSingleThreadExecutor()
                    val main = ContextCompat.getMainExecutor(context)
                    var last = 0L
                    var reusable = ByteArray(0)
                    activeController = controller
                    hasFlash = false
                    torchOn = false
                    val torchObserver = Observer<Int> { state ->
                        if (!alive.get()) return@Observer
                        torchOn = state == TorchState.ON
                        hasFlash = !front && controller.cameraInfo?.hasFlashUnit() == true
                    }
                    controller.torchState.observe(lifecycle, torchObserver)
                    controller.initializationFuture.addListener({
                        if (!alive.get()) return@addListener
                        val ok = runCatching { controller.initializationFuture.get() }.isSuccess
                        if (!ok) {
                            cameraUnavailable = true
                        } else {
                            hasFlash = !front && controller.cameraInfo?.hasFlashUnit() == true
                        }
                    }, main)
                    controller.setImageAnalysisAnalyzer(executor) { frame ->
                        try {
                            val now = android.os.SystemClock.elapsedRealtime()
                            if (!alive.get() || accepted.get() || now - last < 300) return@setImageAnalysisAnalyzer
                            last = now
                            if (frame.planes.isEmpty()) return@setImageAnalysisAnalyzer
                            val plane = frame.planes[0]
                            val extracted = extractLumaPlane(
                                width = frame.width,
                                height = frame.height,
                                rowStride = plane.rowStride,
                                pixelStride = plane.pixelStride,
                                buffer = plane.buffer.duplicate(),
                                reusable = reusable,
                            ) ?: return@setImageAnalysisAnalyzer
                            reusable = extracted.pixels
                            val found = try {
                                runCatching { scanQrLuma(extracted.width.toUInt(), extracted.height.toUInt(), extracted.pixels) }.getOrNull()
                            } finally { extracted.pixels.fill(0) }
                            if (found != null && alive.get() && accepted.compareAndSet(false, true)) main.execute {
                                if (alive.get() && lifecycle.lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED)) receive(found)
                                else accepted.set(false)
                            }
                        } finally { frame.close() }
                    }
                    cameraUnavailable = runCatching { controller.bindToLifecycle(lifecycle) }.isFailure
                    onDispose {
                        alive.set(false)
                        controller.torchState.removeObserver(torchObserver)
                        if (torchOn) runCatching { controller.enableTorch(false) }
                        if (activeController === controller) activeController = null
                        hasFlash = false
                        torchOn = false
                        controller.clearImageAnalysisAnalyzer()
                        controller.unbind()
                        executor.shutdownNow()
                    }
                }
                Surface(
                    Modifier.fillMaxWidth().weight(1f).testTag("qr-scanner-preview"),
                    shape = MaterialTheme.shapes.large,
                    color = MaterialTheme.colorScheme.viewerBackdrop,
                ) {
                    Box(Modifier.fillMaxSize()) {
                        AndroidView(
                            factory = {
                                PreviewView(it).apply {
                                    implementationMode = PreviewView.ImplementationMode.COMPATIBLE
                                    this.controller = controller
                                }
                            },
                            update = { if (it.controller !== controller) it.controller = controller },
                            modifier = Modifier.fillMaxSize(),
                        )
                        QrViewfinderOverlay(Modifier.fillMaxSize())
                    }
                }
                Text(
                    str(R.string.qr_place_in_frame),
                    modifier = Modifier.fillMaxWidth().testTag("qr-scanner-guidance"),
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    textAlign = TextAlign.Center,
                )
            } else Box(Modifier.weight(1f).fillMaxWidth(), contentAlignment = Alignment.Center) {
                DetailCard {
                    Text(str(R.string.text_camera_access_is_unavailable_paste_the_code_choose_an_image_or_al_224dd63), style = MaterialTheme.typography.bodyMedium)
                    OutlinedButton(
                        onClick = { launchPermission { context.startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:" + context.packageName))) } },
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
