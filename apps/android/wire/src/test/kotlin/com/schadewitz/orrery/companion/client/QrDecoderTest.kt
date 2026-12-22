// The scanner's decoding: a real pairing payload drawn as a QR code into a padded camera plane
// comes back as the same text; noise and an empty frame decode to nothing.
package com.schadewitz.orrery.companion.client

import com.google.zxing.BarcodeFormat
import com.google.zxing.EncodeHintType
import com.google.zxing.qrcode.QRCodeWriter
import com.google.zxing.qrcode.decoder.ErrorCorrectionLevel
import java.nio.ByteBuffer
import kotlin.random.Random
import kotlin.test.Test
import kotlin.test.assertContentEquals
import kotlin.test.assertEquals
import kotlin.test.assertNull

class QrDecoderTest {
    private val payload = Vectors.text(Vectors.list("payloads")[0], "text")

    private val width = 640
    private val height = 480
    private val rowStride = 704 // 64 bytes of row padding, as camera planes often have

    /**
     * A YUV_420_888-style Y plane: [text]'s QR code ([inverted]: light on dark) centered in a
     * [width] by [height] frame, each row followed by padding bytes that are not part of the image.
     */
    private fun plane(text: String, inverted: Boolean = false): ByteBuffer {
        val side = 400
        val matrix =
            QRCodeWriter().encode(
                text,
                BarcodeFormat.QR_CODE,
                side,
                side,
                mapOf(EncodeHintType.ERROR_CORRECTION to ErrorCorrectionLevel.M, EncodeHintType.MARGIN to 4),
            )
        val dark: Byte = if (inverted) 0xE0.toByte() else 0x20
        val light: Byte = if (inverted) 0x20 else 0xE0.toByte()
        val bytes = ByteArray(rowStride * (height - 1) + width)
        val padding = Random(7)
        val left = (width - matrix.width) / 2
        val top = (height - matrix.height) / 2
        for (y in 0 until height) {
            for (x in 0 until rowStride) {
                val at = y * rowStride + x
                if (at >= bytes.size) break
                bytes[at] =
                    when {
                        x >= width -> padding.nextInt(256).toByte()
                        x - left in 0 until matrix.width && y - top in 0 until matrix.height ->
                            if (matrix[x - left, y - top]) dark else light
                        else -> light
                    }
            }
        }
        return ByteBuffer.wrap(bytes)
    }

    @Test
    fun `a pairing payload drawn into a padded plane decodes to the same text`() {
        val luma = QrDecoder.luma(plane(payload), width, height, rowStride)
        assertEquals(payload, QrDecoder.decodeQr(luma, width, height))
    }

    @Test
    fun `a light-on-dark code decodes too`() {
        val luma = QrDecoder.luma(plane(payload, inverted = true), width, height, rowStride)
        assertEquals(payload, QrDecoder.decodeQr(luma, width, height))
    }

    @Test
    fun `luma drops the row padding and honours the pixel stride`() {
        // 3 by 2 pixels, rowStride 8, pixelStride 2; the buffer starts at position 1.
        val raw = byteArrayOf(99, 1, 0, 2, 0, 3, 0, 0, 0, 4, 0, 5, 0, 6)
        val buffer = ByteBuffer.wrap(raw).position(1) as ByteBuffer
        assertContentEquals(byteArrayOf(1, 2, 3, 4, 5, 6), QrDecoder.luma(buffer, 3, 2, rowStride = 8, pixelStride = 2))
        assertEquals(1, buffer.position(), "the caller's buffer is left as it was")
        val packed = ByteBuffer.wrap(byteArrayOf(1, 2, 3, 9, 4, 5, 6))
        assertContentEquals(byteArrayOf(1, 2, 3, 4, 5, 6), QrDecoder.luma(packed, 3, 2, rowStride = 4))
    }

    @Test
    fun `noise and a blank frame decode to nothing`() {
        val noise = Random(1847).nextBytes(width * height)
        assertNull(QrDecoder.decodeQr(noise, width, height))
        assertNull(QrDecoder.decodeQr(ByteArray(width * height) { 0x80.toByte() }, width, height))
    }
}
