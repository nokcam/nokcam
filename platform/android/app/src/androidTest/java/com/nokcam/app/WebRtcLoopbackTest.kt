package com.nokcam.app

import android.graphics.Bitmap
import android.graphics.Color
import android.util.Log
import android.widget.FrameLayout
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.runner.lifecycle.ActivityLifecycleMonitorRegistry
import androidx.test.runner.lifecycle.Stage
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import java.io.DataInputStream
import java.io.DataOutputStream
import java.net.InetSocketAddress
import java.net.ServerSocket
import java.net.Socket
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

/** End-to-end test of WebRTC over a TURN relay (coturn in Docker) locally or between two emulators. */
@RunWith(AndroidJUnit4::class)
class WebRtcLoopbackTest {
    private val tag = "WebRtcLoopback"

    @Test
    fun mediaFlowsThroughConfiguredTurnServer() {
        val args = InstrumentationRegistry.getArguments()
        val turnUrl = args.getString("turnUrl") ?: "turn:10.0.2.2:3478"
        val turnSecret = args.getString("turnSecret").orEmpty()
        val role = args.getString("role") ?: "loopback"
        val forceRelay = args.getString("forceRelay") == "true"
        val iceJson = org.json.JSONArray().put(
            JSONObject()
                .put("urls", org.json.JSONArray().put(turnUrl))
                .put("username", "nokcam")
                .put("credential", turnSecret),
        ).toString()
        WebRtcSession.setIceServersJson(iceJson)
        WebRtcSession.setForceRelay(forceRelay)

        val ctx = InstrumentationRegistry.getInstrumentation().targetContext
        TestPermissions.grantCameraAndMicrophone(ctx)
        if (role == "camera") {
            runCameraSide(forceRelay)
        } else {
            runViewerSide(forceRelay)
        }
    }

    private fun runCameraSide(forceRelay: Boolean) {
        val ctx = InstrumentationRegistry.getInstrumentation().targetContext
        val server = ServerSocket()
        server.bind(InetSocketAddress("0.0.0.0", 14790))
        server.soTimeout = 30_000
        Log.i(tag, "Камера слушает TCP 14790 (forceRelay=$forceRelay)")
        val socket = server.accept()
        try {
            val input = DataInputStream(socket.getInputStream())
            val output = DataOutputStream(socket.getOutputStream())
            val offerSdp = input.readUTF()
            Log.i(tag, "Offer кандидаты: " + offerSdp.lines().filter { it.startsWith("a=candidate") }.joinToString(" | "))
            val answer = JSONObject(WebRtcSession.handleOffer(ctx, offerSdp))
            Log.i(tag, "Answer m-lines: " + answer.optString("sdp").lines().filter { it.startsWith("m=") || it.startsWith("a=mid") }.joinToString(" | "))
            Log.i(tag, "Answer кандидаты: " + answer.optString("sdp").lines().filter { it.startsWith("a=candidate") }.joinToString(" | "))
            output.writeUTF(answer.toString())
            output.flush()
            assertTrue("Камера не выдала SDP answer: $answer", answer.optBoolean("ok"))
            var frames = 0
            while (frames < 120 && !isCameraIceConnected()) {
                sendTestFrame(frames++)
            }
            // After ICE connects, keep sending frames at ~30 fps so the viewer actually receives the RTP stream.
            repeat(75) {
                sendTestFrame(frames++)
                Thread.sleep(33)
            }
            Log.i(tag, "Камера: ICE активен=${isCameraIceConnected()} candidate=${WebRtcSession.lastLocalCandidateType}")
            if (forceRelay) {
                assertEquals("relay", WebRtcSession.lastLocalCandidateType)
            }
        } finally {
            socket.close()
            server.close()
            WebRtcSession.stopOutgoing()
            WebRtcSession.setForceRelay(false)
        }
    }

    private fun isCameraIceConnected(): Boolean = WebRtcSession.lastLocalCandidateType.isNotBlank()

    private fun runViewerSide(forceRelay: Boolean) {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val activity = obtainActivity(instrumentation)
        val ctx = instrumentation.targetContext
        val latch = CountDownLatch(1)
        var error: String? = null
        instrumentation.runOnMainSync {
            val container = FrameLayout(activity)
            activity.window.decorView.findViewById<android.view.ViewGroup>(android.R.id.content).addView(container)
            WebRtcSession.startViewer(
                ctx,
                container,
                exchange = { offerJson ->
                    val offerSdp = JSONObject(offerJson).optString("sdp")
                    val rawAnswer = exchangeOverTcp(offerSdp)
                    Log.i(tag, "Ответ камеры получен (${rawAnswer.length()} байт)")
                    rawAnswer
                },
                onError = {
                    error = WebRtcSession.lastError
                    latch.countDown()
                },
            )
        }

        val sender = Thread {
            var i = 0
            while (i < 200 && !latch.await(100, TimeUnit.MILLISECONDS)) {
                sendTestFrame(i++)
            }
        }.apply { start() }

        val connected = waitForIceConnected(20_000)
        sender.join(2_000)
        Thread.sleep(800)
        val hasAudio = WebRtcSession.hasViewerAudioTrack()
        val frames = WebRtcSession.viewerFramesReceived
        val candidate = WebRtcSession.lastLocalCandidateType
        Log.i(tag, "Зритель: ICE connected=$connected candidate=$candidate error=$error")
        WebRtcSession.stopOutgoing()
        WebRtcSession.stopViewer()
        WebRtcSession.setForceRelay(false)
        assertTrue("WebRTC не подключился через TURN за 20 с (error=$error)", connected && error == null)
        assertTrue("Зритель не получил звуковую дорожку камеры", hasAudio)
        assertTrue("Зритель не получил ни одного видеокадра", frames > 0)
        if (forceRelay && candidate.isNotEmpty()) {
            assertEquals("relay", candidate)
        }
    }

    private fun sendTestFrame(index: Int) {
        val bmp = Bitmap.createBitmap(320, 180, Bitmap.Config.ARGB_8888)
        bmp.eraseColor(if (index % 2 == 0) Color.CYAN else Color.MAGENTA)
        WebRtcSession.pushFrame(bmp)
    }

    private fun exchangeOverTcp(offerSdp: String): JSONObject {
        val host = InstrumentationRegistry.getArguments().getString("cameraHost") ?: "10.0.2.2"
        Socket().use { socket ->
            socket.connect(InetSocketAddress(host, 14790), 5_000)
            socket.soTimeout = 15_000
            val output = DataOutputStream(socket.getOutputStream())
            output.writeUTF(offerSdp)
            output.flush()
            val input = DataInputStream(socket.getInputStream())
            return JSONObject(input.readUTF())
        }
    }

    private fun obtainActivity(instrumentation: android.app.Instrumentation): MainActivity {
        fun current(): MainActivity? {
            var found: MainActivity? = null
            instrumentation.runOnMainSync {
                found = ActivityLifecycleMonitorRegistry.getInstance().getActivitiesInStage(Stage.RESUMED)
                    .filterIsInstance<MainActivity>().firstOrNull()
            }
            return found
        }
        current()?.let { return it }
        instrumentation.startActivitySync(
            android.content.Intent(instrumentation.targetContext, MainActivity::class.java)
                .addFlags(android.content.Intent.FLAG_ACTIVITY_NEW_TASK),
        )
        Thread.sleep(1500)
        return current() ?: throw IllegalStateException("MainActivity не открылась")
    }

    private fun waitForIceConnected(timeoutMs: Long): Boolean {
        val deadline = System.currentTimeMillis() + timeoutMs
        while (System.currentTimeMillis() < deadline) {
            if (WebRtcSession.isViewerConnected()) return true
            Thread.sleep(200)
        }
        return false
    }
}
