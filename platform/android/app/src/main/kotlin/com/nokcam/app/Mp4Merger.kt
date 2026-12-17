package com.nokcam.app

import android.media.MediaCodec
import android.media.MediaExtractor
import android.media.MediaFormat
import android.media.MediaMuxer
import android.util.Log
import java.io.File
import java.nio.ByteBuffer

/**
 * Без потери качества склеивает H.264 MP4-сегменты (буфер до события + основной ролик)
 * штатными MediaExtractor/MediaMuxer без перекодирования. При несовместимости форматов
 * возвращает false — вызывающий код оставляет основной ролик нетронутым.
 */
object Mp4Merger {
    private const val TAG = "nokcam"

    /**
     * [trimFirstSegmentUs] — если задано (>0), самый старый сегмент буфера обрезается до ~N мкс
     * от последнего ключевого кадра перед обрезкой. Позволяет держать в покое длинные 15-сегменты
     * (меньше перезапусков MediaCodec на MIUI), а в ролик события брать только ~8 с до тревоги.
     */
    @JvmOverloads
    fun concat(inputs: List<File>, output: File, trimFirstSegmentUs: Long = 0L): Boolean {
        if (inputs.isEmpty()) return false
        if (inputs.size == 1) {
            return inputs[0].renameTo(output)
        }
        var muxer: MediaMuxer? = null
        return try {
            muxer = MediaMuxer(output.absolutePath, MediaMuxer.OutputFormat.MUXER_OUTPUT_MPEG_4)
            var trackIndex = -1
            var formatSet = false
            var offsetUs = 0L
            var writtenSamples = 0L
            var firstSegmentTrimmed = false
            val buffer = ByteBuffer.allocateDirect(2 * 1024 * 1024)
            val info = MediaCodec.BufferInfo()

            for (file in inputs) {
                if (!file.exists() || file.length() < 1_024L) {
                    Log.w(TAG, "Пропуск пустого сегмента при склейке: ${file.name}")
                    continue
                }
                val extractor = MediaExtractor()
                try {
                    try {
                        extractor.setDataSource(file.absolutePath)
                    } catch (e: Exception) {
                        // Незакрытый или повреждённый сегмент не должен обнулять весь ролик события.
                        Log.w(TAG, "Пропуск нечитаемого сегмента ${file.name}: ${e.message}")
                        continue
                    }
                    val srcTrack = (0 until extractor.trackCount).firstOrNull {
                        extractor.getTrackFormat(it).getString(MediaFormat.KEY_MIME)?.startsWith("video/") == true
                    } ?: continue
                    extractor.selectTrack(srcTrack)
                    val format = extractor.getTrackFormat(srcTrack)
                    val duration = try { format.getLong(MediaFormat.KEY_DURATION) } catch (_: Exception) { 0L }
                    val trimmed = !firstSegmentTrimmed && trimFirstSegmentUs > 0L && duration > trimFirstSegmentUs + 1_000_000L
                    if (trimmed) {
                        extractor.seekTo(duration - trimFirstSegmentUs, MediaExtractor.SEEK_TO_CLOSEST_SYNC)
                        firstSegmentTrimmed = true
                    }
                    if (!formatSet) {
                        trackIndex = muxer.addTrack(format)
                        muxer.start()
                        formatSet = true
                    }
                    var firstSampleTime = -1L
                    var maxSegmentPts = offsetUs
                    var segmentSamples = 0L
                    var seenKeyFrame = false
                    while (true) {
                        buffer.clear()
                        val size = extractor.readSampleData(buffer, 0)
                        if (size < 0) break
                        val rawTime = extractor.sampleTime
                        val isSync = (extractor.sampleFlags and android.media.MediaExtractor.SAMPLE_FLAG_SYNC) != 0
                        // Без первого IDR MediaMuxer всё равно выбросит кадры («Drop buffer by not a key frame»).
                        if (!seenKeyFrame) {
                            if (!isSync) {
                                if (!extractor.advance()) break
                                continue
                            }
                            seenKeyFrame = true
                        }
                        if (firstSampleTime < 0L) firstSampleTime = rawTime
                        // MediaExtractor отдаёт сэмплы в DTS-порядке: при B-кадрах PTS внутри сегмента
                        // может быть немонотонным, поэтому нормализуем от начала сегмента, а не отсекаем B-кадры.
                        val pts = offsetUs + (rawTime - firstSampleTime)
                        if (segmentSamples > 0 && pts < offsetUs - 33_333L) {
                            if (!extractor.advance()) break
                            continue
                        }
                        info.offset = 0
                        info.size = size
                        info.presentationTimeUs = pts
                        info.flags = if (isSync) android.media.MediaCodec.BUFFER_FLAG_KEY_FRAME else 0
                        muxer.writeSampleData(trackIndex, buffer, info)
                        if (pts > maxSegmentPts) maxSegmentPts = pts
                        segmentSamples++
                        if (!extractor.advance()) break
                    }
                    writtenSamples += segmentSamples
                    // У обрезанного сегмента исходный duration больше записанного куска — считаем по факту сэмплов.
                    val segmentDurationUs = if (trimmed) maxOf(0L, maxSegmentPts - offsetUs + 33_333L) else duration
                    offsetUs = maxOf(offsetUs + segmentDurationUs, maxSegmentPts + 33_333L)
                } finally {
                    extractor.release()
                }
            }
            if (formatSet && writtenSamples > 0L) {
                muxer.stop()
                true
            } else {
                output.delete()
                false
            }
        } catch (e: Exception) {
            Log.w(TAG, "Не удалось склеить сегменты MP4: ${e.message}")
            false
        } finally {
            try { muxer?.release() } catch (_: Exception) {}
            if (!output.exists() || output.length() == 0L) output.delete()
        }
    }
}
