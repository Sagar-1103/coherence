package expo.modules.coherencestream

import android.Manifest
import android.annotation.SuppressLint
import android.content.Context
import android.content.pm.PackageManager
import android.graphics.ImageFormat
import android.graphics.Matrix
import android.graphics.SurfaceTexture
import android.hardware.camera2.CameraCaptureSession
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraDevice
import android.hardware.camera2.CameraManager
import android.hardware.camera2.CaptureRequest
import android.media.ImageReader
import android.os.Handler
import android.os.HandlerThread
import android.os.Looper
import android.util.Size
import android.view.Surface
import android.view.TextureView
import androidx.core.content.ContextCompat
import com.google.zxing.BarcodeFormat
import com.google.zxing.BinaryBitmap
import com.google.zxing.DecodeHintType
import com.google.zxing.MultiFormatReader
import com.google.zxing.PlanarYUVLuminanceSource
import com.google.zxing.common.HybridBinarizer
import expo.modules.kotlin.AppContext
import expo.modules.kotlin.viewevent.EventDispatcher
import expo.modules.kotlin.views.ExpoView
import java.util.concurrent.atomic.AtomicBoolean

internal class CoherenceQrScannerView(
  context: Context,
  appContext: AppContext
) : ExpoView(context, appContext) {

  private val onQrScanned by EventDispatcher()
  private val textureView = TextureView(context)
  private val mainHandler = Handler(Looper.getMainLooper())

  private var active = false
  private var cameraThread: HandlerThread? = null
  private var cameraHandler: Handler? = null
  private var cameraDevice: CameraDevice? = null
  private var captureSession: CameraCaptureSession? = null
  private var imageReader: ImageReader? = null
  private var previewSize = Size(1280, 720)
  private var lastEmitMs = 0L
  private var frameCounter = 0
  private val closing = AtomicBoolean(false)

  private val qrReader = MultiFormatReader().apply {
    setHints(
      mapOf(
        DecodeHintType.POSSIBLE_FORMATS to listOf(BarcodeFormat.QR_CODE),
        DecodeHintType.TRY_HARDER to true
      )
    )
  }

  init {
    textureView.surfaceTextureListener = object : TextureView.SurfaceTextureListener {
      override fun onSurfaceTextureAvailable(surface: SurfaceTexture, width: Int, height: Int) {
        configureTransform(width, height)
        if (active) {
          startCamera()
        }
      }

      override fun onSurfaceTextureSizeChanged(surface: SurfaceTexture, width: Int, height: Int) {
        configureTransform(width, height)
      }

      override fun onSurfaceTextureDestroyed(surface: SurfaceTexture): Boolean {
        stopCamera()
        return true
      }

      override fun onSurfaceTextureUpdated(surface: SurfaceTexture) {}
    }
    addView(textureView)
  }

  fun setActive(nextActive: Boolean) {
    if (active == nextActive) return
    active = nextActive
    if (active) {
      if (textureView.isAvailable) {
        startCamera()
      }
    } else {
      stopCamera()
    }
  }

  override fun onLayout(changed: Boolean, left: Int, top: Int, right: Int, bottom: Int) {
    val w = right - left
    val h = bottom - top
    textureView.layout(0, 0, w, h)
    if (changed && w > 0 && h > 0) {
      configureTransform(w, h)
    }
  }

  override fun onDetachedFromWindow() {
    super.onDetachedFromWindow()
    stopCamera()
  }

  private fun startThread() {
    if (cameraThread != null) return
    cameraThread = HandlerThread("CoherenceQrCamera").apply { start() }
    cameraHandler = Handler(cameraThread!!.looper)
  }

  private fun stopThread() {
    cameraThread?.quitSafely()
    try {
      cameraThread?.join(500)
    } catch (_: InterruptedException) {}
    cameraThread = null
    cameraHandler = null
  }

  @SuppressLint("MissingPermission")
  private fun startCamera() {
    if (!active || cameraDevice != null) return
    if (ContextCompat.checkSelfPermission(context, Manifest.permission.CAMERA) != PackageManager.PERMISSION_GRANTED) {
      return
    }

    closing.set(false)
    startThread()
    val handler = cameraHandler ?: return
    val manager = context.getSystemService(Context.CAMERA_SERVICE) as CameraManager

    val cameraId = manager.cameraIdList.firstOrNull { id ->
      val chars = manager.getCameraCharacteristics(id)
      chars.get(CameraCharacteristics.LENS_FACING) == CameraCharacteristics.LENS_FACING_BACK
    } ?: manager.cameraIdList.firstOrNull() ?: return

    val chars = manager.getCameraCharacteristics(cameraId)
    val map = chars.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP)
    val outputSizes = map?.getOutputSizes(SurfaceTexture::class.java)?.toList().orEmpty()
    previewSize = outputSizes
      .filter { it.width in 640..1920 && it.height in 480..1080 }
      .minByOrNull { kotlin.math.abs(it.width * 9 - it.height * 16) }
      ?: Size(1280, 720)

    mainHandler.post { configureTransform(width, height) }

    try {
      manager.openCamera(cameraId, object : CameraDevice.StateCallback() {
        override fun onOpened(device: CameraDevice) {
          if (closing.get() || !active) {
            device.close()
            return
          }
          cameraDevice = device
          createSession(device, handler)
        }

        override fun onDisconnected(device: CameraDevice) {
          device.close()
          if (cameraDevice === device) cameraDevice = null
        }

        override fun onError(device: CameraDevice, error: Int) {
          device.close()
          if (cameraDevice === device) cameraDevice = null
        }
      }, handler)
    } catch (_: Exception) {
      stopCamera()
    }
  }

  private fun createSession(device: CameraDevice, handler: Handler) {
    val surfaceTexture = textureView.surfaceTexture ?: return
    surfaceTexture.setDefaultBufferSize(previewSize.width, previewSize.height)
    val previewSurface = Surface(surfaceTexture)

    val reader = ImageReader.newInstance(640, 480, ImageFormat.YUV_420_888, 2)
    reader.setOnImageAvailableListener({ r ->
      val img = try { r.acquireLatestImage() } catch (_: Exception) { null } ?: return@setOnImageAvailableListener
      try {
        frameCounter++
        if (frameCounter % 2 == 0) {
          decodeQrFrame(img.width, img.height, img.planes[0])
        }
      } finally {
        img.close()
      }
    }, handler)
    imageReader = reader

    try {
      device.createCaptureSession(
        listOf(previewSurface, reader.surface),
        object : CameraCaptureSession.StateCallback() {
          override fun onConfigured(session: CameraCaptureSession) {
            if (closing.get() || !active) {
              session.close()
              return
            }
            captureSession = session
            try {
              val req = device.createCaptureRequest(CameraDevice.TEMPLATE_PREVIEW).apply {
                addTarget(previewSurface)
                addTarget(reader.surface)
                set(CaptureRequest.CONTROL_AF_MODE, CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_PICTURE)
                set(CaptureRequest.CONTROL_AE_MODE, CaptureRequest.CONTROL_AE_MODE_ON)
              }
              session.setRepeatingRequest(req.build(), null, handler)
            } catch (_: Exception) {}
          }

          override fun onConfigureFailed(session: CameraCaptureSession) {
            session.close()
          }
        },
        handler
      )
    } catch (_: Exception) {
      stopCamera()
    }
  }

  private fun decodeQrFrame(imgWidth: Int, imgHeight: Int, yPlane: android.media.Image.Plane) {
    val now = System.currentTimeMillis()
    if (now - lastEmitMs < 1500L) return

    val rowStride = yPlane.rowStride
    val buffer = yPlane.buffer
    val data = ByteArray(buffer.remaining())
    buffer.get(data)

    val source = PlanarYUVLuminanceSource(
      data,
      rowStride,
      imgHeight,
      0,
      0,
      imgWidth,
      imgHeight,
      false
    )
    val bitmap = BinaryBitmap(HybridBinarizer(source))
    val result = try {
      qrReader.decodeWithState(bitmap)
    } catch (_: Exception) {
      null
    } finally {
      qrReader.reset()
    }

    val text = result?.text?.trim() ?: return
    if (text.startsWith("coherence://pair?")) {
      lastEmitMs = now
      mainHandler.post {
        onQrScanned(mapOf("payload" to text))
      }
    }
  }

  private fun configureTransform(viewWidth: Int, viewHeight: Int) {
    if (viewWidth <= 0 || viewHeight <= 0 || !textureView.isAvailable) return
    val matrix = Matrix()
    // Back camera sensor on portrait phone is rotated 90 degrees vs display width/height.
    val bufferW = previewSize.height.toFloat()
    val bufferH = previewSize.width.toFloat()
    val scale = maxOf(viewWidth / bufferW, viewHeight / bufferH)
    val scaledW = bufferW * scale
    val scaledH = bufferH * scale
    val dx = (viewWidth - scaledW) * 0.5f
    val dy = (viewHeight - scaledH) * 0.5f
    matrix.setScale(scaledW / viewWidth, scaledH / viewHeight)
    matrix.postTranslate(dx, dy)
    textureView.setTransform(matrix)
  }

  private fun stopCamera() {
    closing.set(true)
    try { captureSession?.close() } catch (_: Exception) {}
    captureSession = null
    try { cameraDevice?.close() } catch (_: Exception) {}
    cameraDevice = null
    try { imageReader?.close() } catch (_: Exception) {}
    imageReader = null
    stopThread()
  }
}
