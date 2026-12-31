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
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaFormat
import android.net.wifi.WifiManager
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
import java.util.concurrent.ArrayBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong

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

  private val listening = AtomicBoolean(false)
  private val streaming = AtomicBoolean(false)
  private val activeClientId = AtomicLong(0)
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
  private var previewSurface: Surface? = null
  private var wakeLock: PowerManager.WakeLock? = null

  private val clientLock = Any()
  @Volatile private var clientSocket: Socket? = null
  @Volatile private var clientOut: OutputStream? = null
  @Volatile private var spsPpsConfig: ByteArray? = null
  @Volatile private var dropUntilIdr = false

  private val sendQueue = ArrayBlockingQueue<OutboundPacket>(16)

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
  private var torchEnabled = false
  @Volatile private var mirrorEnabled = false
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
  @Volatile private var authPin: String? = null
  @Volatile private var currentSensorOrientation = 90
  @Volatile private var deviceRotationDegrees = 0
  @Volatile private var currentStreamRotation = 90
  private var orientationListener: OrientationEventListener? = null

  fun setPreviewSurface(surface: Surface?) {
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
    if (!listening.getAndSet(false)) {
      return
    }
    activeClientId.incrementAndGet()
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
  fun disconnectClient() {
    if (clientSocket == null) return
    activeClientId.incrementAndGet()
    stopStream()
    closeClient()
    syncPowerAndServiceState()
    if (listening.get()) {
      emitStatus(currentState(), null)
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
    torchEnabled = false
    spsPpsConfig = null
    dropUntilIdr = false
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
    if (!streaming.getAndSet(false)) {
      return
    }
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
  }

  fun setMirror(enabled: Boolean) {
    mirrorEnabled = enabled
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

  fun setAuthPin(pin: String?) {
    val clean = pin?.trim()?.takeIf { it.isNotEmpty() }
    authPin = clean
    emitStatus(currentState(), clientSocket?.inetAddress?.hostAddress)
  }

  fun setQuality(width: Int, height: Int, fps: Int, bitrateBps: Int) {
    if (!streaming.get()) {
      streamWidth = width
      streamHeight = height
      streamFps = fps
      streamBitrate = bitrateBps
      emitStatus(currentState(), clientSocket?.inetAddress?.hostAddress)
      return
    }
    if (width == streamWidth && height == streamHeight && fps == streamFps) {
      streamBitrate = bitrateBps
      try {
        val params = Bundle().apply {
          putInt(MediaCodec.PARAMETER_KEY_VIDEO_BITRATE, bitrateBps)
        }
        mediaCodec?.setParameters(params)
        requestIdr()
      } catch (_: Exception) {}
      emitStatus(currentState(), clientSocket?.inetAddress?.hostAddress)
      return
    }

    streamWidth = width
    streamHeight = height
    streamFps = fps
    streamBitrate = bitrateBps
    spsPpsConfig = null
    sendQueue.removeIf { it.isVideo }

    cameraHandler?.post {
      closeCamera()
      stopMediaCodec()
      startMediaCodec()
      openCamera(activeFacing)
      sendVideoConfig()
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
    return MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, streamWidth, streamHeight).apply {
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
        setInteger(
          MediaFormat.KEY_LEVEL,
          if (streamWidth > 1280) {
            MediaCodecInfo.CodecProfileLevel.AVCLevel4
          } else {
            MediaCodecInfo.CodecProfileLevel.AVCLevel31
          }
        )
        setInteger(MediaFormat.KEY_BITRATE_MODE, MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_CBR)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
          setInteger(MediaFormat.KEY_OPERATING_RATE, streamFps)
        }
      }
    }
  }

  private fun startMediaCodec() {
    val codec = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_VIDEO_AVC)
    // Prefer Baseline for zero-reordering hardware encode & fast OpenH264 software decode.
    val candidates = listOf<Int?>(
      MediaCodecInfo.CodecProfileLevel.AVCProfileBaseline,
      MediaCodecInfo.CodecProfileLevel.AVCProfileMain,
      null
    )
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
    // Bound outbound video queue tightly (~3 frames) so TCP/Wi-Fi spikes never accumulate stale lag.
    if (sendQueue.size < 4 && sendQueue.offer(pkt)) {
      return
    }
    if (isKeyFrame) {
      // Clear stale queued video frames so the fresh IDR goes out immediately.
      sendQueue.removeIf { it.isVideo }
      sendQueue.offer(pkt)
    } else {
      // Drop non-IDR and skip subsequent P-frames until next IDR so decoder stays artifact-free.
      dropUntilIdr = true
      requestIdr()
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
    try {
      captureSession?.close()
    } catch (_: Exception) {}
    captureSession = null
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
    val prevSurf = previewSurface
    if (prevSurf != null && prevSurf.isValid) {
      surfaces.add(prevSurf)
    }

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
          if (!streaming.get()) return
          captureSession = session
          try {
            session.setRepeatingRequest(builder.build(), null, cameraHandler)
            requestIdr()
          } catch (_: Exception) {}
        }

        override fun onConfigureFailed(session: CameraCaptureSession) {
          emitStatus("error", null, "Failed to configure camera session")
        }
      }, cameraHandler)
    } catch (e: Exception) {
      emitStatus("error", null, e.message ?: "Capture session error")
    }
  }

  private fun closeCamera() {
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
          val clientId = activeClientId.incrementAndGet()
          closeClient()
          Thread({ handleClient(sock, clientId) }, "CoherenceTcpClient-$clientId").start()
        }
      } catch (e: Exception) {
        if (listening.get()) {
          listening.set(false)
          emitStatus("error", null, e.message ?: "Server socket error")
        }
      }
    }, "CoherenceTcpServer").apply { start() }
  }

  private fun handleClient(sock: Socket, clientId: Long) {
    val out: OutputStream
    val input: DataInputStream
    try {
      sock.tcpNoDelay = true
      sock.keepAlive = true
      sock.soTimeout = 14_000
      sock.sendBufferSize = 65_536
      out = sock.getOutputStream()
      input = DataInputStream(BufferedInputStream(sock.getInputStream()))
    } catch (_: Exception) {
      try {
        sock.close()
      } catch (_: Exception) {}
      return
    }

    val expectedPin = authPin
    val isLoopback = sock.inetAddress?.isLoopbackAddress == true
    if (!expectedPin.isNullOrEmpty() && !isLoopback) {
      try {
        val firstPkt = Protocol.readPacket(input)
        val ok = if (firstPkt != null && firstPkt.type == Protocol.MSG_HELLO) {
          val obj = JSONObject(String(firstPkt.payload, Charsets.UTF_8))
          obj.optString("token") == expectedPin
        } else {
          false
        }
        if (!ok) {
          val rejJson = JSONObject().apply {
            put("version", Protocol.PROTOCOL_VERSION)
            put("device_name", "${Build.MANUFACTURER} ${Build.MODEL}".trim())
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
      } catch (_: Exception) {
        try {
          sock.close()
        } catch (_: Exception) {}
        return
      }
    }

    synchronized(clientLock) {
      if (activeClientId.get() != clientId) {
        try {
          sock.close()
        } catch (_: Exception) {}
        return
      }
      clientSocket = sock
      clientOut = out
      dropUntilIdr = false
      sendQueue.clear()
    }

    val remoteIp = sock.inetAddress?.hostAddress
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
      put("device_name", "${Build.MANUFACTURER} ${Build.MODEL}".trim())
      put("token", JSONObject.NULL)
    }.toString().toByteArray(Charsets.UTF_8)
    enqueueControlPacket(Protocol.MSG_HELLO, nowUs(), helloJson)
    sendTelemetry()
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
            stopStream()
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
      put("codec", "h264")
      put("rotation", currentStreamRotation)
      put("color_space", if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.N) "bt709" else "bt601")
    }.toString().toByteArray(Charsets.UTF_8)
    enqueueControlPacket(Protocol.MSG_VIDEO_CONFIG, nowUs(), cfgJson)
  }

  private fun handleControlJson(jsonStr: String) {
    try {
      val obj = JSONObject(jsonStr)
      when (obj.optString("cmd")) {
        "start_stream" -> {
          val w = obj.optInt("width", streamWidth)
          val h = obj.optInt("height", streamHeight)
          val f = obj.optInt("fps", streamFps)
          val br = obj.optInt("bitrate_bps", streamBitrate)
          startStream(width = w, height = h, fps = f, bitrate = br, facing = activeFacing)
        }
        "stop_stream" -> stopStream()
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
          val w = obj.optInt("width", streamWidth)
          val h = obj.optInt("height", streamHeight)
          val f = obj.optInt("fps", streamFps)
          val br = obj.optInt("bitrate_bps", streamBitrate)
          setQuality(w, h, f, br)
        }
      }
    } catch (_: Exception) {}
  }

  private fun enqueueControlPacket(type: Byte, tsUs: Long, payload: ByteArray) {
    if (clientOut == null) return
    val bytes = Protocol.encodePacket(type, 0, tsUs, payload)
    val pkt = OutboundPacket(isVideo = false, isKeyFrame = false, bytes = bytes)
    if (!sendQueue.offer(pkt)) {
      sendQueue.removeIf { it.isVideo }
      sendQueue.offer(pkt)
    }
  }

  private fun closeClient() {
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
        put("actual_fps", if (isStreaming) streamFps.toDouble() else 0.0)
        put("streaming", isStreaming)
        put("mirror", mirrorEnabled)
        put("rotation_offset", rotationOffset)
        put("zoom_ratio", zoomRatio.toDouble())
        put("max_zoom", maxZoom.toDouble())
        put("exposure_ev", exposureEv)
        put("exposure_min", exposureMin)
        put("exposure_max", exposureMax)
        put("orientation_lock", orientationLock)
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
      "clientIp" to clientIp,
      "localIp" to getLocalIpAddress(),
      "port" to streamPort,
      "width" to streamWidth,
      "height" to streamHeight,
      "fps" to streamFps,
      "bitrate" to streamBitrate,
      "activeLens" to activeFacing,
      "mirror" to mirrorEnabled,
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

  private fun emitStatus(state: String, clientIp: String?, error: String? = null) {
    onStatus?.invoke(currentStatusMap(state, clientIp, error))
  }
}
