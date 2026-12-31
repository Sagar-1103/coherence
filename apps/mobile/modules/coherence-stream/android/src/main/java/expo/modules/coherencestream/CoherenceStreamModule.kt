package expo.modules.coherencestream

import android.os.Build
import android.view.WindowInsets
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import expo.modules.kotlin.modules.Module
import expo.modules.kotlin.modules.ModuleDefinition
import expo.modules.kotlin.records.Field
import expo.modules.kotlin.records.Record

class StreamOptions : Record {
  @Field val width: Int = 1280
  @Field val height: Int = 720
  @Field val fps: Int = 30
  @Field val bitrate: Int = 2_500_000
  @Field val port: Int = Protocol.DEFAULT_PORT
  @Field val facing: String = "back"
}

class CoherenceStreamModule : Module() {
  private fun ensureStreamer(): CoherenceStreamer {
    val ctx = appContext.reactContext ?: throw IllegalStateException("React context unavailable")
    return StreamerRegistry.getOrCreate(ctx).also { instance ->
      instance.setCallbacks(
        statusListener = { status -> sendEvent("onStatusChange", status) },
        permissionListener = { req -> sendEvent("onPermissionRequired", req) }
      )
    }
  }

  override fun definition() = ModuleDefinition {
    Name("CoherenceStream")

    Events("onStatusChange", "onPermissionRequired")

    AsyncFunction("startListening") { port: Int? ->
      ensureStreamer().startListening(port ?: Protocol.DEFAULT_PORT)
    }

    AsyncFunction("stopListening") {
      StreamerRegistry.active?.stopListening()
    }

    AsyncFunction("shutdownApp") {
      StreamerRegistry.active?.shutdownCompletely()
      StreamerRegistry.active = null
      appContext.reactContext?.let { ctx ->
        CoherenceForegroundService.sync(ctx, active = false)
      }
      appContext.currentActivity?.let { activity ->
        activity.runOnUiThread {
          activity.finishAndRemoveTask()
        }
      }
    }

    AsyncFunction("disconnectClient") {
      StreamerRegistry.active?.disconnectClient()
    }

    AsyncFunction("startStream") { options: StreamOptions? ->
      val opts = options ?: StreamOptions()
      ensureStreamer().startStream(
        width = opts.width,
        height = opts.height,
        fps = opts.fps,
        bitrate = opts.bitrate,
        facing = opts.facing
      )
    }

    AsyncFunction("stopStream") {
      StreamerRegistry.active?.stopStream()
    }

    AsyncFunction("switchCamera") { facing: String? ->
      ensureStreamer().switchCamera(facing)
    }

    AsyncFunction("setTorch") { enabled: Boolean ->
      StreamerRegistry.active?.setTorch(enabled)
    }

    AsyncFunction("setPaused") { paused: Boolean ->
      StreamerRegistry.active?.setPaused(paused)
    }

    AsyncFunction("setMirror") { enabled: Boolean ->
      ensureStreamer().setMirror(enabled)
    }

    AsyncFunction("setAudioEnabled") { enabled: Boolean ->
      ensureStreamer().setAudioEnabled(enabled)
    }

    AsyncFunction("setAudioSource") { source: String ->
      ensureStreamer().setAudioSource(source)
    }

    AsyncFunction("setCodec") { codec: String ->
      ensureStreamer().setCodec(codec)
    }

    AsyncFunction("setRotationOffset") { degrees: Int ->
      ensureStreamer().setRotationOffset(degrees)
    }

    AsyncFunction("setOrientationLock") { mode: String ->
      ensureStreamer().setOrientationLock(mode)
    }

    AsyncFunction("setZoom") { ratio: Float ->
      ensureStreamer().setZoom(ratio)
    }

    AsyncFunction("setExposure") { ev: Int ->
      ensureStreamer().setExposure(ev)
    }

    AsyncFunction("triggerFocus") {
      ensureStreamer().triggerFocus()
    }

    AsyncFunction("setAuthPin") { pin: String? ->
      ensureStreamer().setAuthPin(pin)
    }

    AsyncFunction("pairWithDesktop") { payloadUri: String ->
      ensureStreamer().pairWithDesktop(payloadUri)
    }

    AsyncFunction("requestIdr") {
      StreamerRegistry.active?.requestIdr()
    }

    AsyncFunction("setQuality") { options: StreamOptions? ->
      val opts = options ?: StreamOptions()
      ensureStreamer().setQuality(
        width = opts.width,
        height = opts.height,
        fps = opts.fps,
        bitrateBps = opts.bitrate
      )
    }

    Function("getStatus") {
      ensureStreamer().currentStatusMap()
    }

    Function("getLocalIpAddress") {
      ensureStreamer().getLocalIpAddress()
    }

    Function("getSystemInsets") {
      val activity = appContext.currentActivity
      val res = activity?.resources ?: appContext.reactContext?.resources
      val density = res?.displayMetrics?.density ?: 1f
      var topPx = 0
      var bottomPx = 0

      val decor = activity?.window?.decorView
      if (decor != null) {
        val compat = ViewCompat.getRootWindowInsets(decor)
        if (compat != null) {
          val bars = compat.getInsets(
            WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout()
          )
          topPx = bars.top
          bottomPx = bars.bottom
        } else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
          val wmInsets = activity.windowManager.currentWindowMetrics.windowInsets
          val bars = wmInsets.getInsets(
            WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout()
          )
          topPx = bars.top
          bottomPx = bars.bottom
        }
      }

      if (topPx == 0 && res != null) {
        val id = res.getIdentifier("status_bar_height", "dimen", "android")
        if (id > 0) topPx = res.getDimensionPixelSize(id)
      }
      if (bottomPx == 0 && res != null) {
        val id = res.getIdentifier("navigation_bar_height", "dimen", "android")
        if (id > 0) bottomPx = res.getDimensionPixelSize(id)
      }

      mapOf(
        "top" to (topPx / density).toDouble(),
        "bottom" to (bottomPx / density).toDouble()
      )
    }

    OnDestroy {
      // Keep background listener/streaming alive across Activity recreation; only detach JS callbacks.
      StreamerRegistry.active?.clearCallbacks()
    }

    View(CoherencePreviewView::class) {
      Prop("active") { view: CoherencePreviewView, active: Boolean? ->
        view.attachSurfaceListener { surface ->
          StreamerRegistry.active?.setPreviewSurface(surface)
        }
        view.setActive(active != false)
      }
      Prop("mirrored") { view: CoherencePreviewView, mirrored: Boolean? ->
        view.setMirrored(mirrored ?: false)
      }
    }

    View(CoherenceQrScannerView::class) {
      Events("onQrScanned")

      Prop("active") { view: CoherenceQrScannerView, active: Boolean? ->
        view.setActive(active != false)
      }
    }
  }
}
