package net.dmsg.android.platform

import java.nio.ByteBuffer
import kotlin.math.abs

/** Maximum pixel count accepted directly by native `scanQrLuma`. */
internal const val MAX_QR_LUMA_PIXELS: Long = 4_000_000L

/** Upper pixel target for fast, crisp real-time QR analysis. */
private const val PREFERRED_QR_MAX_PIXELS: Long = 2_500_000L

/** Sweet-spot frame area (1280x960) balancing module sharpness and decode speed. */
private const val TARGET_QR_PIXELS: Long = 1_228_800L

/** Target long-edge bound when stride-downsampling an oversized camera frame. */
private const val MAX_DOWNSAMPLED_QR_EDGE: Int = 1600

private const val VGA_PIXELS: Long = 640L * 480L

internal data class ExtractedLuma(val width: Int, val height: Int, val pixels: ByteArray)

/**
 * Ranks CameraX candidate analysis sizes (rotation-invariant) so every supported size remains
 * available as a fallback while HD sizes within [MAX_QR_LUMA_PIXELS] are always preferred over
 * 5MP-12.5MP full-sensor streams.
 */
internal fun rankQrAnalysisSizes(candidates: List<Pair<Int, Int>>): List<Int> {
    if (candidates.size <= 1) return candidates.indices.toList()
    return candidates.indices.sortedWith(
        compareBy<Int>(
            { index ->
                val (w, h) = candidates[index]
                val area = w.toLong() * h
                val minSide = minOf(w, h)
                val maxSide = maxOf(w, h)
                when {
                    w <= 0 || h <= 0 -> 4
                    area <= PREFERRED_QR_MAX_PIXELS && minSide >= 720 && maxSide <= 1920 -> 0
                    area in VGA_PIXELS..MAX_QR_LUMA_PIXELS -> 1
                    area < VGA_PIXELS -> 2
                    else -> 3
                }
            },
            { index ->
                val (w, h) = candidates[index]
                val area = w.toLong() * h
                when {
                    area > MAX_QR_LUMA_PIXELS -> area
                    area < VGA_PIXELS -> -area
                    else -> abs(area - TARGET_QR_PIXELS)
                }
            },
            { index ->
                val (w, h) = candidates[index]
                val minSide = minOf(w, h).coerceAtLeast(1)
                val maxSide = maxOf(w, h)
                // Gently prefer 4:3 (1.333) over ultra-wide ratios when areas tie.
                abs(maxSide.toDouble() / minSide.toDouble() - 4.0 / 3.0)
            },
        ),
    )
}

/**
 * Returns an integer subsampling step so the extracted luma buffer always fits within
 * [MAX_QR_LUMA_PIXELS] even if a camera HAL ignores the requested resolution selector.
 */
internal fun qrSubsampleStep(width: Int, height: Int): Int {
    if (width <= 0 || height <= 0) return 0
    if (width.toLong() * height <= MAX_QR_LUMA_PIXELS) return 1
    var step = 2
    while (step <= minOf(width, height)) {
        val outW = width / step
        val outH = height / step
        if (outW > 0 && outH > 0 &&
            outW.toLong() * outH <= MAX_QR_LUMA_PIXELS &&
            maxOf(outW, outH) <= MAX_DOWNSAMPLED_QR_EDGE
        ) {
            return step
        }
        step++
    }
    return 0
}

/**
 * Extracts a tightly packed luminance buffer from a YUV_420_888 Y plane, honoring arbitrary
 * [rowStride], [pixelStride], and [ByteBuffer.position], and downsampling oversized frames instead
 * of silently dropping them.
 */
internal fun extractLumaPlane(
    width: Int,
    height: Int,
    rowStride: Int,
    pixelStride: Int,
    buffer: ByteBuffer,
    reusable: ByteArray = ByteArray(0),
): ExtractedLuma? {
    if (width <= 0 || height <= 0 || rowStride <= 0 || pixelStride <= 0) return null
    val origin = buffer.position()
    val end = origin.toLong() + (height - 1L) * rowStride + (width - 1L) * pixelStride
    if (origin < 0 || end < 0L || end >= buffer.limit().toLong()) return null

    val step = qrSubsampleStep(width, height)
    if (step <= 0) return null
    val outW = width / step
    val outH = height / step
    if (outW <= 0 || outH <= 0) return null

    val total = outW * outH
    val pixels = if (reusable.size == total) reusable else ByteArray(total)
    if (step == 1 && pixelStride == 1) {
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
        val srcRowStep = step * rowStride
        val srcColStep = step * pixelStride
        for (y in 0 until outH) {
            val srcRow = origin + y * srcRowStep
            val dstRow = y * outW
            for (x in 0 until outW) {
                pixels[dstRow + x] = buffer.get(srcRow + x * srcColStep)
            }
        }
    }
    return ExtractedLuma(outW, outH, pixels)
}
