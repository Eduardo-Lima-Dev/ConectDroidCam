package dev.eduardolima.conectdroidcam.sender

import android.annotation.SuppressLint
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaFormat
import android.media.MediaRecorder
import android.os.SystemClock

class AudioEncoder(private val listener: Listener) {
    interface Listener {
        fun onAudioConfig(data: ByteArray)

        fun onAudioFrame(data: ByteArray, ptsUs: Long)

        fun onAudioError(error: Exception)
    }

    @Volatile private var running = false
    private var thread: Thread? = null
    private var record: AudioRecord? = null
    private var codec: MediaCodec? = null

    @SuppressLint("MissingPermission")
    fun start() {
        val minBuffer = AudioRecord.getMinBufferSize(SAMPLE_RATE, CHANNEL_IN, ENCODING)
        if (minBuffer <= 0) {
            throw IllegalStateException("Este aparelho não consegue gravar áudio a $SAMPLE_RATE Hz")
        }
        val bufferSize = maxOf(minBuffer * 2, FRAME_BYTES * 8)
        val recorder = AudioRecord(MediaRecorder.AudioSource.MIC, SAMPLE_RATE, CHANNEL_IN, ENCODING, bufferSize)
        if (recorder.state != AudioRecord.STATE_INITIALIZED) {
            recorder.release()
            throw IllegalStateException("Não consegui abrir o microfone do celular")
        }
        val format = MediaFormat.createAudioFormat(MediaFormat.MIMETYPE_AUDIO_AAC, SAMPLE_RATE, 1).apply {
            setInteger(MediaFormat.KEY_AAC_PROFILE, MediaCodecInfo.CodecProfileLevel.AACObjectLC)
            setInteger(MediaFormat.KEY_BIT_RATE, BIT_RATE)
            setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, FRAME_BYTES)
        }
        val mediaCodec = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_AUDIO_AAC)
        try {
            mediaCodec.configure(format, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
            mediaCodec.start()
            recorder.startRecording()
        } catch (e: Exception) {
            runCatching { recorder.release() }
            runCatching { mediaCodec.release() }
            throw e
        }
        record = recorder
        codec = mediaCodec
        running = true
        thread = Thread({ loop(recorder, mediaCodec) }, "cdc-audio").also { it.start() }
    }

    private fun loop(recorder: AudioRecord, mediaCodec: MediaCodec) {
        val info = MediaCodec.BufferInfo()
        try {
            while (running) {
                val index = mediaCodec.dequeueInputBuffer(TIMEOUT_US)
                if (index >= 0) {
                    val input = mediaCodec.getInputBuffer(index) ?: continue
                    input.clear()
                    val read = recorder.read(input, minOf(input.capacity(), FRAME_BYTES))
                    if (read < 0) throw IllegalStateException("O microfone parou de responder (código $read)")
                    mediaCodec.queueInputBuffer(index, 0, read, SystemClock.elapsedRealtimeNanos() / 1000, 0)
                }
                drain(mediaCodec, info)
            }
        } catch (e: Exception) {
            if (running) listener.onAudioError(e)
        }
    }

    private fun drain(mediaCodec: MediaCodec, info: MediaCodec.BufferInfo) {
        while (true) {
            val out = mediaCodec.dequeueOutputBuffer(info, 0)
            if (out < 0) return
            try {
                val buffer = mediaCodec.getOutputBuffer(out)
                if (buffer != null && info.size > 0) {
                    val data = ByteArray(info.size)
                    buffer.position(info.offset)
                    buffer.limit(info.offset + info.size)
                    buffer.get(data)
                    if (info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG != 0) {
                        listener.onAudioConfig(data)
                    } else {
                        listener.onAudioFrame(data, info.presentationTimeUs)
                    }
                }
            } finally {
                runCatching { mediaCodec.releaseOutputBuffer(out, false) }
            }
        }
    }

    fun stop() {
        running = false
        runCatching { thread?.join(JOIN_MS) }
        thread = null
        runCatching { record?.stop() }
        runCatching { record?.release() }
        record = null
        runCatching { codec?.stop() }
        runCatching { codec?.release() }
        codec = null
    }

    private companion object {
        const val SAMPLE_RATE = 48_000
        const val CHANNEL_IN = AudioFormat.CHANNEL_IN_MONO
        const val ENCODING = AudioFormat.ENCODING_PCM_16BIT
        const val BIT_RATE = 64_000
        const val FRAME_BYTES = 1024 * 2
        const val TIMEOUT_US = 10_000L
        const val JOIN_MS = 1_000L
    }
}
