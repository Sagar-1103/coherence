package expo.modules.coherencestream

import android.content.Context
import android.view.Surface
import android.view.SurfaceHolder
import android.view.SurfaceView
import expo.modules.kotlin.AppContext
import expo.modules.kotlin.views.ExpoView

internal class CoherencePreviewView(
  context: Context,
  appContext: AppContext
) : ExpoView(context, appContext) {
  private val surfaceView = SurfaceView(context)
  internal var onSurfaceAvailable: ((Surface?) -> Unit)? = null

  fun setMirrored(mirrored: Boolean) {
    surfaceView.scaleX = if (mirrored) -1f else 1f
  }

  init {
    // Keep encoder/preview buffer 16:9 for steady Camera2 FPS; SurfaceFlinger auto-rotates SurfaceView upright.
    surfaceView.holder.setFixedSize(640, 360)
    surfaceView.holder.addCallback(object : SurfaceHolder.Callback {
      override fun surfaceCreated(holder: SurfaceHolder) {
        onSurfaceAvailable?.invoke(holder.surface)
      }

      override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {
        onSurfaceAvailable?.invoke(holder.surface)
      }

      override fun surfaceDestroyed(holder: SurfaceHolder) {
        onSurfaceAvailable?.invoke(null)
      }
    })
    addView(surfaceView)
  }

  override fun onLayout(changed: Boolean, left: Int, top: Int, right: Int, bottom: Int) {
    val w = right - left
    val h = bottom - top
    if (w <= 0 || h <= 0) return

    // Aspect-fill (center crop) the rotated camera preview so the viewfinder never stretches.
    val aspectW = if (h > w) 9f else 16f
    val aspectH = if (h > w) 16f else 9f
    val targetRatio = aspectW / aspectH
    val viewRatio = w.toFloat() / h.toFloat()

    val childW: Int
    val childH: Int
    if (viewRatio > targetRatio) {
      childW = w
      childH = (w / targetRatio).toInt()
    } else {
      childH = h
      childW = (h * targetRatio).toInt()
    }

    val dx = (w - childW) / 2
    val dy = (h - childH) / 2
    surfaceView.layout(dx, dy, dx + childW, dy + childH)
  }
}
