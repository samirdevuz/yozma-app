package app.yozma

import android.content.Context
import android.media.AudioFormat
import android.media.MediaCodec
import android.media.MediaExtractor
import android.media.MediaFormat
import android.net.Uri
import app.yozma.core.AudioReader
import app.yozma.core.PcmSink
import app.yozma.core.ReadOutcome
import java.nio.ByteBuffer
import java.nio.ByteOrder

/**
 * An audio file or voice message, decoded with the phone's own codecs: mp3, m4a, ogg and opus
 * (Telegram's voice messages), webm, flac, wav. The core asks for it twice, so each read starts
 * from the beginning, and the 16-bit PCM goes over block by block as it comes out.
 */
class AudioFileReader(private val context: Context, private val uri: Uri) : AudioReader {
    override fun read(sink: PcmSink): ReadOutcome {
        val extractor = MediaExtractor()
        try {
            try {
                extractor.setDataSource(context, uri, null)
            } catch (_: Exception) {
                return ReadOutcome.UNSUPPORTED
            }
            val track = (0 until extractor.trackCount).firstOrNull {
                extractor.getTrackFormat(it).getString(MediaFormat.KEY_MIME)?.startsWith("audio/") == true
            } ?: return ReadOutcome.UNSUPPORTED
            extractor.selectTrack(track)
            val format = extractor.getTrackFormat(track)
            val codec = try {
                MediaCodec.createDecoderByType(format.getString(MediaFormat.KEY_MIME)!!)
            } catch (_: Exception) {
                return ReadOutcome.UNSUPPORTED
            }
            try {
                codec.configure(format, null, null, 0)
                codec.start()
                return decode(extractor, codec, format, sink)
            } catch (_: Exception) {
                return ReadOutcome.BROKEN
            } finally {
                runCatching { codec.stop() }
                codec.release()
            }
        } finally {
            extractor.release()
        }
    }

    private fun decode(extractor: MediaExtractor, codec: MediaCodec, input: MediaFormat, sink: PcmSink): ReadOutcome {
        var rate = input.getInteger(MediaFormat.KEY_SAMPLE_RATE)
        var channels = input.getInteger(MediaFormat.KEY_CHANNEL_COUNT)
        var floats = false
        val info = MediaCodec.BufferInfo()
        var fed = false
        while (true) {
            if (!fed) {
                val index = codec.dequeueInputBuffer(WAIT_US)
                if (index >= 0) {
                    val buffer = codec.getInputBuffer(index)!!
                    val size = extractor.readSampleData(buffer, 0)
                    if (size < 0) {
                        codec.queueInputBuffer(index, 0, 0, 0, MediaCodec.BUFFER_FLAG_END_OF_STREAM)
                        fed = true
                    } else {
                        codec.queueInputBuffer(index, 0, size, extractor.sampleTime, 0)
                        extractor.advance()
                    }
                }
            }
            val out = codec.dequeueOutputBuffer(info, WAIT_US)
            if (out == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) {
                val format = codec.outputFormat
                rate = format.getInteger(MediaFormat.KEY_SAMPLE_RATE)
                channels = format.getInteger(MediaFormat.KEY_CHANNEL_COUNT)
                floats = format.containsKey(MediaFormat.KEY_PCM_ENCODING) &&
                    format.getInteger(MediaFormat.KEY_PCM_ENCODING) == AudioFormat.ENCODING_PCM_FLOAT
            } else if (out >= 0) {
                val buffer = codec.getOutputBuffer(out)!!
                buffer.position(info.offset)
                buffer.limit(info.offset + info.size)
                val pcm = if (floats) toShorts(buffer) else ByteArray(info.size).also { buffer.get(it) }
                codec.releaseOutputBuffer(out, false)
                // False: the core has what it needs, or the person stopped.
                if (pcm.isNotEmpty() && !sink.push(pcm, rate.toUInt(), channels.toUInt())) return ReadOutcome.DONE
                if (info.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM != 0) return ReadOutcome.DONE
            }
        }
    }

    /** Some decoders give 32-bit floats; the core takes 16-bit little-endian. */
    private fun toShorts(buffer: ByteBuffer): ByteArray {
        val floats = buffer.order(ByteOrder.nativeOrder()).asFloatBuffer()
        val out = ByteBuffer.allocate(floats.remaining() * 2).order(ByteOrder.LITTLE_ENDIAN)
        while (floats.hasRemaining()) out.putShort((floats.get().coerceIn(-1f, 1f) * Short.MAX_VALUE).toInt().toShort())
        return out.array()
    }

    private companion object {
        const val WAIT_US = 10_000L
    }
}
