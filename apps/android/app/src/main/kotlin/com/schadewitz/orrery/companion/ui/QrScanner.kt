// The pairing screen's own QR scanner: CameraX frames, decoded on the phone by ML Kit's bundled
// barcode model (QR only), handed to the pairing screen's ScanSession. Nothing it reads is logged
// or kept.
package com.schadewitz.orrery.companion.ui

import android.content.Context
import android.content.pm.PackageManager
import androidx.annotation.OptIn
import androidx.camera.core.CameraSelector
import androidx.camera.core.ExperimentalGetImage
import androidx.camera.core.ImageAnalysis
import androidx.camera.core.ImageProxy
import androidx.camera.core.Preview
import androidx.camera.lifecycle.ProcessCameraProvider
import androidx.camera.view.PreviewView
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.viewinterop.AndroidView
import androidx.lifecycle.compose.LocalLifecycleOwner
import com.google.mlkit.vision.barcode.BarcodeScanner
import com.google.mlkit.vision.barcode.BarcodeScannerOptions
import com.google.mlkit.vision.barcode.BarcodeScanning
import com.google.mlkit.vision.barcode.common.Barcode
import com.google.mlkit.vision.common.InputImage
import com.schadewitz.orrery.companion.client.ScanSession
import com.schadewitz.orrery.companion.client.ScanTicket
import com.schadewitz.orrery.companion.client.ScanVerdict
import java.util.concurrent.Executor
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors

/** Whether this phone has any camera at all. Without one the screen offers only the paste field. */
fun hasCamera(context: Context): Boolean = context.packageManager.hasSystemFeature(PackageManager.FEATURE_CAMERA_ANY)

/**
 * A live camera preview that decodes QR codes for the scan [ticket] of [session]. Each decoded
 * frame goes to [ScanSession.offer] with that ticket on the main thread, and [onVerdict] hears
 * every verdict but [ScanVerdict.Ignored]. Once the ticket is no longer current (Stop pressed, the
 * screen left, a payload accepted) no frame is decoded and a decode already in flight is dropped
 * before it reaches the gate. The camera is bound while this is in the composition and unbound
 * when it leaves (and, through the lifecycle owner, stopped while the app is in the background);
 * leaving also ends the ticket, clears the analyzer and closes the ML Kit client. [onUnavailable]
 * is called on the main thread if no camera can be opened for a current ticket.
 */
@Composable
fun QrScanner(
    description: String,
    session: ScanSession,
    ticket: ScanTicket,
    onVerdict: (ScanVerdict) -> Unit,
    onUnavailable: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val context = LocalContext.current
    val lifecycleOwner = LocalLifecycleOwner.current
    val currentOnVerdict by rememberUpdatedState(onVerdict)
    val currentOnUnavailable by rememberUpdatedState(onUnavailable)
    val previewView =
        remember {
            PreviewView(context).apply {
                // A TextureView, so the preview scrolls and clips with the rest of the screen.
                implementationMode = PreviewView.ImplementationMode.COMPATIBLE
                scaleType = PreviewView.ScaleType.FILL_CENTER
            }
        }

    DisposableEffect(lifecycleOwner, previewView, session, ticket) {
        val main: Executor = context.mainExecutor
        val analysisThread: ExecutorService = Executors.newSingleThreadExecutor()
        val scanner = BarcodeScanning.getClient(BarcodeScannerOptions.Builder().setBarcodeFormats(Barcode.FORMAT_QR_CODE).build())
        val preview = Preview.Builder().build().also { it.setSurfaceProvider(previewView.surfaceProvider) }
        val analysis =
            ImageAnalysis.Builder()
                .setBackpressureStrategy(ImageAnalysis.STRATEGY_KEEP_ONLY_LATEST)
                .build()
                .also {
                    it.setAnalyzer(
                        analysisThread,
                        QrAnalyzer(scanner, main, isCurrent = { session.isCurrent(ticket) }) { texts ->
                            // A stale ticket is Ignored here, before any gate sees the texts.
                            val verdict = session.offer(ticket, texts)
                            if (verdict != ScanVerdict.Ignored) currentOnVerdict(verdict)
                        },
                    )
                }
        val future = ProcessCameraProvider.getInstance(context)
        var bound: ProcessCameraProvider? = null
        var disposed = false

        future.addListener(
            {
                if (disposed || !session.isCurrent(ticket)) return@addListener
                try {
                    val provider = future.get()
                    val selector =
                        when {
                            provider.hasCamera(CameraSelector.DEFAULT_BACK_CAMERA) -> CameraSelector.DEFAULT_BACK_CAMERA
                            provider.hasCamera(CameraSelector.DEFAULT_FRONT_CAMERA) -> CameraSelector.DEFAULT_FRONT_CAMERA
                            else -> null
                        }
                    if (selector == null) {
                        currentOnUnavailable()
                    } else {
                        provider.bindToLifecycle(lifecycleOwner, selector, preview, analysis)
                        bound = provider
                    }
                } catch (_: Exception) {
                    // No camera service, a camera in use elsewhere, or a policy that disables it.
                    currentOnUnavailable()
                }
            },
            main,
        )

        onDispose {
            disposed = true
            // First, so a decode that finishes during the rest of this is already stale.
            session.end(ticket)
            bound?.unbind(preview, analysis)
            analysis.clearAnalyzer()
            analysisThread.shutdown()
            scanner.close()
        }
    }

    AndroidView(
        factory = { previewView },
        modifier = modifier.fillMaxWidth().aspectRatio(1f).semantics { contentDescription = description },
    )
}

/**
 * Decodes one frame at a time; a frame that arrives while one is decoding is dropped by CameraX.
 * A frame is not decoded at all once [isCurrent] says the scan ended; a decode that was already
 * running still reports, and [onTexts] (through the session) drops it as stale.
 */
private class QrAnalyzer(
    private val scanner: BarcodeScanner,
    private val main: Executor,
    private val isCurrent: () -> Boolean,
    private val onTexts: (List<String>) -> Unit,
) : ImageAnalysis.Analyzer {
    @OptIn(markerClass = [ExperimentalGetImage::class])
    override fun analyze(image: ImageProxy) {
        val media = image.image
        if (media == null || !isCurrent()) {
            image.close()
            return
        }
        scanner
            .process(InputImage.fromMediaImage(media, image.imageInfo.rotationDegrees))
            .addOnSuccessListener(main) { barcodes ->
                val texts = barcodes.mapNotNull { it.rawValue }
                if (texts.isNotEmpty()) onTexts(texts)
            }
            // The frame is the decoder's until it finishes, whether it found anything or not.
            .addOnCompleteListener(main) { image.close() }
    }
}
