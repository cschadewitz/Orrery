// The pairing scanner's QR decoding: a camera frame's luminance in, the code's text out. ZXing core,
// on the phone; nothing here touches the network, logs or keeps what it reads.
package com.schadewitz.orrery.companion.client

import com.google.zxing.BarcodeFormat
import com.google.zxing.BinaryBitmap
import com.google.zxing.DecodeHintType
import com.google.zxing.MultiFormatReader
import com.google.zxing.PlanarYUVLuminanceSource
import com.google.zxing.ReaderException
import com.google.zxing.common.HybridBinarizer
import java.nio.ByteBuffer

/**
 * Pure helpers for the scanner's analyzer, kept off Android so they are tested on the JVM. The app
 * copies a frame's Y plane with [luma] and hands it to [decodeQr] on its analysis thread.
 */
public object QrDecoder {
    private val hints: Map<DecodeHintType, Any> =
        mapOf(
            DecodeHintType.POSSIBLE_FORMATS to listOf(BarcodeFormat.QR_CODE),
            DecodeHintType.TRY_HARDER to true,
            // Light-on-dark codes too (a dark theme), tried only when the normal pass finds nothing.
            DecodeHintType.ALSO_INVERTED to true,
            DecodeHintType.CHARACTER_SET to "UTF-8",
        )

    /**
     * Copies a [width] by [height] luminance plane out of [plane], one byte per pixel, dropping the
     * row padding ([rowStride] bytes from one row's start to the next) and any gaps between pixels
     * ([pixelStride]). The last row may end right after its last pixel. [plane]'s position and
     * limit are left as they were.
     */
    public fun luma(plane: ByteBuffer, width: Int, height: Int, rowStride: Int, pixelStride: Int = 1): ByteArray {
        require(width > 0 && height > 0) { "empty frame" }
        require(pixelStride >= 1 && rowStride >= (width - 1) * pixelStride + 1) { "strides too small" }
        val source = plane.duplicate()
        val base = source.position()
        val out = ByteArray(width * height)
        for (y in 0 until height) {
            val rowStart = base + y * rowStride
            if (pixelStride == 1) {
                source.position(rowStart)
                source.get(out, y * width, width)
            } else {
                for (x in 0 until width) out[y * width + x] = source.get(rowStart + x * pixelStride)
            }
        }
        return out
    }

    /**
     * The text of a QR code in the centered square of the [width] by [height] frame [luma] (one
     * byte per pixel, row after row), or null if none decodes. The square is what the scanner's
     * square, center-cropped preview shows. A frame with no code, or a damaged one, is null.
     */
    public fun decodeQr(luma: ByteArray, width: Int, height: Int): String? {
        require(width > 0 && height > 0 && luma.size >= width * height) { "frame smaller than its size" }
        val side = minOf(width, height)
        val source = PlanarYUVLuminanceSource(luma, width, height, (width - side) / 2, (height - side) / 2, side, side, false)
        return try {
            MultiFormatReader().decode(BinaryBitmap(HybridBinarizer(source)), hints).text
        } catch (_: ReaderException) {
            // NotFound, Checksum or Format: no readable code in this frame; the next one may be.
            null
        }
    }
}
