package com.nokcam.app

import android.media.MediaCodec
import android.media.MediaExtractor
import android.media.MediaFormat
import android.media.MediaMuxer
import android.util.Log
import java.io.File
import java.nio.ByteBuffer

/**
 * Concatenates H.264 MP4 segments (pre-event buffer + main clip) losslessly
 * using standard MediaExtractor/MediaMuxer without re-encoding. On incompatible formats,
 * returns false — the caller leaves the main clip untouched.
 */
object Mp4Merger {
    private const val TAG = "nokcam"

    /**
     * [trimFirstSegmentUs] — if set (>0), the oldest buffer segment is trimmed to ~N microseconds
     * from the last keyframe before the cut. Keeps long 15s segments stationary
     * (fewer MediaCodec restarts on MIUI) while including only ~8s pre-alarm in the event clip.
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
                        // An unclosed or corrupted segment must not wipe out the entire event clip.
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
                        // Without the initial IDR, MediaMuxer will drop frames anyway ("Drop buffer by not a key frame").
                        if (!seenKeyFrame) {
                            if (!isSync) {
                                if (!extractor.advance()) break
                                continue
                            }
                            seenKeyFrame = true
                        }
                        if (firstSampleTime < 0L) firstSampleTime = rawTime
                        // MediaExtractor yields samples in DTS order: with B-frames, PTS within a segment
                        // can be non-monotonic, so normalize from the segment start instead of dropping B-frames.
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
                    // For a trimmed segment, the source duration exceeds the written chunk — compute it from actual samples.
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
