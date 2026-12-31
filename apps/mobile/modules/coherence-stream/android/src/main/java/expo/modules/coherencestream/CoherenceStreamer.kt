package expo.modules.coherencestream

import android.Manifest
import android.annotation.SuppressLint
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.graphics.Rect
import android.hardware.camera2.CameraCaptureSession
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraDevice
import android.hardware.camera2.CameraManager
import android.hardware.camera2.CaptureRequest
import android.hardware.camera2.params.StreamConfigurationMap
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.media.MediaFormat
import android.media.MediaRecorder
import android.media.audiofx.AcousticEchoCanceler
import android.media.audiofx.NoiseSuppressor
import android.net.wifi.WifiManager
import android.net.Uri
import android.os.BatteryManager
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.HandlerThread
import android.os.PowerManager
import android.os.SystemClock
import android.util.Range
import android.view.OrientationEventListener
import android.view.Surface
import androidx.core.content.ContextCompat
import org.json.JSONArray
import org.json.JSONObject
import java.io.BufferedInputStream
import java.io.DataInputStream
import java.io.OutputStream
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.Inet4Address
import java.net.InetSocketAddress
import java.net.NetworkInterface
import java.net.ServerSocket
import java.net.Socket
import java.security.MessageDigest
import java.security.SecureRandom
import java.util.Collections
import java.util.concurrent.ArrayBlockingQueue
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Semaphore
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong
import javax.crypto.Mac
import javax.crypto.spec.SecretKeySpec

internal class CoherenceStreamer(
  private val context: Context
) {
  private data class OutboundPacket(
    val isVideo: Boolean,
    val isKeyFrame: Boolean,
    val bytes: ByteArray
  )

  @Volatile private var onStatus: ((Map<String, Any?>) -> Unit)? = null
  @Volatile private var onPermissionRequired: ((Map<String, Any?>) -> Unit)? = null

  private data class FailedAuthState(
    val count: Int,
    val lockedUntilMs: Long
  )

  private val listening = AtomicBoolean(false)
  private val streaming = AtomicBoolean(false)
  private val activeClientId = AtomicLong(0)
  private val connectionSeq = AtomicLong(0)
  private val pendingHandshakeSem = Semaphore(4)
  private val secureRandom = SecureRandom()
  private val pairedTokens = Collections.synchronizedSet(LinkedHashSet<String>())
  private val failedAuthByIp = ConcurrentHashMap<String, FailedAuthState>()
  private val clientSwapLock = Any()
  private var serverSocket: ServerSocket? = null
  private var discoverySocket: DatagramSocket? = null
  private var acceptThread: Thread? = null
  private var discoveryThread: Thread? = null
  private var encoderThread: Thread? = null
  private var telemetryThread: Thread? = null
  private var writerThread: Thread? = null
  private var multicastLock: WifiManager.MulticastLock? = null
  private var wifiLock: WifiManager.WifiLock? = null

  private var cameraThread: HandlerThread? = null
  private var cameraHandler: Handler? = null
  private var cameraDevice: CameraDevice? = null
  private var captureSession: CameraCaptureSession? = null
  private var captureBuilder: CaptureRequest.Builder? = null
  private var mediaCodec: MediaCodec? = null
  private var encoderSurface: Surface? = null
  @Volatile private var previewSurface: Surface? = null
  @Volatile private var activeSessionPreviewSurface: Surface? = null
  private val captureGeneration = AtomicLong(0)
  private var wakeLock: PowerManager.WakeLock? = null

  private val clientLock = Any()
  @Volatile private var clientSocket: Socket? = null
  @Volatile private var clientOut: OutputStream? = null
  @Volatile private var spsPpsConfig: ByteArray? = null
  @Volatile private var dropUntilIdr = false
  @Volatile private var lastAutoIdrMs = 0L
  private val disconnectStopGeneration = AtomicLong(0)

  private val sendQueue = ArrayBlockingQueue<OutboundPacket>(24)

  fun setCallbacks(
    statusListener: (Map<String, Any?>) -> Unit,
    permissionListener: (Map<String, Any?>) -> Unit
  ) {
    onStatus = statusListener
    onPermissionRequired = permissionListener
  }

  fun clearCallbacks() {
    onStatus = null
    onPermissionRequired = null
  }

  private var streamWidth = 1280
  private var streamHeight = 720
  private var streamFps = 30
  private var streamBitrate = 2_500_000
  private var streamPort = Protocol.DEFAULT_PORT
  private var activeFacing = "back"
  @Volatile private var paused = false
  @Volatile private var torchEnabled = false
  @Volatile private var mirrorEnabled = false
  @Volatile private var videoCodec = "h264"
  @Volatile private var audioSourceMode = "camcorder"
  @Volatile private var audioEnabled = false
  @Volatile private var audioRecording = false
  private var audioThread: Thread? = null
  private var audioRecord: AudioRecord? = null
  private var aec: AcousticEchoCanceler? = null
  private var ns: NoiseSuppressor? = null
  @Volatile private var rotationOffset = 0
  @Volatile private var orientationLock = "auto"
  @Volatile private var zoomRatio = 1.0f
  @Volatile private var maxZoom = 1.0f
  @Volatile private var exposureEv = 0
  @Volatile private var exposureMin = 0
  @Volatile private var exposureMax = 0
  @Volatile private var activeSensorRect: Rect? = null
  @Volatile private var supportsVideoStab = false
  @Volatile private var supportsFastNr = false
  @Volatile private var supportsFastEdge = false
  @Volatile private var authPin: String? = generateRandomPin()
  @Volatile private var currentSensorOrientation = 90
  @Volatile private var deviceRotationDegrees = 0
  @Volatile private var currentStreamRotation = 90
  private var orientationListener: OrientationEventListener? = null

  fun setPreviewSurface(surface: Surface?) {
    if (previewSurface === surface) return
    previewSurface = surface
    if (streaming.get()) {
      cameraHandler?.post { restartCaptureSession() }
    }
  }

  @Synchronized
  fun startListening(port: Int = Protocol.DEFAULT_PORT) {
    if (listening.get()) {
      if (streamPort == port) {
        emitStatus(currentState(), clientSocket?.inetAddress?.hostAddress)
        return
      }
      stopListening()
    }

    streamPort = port
    listening.set(true)
    acquireWifiLocks()
    startOrientationListener()
    startServerSocket()
    startDiscoveryResponder()
    startTelemetryLoop()
    syncPowerAndServiceState()
    emitStatus(currentState(), clientSocket?.inetAddress?.hostAddress)
  }

  @Synchronized
  fun stopListening() {
    val wasActive = listening.getAndSet(false) ||
      streaming.get() ||
      clientSocket != null ||
      serverSocket != null ||
      discoverySocket != null
    audioEnabled = false
    if (!wasActive) {
      releaseWifiLocks()
      releaseWakeLock()
      CoherenceForegroundService.sync(context, active = false)
      emitStatus("idle", null)
      return
    }
    activeClientId.incrementAndGet()
    cancelDisconnectStop()
    sendDisconnectNotice()
    closeClient()
    try {
      serverSocket?.close()
    } catch (_: Exception) {}
    serverSocket = null
    try {
      discoverySocket?.close()
    } catch (_: Exception) {}
    discoverySocket = null
    stopStream()
    stopOrientationListener()
    try {
      acceptThread?.join(300)
    } catch (_: Exception) {}
    acceptThread = null
    try {
      discoveryThread?.join(300)
    } catch (_: Exception) {}
    discoveryThread = null
    try {
      telemetryThread?.interrupt()
      telemetryThread?.join(300)
    } catch (_: Exception) {}
    telemetryThread = null
    releaseWifiLocks()
    releaseWakeLock()
    CoherenceForegroundService.sync(context, active = false)

    emitStatus("idle", null)
  }

  @Synchronized
  fun shutdownCompletely() {
    stopListening()
    clearCallbacks()
  }

  @Synchronized
  fun disconnectClient() {
    if (clientSocket == null) return
    activeClientId.incrementAndGet()
    cancelDisconnectStop()
    paused = false
    stopStream()
    sendDisconnectNotice()
    closeClient()
    syncPowerAndServiceState()
    if (listening.get()) {
      emitStatus(currentState(), null)
    }
  }

  private fun cancelDisconnectStop() {
    disconnectStopGeneration.incrementAndGet()
  }

  private fun scheduleDisconnectStop() {
    val gen = disconnectStopGeneration.incrementAndGet()
    Thread({
      try {
        Thread.sleep(2_500)
      } catch (_: InterruptedException) {
        return@Thread
      }
      if (disconnectStopGeneration.get() != gen) return@Thread
      synchronized(this@CoherenceStreamer) {
        if (disconnectStopGeneration.get() == gen && clientSocket == null) {
          if (streaming.get()) {
            stopStream()
          } else {
            syncPowerAndServiceState()
            emitStatus(currentState(), null)
          }
        }
      }
    }, "CoherenceDisconnectGrace").apply {
      isDaemon = true
      start()
    }
  }

  @Synchronized
  fun startStream(
    width: Int = streamWidth,
    height: Int = streamHeight,
    fps: Int = streamFps,
    bitrate: Int = streamBitrate,
    facing: String = activeFacing
  ) {
    if (!listening.get()) {
      startListening(streamPort)
    }

    if (clientSocket == null) {
      emitStatus(currentState(), null, "Connect a desktop device first")
      return
    }

    val hasCameraPerm = ContextCompat.checkSelfPermission(
      context,
      Manifest.permission.CAMERA
    ) == PackageManager.PERMISSION_GRANTED
    if (!hasCameraPerm) {
      onPermissionRequired?.invoke(
        mapOf(
          "width" to width,
          "height" to height,
          "fps" to fps,
          "bitrate" to bitrate,
          "facing" to facing
        )
      )
      return
    }

    if (streaming.get()) {
      if (facing != activeFacing) {
        switchCamera(facing)
      }
      if (width != streamWidth || height != streamHeight || fps != streamFps || bitrate != streamBitrate) {
        setQuality(width, height, fps, bitrate)
      }
      sendTelemetry()
      emitStatus(currentState(), clientSocket?.inetAddress?.hostAddress)
      return
    }

    streamWidth = width
    streamHeight = height
    streamFps = fps
    streamBitrate = bitrate
    activeFacing = facing
    paused = false
    torchEnabled = false
    spsPpsConfig = null
    dropUntilIdr = false
    lastAutoIdrMs = 0L
    cancelDisconnectStop()
    sendQueue.removeIf { it.isVideo }
    streaming.set(true)

    syncPowerAndServiceState()
    startOrientationListener()
    startCameraThread()
    startMediaCodec()
    openCamera(activeFacing)
    sendTelemetry()

    emitStatus(currentState(), clientSocket?.inetAddress?.hostAddress)
  }

  @Synchronized
  fun stopStream() {
    cancelDisconnectStop()
    if (!streaming.getAndSet(false)) {
      return
    }
    paused = false
    torchEnabled = false
    closeCamera()
    stopMediaCodec()
    stopCameraThread()
    spsPpsConfig = null
    dropUntilIdr = false
    sendQueue.removeIf { it.isVideo }

    if (clientSocket != null) {
      sendTelemetry()
    }
    syncPowerAndServiceState()
    emitStatus(currentState(), clientSocket?.inetAddress?.hostAddress)
  }

  fun switchCamera(facing: String?) {
    activeFacing = when (facing?.lowercase()) {
      "front" -> "front"
      "back" -> "back"
      else -> if (activeFacing == "back") "front" else "back"
    }
    torchEnabled = false
    if (streaming.get()) {
      cameraHandler?.post {
        closeCamera()
        openCamera(activeFacing)
      }
    }
    if (clientSocket != null) {
      sendTelemetry()
    }
    emitStatus(currentState(), clientSocket?.inetAddress?.hostAddress)
  }

  fun setPaused(enabled: Boolean) {
    if (!streaming.get()) {
      paused = false
      return
    }
    if (paused == enabled) {
      emitStatus(currentState(), clientSocket?.inetAddress?.hostAddress)
      return
    }
    paused = enabled
    if (enabled) {
      sendQueue.removeIf { it.isVideo }
      dropUntilIdr = true
    } else {
      dropUntilIdr = true
      requestIdr()
    }
    if (clientSocket != null) {
      sendTelemetry()
    }
    emitStatus(currentState(), clientSocket?.inetAddress?.hostAddress)
  }

  fun setTorch(enabled: Boolean) {
    if (!streaming.get() || activeFacing == "front") return
    torchEnabled = enabled
    cameraHandler?.post {
      try {
        captureBuilder?.set(
          CaptureRequest.FLASH_MODE,
          if (enabled) CaptureRequest.FLASH_MODE_TORCH else CaptureRequest.FLASH_MODE_OFF
        )
        val req = captureBuilder?.build()
        if (req != null) {
          captureSession?.setRepeatingRequest(req, null, cameraHandler)
        }
      } catch (_: Exception) {}
    }
    if (clientSocket != null) {
      sendTelemetry()
    }
    emitStatus(currentState(), clientSocket?.inetAddress?.hostAddress)
  }

  fun setMirror(enabled: Boolean) {
    mirrorEnabled = enabled
    if (clientSocket != null) {
      sendTelemetry()
    }
    emitStatus(currentState(), clientSocket?.inetAddress?.hostAddress)
  }

  private fun querySupportedResolutions(): List<Map<String, Int>> {
    val candidates = listOf(
      Triple(848, 480, 30),
      Triple(1280, 720, 30),
      Triple(1280, 720, 60),
      Triple(1920, 1080, 30),
      Triple(1920, 1080, 60),
      Triple(2560, 1440, 30),
      Triple(3840, 2160, 30)
    )
    return try {
      val manager = context.getSystemService(Context.CAMERA_SERVICE) as CameraManager
      var maxCamW = 1920
      var maxCamH = 1080
      var maxCamFps = 30
      for (id in manager.cameraIdList) {
        val chars = manager.getCameraCharacteristics(id)
        val map = chars.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP)
        val sizes = map?.getOutputSizes(MediaRecorder::class.java)
        sizes?.forEach { sz ->
          if (sz.width >= maxCamW && sz.height >= maxCamH) {
            maxCamW = sz.width
            maxCamH = sz.height
          }
        }
        val fpsRanges = chars.get(CameraCharacteristics.CONTROL_AE_AVAILABLE_TARGET_FPS_RANGES)
        fpsRanges?.forEach { r ->
          if (r.upper > maxCamFps) maxCamFps = r.upper
        }
      }

      val encList = MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos.filter { it.isEncoder }
      val avcCaps = encList.firstOrNull {
        it.supportedTypes.any { t -> t.equals(MediaFormat.MIMETYPE_VIDEO_AVC, ignoreCase = true) }
      }?.getCapabilitiesForType(MediaFormat.MIMETYPE_VIDEO_AVC)?.videoCapabilities
      val hevcCaps = encList.firstOrNull {
        it.supportedTypes.any { t -> t.equals(MediaFormat.MIMETYPE_VIDEO_HEVC, ignoreCase = true) }
      }?.getCapabilitiesForType(MediaFormat.MIMETYPE_VIDEO_HEVC)?.videoCapabilities

      candidates.filter { (w, h, fps) ->
        val camFits = w <= maxCamW && h <= maxCamH && fps <= maxCamFps
        val codecFits = (avcCaps?.areSizeAndRateSupported(w, h, fps.toDouble()) == true) ||
          (hevcCaps?.areSizeAndRateSupported(w, h, fps.toDouble()) == true) ||
          (w <= 1920 && h <= 1080 && fps <= 30)
        camFits && codecFits
      }.map { (w, h, fps) ->
        mapOf("width" to w, "height" to h, "fps" to fps)
      }
    } catch (_: Exception) {
      listOf(
        mapOf("width" to 848, "height" to 480, "fps" to 30),
        mapOf("width" to 1280, "height" to 720, "fps" to 30),
        mapOf("width" to 1920, "height" to 1080, "fps" to 30)
      )
    }
  }

  fun isHevcSupported(): Boolean {
    return try {
      val list = MediaCodecList(MediaCodecList.REGULAR_CODECS)
      list.codecInfos.any { info ->
        info.isEncoder && info.supportedTypes.any {
          it.equals(MediaFormat.MIMETYPE_VIDEO_HEVC, ignoreCase = true)
        }
      }
    } catch (_: Exception) {
      false
    }
  }

  fun setCodec(codec: String) {
    val wantHevc = codec.equals("hevc", ignoreCase = true) || codec.equals("h265", ignoreCase = true)
    val next = if (wantHevc && isHevcSupported()) "hevc" else "h264"
    if (videoCodec == next) {
      emitStatus(currentState(), clientSocket?.inetAddress?.hostAddress)
      return
    }
    videoCodec = next
    if (streaming.get()) {
      cameraHandler?.post {
        spsPpsConfig = null
        dropUntilIdr = true
        closeCamera()
        stopMediaCodec()
        startMediaCodec()
        openCamera(activeFacing)
        sendVideoConfig()
      }
    }
    if (clientSocket != null) {
      sendTelemetry()
    }
    emitStatus(currentState(), clientSocket?.inetAddress?.hostAddress)
  }

  @Synchronized
  fun setAudioSource(source: String) {
    val normalized = when (source.lowercase()) {
      "voice_communication", "voice" -> "voice_communication"
      "mic" -> "mic"
      else -> "camcorder"
    }
    if (audioSourceMode == normalized) {
      emitStatus(currentState(), clientSocket?.inetAddress?.hostAddress)
      return
    }
    audioSourceMode = normalized
    if (audioRecording && audioEnabled && clientSocket != null) {
      stopAudioCapture()
      startAudioCapture()
    }
    if (clientSocket != null) {
      sendTelemetry()
    }
    emitStatus(currentState(), clientSocket?.inetAddress?.hostAddress)
  }

  @Synchronized
  fun setAudioEnabled(enabled: Boolean) {
    if (enabled) {
      val hasAudioPerm = ContextCompat.checkSelfPermission(
        context,
        Manifest.permission.RECORD_AUDIO
      ) == PackageManager.PERMISSION_GRANTED
      if (!hasAudioPerm) {
        onPermissionRequired?.invoke(
          mapOf(
            "kind" to "audio",
            "width" to streamWidth,
            "height" to streamHeight,
            "fps" to streamFps,
            "bitrate" to streamBitrate,
            "facing" to activeFacing
          )
        )
        return
      }
      audioEnabled = true
      if (clientSocket != null) {
        startAudioCapture()
      }
    } else {
      audioEnabled = false
      stopAudioCapture()
    }
    syncPowerAndServiceState()
    if (clientSocket != null) {
      sendTelemetry()
    }
    emitStatus(currentState(), clientSocket?.inetAddress?.hostAddress)
  }

  fun setRotationOffset(degrees: Int) {
    rotationOffset = ((degrees % 360) + 360) % 360
    updateComputedRotation(sendIfChanged = streaming.get())
    if (clientSocket != null) {
      sendTelemetry()
    }
    emitStatus(currentState(), clientSocket?.inetAddress?.hostAddress)
  }

  fun setOrientationLock(mode: String) {
    val normalized = when (mode.lowercase()) {
      "portrait", "landscape", "auto" -> mode.lowercase()
      else -> "auto"
    }
    orientationLock = normalized
    updateComputedRotation(sendIfChanged = streaming.get())
    if (clientSocket != null) {
      sendTelemetry()
    }
    emitStatus(currentState(), clientSocket?.inetAddress?.hostAddress)
  }

  fun setZoom(ratio: Float) {
    val clamped = ratio.coerceIn(1.0f, maxZoom.coerceAtLeast(1.0f))
    zoomRatio = clamped
    if (streaming.get()) {
      cameraHandler?.post {
        try {
          val builder = captureBuilder ?: return@post
          applyZoomAndExposure(builder)
          val req = builder.build()
          captureSession?.setRepeatingRequest(req, null, cameraHandler)
        } catch (_: Exception) {}
      }
    }
    if (clientSocket != null) {
      sendTelemetry()
    }
    emitStatus(currentState(), clientSocket?.inetAddress?.hostAddress)
  }

  fun setExposure(ev: Int) {
    val clamped = if (exposureMax > exposureMin) ev.coerceIn(exposureMin, exposureMax) else 0
    exposureEv = clamped
    if (streaming.get()) {
      cameraHandler?.post {
        try {
          val builder = captureBuilder ?: return@post
          applyZoomAndExposure(builder)
          val req = builder.build()
          captureSession?.setRepeatingRequest(req, null, cameraHandler)
        } catch (_: Exception) {}
      }
    }
    if (clientSocket != null) {
      sendTelemetry()
    }
    emitStatus(currentState(), clientSocket?.inetAddress?.hostAddress)
  }

  fun triggerFocus() {
    if (!streaming.get()) return
    cameraHandler?.post {
      try {
        val builder = captureBuilder ?: return@post
        val session = captureSession ?: return@post
        builder.set(CaptureRequest.CONTROL_AF_MODE, CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_VIDEO)
        builder.set(CaptureRequest.CONTROL_AF_TRIGGER, CaptureRequest.CONTROL_AF_TRIGGER_START)
        session.capture(builder.build(), null, cameraHandler)
        builder.set(CaptureRequest.CONTROL_AF_TRIGGER, CaptureRequest.CONTROL_AF_TRIGGER_IDLE)
        session.setRepeatingRequest(builder.build(), null, cameraHandler)
      } catch (_: Exception) {}
    }
  }

  private fun generateRandomPin(): String {
    return (100_000 + secureRandom.nextInt(900_000)).toString()
  }

  private fun randomNonceHex(numBytes: Int = 16): String {
    val buf = ByteArray(numBytes)
    secureRandom.nextBytes(buf)
    val hexChars = "0123456789abcdef"
    val sb = StringBuilder(buf.size * 2)
    for (b in buf) {
      val v = b.toInt() and 0xff
      sb.append(hexChars[v ushr 4])
      sb.append(hexChars[v and 0x0f])
    }
    return sb.toString()
  }

  private fun hmacSha256Hex(secret: String, message: String): String {
    val mac = Mac.getInstance("HmacSHA256")
    mac.init(SecretKeySpec(secret.toByteArray(Charsets.UTF_8), "HmacSHA256"))
    val digest = mac.doFinal(message.toByteArray(Charsets.UTF_8))
    val hexChars = "0123456789abcdef"
    val sb = StringBuilder(digest.size * 2)
    for (b in digest) {
      val v = b.toInt() and 0xff
      sb.append(hexChars[v ushr 4])
      sb.append(hexChars[v and 0x0f])
    }
    return sb.toString()
  }

  private fun constantTimeEquals(a: String, b: String): Boolean {
    return MessageDigest.isEqual(
      a.toByteArray(Charsets.UTF_8),
      b.toByteArray(Charsets.UTF_8)
    )
  }

  private fun isIpRateLimited(ip: String?): Boolean {
    if (ip.isNullOrEmpty()) return false
    val state = failedAuthByIp[ip] ?: return false
    val now = SystemClock.elapsedRealtime()
    if (state.lockedUntilMs > now) return true
    if (state.lockedUntilMs > 0L && now >= state.lockedUntilMs) {
      failedAuthByIp.remove(ip)
    }
    return false
  }

  private fun recordAuthFailure(ip: String?) {
    if (ip.isNullOrEmpty()) return
    val now = SystemClock.elapsedRealtime()
    failedAuthByIp.compute(ip) { _, prev ->
      val nextCount = if (prev == null || (prev.lockedUntilMs in 1..now)) 1 else prev.count + 1
      val lockUntil = if (nextCount >= 5) now + 30_000L else 0L
      FailedAuthState(nextCount, lockUntil)
    }
  }

  private fun clearAuthFailures(ip: String?) {
    if (!ip.isNullOrEmpty()) {
      failedAuthByIp.remove(ip)
    }
  }

  fun setAuthPin(pin: String?) {
    val trimmed = pin?.trim()
    authPin = when {
      trimmed.isNullOrEmpty() -> null
      trimmed.equals("RANDOM", ignoreCase = true) -> generateRandomPin()
      else -> trimmed
    }
    emitStatus(currentState(), clientSocket?.inetAddress?.hostAddress)
  }

  fun setQuality(width: Int, height: Int, fps: Int, bitrateBps: Int) {
    val cleanW = width.coerceIn(160, 3840)
    val cleanH = height.coerceIn(120, 2160)
    val cleanFps = fps.coerceIn(1, 60)
    val cleanBitrate = bitrateBps.coerceIn(100_000, 30_000_000)

    if (!streaming.get()) {
      streamWidth = cleanW
      streamHeight = cleanH
      streamFps = cleanFps
      streamBitrate = cleanBitrate
      if (clientSocket != null) {
        sendTelemetry()
      }
      emitStatus(currentState(), clientSocket?.inetAddress?.hostAddress)
      return
    }
    if (cleanW == streamWidth && cleanH == streamHeight && cleanFps == streamFps) {
      streamBitrate = cleanBitrate
      try {
        val params = Bundle().apply {
          putInt(MediaCodec.PARAMETER_KEY_VIDEO_BITRATE, cleanBitrate)
        }
        mediaCodec?.setParameters(params)
        requestIdr()
      } catch (_: Exception) {}
      if (clientSocket != null) {
        sendTelemetry()
      }
      emitStatus(currentState(), clientSocket?.inetAddress?.hostAddress)
      return
    }

    streamWidth = cleanW
    streamHeight = cleanH
    streamFps = cleanFps
    streamBitrate = cleanBitrate
    spsPpsConfig = null
    sendQueue.removeIf { it.isVideo }

    cameraHandler?.post {
      closeCamera()
      stopMediaCodec()
      startMediaCodec()
      openCamera(activeFacing)
      sendVideoConfig()
    }
    if (clientSocket != null) {
      sendTelemetry()
    }
    emitStatus(currentState(), clientSocket?.inetAddress?.hostAddress)
  }

  fun requestIdr() {
    try {
      val params = Bundle().apply {
        putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0)
      }
      mediaCodec?.setParameters(params)
    } catch (_: Exception) {}
  }

  fun getLocalIpAddress(): String? {
    return try {
      var fallbackIp: String? = null
      val interfaces = NetworkInterface.getNetworkInterfaces()
      for (iface in interfaces) {
        if (!iface.isUp || iface.isLoopback) continue
        val isWifi = iface.name.startsWith("wlan") || iface.name.startsWith("ap")
        for (addr in iface.inetAddresses) {
          if (addr is Inet4Address && !addr.isLoopbackAddress) {
            val host = addr.hostAddress ?: continue
            if (isWifi) return host
            if (fallbackIp == null && addr.isSiteLocalAddress) {
              fallbackIp = host
            } else if (fallbackIp == null) {
              fallbackIp = host
            }
          }
        }
      }
      fallbackIp
    } catch (_: Exception) {
      null
    }
  }

  private fun acquireWifiLocks() {
    try {
      val wifi = context.applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager ?: return
      multicastLock = wifi.createMulticastLock("Coherence::DiscoveryLock").apply {
        setReferenceCounted(false)
        acquire()
      }
      val mode = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
        WifiManager.WIFI_MODE_FULL_LOW_LATENCY
      } else {
        @Suppress("DEPRECATION")
        WifiManager.WIFI_MODE_FULL_HIGH_PERF
      }
      wifiLock = wifi.createWifiLock(mode, "Coherence::WifiLock").apply {
        setReferenceCounted(false)
        acquire()
      }
    } catch (_: Exception) {}
  }

  private fun releaseWifiLocks() {
    try {
      if (multicastLock?.isHeld == true) {
        multicastLock?.release()
      }
    } catch (_: Exception) {}
    multicastLock = null
    try {
      if (wifiLock?.isHeld == true) {
        wifiLock?.release()
      }
    } catch (_: Exception) {}
    wifiLock = null
  }

  private fun syncPowerAndServiceState() {
    if (clientSocket != null || streaming.get()) {
      acquireWakeLock()
    } else {
      releaseWakeLock()
    }
    CoherenceForegroundService.sync(context, active = listening.get())
  }

  private fun startDiscoveryResponder() {
    discoveryThread = Thread({
      try {
        val sock = DatagramSocket(null).apply {
          reuseAddress = true
          broadcast = true
          bind(InetSocketAddress(Protocol.DISCOVERY_PORT))
        }
        discoverySocket = sock
        val buf = ByteArray(512)
        val pkt = DatagramPacket(buf, buf.size)
        while (listening.get()) {
          try {
            pkt.length = buf.size
            sock.receive(pkt)
          } catch (_: Exception) {
            break
          }
          val msg = String(pkt.data, pkt.offset, pkt.length, Charsets.UTF_8)
          if (!msg.startsWith(Protocol.DISCOVERY_PROBE)) {
            continue
          }
          try {
            val (pct, charging) = readBatterySnapshot()
            val replyBytes = JSONObject().apply {
              put("magic", Protocol.DISCOVERY_MAGIC)
              put("version", Protocol.PROTOCOL_VERSION)
              put("device_name", "${Build.MANUFACTURER} ${Build.MODEL}".trim())
              put("ip", getLocalIpAddress() ?: JSONObject.NULL)
              put("port", streamPort)
              put("active_lens", activeFacing)
              put("battery_percent", pct ?: JSONObject.NULL)
              put("charging", charging)
              put("streaming", streaming.get())
              put("connected", clientSocket != null)
              put("auth_required", !authPin.isNullOrEmpty())
            }.toString().toByteArray(Charsets.UTF_8)
            val reply = DatagramPacket(replyBytes, replyBytes.size, pkt.address, pkt.port)
            sock.send(reply)
          } catch (_: Exception) {}
        }
      } catch (_: Exception) {}
    }, "CoherenceDiscovery").apply { start() }
  }

  private fun acquireWakeLock() {
    try {
      val pm = context.getSystemService(Context.POWER_SERVICE) as PowerManager
      wakeLock = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "Coherence::StreamWakeLock").apply {
        setReferenceCounted(false)
        acquire(4 * 60 * 60 * 1000L)
      }
    } catch (_: Exception) {}
  }

  private fun releaseWakeLock() {
    try {
      if (wakeLock?.isHeld == true) {
        wakeLock?.release()
      }
    } catch (_: Exception) {}
    wakeLock = null
  }

  private fun startCameraThread() {
    cameraThread = HandlerThread("CoherenceCamera").apply { start() }
    cameraHandler = Handler(cameraThread!!.looper)
  }

  private fun stopCameraThread() {
    cameraThread?.quitSafely()
    try {
      cameraThread?.join(500)
    } catch (_: Exception) {}
    cameraThread = null
    cameraHandler = null
  }

  private fun createEncoderFormat(profile: Int?): MediaFormat {
    val mime = if (videoCodec == "hevc") MediaFormat.MIMETYPE_VIDEO_HEVC else MediaFormat.MIMETYPE_VIDEO_AVC
    return MediaFormat.createVideoFormat(mime, streamWidth, streamHeight).apply {
      setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface)
      setInteger(MediaFormat.KEY_BIT_RATE, streamBitrate)
      setInteger(MediaFormat.KEY_FRAME_RATE, streamFps)
      setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 3)
      setInteger(MediaFormat.KEY_PRIORITY, 0)
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.N) {
        setInteger(MediaFormat.KEY_COLOR_STANDARD, MediaFormat.COLOR_STANDARD_BT709)
        setInteger(MediaFormat.KEY_COLOR_RANGE, MediaFormat.COLOR_RANGE_LIMITED)
      }
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
        setInteger(MediaFormat.KEY_MAX_B_FRAMES, 0)
      }
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
        setInteger(MediaFormat.KEY_LATENCY, 1)
      }
      if (profile != null) {
        setInteger(MediaFormat.KEY_PROFILE, profile)
        if (videoCodec != "hevc") {
          val level = when {
            streamWidth > 2560 -> MediaCodecInfo.CodecProfileLevel.AVCLevel51
            streamWidth > 1920 -> MediaCodecInfo.CodecProfileLevel.AVCLevel5
            streamWidth > 1280 && streamFps > 30 -> MediaCodecInfo.CodecProfileLevel.AVCLevel42
            streamWidth > 1280 -> MediaCodecInfo.CodecProfileLevel.AVCLevel4
            streamFps > 30 -> MediaCodecInfo.CodecProfileLevel.AVCLevel32
            else -> MediaCodecInfo.CodecProfileLevel.AVCLevel31
          }
          setInteger(MediaFormat.KEY_LEVEL, level)
        }
      }
      setInteger(MediaFormat.KEY_BITRATE_MODE, MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_CBR)
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
        setInteger(MediaFormat.KEY_OPERATING_RATE, streamFps)
      }
    }
  }

  private fun startMediaCodec() {
    val useHevc = videoCodec == "hevc" && isHevcSupported()
    val mime = if (useHevc) MediaFormat.MIMETYPE_VIDEO_HEVC else MediaFormat.MIMETYPE_VIDEO_AVC
    val codec = MediaCodec.createEncoderByType(mime)
    // Prefer Baseline for zero-reordering H.264 encode, or Main for HEVC.
    val candidates = if (useHevc) {
      listOf<Int?>(MediaCodecInfo.CodecProfileLevel.HEVCProfileMain, null)
    } else {
      listOf<Int?>(
        MediaCodecInfo.CodecProfileLevel.AVCProfileBaseline,
        MediaCodecInfo.CodecProfileLevel.AVCProfileMain,
        null
      )
    }
    var configured = false
    for (profile in candidates) {
      try {
        codec.configure(createEncoderFormat(profile), null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
        configured = true
        break
      } catch (_: Exception) {
        try {
          codec.reset()
        } catch (_: Exception) {}
      }
    }
    if (!configured) {
      codec.configure(createEncoderFormat(null), null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
    }
    encoderSurface = codec.createInputSurface()
    codec.start()
    mediaCodec = codec

    encoderThread = Thread({ drainEncoder(codec) }, "CoherenceEncoder").apply { start() }
  }

  private fun stopMediaCodec() {
    try {
      mediaCodec?.signalEndOfInputStream()
    } catch (_: Exception) {}
    try {
      encoderThread?.join(500)
    } catch (_: Exception) {}
    encoderThread = null
    try {
      mediaCodec?.stop()
      mediaCodec?.release()
    } catch (_: Exception) {}
    mediaCodec = null
    try {
      encoderSurface?.release()
    } catch (_: Exception) {}
    encoderSurface = null
  }

  private fun drainEncoder(codec: MediaCodec) {
    val info = MediaCodec.BufferInfo()
    while (streaming.get()) {
      val index = try {
        codec.dequeueOutputBuffer(info, 10_000)
      } catch (_: Exception) {
        break
      }
      if (index < 0) continue

      try {
        val outBuf = codec.getOutputBuffer(index) ?: continue
        if (info.size > 0) {
          outBuf.position(info.offset)
          outBuf.limit(info.offset + info.size)
          val data = ByteArray(info.size)
          outBuf.get(data)

          val isConfig = (info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG) != 0
          val isKeyFrame = (info.flags and MediaCodec.BUFFER_FLAG_KEY_FRAME) != 0

          if (isConfig) {
            spsPpsConfig = data
          } else if (clientOut != null) {
            if (paused) {
              dropUntilIdr = true
              continue
            }
            if (dropUntilIdr && !isKeyFrame) {
              continue
            }
            if (isKeyFrame) {
              dropUntilIdr = false
            }

            val payload = if (isKeyFrame && spsPpsConfig != null) {
              val cfg = spsPpsConfig!!
              ByteArray(cfg.size + data.size).also { combined ->
                System.arraycopy(cfg, 0, combined, 0, cfg.size)
                System.arraycopy(data, 0, combined, cfg.size, data.size)
              }
            } else {
              data
            }
            val flags = if (isKeyFrame) Protocol.FLAG_KEYFRAME else 0.toByte()
            val tsUs = SystemClock.elapsedRealtimeNanos() / 1000L
            val packetBytes = Protocol.encodePacket(Protocol.MSG_VIDEO_FRAME, flags, tsUs, payload)
            enqueueVideoPacket(isKeyFrame, packetBytes)
          }
        }
      } finally {
        try {
          codec.releaseOutputBuffer(index, false)
        } catch (_: Exception) {}
      }
    }
  }

  private fun enqueueVideoPacket(isKeyFrame: Boolean, bytes: ByteArray) {
    val pkt = OutboundPacket(isVideo = true, isKeyFrame = isKeyFrame, bytes = bytes)
    // Bound outbound video queue (~6 frames) so brief Wi-Fi bursts pass cleanly without stale lag.
    if (sendQueue.count { it.isVideo } < 6 && sendQueue.offer(pkt)) {
      return
    }
    if (isKeyFrame) {
      // Clear stale queued video frames so the fresh IDR goes out immediately.
      sendQueue.removeIf { it.isVideo }
      sendQueue.offer(pkt)
    } else {
      // Drop delta P-frame and wait for a keyframe; cooldown IDR requests during congestion spikes.
      dropUntilIdr = true
      val now = SystemClock.elapsedRealtime()
      if (now - lastAutoIdrMs >= 400L) {
        lastAutoIdrMs = now
        requestIdr()
      }
    }
  }

  private fun pickBestFpsRange(chars: CameraCharacteristics, targetFps: Int): Range<Int> {
    val ranges = chars.get(CameraCharacteristics.CONTROL_AE_AVAILABLE_TARGET_FPS_RANGES)
    if (ranges.isNullOrEmpty()) return Range(targetFps, targetFps)
    return ranges.firstOrNull { it.lower == targetFps && it.upper == targetFps }
      ?: ranges.filter { it.upper >= targetFps }.maxByOrNull { it.lower }
      ?: ranges.maxByOrNull { it.upper }
      ?: Range(targetFps, targetFps)
  }

  @SuppressLint("MissingPermission")
  private fun openCamera(facing: String) {
    val manager = context.getSystemService(Context.CAMERA_SERVICE) as CameraManager
    val targetLens = if (facing == "front") {
      CameraCharacteristics.LENS_FACING_FRONT
    } else {
      CameraCharacteristics.LENS_FACING_BACK
    }
    val cameraId = manager.cameraIdList.firstOrNull { id ->
      val chars = manager.getCameraCharacteristics(id)
      chars.get(CameraCharacteristics.LENS_FACING) == targetLens
    } ?: manager.cameraIdList.firstOrNull() ?: run {
      emitStatus("error", null, "No camera found")
      return
    }

    val chars = manager.getCameraCharacteristics(cameraId)
    currentSensorOrientation = chars.get(CameraCharacteristics.SENSOR_ORIENTATION) ?: if (facing == "front") 270 else 90
    activeSensorRect = chars.get(CameraCharacteristics.SENSOR_INFO_ACTIVE_ARRAY_SIZE)
    maxZoom = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
      chars.get(CameraCharacteristics.CONTROL_ZOOM_RATIO_RANGE)?.upper ?: 1.0f
    } else {
      chars.get(CameraCharacteristics.SCALER_AVAILABLE_MAX_DIGITAL_ZOOM) ?: 1.0f
    }.coerceAtLeast(1.0f)
    zoomRatio = zoomRatio.coerceIn(1.0f, maxZoom)
    val aeRange = chars.get(CameraCharacteristics.CONTROL_AE_COMPENSATION_RANGE)
    if (aeRange != null && aeRange.upper > aeRange.lower) {
      exposureMin = aeRange.lower
      exposureMax = aeRange.upper
      exposureEv = exposureEv.coerceIn(exposureMin, exposureMax)
    } else {
      exposureMin = 0
      exposureMax = 0
      exposureEv = 0
    }
    val stabModes = chars.get(CameraCharacteristics.CONTROL_AVAILABLE_VIDEO_STABILIZATION_MODES)
    supportsVideoStab = stabModes?.contains(CaptureRequest.CONTROL_VIDEO_STABILIZATION_MODE_OFF) == true
    val nrModes = chars.get(CameraCharacteristics.NOISE_REDUCTION_AVAILABLE_NOISE_REDUCTION_MODES)
    supportsFastNr = nrModes?.contains(CaptureRequest.NOISE_REDUCTION_MODE_FAST) == true
    val edgeModes = chars.get(CameraCharacteristics.EDGE_AVAILABLE_EDGE_MODES)
    supportsFastEdge = edgeModes?.contains(CaptureRequest.EDGE_MODE_FAST) == true

    updateComputedRotation(sendIfChanged = false)
    if (streaming.get() && clientOut != null) {
      sendVideoConfig()
      sendTelemetry()
    }
    val bestRange = pickBestFpsRange(chars, streamFps)

    try {
      manager.openCamera(cameraId, object : CameraDevice.StateCallback() {
        override fun onOpened(device: CameraDevice) {
          if (!streaming.get()) {
            device.close()
            return
          }
          cameraDevice = device
          startCaptureSession(device, bestRange)
        }

        override fun onDisconnected(device: CameraDevice) {
          device.close()
          if (cameraDevice == device) cameraDevice = null
        }

        override fun onError(device: CameraDevice, error: Int) {
          device.close()
          if (cameraDevice == device) cameraDevice = null
          emitStatus("error", null, "Camera2 error $error")
        }
      }, cameraHandler)
    } catch (e: Exception) {
      emitStatus("error", null, e.message ?: "Failed to open camera")
    }
  }

  private fun restartCaptureSession() {
    val device = cameraDevice ?: return
    val targetPreview = previewSurface?.takeIf { it.isValid }
    if (captureSession != null && activeSessionPreviewSurface === targetPreview) {
      return
    }
    captureGeneration.incrementAndGet()
    try {
      captureSession?.close()
    } catch (_: Exception) {}
    captureSession = null
    activeSessionPreviewSurface = null
    val manager = context.getSystemService(Context.CAMERA_SERVICE) as CameraManager
    val range = try {
      pickBestFpsRange(manager.getCameraCharacteristics(device.id), streamFps)
    } catch (_: Exception) {
      Range(streamFps, streamFps)
    }
    startCaptureSession(device, range)
  }

  private fun applyZoomAndExposure(builder: CaptureRequest.Builder) {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R && maxZoom > 1.01f) {
      builder.set(CaptureRequest.CONTROL_ZOOM_RATIO, zoomRatio.coerceIn(1.0f, maxZoom))
    } else {
      val rect = activeSensorRect
      if (rect != null && zoomRatio > 1.01f) {
        val cropW = (rect.width() / zoomRatio).toInt().coerceAtLeast(16)
        val cropH = (rect.height() / zoomRatio).toInt().coerceAtLeast(16)
        val cx = rect.centerX()
        val cy = rect.centerY()
        builder.set(
          CaptureRequest.SCALER_CROP_REGION,
          Rect(cx - cropW / 2, cy - cropH / 2, cx + cropW / 2, cy + cropH / 2)
        )
      } else if (rect != null) {
        builder.set(CaptureRequest.SCALER_CROP_REGION, rect)
      }
    }
    if (exposureMax > exposureMin) {
      builder.set(CaptureRequest.CONTROL_AE_EXPOSURE_COMPENSATION, exposureEv.coerceIn(exposureMin, exposureMax))
    }
  }

  private fun startCaptureSession(device: CameraDevice, fpsRange: Range<Int>) {
    val encSurf = encoderSurface ?: return
    val surfaces = mutableListOf(encSurf)
    val prevSurf = previewSurface?.takeIf { it.isValid }
    if (prevSurf != null) {
      surfaces.add(prevSurf)
    }
    activeSessionPreviewSurface = prevSurf
    val sessionGen = captureGeneration.incrementAndGet()

    try {
      val builder = device.createCaptureRequest(CameraDevice.TEMPLATE_RECORD).apply {
        surfaces.forEach { addTarget(it) }
        set(CaptureRequest.CONTROL_AF_MODE, CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_VIDEO)
        set(CaptureRequest.CONTROL_AE_TARGET_FPS_RANGE, fpsRange)
        if (supportsVideoStab) {
          // Keep EIS disabled to avoid multi-frame ISP lookahead buffering latency.
          set(CaptureRequest.CONTROL_VIDEO_STABILIZATION_MODE, CaptureRequest.CONTROL_VIDEO_STABILIZATION_MODE_OFF)
        }
        if (supportsFastNr) {
          set(CaptureRequest.NOISE_REDUCTION_MODE, CaptureRequest.NOISE_REDUCTION_MODE_FAST)
        }
        if (supportsFastEdge) {
          set(CaptureRequest.EDGE_MODE, CaptureRequest.EDGE_MODE_FAST)
        }
        applyZoomAndExposure(this)
        if (torchEnabled && activeFacing == "back") {
          set(CaptureRequest.FLASH_MODE, CaptureRequest.FLASH_MODE_TORCH)
        }
      }
      captureBuilder = builder

      @Suppress("DEPRECATION")
      device.createCaptureSession(surfaces, object : CameraCaptureSession.StateCallback() {
        override fun onConfigured(session: CameraCaptureSession) {
          if (!streaming.get() || captureGeneration.get() != sessionGen) {
            try {
              session.close()
            } catch (_: Exception) {}
            return
          }
          captureSession = session
          try {
            session.setRepeatingRequest(builder.build(), null, cameraHandler)
            requestIdr()
          } catch (_: Exception) {}
        }

        override fun onConfigureFailed(session: CameraCaptureSession) {
          if (!streaming.get() || captureGeneration.get() != sessionGen) return
          if (prevSurf != null) {
            // Fall back to encoder-only session instead of dropping the stream, then retry preview once if still valid.
            activeSessionPreviewSurface = null
            previewSurface = null
            startCaptureSession(device, fpsRange)
            return
          }
          emitStatus("error", null, "Failed to configure camera session")
        }
      }, cameraHandler)
    } catch (e: Exception) {
      emitStatus("error", null, e.message ?: "Capture session error")
    }
  }

  private fun closeCamera() {
    captureGeneration.incrementAndGet()
    activeSessionPreviewSurface = null
    try {
      captureSession?.close()
    } catch (_: Exception) {}
    captureSession = null
    try {
      cameraDevice?.close()
    } catch (_: Exception) {}
    cameraDevice = null
    captureBuilder = null
  }

  private fun startServerSocket() {
    acceptThread = Thread({
      try {
        val srv = ServerSocket(streamPort).apply { reuseAddress = true }
        serverSocket = srv
        while (listening.get()) {
          val sock = try {
            srv.accept()
          } catch (_: Exception) {
            break
          }
          // Bound concurrent pre-auth handshakes and never drop active authenticated clients here.
          if (!pendingHandshakeSem.tryAcquire()) {
            try {
              sock.close()
            } catch (_: Exception) {}
            continue
          }
          val seqId = connectionSeq.incrementAndGet()
          Thread({ handleClient(sock) }, "CoherenceTcpClient-$seqId").start()
        }
      } catch (e: Exception) {
        if (listening.get()) {
          listening.set(false)
          emitStatus("error", null, e.message ?: "Server socket error")
        }
      }
    }, "CoherenceTcpServer").apply { start() }
  }

  private fun handleClient(sock: Socket) {
    val remoteIp = sock.inetAddress?.hostAddress
    val isLoopback = sock.inetAddress?.isLoopbackAddress == true
    if (!isLoopback && isIpRateLimited(remoteIp)) {
      pendingHandshakeSem.release()
      try {
        sock.close()
      } catch (_: Exception) {}
      return
    }

    val out: OutputStream
    val input: DataInputStream
    var handshakePermitHeld = true
    try {
      sock.tcpNoDelay = true
      sock.keepAlive = true
      sock.soTimeout = 5_000
      sock.sendBufferSize = 524_288
      sock.trafficClass = 0x10
      out = sock.getOutputStream()
      input = DataInputStream(BufferedInputStream(sock.getInputStream()))
    } catch (_: Exception) {
      pendingHandshakeSem.release()
      try {
        sock.close()
      } catch (_: Exception) {}
      return
    }

    val supportedRes = querySupportedResolutions()
    val resJsonArr = JSONArray().apply {
      supportedRes.forEach { entry ->
        put(JSONObject().apply {
          put("width", entry["width"] ?: 1280)
          put("height", entry["height"] ?: 720)
          put("fps", entry["fps"] ?: 30)
        })
      }
    }
    val deviceLabel = "${Build.MANUFACTURER} ${Build.MODEL}".trim()

    try {
      // 1. Send challenge nonce before accepting any client session or swapping active client.
      val challengeNonce = randomNonceHex(16)
      val challengeJson = JSONObject().apply {
        put("version", Protocol.PROTOCOL_VERSION)
        put("device_name", deviceLabel)
        put("token", JSONObject.NULL)
        put("nonce", challengeNonce)
        put("supported_resolutions", resJsonArr)
      }.toString().toByteArray(Charsets.UTF_8)
      Protocol.writePacket(out, Protocol.MSG_HELLO, 0, nowUs(), challengeJson)

      // 2. Read client HelloMessage and verify challenge-response HMAC-SHA256 in constant time.
      val firstPkt = Protocol.readPacket(input)
      val expectedPin = authPin
      val pairedSnapshot = synchronized(pairedTokens) { pairedTokens.toList() }
      val secrets = buildList {
        if (!expectedPin.isNullOrEmpty()) add(expectedPin)
        addAll(pairedSnapshot)
      }
      val providedProof = if (firstPkt != null && firstPkt.type == Protocol.MSG_HELLO) {
        JSONObject(String(firstPkt.payload, Charsets.UTF_8))
          .optString("token", "")
          .trim()
          .lowercase()
      } else {
        ""
      }

      val validHello = firstPkt != null && firstPkt.type == Protocol.MSG_HELLO
      val ok = validHello && (
        isLoopback ||
        secrets.isEmpty() ||
        (providedProof.isNotEmpty() && secrets.any { secret ->
          val expectedProof = hmacSha256Hex(secret, "CHRC_AUTH_V1:$challengeNonce")
          constantTimeEquals(providedProof, expectedProof)
        })
      )

      if (!ok) {
        if (!isLoopback) {
          recordAuthFailure(remoteIp)
        }
        val rejJson = JSONObject().apply {
          put("version", Protocol.PROTOCOL_VERSION)
          put("device_name", deviceLabel)
          put("token", "REJECTED")
        }.toString().toByteArray(Charsets.UTF_8)
        Protocol.writePacket(out, Protocol.MSG_HELLO, 0, nowUs(), rejJson)
        try {
          sock.shutdownOutput()
          Thread.sleep(80)
        } catch (_: Exception) {}
        sock.close()
        return
      }

      clearAuthFailures(remoteIp)
      sock.soTimeout = 14_000
    } catch (_: Exception) {
      try {
        sock.close()
      } catch (_: Exception) {}
      return
    } finally {
      if (handshakePermitHeld) {
        pendingHandshakeSem.release()
        handshakePermitHeld = false
      }
    }

    // 3. Only after auth succeeds, cleanly replace any previous authenticated client.
    cancelDisconnectStop()
    val clientId: Long
    synchronized(clientSwapLock) {
      closeClient()
      clientId = activeClientId.incrementAndGet()
      synchronized(clientLock) {
        clientSocket = sock
        clientOut = out
        dropUntilIdr = false
        sendQueue.clear()
      }
    }

    syncPowerAndServiceState()
    emitStatus(currentState(), remoteIp)

    writerThread = Thread({
      try {
        while (listening.get() && activeClientId.get() == clientId && clientOut === out) {
          val pkt = sendQueue.poll(100, TimeUnit.MILLISECONDS) ?: continue
          out.write(pkt.bytes)
        }
      } catch (_: Exception) {
        if (activeClientId.get() == clientId) {
          closeClient()
        }
      }
    }, "CoherenceTcpWriter-$clientId").apply { start() }

    val helloJson = JSONObject().apply {
      put("version", Protocol.PROTOCOL_VERSION)
      put("device_name", deviceLabel)
      put("token", "ACCEPTED")
      put("nonce", JSONObject.NULL)
      put("supported_resolutions", resJsonArr)
    }.toString().toByteArray(Charsets.UTF_8)
    enqueueControlPacket(Protocol.MSG_HELLO, nowUs(), helloJson)
    sendTelemetry()
    if (audioEnabled) {
      startAudioCapture()
    }
    if (streaming.get()) {
      sendVideoConfig()
      requestIdr()
    }

    try {
      while (listening.get() && activeClientId.get() == clientId) {
        val pkt = Protocol.readPacket(input) ?: break
        when (pkt.type) {
          Protocol.MSG_PING -> {
            enqueueControlPacket(Protocol.MSG_PONG, pkt.timestampUs, ByteArray(0))
          }
          Protocol.MSG_CONTROL_CMD -> {
            handleControlJson(String(pkt.payload, Charsets.UTF_8))
          }
        }
      }
    } catch (_: Exception) {
    } finally {
      if (activeClientId.get() == clientId) {
        closeClient()
        if (listening.get()) {
          if (streaming.get()) {
            // Keep Camera2/MediaCodec warm briefly so a 150-500ms Wi-Fi reconnect
            // resumes on the next IDR without tearing down capture.
            scheduleDisconnectStop()
          } else {
            syncPowerAndServiceState()
            emitStatus(currentState(), null)
          }
        }
      } else {
        try {
          sock.close()
        } catch (_: Exception) {}
      }
    }
  }

  private fun startOrientationListener() {
    if (orientationListener != null) return
    val listener = object : OrientationEventListener(context) {
      private var candidateRotation = deviceRotationDegrees
      private var candidateSinceMs = 0L

      override fun onOrientationChanged(orientation: Int) {
        if (orientation == ORIENTATION_UNKNOWN) {
          candidateSinceMs = 0L
          return
        }
        // Apply +/-15 deg hysteresis around boundaries so slightly tilted phones stay steady.
        val current = deviceRotationDegrees
        val snapped = when (current) {
          0 -> when {
            orientation in 60 until 135 -> 270
            orientation in 135 until 225 -> 180
            orientation in 225 until 300 -> 90
            else -> 0
          }
          270 -> when {
            orientation >= 315 || orientation < 30 -> 0
            orientation in 150 until 225 -> 180
            orientation in 225 until 315 -> 90
            else -> 270
          }
          180 -> when {
            orientation >= 315 || orientation < 45 -> 0
            orientation in 45 until 120 -> 270
            orientation in 240 until 315 -> 90
            else -> 180
          }
          else -> when {
            orientation >= 330 || orientation < 45 -> 0
            orientation in 45 until 135 -> 270
            orientation in 135 until 210 -> 180
            else -> 90
          }
        }
        if (snapped == deviceRotationDegrees) {
          candidateRotation = snapped
          candidateSinceMs = 0L
          return
        }
        val now = SystemClock.elapsedRealtime()
        if (snapped != candidateRotation) {
          candidateRotation = snapped
          candidateSinceMs = now
          return
        }
        if (candidateSinceMs == 0L) {
          candidateSinceMs = now
          return
        }
        // Require the new orientation to hold steady for 280ms before rotating the stream.
        if (now - candidateSinceMs >= 280L) {
          deviceRotationDegrees = snapped
          candidateSinceMs = 0L
          updateComputedRotation(sendIfChanged = streaming.get())
        }
      }
    }
    if (listener.canDetectOrientation()) {
      listener.enable()
    }
    orientationListener = listener
  }

  private fun stopOrientationListener() {
    try {
      orientationListener?.disable()
    } catch (_: Exception) {}
    orientationListener = null
    deviceRotationDegrees = 0
  }

  private fun updateComputedRotation(sendIfChanged: Boolean): Boolean {
    val devDeg = when (orientationLock) {
      "portrait" -> 0
      "landscape" -> 90
      else -> deviceRotationDegrees
    }
    val base = if (activeFacing == "front") {
      (currentSensorOrientation + devDeg) % 360
    } else {
      (currentSensorOrientation - devDeg + 360) % 360
    }
    val next = (base + rotationOffset) % 360
    if (next != currentStreamRotation) {
      currentStreamRotation = next
      if (sendIfChanged && clientOut != null) {
        sendVideoConfig()
      }
      return true
    }
    return false
  }

  private fun sendVideoConfig() {
    val cfgJson = JSONObject().apply {
      put("width", streamWidth)
      put("height", streamHeight)
      put("fps", streamFps)
      put("codec", videoCodec)
      put("rotation", currentStreamRotation)
      put("color_space", if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.N) "bt709" else "bt601")
    }.toString().toByteArray(Charsets.UTF_8)
    enqueueControlPacket(Protocol.MSG_VIDEO_CONFIG, nowUs(), cfgJson)
  }

  private fun sendAudioConfig() {
    val cfgJson = JSONObject().apply {
      put("sample_rate", 48000)
      put("channels", 1)
      put("codec", "pcm_s16le")
      put("frame_samples", 960)
    }.toString().toByteArray(Charsets.UTF_8)
    enqueueControlPacket(Protocol.MSG_AUDIO_CONFIG, nowUs(), cfgJson)
  }

  @SuppressLint("MissingPermission")
  @Synchronized
  private fun startAudioCapture() {
    if (audioRecording || !audioEnabled || clientOut == null) return
    val hasPerm = ContextCompat.checkSelfPermission(
      context,
      Manifest.permission.RECORD_AUDIO
    ) == PackageManager.PERMISSION_GRANTED
    if (!hasPerm) return

    val sampleRate = 48000
    val frameSamples = 960 // 20 ms mono PCM16
    val frameBytes = frameSamples * 2
    val minBuf = AudioRecord.getMinBufferSize(
      sampleRate,
      AudioFormat.CHANNEL_IN_MONO,
      AudioFormat.ENCODING_PCM_16BIT
    )
    val bufSize = maxOf(minBuf, frameBytes * 8)

    val sourceInt = when (audioSourceMode) {
      "voice_communication" -> MediaRecorder.AudioSource.VOICE_COMMUNICATION
      "mic" -> MediaRecorder.AudioSource.MIC
      else -> MediaRecorder.AudioSource.CAMCORDER
    }

    val recorder = try {
      AudioRecord(
        sourceInt,
        sampleRate,
        AudioFormat.CHANNEL_IN_MONO,
        AudioFormat.ENCODING_PCM_16BIT,
        bufSize
      )
    } catch (_: Exception) {
      null
    }

    if (recorder == null || recorder.state != AudioRecord.STATE_INITIALIZED) {
      try {
        recorder?.release()
      } catch (_: Exception) {}
      emitStatus(currentState(), clientSocket?.inetAddress?.hostAddress, "Microphone initialization failed")
      return
    }

    if (audioSourceMode == "voice_communication") {
      try {
        if (AcousticEchoCanceler.isAvailable()) {
          aec = AcousticEchoCanceler.create(recorder.audioSessionId)?.apply { enabled = true }
        }
        if (NoiseSuppressor.isAvailable()) {
          ns = NoiseSuppressor.create(recorder.audioSessionId)?.apply { enabled = true }
        }
      } catch (_: Exception) {}
    }

    audioRecord = recorder
    audioRecording = true
    sendAudioConfig()

    try {
      recorder.startRecording()
    } catch (_: Exception) {
      stopAudioCapture()
      return
    }

    audioThread = Thread({
      val pcm = ByteArray(frameBytes)
      while (audioRecording && listening.get() && clientOut != null) {
        var offset = 0
        while (offset < frameBytes && audioRecording) {
          val read = recorder.read(pcm, offset, frameBytes - offset)
          if (read <= 0) {
            break
          }
          offset += read
        }
        if (offset == frameBytes && audioRecording) {
          enqueueAudioPacket(nowUs(), pcm.copyOf())
        } else if (offset <= 0) {
          try {
            Thread.sleep(5)
          } catch (_: InterruptedException) {
            break
          }
        }
      }
    }, "CoherenceAudioCapture").apply {
      priority = Thread.MAX_PRIORITY
      start()
    }
  }

  @Synchronized
  private fun stopAudioCapture() {
    audioRecording = false
    try {
      audioRecord?.stop()
    } catch (_: Exception) {}
    try {
      aec?.release()
    } catch (_: Exception) {}
    aec = null
    try {
      ns?.release()
    } catch (_: Exception) {}
    ns = null
    try {
      audioRecord?.release()
    } catch (_: Exception) {}
    audioRecord = null
    audioThread?.interrupt()
    audioThread = null
  }

  private fun handleControlJson(jsonStr: String) {
    try {
      val obj = JSONObject(jsonStr)
      when (obj.optString("cmd")) {
        "start_stream" -> {
          val w = obj.optInt("width", streamWidth).coerceIn(160, 3840)
          val h = obj.optInt("height", streamHeight).coerceIn(120, 2160)
          val f = obj.optInt("fps", streamFps).coerceIn(1, 60)
          val br = obj.optInt("bitrate_bps", streamBitrate).coerceIn(100_000, 30_000_000)
          startStream(width = w, height = h, fps = f, bitrate = br, facing = activeFacing)
        }
        "stop_stream" -> stopStream()
        "set_paused" -> setPaused(obj.optBoolean("paused", false))
        "disconnect" -> {
          activeClientId.incrementAndGet()
          cancelDisconnectStop()
          paused = false
          stopStream()
          closeClient()
          syncPowerAndServiceState()
          if (listening.get()) {
            emitStatus(currentState(), null)
          }
        }
        "request_idr" -> requestIdr()
        "switch_camera" -> switchCamera(if (obj.isNull("facing")) null else obj.optString("facing"))
        "set_torch" -> setTorch(obj.optBoolean("enabled", false))
        "set_mirror" -> setMirror(obj.optBoolean("enabled", false))
        "set_zoom" -> setZoom(obj.optDouble("ratio", 1.0).toFloat())
        "set_exposure" -> setExposure(obj.optInt("ev", 0))
        "trigger_focus" -> triggerFocus()
        "set_rotation" -> setRotationOffset(obj.optInt("degrees", 0))
        "set_orientation_lock" -> setOrientationLock(obj.optString("mode", "auto"))
        "set_quality" -> {
          val w = obj.optInt("width", streamWidth).coerceIn(160, 3840)
          val h = obj.optInt("height", streamHeight).coerceIn(120, 2160)
          val f = obj.optInt("fps", streamFps).coerceIn(1, 60)
          val br = obj.optInt("bitrate_bps", streamBitrate).coerceIn(100_000, 30_000_000)
          setQuality(w, h, f, br)
        }
        "set_audio" -> setAudioEnabled(obj.optBoolean("enabled", false))
        "set_audio_source" -> setAudioSource(obj.optString("source", "camcorder"))
        "set_codec" -> setCodec(obj.optString("codec", "h264"))
      }
    } catch (_: Exception) {}
  }

  private fun enqueueControlPacket(type: Byte, tsUs: Long, payload: ByteArray) {
    if (clientOut == null) return
    val bytes = Protocol.encodePacket(type, 0, tsUs, payload)
    val pkt = OutboundPacket(isVideo = false, isKeyFrame = false, bytes = bytes)
    if (!sendQueue.offer(pkt)) {
      if (sendQueue.removeIf { it.isVideo }) {
        dropUntilIdr = true
        lastAutoIdrMs = SystemClock.elapsedRealtime()
        requestIdr()
      }
      sendQueue.offer(pkt)
    }
  }

  private fun enqueueAudioPacket(tsUs: Long, payload: ByteArray) {
    if (clientOut == null) return
    // Never displace video keyframes or control commands when socket buffers fill.
    if (sendQueue.remainingCapacity() < 4) return
    val bytes = Protocol.encodePacket(Protocol.MSG_AUDIO_FRAME, 0, tsUs, payload)
    sendQueue.offer(OutboundPacket(isVideo = false, isKeyFrame = false, bytes = bytes))
  }

  private fun closeClient() {
    stopAudioCapture()
    synchronized(clientLock) {
      clientOut = null
      sendQueue.clear()
      try {
        clientSocket?.close()
      } catch (_: Exception) {}
      clientSocket = null
    }
  }

  private fun startTelemetryLoop() {
    telemetryThread = Thread({
      while (listening.get()) {
        if (clientSocket != null) {
          sendTelemetry()
        }
        try {
          Thread.sleep(3000)
        } catch (_: InterruptedException) {
          break
        }
      }
    }, "CoherenceTelemetry").apply { start() }
  }

  private fun readBatterySnapshot(): Pair<Int?, Boolean> {
    return try {
      val intent = context.registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
      val level = intent?.getIntExtra(BatteryManager.EXTRA_LEVEL, -1) ?: -1
      val scale = intent?.getIntExtra(BatteryManager.EXTRA_SCALE, 100) ?: 100
      val status = intent?.getIntExtra(BatteryManager.EXTRA_STATUS, -1) ?: -1
      val pct = if (level >= 0 && scale > 0) (level * 100) / scale else null
      val charging =
        status == BatteryManager.BATTERY_STATUS_CHARGING || status == BatteryManager.BATTERY_STATUS_FULL
      pct to charging
    } catch (_: Exception) {
      null to false
    }
  }

  private fun isThermallyThrottled(): Boolean {
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) return false
    return try {
      val pm = context.getSystemService(Context.POWER_SERVICE) as? PowerManager ?: return false
      pm.currentThermalStatus >= PowerManager.THERMAL_STATUS_SEVERE
    } catch (_: Exception) {
      false
    }
  }

  private fun sendDisconnectNotice() {
    val out = clientOut ?: return
    try {
      val json = JSONObject().apply {
        put("disconnected", true)
        put("streaming", false)
        put("paused", false)
        put("thermal_warning", false)
      }.toString().toByteArray(Charsets.UTF_8)
      val pkt = Protocol.encodePacket(Protocol.MSG_TELEMETRY, 0, nowUs(), json)
      synchronized(clientLock) {
        out.write(pkt)
        out.flush()
      }
    } catch (_: Exception) {}
  }

  private fun sendTelemetry() {
    try {
      val (pct, charging) = readBatterySnapshot()
      val isStreaming = streaming.get()
      val thermal = isThermallyThrottled()
      val json = JSONObject().apply {
        put("battery_percent", pct ?: JSONObject.NULL)
        put("charging", charging)
        put("thermal_warning", thermal)
        put("active_lens", activeFacing)
        put("actual_fps", if (isStreaming && !paused) streamFps.toDouble() else 0.0)
        put("streaming", isStreaming)
        put("paused", paused)
        put("torch_enabled", torchEnabled)
        put("target_width", streamWidth)
        put("target_height", streamHeight)
        put("target_fps", streamFps)
        put("target_bitrate_bps", streamBitrate)
        put("mirror", mirrorEnabled)
        put("rotation_offset", rotationOffset)
        put("zoom_ratio", zoomRatio.toDouble())
        put("max_zoom", maxZoom.toDouble())
        put("exposure_ev", exposureEv)
        put("exposure_min", exposureMin)
        put("exposure_max", exposureMax)
        put("orientation_lock", orientationLock)
        put("audio_enabled", audioEnabled)
        put("audio_source", audioSourceMode)
        put("codec", videoCodec)
        put("wifi_ip", getLocalIpAddress() ?: JSONObject.NULL)
        put("wifi_port", streamPort)
      }.toString().toByteArray(Charsets.UTF_8)
      enqueueControlPacket(Protocol.MSG_TELEMETRY, nowUs(), json)
    } catch (_: Exception) {}
  }

  private fun nowUs(): Long = SystemClock.elapsedRealtimeNanos() / 1000L

  private fun currentState(): String = when {
    streaming.get() -> "streaming"
    clientSocket != null -> "connected"
    listening.get() -> "listening"
    else -> "idle"
  }

  fun currentStatusMap(
    state: String = currentState(),
    clientIp: String? = clientSocket?.inetAddress?.hostAddress,
    error: String? = null
  ): Map<String, Any?> {
    return mapOf(
      "state" to state,
      "streaming" to streaming.get(),
      "paused" to paused,
      "torchEnabled" to torchEnabled,
      "clientIp" to clientIp,
      "localIp" to getLocalIpAddress(),
      "port" to streamPort,
      "width" to streamWidth,
      "height" to streamHeight,
      "fps" to streamFps,
      "bitrate" to streamBitrate,
      "activeLens" to activeFacing,
      "mirror" to mirrorEnabled,
      "audioEnabled" to audioEnabled,
      "audioSource" to audioSourceMode,
      "codec" to videoCodec,
      "hevcSupported" to isHevcSupported(),
      "supportedResolutions" to querySupportedResolutions(),
      "rotationOffset" to rotationOffset,
      "orientationLock" to orientationLock,
      "zoomRatio" to zoomRatio.toDouble(),
      "maxZoom" to maxZoom.toDouble(),
      "exposureEv" to exposureEv,
      "exposureMin" to exposureMin,
      "exposureMax" to exposureMax,
      "thermalWarning" to isThermallyThrottled(),
      "authPin" to authPin,
      "error" to error
    )
  }

  fun pairWithDesktop(payloadUri: String): Map<String, Any> {
    val uri = Uri.parse(payloadUri)
    if (uri.scheme != "coherence" || uri.host != "pair") {
      throw IllegalArgumentException("Unrecognized QR code")
    }
    val hosts = uri.getQueryParameter("hosts")
      ?.split(",")
      ?.map { it.trim() }
      ?.filter { it.isNotEmpty() }
      .orEmpty()
    val port = uri.getQueryParameter("port")?.toIntOrNull()
      ?: throw IllegalArgumentException("QR code missing desktop port")
    val token = uri.getQueryParameter("token")?.trim()?.takeIf { it.isNotEmpty() }
      ?: throw IllegalArgumentException("QR code missing pairing token")
    if (hosts.isEmpty()) {
      throw IllegalArgumentException("QR code contains no desktop IP addresses")
    }

    if (!listening.get()) {
      startListening(streamPort)
    }

    // Store the scanned 256-bit secret locally for subsequent stream auth, and send only
    // an HMAC-SHA256 proof bound to our stream port rather than the raw secret or Wi-Fi PIN.
    synchronized(pairedTokens) {
      if (pairedTokens.size >= 16) {
        val oldest = pairedTokens.firstOrNull()
        if (oldest != null) pairedTokens.remove(oldest)
      }
      pairedTokens.add(token)
    }
    val proof = hmacSha256Hex(token, "CHRC_PAIR_V1:$streamPort")

    val payloadJson = org.json.JSONObject().apply {
      put("token", proof)
      put("ip", "")
      put("port", streamPort)
      put("device_name", android.os.Build.MODEL ?: "Android")
    }.toString() + "\n"
    val payloadBytes = payloadJson.toByteArray(Charsets.UTF_8)

    var lastError: String? = null
    for (host in hosts) {
      val sock = Socket()
      try {
        sock.connect(InetSocketAddress(host, port), 1500)
        sock.soTimeout = 3000
        sock.getOutputStream().write(payloadBytes)
        sock.getOutputStream().flush()
        val line = sock.getInputStream().bufferedReader().readLine() ?: ""
        val ack = org.json.JSONObject(line)
        if (ack.optBoolean("ok", false)) {
          return mapOf("host" to host, "port" to port)
        }
        lastError = ack.optString("error", "Pairing rejected")
      } catch (e: Exception) {
        lastError = e.message ?: "Connection failed"
      } finally {
        try {
          sock.close()
        } catch (_: Exception) {}
      }
    }

    throw IllegalStateException(
      "Could not reach desktop (${hosts.joinToString()}): ${lastError ?: "timeout"}"
    )
  }

  private fun emitStatus(state: String, clientIp: String?, error: String? = null) {
    onStatus?.invoke(currentStatusMap(state, clientIp, error))
  }
}
