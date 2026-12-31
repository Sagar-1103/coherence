package expo.modules.coherencestream

import java.io.DataInputStream
import java.io.EOFException
import java.io.OutputStream
import java.nio.ByteBuffer
import java.nio.ByteOrder

internal object Protocol {
  const val DEFAULT_PORT = 47470
  const val DISCOVERY_PORT = 47471
  const val DISCOVERY_PROBE = "CHRC_DISCOVER_V1"
  const val DISCOVERY_MAGIC = "CHRC_HERE"
  const val HEADER_SIZE = 18
  const val MAGIC_BYTES_INT = 0x43485243 // "CHRC"
  const val PROTOCOL_VERSION = 1
  const val MAX_PAYLOAD_LEN = 16 * 1024 * 1024

  const val MSG_HELLO: Byte = 0x01
  const val MSG_VIDEO_CONFIG: Byte = 0x02
  const val MSG_VIDEO_FRAME: Byte = 0x03
  const val MSG_CONTROL_CMD: Byte = 0x04
  const val MSG_TELEMETRY: Byte = 0x05
  const val MSG_PING: Byte = 0x06
  const val MSG_PONG: Byte = 0x07
  const val MSG_AUDIO_CONFIG: Byte = 0x08
  const val MSG_AUDIO_FRAME: Byte = 0x09

  const val FLAG_KEYFRAME: Byte = 0x01

  data class Packet(
    val type: Byte,
    val flags: Byte,
    val timestampUs: Long,
    val payload: ByteArray
  )

  fun encodePacket(type: Byte, flags: Byte, timestampUs: Long, payload: ByteArray): ByteArray {
    val buf = ByteBuffer.allocate(HEADER_SIZE + payload.size).order(ByteOrder.BIG_ENDIAN)
    buf.putInt(MAGIC_BYTES_INT)
    buf.put(type)
    buf.put(flags)
    buf.putLong(timestampUs)
    buf.putInt(payload.size)
    if (payload.isNotEmpty()) {
      buf.put(payload)
    }
    return buf.array()
  }

  fun writePacket(out: OutputStream, type: Byte, flags: Byte, timestampUs: Long, payload: ByteArray) {
    val bytes = encodePacket(type, flags, timestampUs, payload)
    out.write(bytes)
    out.flush()
  }

  fun readPacket(input: DataInputStream): Packet? {
    val hdr = ByteArray(HEADER_SIZE)
    try {
      input.readFully(hdr)
    } catch (_: EOFException) {
      return null
    }
    val buf = ByteBuffer.wrap(hdr).order(ByteOrder.BIG_ENDIAN)
    val magic = buf.int
    if (magic != MAGIC_BYTES_INT) {
      throw IllegalStateException("Invalid CHRC magic: 0x${magic.toString(16)}")
    }
    val type = buf.get()
    val flags = buf.get()
    val ts = buf.long
    val len = buf.int
    if (len < 0 || len > MAX_PAYLOAD_LEN) {
      throw IllegalStateException("Invalid payload length: $len")
    }
    val payload = ByteArray(len)
    if (len > 0) {
      input.readFully(payload)
    }
    return Packet(type, flags, ts, payload)
  }
}
