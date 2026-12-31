package expo.modules.coherencestream

import android.Manifest
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat

internal object StreamerRegistry {
  @Volatile
  var active: CoherenceStreamer? = null

  @Synchronized
  fun getOrCreate(context: Context): CoherenceStreamer {
    return active ?: CoherenceStreamer(context.applicationContext).also { active = it }
  }
}

class CoherenceForegroundService : Service() {
  override fun onBind(intent: Intent?): IBinder? = null

  override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
    when (intent?.action) {
      ACTION_STOP_STREAM -> StreamerRegistry.active?.stopStream()
      ACTION_DISCONNECT -> StreamerRegistry.active?.disconnectClient()
      ACTION_SHUTDOWN -> {
        StreamerRegistry.active?.stopListening()
        ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE)
        stopSelf()
        return START_NOT_STICKY
      }
    }

    val streamer = StreamerRegistry.active
    val status = streamer?.currentStatusMap()
    val state = status?.get("state") as? String ?: "idle"

    if (state == "idle") {
      ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE)
      stopSelf()
      return START_NOT_STICKY
    }

    val isStreaming = status?.get("streaming") as? Boolean ?: false
    val clientIp = status?.get("clientIp") as? String
    val localIp = status?.get("localIp") as? String
    val port = status?.get("port") as? Int ?: Protocol.DEFAULT_PORT
    val isAudioActive = (status?.get("audioEnabled") as? Boolean ?: false) &&
      (isStreaming || clientIp != null)

    ensureChannel()
    val notification = buildNotification(isStreaming, isAudioActive, clientIp, localIp, port)

    val hasCameraPerm = ContextCompat.checkSelfPermission(
      this,
      Manifest.permission.CAMERA
    ) == PackageManager.PERMISSION_GRANTED
    val hasAudioPerm = ContextCompat.checkSelfPermission(
      this,
      Manifest.permission.RECORD_AUDIO
    ) == PackageManager.PERMISSION_GRANTED

    val fgType = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
      var mask = ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC
      if (isStreaming && hasCameraPerm) {
        mask = mask or ServiceInfo.FOREGROUND_SERVICE_TYPE_CAMERA
      }
      if (isAudioActive && hasAudioPerm) {
        mask = mask or ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE
      }
      mask
    } else {
      0
    }

    try {
      ServiceCompat.startForeground(this, NOTIFICATION_ID, notification, fgType)
    } catch (_: Exception) {
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
        try {
          ServiceCompat.startForeground(
            this,
            NOTIFICATION_ID,
            notification,
            ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC
          )
        } catch (_: Exception) {}
      }
    }

    return START_STICKY
  }

  override fun onTaskRemoved(rootIntent: Intent?) {
    super.onTaskRemoved(rootIntent)
  }

  private fun ensureChannel() {
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return
    val mgr = getSystemService(NotificationManager::class.java) ?: return
    if (mgr.getNotificationChannel(CHANNEL_ID) != null) return
    val channel = NotificationChannel(
      CHANNEL_ID,
      "Coherence Background Stream",
      NotificationManager.IMPORTANCE_LOW
    ).apply {
      description = "Keeps Coherence Wi-Fi, USB, and camera active in background"
      setShowBadge(false)
    }
    mgr.createNotificationChannel(channel)
  }

  private fun buildNotification(
    isStreaming: Boolean,
    isAudioActive: Boolean,
    clientIp: String?,
    localIp: String?,
    port: Int
  ): Notification {
    val launchIntent = packageManager.getLaunchIntentForPackage(packageName)?.apply {
      addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP)
    }
    val contentIntent = PendingIntent.getActivity(
      this,
      0,
      launchIntent ?: Intent(),
      PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
    )

    val title = when {
      isStreaming && isAudioActive -> "Coherence camera & mic live"
      isStreaming -> "Coherence camera live"
      isAudioActive -> "Coherence mic live"
      clientIp != null -> "Coherence connected"
      else -> "Coherence ready in background"
    }
    val text = when {
      isStreaming && clientIp != null -> "Streaming to $clientIp"
      isStreaming -> "Streaming active"
      clientIp != null -> "Connected to $clientIp · Tap Stream when ready"
      localIp != null -> "Listening on $localIp:$port"
      else -> "Listening on USB port $port"
    }

    val builder = NotificationCompat.Builder(this, CHANNEL_ID)
      .setSmallIcon(applicationInfo.icon)
      .setContentTitle(title)
      .setContentText(text)
      .setOngoing(true)
      .setOnlyAlertOnce(true)
      .setSilent(true)
      .setContentIntent(contentIntent)
      .setPriority(NotificationCompat.PRIORITY_LOW)

    if (isStreaming) {
      val stopIntent = Intent(this, CoherenceForegroundService::class.java).apply {
        action = ACTION_STOP_STREAM
      }
      val stopPending = PendingIntent.getService(
        this,
        1,
        stopIntent,
        PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
      )
      builder.addAction(0, "Stop Stream", stopPending)
    }

    if (clientIp != null) {
      val disconnectIntent = Intent(this, CoherenceForegroundService::class.java).apply {
        action = ACTION_DISCONNECT
      }
      val disconnectPending = PendingIntent.getService(
        this,
        2,
        disconnectIntent,
        PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
      )
      builder.addAction(0, "Disconnect", disconnectPending)
    }

    val shutdownIntent = Intent(this, CoherenceForegroundService::class.java).apply {
      action = ACTION_SHUTDOWN
    }
    val shutdownPending = PendingIntent.getService(
      this,
      3,
      shutdownIntent,
      PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
    )
    builder.addAction(0, "Turn off", shutdownPending)

    return builder.build()
  }

  companion object {
    private const val CHANNEL_ID = "coherence_background_v1"
    private const val NOTIFICATION_ID = 47470
    private const val ACTION_SYNC = "expo.modules.coherencestream.ACTION_SYNC"
    private const val ACTION_STOP_STREAM = "expo.modules.coherencestream.ACTION_STOP_STREAM"
    private const val ACTION_DISCONNECT = "expo.modules.coherencestream.ACTION_DISCONNECT"
    private const val ACTION_SHUTDOWN = "expo.modules.coherencestream.ACTION_SHUTDOWN"

    fun sync(context: Context, active: Boolean) {
      try {
        val intent = Intent(context, CoherenceForegroundService::class.java).apply {
          action = ACTION_SYNC
        }
        if (active) {
          ContextCompat.startForegroundService(context, intent)
        } else {
          context.stopService(intent)
        }
      } catch (_: Exception) {}
    }
  }
}
