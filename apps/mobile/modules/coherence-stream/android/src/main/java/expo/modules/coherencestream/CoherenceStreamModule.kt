package expo.modules.coherencestream

import expo.modules.kotlin.modules.Module
import expo.modules.kotlin.modules.ModuleDefinition
import expo.modules.kotlin.records.Field
import expo.modules.kotlin.records.Record

class StreamOptions : Record {
  @Field val width: Int = 1280
  @Field val height: Int = 720
  @Field val fps: Int = 30
  @Field val bitrate: Int = 4_000_000
  @Field val port: Int = Protocol.DEFAULT_PORT
  @Field val facing: String = "back"
}

class CoherenceStreamModule : Module() {
  private var streamer: CoherenceStreamer? = null

  private fun ensureStreamer(): CoherenceStreamer {
    val existing = streamer
    if (existing != null) return existing
    val ctx = appContext.reactContext ?: throw IllegalStateException("React context unavailable")
    return CoherenceStreamer(ctx) { status ->
      sendEvent("onStatusChange", status)
    }.also { streamer = it }
  }

  override fun definition() = ModuleDefinition {
    Name("CoherenceStream")

    Events("onStatusChange")

    AsyncFunction("startServer") { options: StreamOptions? ->
      val opts = options ?: StreamOptions()
      ensureStreamer().start(
        width = opts.width,
        height = opts.height,
        fps = opts.fps,
        bitrate = opts.bitrate,
        port = opts.port,
        facing = opts.facing
      )
    }

    AsyncFunction("stopServer") {
      streamer?.stop()
    }

    AsyncFunction("switchCamera") { facing: String? ->
      streamer?.switchCamera(facing)
    }

    AsyncFunction("setTorch") { enabled: Boolean ->
      streamer?.setTorch(enabled)
    }

    AsyncFunction("requestIdr") {
      streamer?.requestIdr()
    }

    Function("getLocalIpAddress") {
      ensureStreamer().getLocalIpAddress()
    }

    OnDestroy {
      streamer?.stop()
      streamer = null
    }

    View(CoherencePreviewView::class) {
      Prop("active") { view: CoherencePreviewView, _active: Boolean ->
        view.onSurfaceAvailable = { surface ->
          streamer?.setPreviewSurface(surface)
        }
      }
    }
  }
}
