package expo.modules.coherencestream

import android.content.Context
import android.view.SurfaceHolder
import android.view.SurfaceView
import expo.modules.kotlin.AppContext
import expo.modules.kotlin.views.ExpoView

internal class CoherencePreviewView(
  context: Context,
  appContext: AppContext
) : ExpoView(context, appContext) {
  private val surfaceView = SurfaceView(context)
  internal var onSurfaceAvailable: ((android.view.Surface?) -> Unit)? = null

  init {
    // Keep preview buffer 16:9 to match 720p/1080p encoder stream so Camera2 HAL doesn't throttle FPS.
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
    addView(surfaceView, LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.MATCH_PARENT))
  }
}
