package net.dmsg.android.platform

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.nio.ByteBuffer

class QrCameraFrameTest {
    @Test fun ranksMotoG54StyleYuvSizesWithinFourMegapixelsFirst() {
        val motoG54Sizes = listOf(
            4080 to 3072,
            4000 to 3000,
            3840 to 2160,
            3072 to 3072,
            3264 to 2448,
            2560 to 1920,
            2560 to 1440,
            1920 to 1080,
            1600 to 1200,
            1440 to 1080,
            1280 to 960,
            1280 to 720,
            960 to 720,
            640 to 480,
        )
        val ranked = rankQrAnalysisSizes(motoG54Sizes).map { motoG54Sizes[it] }
        assertEquals(motoG54Sizes.size, ranked.size)
        assertEquals(1280 to 960, ranked.first())
        assertTrue(ranked.take(6).all { it.first.toLong() * it.second <= MAX_QR_LUMA_PIXELS })
        // Every >4MP full-sensor size is demoted behind all bounded candidates.
        val firstOversized = ranked.indexOfFirst { it.first.toLong() * it.second > MAX_QR_LUMA_PIXELS }
        val lastBounded = ranked.indexOfLast { it.first.toLong() * it.second <= MAX_QR_LUMA_PIXELS }
        assertTrue(firstOversized > lastBounded)
    }

    @Test fun prefersSixteenByNineHdWhenNoFourByThreeHdExists() {
        val sizes = listOf(
            4080 to 3072,
            3264 to 2448,
            2560 to 1920,
            1920 to 1080,
            1280 to 720,
            640 to 480,
        )
        val ranked = rankQrAnalysisSizes(sizes).map { sizes[it] }
        assertEquals(1280 to 720, ranked[0])
        assertEquals(1920 to 1080, ranked[1])
        assertEquals(640 to 480, ranked[2])
    }

    @Test fun extractsPaddedRowStrideAndNonZeroOrigin() {
        val width = 4
        val height = 3
        val rowStride = 6
        val prefix = 5
        val raw = ByteArray(prefix + (height - 1) * rowStride + width) { 99 }
        for (y in 0 until height) {
            for (x in 0 until width) {
                raw[prefix + y * rowStride + x] = (y * 10 + x).toByte()
            }
        }
        val buffer = ByteBuffer.wrap(raw).apply { position(prefix) }
        val extracted = extractLumaPlane(width, height, rowStride, pixelStride = 1, buffer = buffer)
        assertNotNull(extracted)
        assertEquals(width, extracted!!.width)
        assertEquals(height, extracted.height)
        assertEquals(
            listOf<Byte>(0, 1, 2, 3, 10, 11, 12, 13, 20, 21, 22, 23),
            extracted.pixels.toList(),
        )
    }

    @Test fun downsamplesOversizedFullSensorFramesInsteadOfDroppingThem() {
        assertEquals(1, qrSubsampleStep(1280, 960))
        assertEquals(2, qrSubsampleStep(2560, 1920))
        assertEquals(3, qrSubsampleStep(4080, 3072))

        val width = 2560
        val height = 1920
        val rowStride = 2624 // 64-byte MediaTek-style alignment padding
        val backing = ByteArray((height - 1) * rowStride + width)
        // Mark two sampled pixels at (0, 0) and (2, 4) -> output (0, 0) and (1, 2).
        backing[0] = 42
        backing[4 * rowStride + 2] = 77
        val extracted = extractLumaPlane(width, height, rowStride, pixelStride = 1, buffer = ByteBuffer.wrap(backing))
        assertNotNull(extracted)
        assertEquals(1280, extracted!!.width)
        assertEquals(960, extracted.height)
        assertEquals(42.toByte(), extracted.pixels[0])
        assertEquals(77.toByte(), extracted.pixels[2 * 1280 + 1])
    }

    @Test fun rejectsTruncatedOrInvalidBuffersSafely() {
        val small = ByteBuffer.wrap(ByteArray(10))
        assertNull(extractLumaPlane(4, 3, 4, 1, small))
        assertNull(extractLumaPlane(0, 3, 4, 1, small))
        assertNull(extractLumaPlane(4, 3, 0, 1, small))
        assertNull(extractLumaPlane(4, 3, 4, 0, small))
    }
}
