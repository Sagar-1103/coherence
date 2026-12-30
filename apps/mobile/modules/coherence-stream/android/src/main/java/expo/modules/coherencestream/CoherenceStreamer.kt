package expo.modules.coherencestream

import android.annotation.SuppressLint
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.hardware.camera2.CameraCaptureSession
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraDevice
import android.hardware.camera2.CameraManager
import android.hardware.camera2.CaptureRequest
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaFormat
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
import org.json.JSONObject
import java.io.BufferedInputStream
import java.io.DataInputStream
import java.io.OutputStream
import java.net.Inet4Address
import java.net.NetworkInterface
import java.net.ServerSocket
import java.net.Socket
import java.util.concurrent.ArrayBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

internal class CoherenceStreamer(
  private val context: Context,
  private val onStatus: (Map<String, Any?>) -> Unit
) {
  private data class OutboundPacket(
    val isVideo: Boolean,
    val isKeyFrame: Boolean,
    val bytes: ByteArray
  )

  private val running = AtomicBoolean(false)
  private var serverSocket: ServerSocket? = null
  private var acceptThread: Thread? = null
  private var encoderThread: Thread? = null
  private var telemetryThread: Thread? = null
  private var writerThread: Thread? = null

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

  private val sendQueue = ArrayBlockingQueue<OutboundPacket>(4)

  private var streamWidth = 1280
  private var streamHeight = 720
  private var streamFps = 30
  private var streamBitrate = 2_500_000
  private var streamPort = Protocol.DEFAULT_PORT
  private var activeFacing = "back"
  private var torchEnabled = false
  @Volatile private var currentSensorOrientation = 90
  @Volatile private var deviceRotationDegrees = 0
  @Volatile private var currentStreamRotation = 90
  private var orientationListener: OrientationEventListener? = null

  fun setPreviewSurface(surface: Surface?) {
    previewSurface = surface
    if (running.get()) {
      cameraHandler?.post { restartCaptureSession() }
    }
  }

  fun start(width: Int, height: Int, fps: Int, bitrate: Int, port: Int, facing: String) {
    if (!running.compareAndSet(false, true)) {
      stop()
      running.set(true)
    }

    streamWidth = width
    streamHeight = height
    streamFps = fps
    streamBitrate = bitrate
    streamPort = port
    activeFacing = facing
    torchEnabled = false
    spsPpsConfig = null
    dropUntilIdr = false
    sendQueue.clear()

    acquireWakeLock()
    startOrientationListener()
    startCameraThread()
    startMediaCodec()
    openCamera(activeFacing)
    startServerSocket()
    startTelemetryLoop()

    emitStatus("listening", null)
  }

  fun stop() {
    if (!running.getAndSet(false)) {
      return
    }
    stopOrientationListener()
    closeClient()
    try {
      serverSocket?.close()
    } catch (_: Exception) {}
    serverSocket = null

    closeCamera()
    stopMediaCodec()
    stopCameraThread()
    releaseWakeLock()
    sendQueue.clear()

    emitStatus("idle", null)
  }

  fun switchCamera(facing: String?) {
    if (!running.get()) return
    activeFacing = when (facing?.lowercase()) {
      "front" -> "front"
      "back" -> "back"
      else -> if (activeFacing == "back") "front" else "back"
    }
    torchEnabled = false
    cameraHandler?.post {
      closeCamera()
      openCamera(activeFacing)
    }
    emitStatus(if (clientSocket != null) "connected" else "listening", clientSocket?.inetAddress?.hostAddress)
  }

  fun setTorch(enabled: Boolean) {
    if (!running.get() || activeFacing == "front") return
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

  fun setQuality(width: Int, height: Int, fps: Int, bitrateBps: Int) {
    if (!running.get()) return
    if (width == streamWidth && height == streamHeight && fps == streamFps) {
      streamBitrate = bitrateBps
      try {
        val params = Bundle().apply {
          putInt(MediaCodec.PARAMETER_KEY_VIDEO_BITRATE, bitrateBps)
        }
        mediaCodec?.setParameters(params)
        requestIdr()
      } catch (_: Exception) {}
      return
    }

    streamWidth = width
    streamHeight = height
    streamFps = fps
    streamBitrate = bitrateBps
    spsPpsConfig = null
    sendQueue.clear()

    cameraHandler?.post {
      closeCamera()
      stopMediaCodec()
      startMediaCodec()
      openCamera(activeFacing)
      sendVideoConfig()
    }
    emitStatus(if (clientSocket != null) "connected" else "listening", clientSocket?.inetAddress?.hostAddress)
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
      val interfaces = NetworkInterface.getNetworkInterfaces()
      for (iface in interfaces) {
        if (!iface.isUp || iface.isLoopback) continue
        for (addr in iface.inetAddresses) {
          if (addr is Inet4Address && !addr.isLoopbackAddress) {
            return addr.hostAddress
          }
        }
      }
      null
    } catch (_: Exception) {
      null
    }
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

  private fun createEncoderFormat(strictLowLatency: Boolean): MediaFormat {
    return MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, streamWidth, streamHeight).apply {
      setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface)
      setInteger(MediaFormat.KEY_BIT_RATE, streamBitrate)
      setInteger(MediaFormat.KEY_FRAME_RATE, streamFps)
      setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 2)
      setInteger(MediaFormat.KEY_PRIORITY, 0)
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
        setInteger(MediaFormat.KEY_MAX_B_FRAMES, 0)
      }
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
        setInteger(MediaFormat.KEY_LATENCY, 1)
      }
      if (strictLowLatency) {
        setInteger(MediaFormat.KEY_PROFILE, MediaCodecInfo.CodecProfileLevel.AVCProfileBaseline)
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
    try {
      codec.configure(createEncoderFormat(strictLowLatency = true), null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
    } catch (_: Exception) {
      codec.reset()
      codec.configure(createEncoderFormat(strictLowLatency = false), null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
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
    while (running.get()) {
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
    if (sendQueue.offer(pkt)) {
      return
    }
    if (isKeyFrame) {
      // Clear stale queued frames so the fresh IDR goes out immediately.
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
    updateComputedRotation(sendIfChanged = true)
    val bestRange = pickBestFpsRange(chars, streamFps)

    try {
      manager.openCamera(cameraId, object : CameraDevice.StateCallback() {
        override fun onOpened(device: CameraDevice) {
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
        if (torchEnabled && activeFacing == "back") {
          set(CaptureRequest.FLASH_MODE, CaptureRequest.FLASH_MODE_TORCH)
        }
      }
      captureBuilder = builder

      @Suppress("DEPRECATION")
      device.createCaptureSession(surfaces, object : CameraCaptureSession.StateCallback() {
        override fun onConfigured(session: CameraCaptureSession) {
          if (!running.get()) return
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
        while (running.get()) {
          val sock = try {
            srv.accept()
          } catch (_: Exception) {
            break
          }
          handleClient(sock)
        }
      } catch (e: Exception) {
        if (running.get()) {
          emitStatus("error", null, e.message ?: "Server socket error")
        }
      }
    }, "CoherenceTcpServer").apply { start() }
  }

  private fun handleClient(sock: Socket) {
    closeClient()
    sock.tcpNoDelay = true
    sock.sendBufferSize = 65536
    val out = sock.getOutputStream()
    synchronized(clientLock) {
      clientSocket = sock
      clientOut = out
      dropUntilIdr = false
      sendQueue.clear()
    }

    val remoteIp = sock.inetAddress?.hostAddress
    emitStatus("connected", remoteIp)

    writerThread = Thread({
      try {
        while (running.get() && clientOut === out) {
          val pkt = sendQueue.poll(100, TimeUnit.MILLISECONDS) ?: continue
          out.write(pkt.bytes)
        }
      } catch (_: Exception) {
        closeClient()
      }
    }, "CoherenceTcpWriter").apply { start() }

    val helloJson = JSONObject().apply {
      put("version", Protocol.PROTOCOL_VERSION)
      put("device_name", "${Build.MANUFACTURER} ${Build.MODEL}".trim())
      put("token", JSONObject.NULL)
    }.toString().toByteArray(Charsets.UTF_8)
    enqueueControlPacket(Protocol.MSG_HELLO, nowUs(), helloJson)
    sendVideoConfig()
    requestIdr()

    try {
      val input = DataInputStream(BufferedInputStream(sock.getInputStream()))
      while (running.get()) {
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
      closeClient()
      if (running.get()) {
        emitStatus("listening", null)
      }
    }
  }

  private fun startOrientationListener() {
    val listener = object : OrientationEventListener(context) {
      override fun onOrientationChanged(orientation: Int) {
        if (orientation == ORIENTATION_UNKNOWN) return
        val snapped = when {
          orientation >= 315 || orientation < 45 -> 0
          orientation in 45 until 135 -> 270
          orientation in 135 until 225 -> 180
          else -> 90
        }
        if (snapped != deviceRotationDegrees) {
          deviceRotationDegrees = snapped
          updateComputedRotation(sendIfChanged = true)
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
  }

  private fun updateComputedRotation(sendIfChanged: Boolean) {
    val next = if (activeFacing == "front") {
      (currentSensorOrientation + deviceRotationDegrees) % 360
    } else {
      (currentSensorOrientation - deviceRotationDegrees + 360) % 360
    }
    if (next != currentStreamRotation) {
      currentStreamRotation = next
      if (sendIfChanged && clientOut != null) {
        sendVideoConfig()
      }
    }
  }

  private fun sendVideoConfig() {
    val cfgJson = JSONObject().apply {
      put("width", streamWidth)
      put("height", streamHeight)
      put("fps", streamFps)
      put("codec", "h264")
      put("rotation", currentStreamRotation)
    }.toString().toByteArray(Charsets.UTF_8)
    enqueueControlPacket(Protocol.MSG_VIDEO_CONFIG, nowUs(), cfgJson)
  }

  private fun handleControlJson(jsonStr: String) {
    try {
      val obj = JSONObject(jsonStr)
      when (obj.optString("cmd")) {
        "request_idr" -> requestIdr()
        "switch_camera" -> switchCamera(if (obj.isNull("facing")) null else obj.optString("facing"))
        "set_torch" -> setTorch(obj.optBoolean("enabled", false))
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
      while (running.get()) {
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

  private fun sendTelemetry() {
    try {
      val intent = context.registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
      val level = intent?.getIntExtra(BatteryManager.EXTRA_LEVEL, -1) ?: -1
      val scale = intent?.getIntExtra(BatteryManager.EXTRA_SCALE, 100) ?: 100
      val status = intent?.getIntExtra(BatteryManager.EXTRA_STATUS, -1) ?: -1
      val pct = if (level >= 0 && scale > 0) (level * 100) / scale else null
      val charging = status == BatteryManager.BATTERY_STATUS_CHARGING || status == BatteryManager.BATTERY_STATUS_FULL

      val json = JSONObject().apply {
        put("battery_percent", pct ?: JSONObject.NULL)
        put("charging", charging)
        put("thermal_warning", false)
        put("active_lens", activeFacing)
        put("actual_fps", streamFps.toDouble())
      }.toString().toByteArray(Charsets.UTF_8)
      enqueueControlPacket(Protocol.MSG_TELEMETRY, nowUs(), json)
    } catch (_: Exception) {}
  }

  private fun nowUs(): Long = SystemClock.elapsedRealtimeNanos() / 1000L

  private fun emitStatus(state: String, clientIp: String?, error: String? = null) {
    onStatus(
      mapOf(
        "state" to state,
        "clientIp" to clientIp,
        "localIp" to getLocalIpAddress(),
        "port" to streamPort,
        "width" to streamWidth,
        "height" to streamHeight,
        "fps" to streamFps,
        "activeLens" to activeFacing,
        "error" to error
      )
    )
  }
}
