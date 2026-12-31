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
  private var streamer: CoherenceStreamer? = null

  private fun ensureStreamer(): CoherenceStreamer {
    val existing = streamer
    if (existing != null) return existing
    val ctx = appContext.reactContext ?: throw IllegalStateException("React context unavailable")
    return CoherenceStreamer(
      context = ctx,
      onStatus = { status -> sendEvent("onStatusChange", status) },
      onPermissionRequired = { req -> sendEvent("onPermissionRequired", req) }
    ).also { streamer = it }
  }

  override fun definition() = ModuleDefinition {
    Name("CoherenceStream")

    Events("onStatusChange", "onPermissionRequired")

    AsyncFunction("startListening") { port: Int? ->
      ensureStreamer().startListening(port ?: Protocol.DEFAULT_PORT)
    }

    AsyncFunction("stopListening") {
      streamer?.stopListening()
    }

    AsyncFunction("disconnectClient") {
      streamer?.disconnectClient()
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
      streamer?.stopStream()
    }

    AsyncFunction("switchCamera") { facing: String? ->
      streamer?.switchCamera(facing)
    }

    AsyncFunction("setTorch") { enabled: Boolean ->
      streamer?.setTorch(enabled)
    }

    AsyncFunction("setMirror") { enabled: Boolean ->
      ensureStreamer().setMirror(enabled)
    }

    AsyncFunction("setRotationOffset") { degrees: Int ->
      ensureStreamer().setRotationOffset(degrees)
    }

    AsyncFunction("requestIdr") {
      streamer?.requestIdr()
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
      streamer?.stopListening()
      streamer = null
    }

    View(CoherencePreviewView::class) {
      Prop("active") { view: CoherencePreviewView, _active: Boolean ->
        view.onSurfaceAvailable = { surface ->
          streamer?.setPreviewSurface(surface)
        }
      }
      Prop("mirrored") { view: CoherencePreviewView, mirrored: Boolean? ->
        view.setMirrored(mirrored ?: false)
      }
    }
  }
}
