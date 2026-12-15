package net.dmsg.android.ui

import net.dmsg.android.ui.kit.*
import net.dmsg.android.R
import android.graphics.Bitmap
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.size
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.MaterialTheme
import androidx.compose.ui.draw.clip
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.unit.dp
import net.dmsg.android.core.*
import net.dmsg.android.platform.BoundedImages

@Composable internal fun FileThumbnail(client: ClientController, file: LibraryFile) {
    val cacheKey = remember(file.id, file.version) { "file:thumb:${file.id}:${file.version}" }
    var bitmap by remember(cacheKey) { mutableStateOf<Bitmap?>(client.thumbnails.get(cacheKey)) }
    val image = remember(bitmap) { bitmap?.asImageBitmap() }
    // Two rows can show the same file during navigation. Each owns its cancellation.
    val operation = remember(cacheKey) { "file:thumbnail:" + requestId() }
    LaunchedEffect(cacheKey, file.local) {
        if (bitmap != null || !file.mime.startsWith("image/")) return@LaunchedEffect
        client.perform({ core ->
            client.thumbnails.get(cacheKey) ?: client.thumbnails.permit {
                val value = core.filePreview(file.id, file.version).decode().objectValue()
                value.text("content_base64url")?.takeIf { value.text("kind") == "image" }?.let { BoundedImages.thumbnail(it, 160) }
            }
        }, key = operation, quiet = true, refreshSession = false) { loaded ->
            if (loaded != null) client.thumbnails.put(cacheKey, loaded)
            bitmap = loaded
        }
    }
    DisposableEffect(operation) { onDispose { client.cancelOperation(operation) } }
    if (image != null) Image(image, null, Modifier.size(36.dp).clip(MaterialTheme.shapes.small), contentScale = ContentScale.Crop)
    else BrowseIcon(if (file.mime.startsWith("image/")) R.drawable.glyph_image else R.drawable.glyph_file)
}
