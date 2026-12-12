package dev.eduardolima.conectdroidcam.sender

import android.Manifest
import android.app.Activity
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import android.util.Size
import android.view.WindowManager
import io.flutter.embedding.engine.FlutterEngine
import io.flutter.plugin.common.EventChannel
import io.flutter.plugin.common.MethodCall
import io.flutter.plugin.common.MethodChannel
import org.json.JSONArray
import org.json.JSONObject
import java.net.Inet4Address
import java.net.NetworkInterface

class SenderBridge(private val activity: Activity, engine: FlutterEngine) :
    MethodChannel.MethodCallHandler,
    EventChannel.StreamHandler,
    StreamServer.Listener,
    VideoEncoder.Listener,
    AudioEncoder.Listener,
    StreamingService.Actions {
    private val main = Handler(Looper.getMainLooper())
    private val textures = engine.renderer
    private var events: EventChannel.EventSink? = null

    private var camera: CameraController? = null
    private var encoder: VideoEncoder? = null
    private var audio: AudioEncoder? = null
    private var server: StreamServer? = null

    private var startedByRemote = false
    private val advertiser = NsdAdvertiser(activity)
    private val security = PhoneSecurity(activity)
    private var pendingPermission: MethodChannel.Result? = null
    private var pendingMicPermission: MethodChannel.Result? = null
    private var statsTask: Runnable? = null
    private var lastCounters: StreamServer.Counters? = null
    private var lastStatsAtMs = 0L

    private var streamMaxFps = DEFAULT_FPS

    private var streamSize: Size? = null

    private var clientName: String? = null

    init {
        MethodChannel(engine.dartExecutor.binaryMessenger, METHODS).setMethodCallHandler(this)
        EventChannel(engine.dartExecutor.binaryMessenger, EVENTS).setStreamHandler(this)
        StreamingService.actions = this
    }

    fun release() {
        stopAll()
        if (StreamingService.actions === this) StreamingService.actions = null
    }

    private fun hasCameraPermission() =
        activity.checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED

    private fun hasMicPermission() =
        activity.checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED

    private fun ensureCamera(): CameraController =
        camera ?: CameraController(activity, textures) { message, recoverable -> fatal(message, recoverable) }
            .also { camera = it }

    override fun onMethodCall(call: MethodCall, result: MethodChannel.Result) {
        try {
            when (call.method) {
                "hasCameraPermission" -> result.success(hasCameraPermission())
                "requestCameraPermission" -> requestCameraPermission(result)
                "hasMicPermission" -> result.success(hasMicPermission())
                "requestMicPermission" -> requestMicPermission(result)
                "microphoneEnabled" -> result.success(audio != null)
                "setMicrophone" -> setMicrophone(call.argument<Boolean>("enabled") == true, result)
                "openAppSettings" -> {
                    activity.startActivity(
                        Intent(
                            Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                            Uri.fromParts("package", activity.packageName, null),
                        ),
                    )
                    result.success(null)
                }
                "listModes" -> listModes(result)
                "localAddresses" -> result.success(localAddresses())
                "startPreview" -> startPreview(result)
                "stopPreview" -> {
                    stopAll()
                    result.success(null)
                }
                "startStreaming" -> startStreaming(
                    call.argument<Int>("width"),
                    call.argument<Int>("height"),
                    call.argument<Int>("fps"),
                    result,
                )
                "setFps" -> setFps(call.argument<Int>("fps"), result)
                "switchCamera" -> switchCamera(call.argument<Boolean>("front"), result)
                "confirmPairing" -> {
                    server?.pairingDecision(call.argument<Boolean>("accept") == true)
                    result.success(null)
                }
                "listPaired" -> result.success(
                    security.store.list().map {
                        mapOf("fingerprint" to it.fingerprint, "name" to it.name, "since" to it.since)
                    },
                )
                "unpair" -> {
                    val fingerprint = call.argument<String>("fingerprint")
                    if (fingerprint != null) {
                        security.store.remove(fingerprint)
                        server?.disconnectComputer(fingerprint)
                    }
                    result.success(null)
                }
                "stopStreaming" -> {
                    stopStreaming()
                    result.success(null)
                }
                "cameraControls" -> result.success(camera?.controlsMap())
                "setZoom" -> changeControls(result) { it.copy(zoom = (call.argument<Double>("zoom") ?: 1.0).toFloat()) }
                "focusAt" -> changeControls(result) {
                    it.copy(
                        focusX = (call.argument<Double>("x") ?: 0.5).toFloat(),
                        focusY = (call.argument<Double>("y") ?: 0.5).toFloat(),
                    )
                }
                "focusAuto" -> changeControls(result) { it.copy(focusX = null, focusY = null) }
                "setExposure" -> changeControls(result) { it.copy(exposure = call.argument<Int>("value") ?: 0) }
                "setAeLock" -> changeControls(result) { it.copy(aeLock = call.argument<Boolean>("value") == true) }
                "setAwbLock" -> changeControls(result) { it.copy(awbLock = call.argument<Boolean>("value") == true) }
                "setTorch" -> changeControls(result) { it.copy(torch = call.argument<Boolean>("value") == true) }
                else -> result.notImplemented()
            }
        } catch (e: Exception) {
            result.error("native_error", e.message ?: e.javaClass.simpleName, null)
        }
    }

    private fun changeControls(
        result: MethodChannel.Result,
        change: (CameraController.Controls) -> CameraController.Controls,
    ) {
        val cam = camera ?: return result.error("camera", "Abra a prévia primeiro", null)
        cam.updateControls(change) { outcome ->
            main.post {
                outcome.fold(
                    onSuccess = { result.success(cam.controlsMap()) },
                    onFailure = { result.error("camera", it.message ?: "A câmera não aceitou o ajuste", null) },
                )
            }
        }
    }

    private fun updateNotification() {
        val cam = camera ?: return
        val mic = audio != null
        val size = streamSize
        if (encoder == null && !mic) return
        val destino = clientName?.let { " para $it" } ?: ""
        val title = when {
            encoder != null && mic -> "Transmitindo câmera e microfone$destino"
            encoder != null -> clientName?.let { "Transmitindo para $it" } ?: "Transmitindo a câmera"
            else -> "Transmitindo o microfone$destino"
        }
        val lens = if (cam.isFrontFacing) "câmera frontal" else "câmera traseira"
        val text = when {
            size != null -> "${size.width}×${size.height} a ${cam.targetFps} FPS · $lens" +
                if (mic) " · microfone ligado" else ""
            else -> "Microfone ligado"
        }
        StreamingService.show(activity, title, text, cam.canSwitch() && encoder != null, mic)
    }

    private fun refreshService() {
        if (encoder == null && audio == null) {
            StreamingService.hide(activity)
        } else {
            updateNotification()
        }
    }

    private fun askNotificationsOnce() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return
        if (activity.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED) return
        val prefs = activity.getSharedPreferences(PREFS, Activity.MODE_PRIVATE)
        if (prefs.getBoolean(ASKED_NOTIFICATIONS, false)) return
        prefs.edit().putBoolean(ASKED_NOTIFICATIONS, true).apply()
        activity.requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), REQUEST_NOTIFICATIONS)
    }

    override fun stopFromNotification() {
        main.post {
            if (encoder != null) {
                stopStreaming()
                notifyRemoteState()
            }
        }
    }

    override fun switchFromNotification() {
        main.post {
            doSwitchCamera(null) { outcome ->
                outcome.onSuccess { events?.success(mapOf("event" to "camera") + previewMap(it)) }
            }
        }
    }

    private fun requestCameraPermission(result: MethodChannel.Result) {
        if (hasCameraPermission()) return result.success(true)
        pendingPermission?.success(false)
        pendingPermission = result
        activity.requestPermissions(arrayOf(Manifest.permission.CAMERA), REQUEST_CAMERA)
    }

    private fun requestMicPermission(result: MethodChannel.Result) {
        if (hasMicPermission()) return result.success(true)
        pendingMicPermission?.success(false)
        pendingMicPermission = result
        activity.requestPermissions(arrayOf(Manifest.permission.RECORD_AUDIO), REQUEST_MIC)
    }

    fun onPermissionResult(requestCode: Int, grantResults: IntArray) {
        val granted = grantResults.isNotEmpty() && grantResults[0] == PackageManager.PERMISSION_GRANTED
        when (requestCode) {
            REQUEST_CAMERA -> {
                pendingPermission?.success(granted)
                pendingPermission = null
            }
            REQUEST_MIC -> {
                pendingMicPermission?.success(granted)
                pendingMicPermission = null
            }
        }
    }

    private fun setMicrophone(enabled: Boolean, result: MethodChannel.Result) {
        doSetMicrophone(enabled) { outcome ->
            outcome.fold(
                onSuccess = { result.success(audio != null) },
                onFailure = { result.error("microphone", it.message ?: "Não consegui ligar o microfone", null) },
            )
        }
    }

    private class MicPermissionDenied : IllegalStateException(
        "Sem permissão do microfone. Ligue o microfone no celular uma vez para permitir.",
    )

    private fun doSetMicrophone(enabled: Boolean, done: (Result<Unit>) -> Unit) {
        if (enabled == (audio != null)) return done(Result.success(Unit))
        if (!enabled) {
            stopAudio()
            return done(Result.success(Unit))
        }
        if (server == null) return done(Result.failure(IllegalStateException("O servidor não está ligado")))
        if (!hasMicPermission()) return done(Result.failure(MicPermissionDenied()))
        val encoder = AudioEncoder(this)
        try {
            server?.setAudioConfig(null)
            encoder.start()
        } catch (e: Exception) {
            encoder.stop()
            return done(Result.failure(IllegalStateException(e.message ?: "Não consegui abrir o microfone")))
        }
        audio = encoder
        publishCapabilities()
        refreshService()
        events?.success(mapOf("event" to "audio", "enabled" to true))
        done(Result.success(Unit))
    }

    private fun stopAudio() {
        val encoder = audio ?: return
        audio = null
        encoder.stop()
        server?.setAudioConfig(null)
        publishCapabilities()
        refreshService()
        events?.success(mapOf("event" to "audio", "enabled" to false))
    }

    private fun cameraModes(cam: CameraController): List<Map<String, Any?>> =
        CodecSupport.modes(cam.encoderSizes()) { cam.maxFps(it) }

    private fun listModes(result: MethodChannel.Result) {
        if (!hasCameraPermission()) return result.error("permission", "Sem permissão de câmera", null)
        val cam = ensureCamera()
        result.success(mapOf("modes" to cameraModes(cam), "fpsOptions" to cam.fixedFpsOptions()))
    }

    @Suppress("DEPRECATION")
    private fun displayRotation(): Int = activity.windowManager.defaultDisplay.rotation

    private fun videoRotation(cam: CameraController): Int {
        val tela = displayRotation() * 90
        val graus = if (cam.isFrontFacing) cam.sensorOrientation + tela else cam.sensorOrientation - tela
        return (graus % 360 + 360) % 360
    }

    fun onConfigurationChanged() {
        events?.success(mapOf("event" to "rotation", "displayRotation" to displayRotation()))
        val cam = camera ?: return
        server?.updateRotation(videoRotation(cam))
    }

    private fun localAddresses(): List<Map<String, String>> =
        NetworkInterface.getNetworkInterfaces().toList()
            .filter { runCatching { it.isUp && !it.isLoopback }.getOrDefault(false) }
            .flatMap { net ->
                net.inetAddresses.toList().filterIsInstance<Inet4Address>().map {
                    mapOf("interface" to net.name, "address" to (it.hostAddress ?: ""))
                }
            }

    private fun startPreview(result: MethodChannel.Result) {
        if (!hasCameraPermission()) return result.error("permission", "Sem permissão de câmera", null)
        ensureCamera().startPreview { outcome ->
            main.post {
                outcome.fold(
                    onSuccess = {
                        startListening()
                        result.success(previewMap(it))
                    },
                    onFailure = { result.error("camera", it.message ?: "Falha ao abrir a câmera", null) },
                )
            }
        }
    }

    private fun previewMap(p: CameraController.Preview) = mapOf(
        "textureId" to p.textureId,
        "width" to p.width,
        "height" to p.height,
        "sensorOrientation" to p.sensorOrientation,
        "displayRotation" to displayRotation(),
        "isFront" to p.isFront,
        "canSwitch" to p.canSwitch,
    )

    private fun switchCamera(front: Boolean?, result: MethodChannel.Result) {
        doSwitchCamera(front) { outcome ->
            outcome.fold(
                onSuccess = { result.success(previewMap(it)) },
                onFailure = { result.error("camera", it.message ?: "Falha ao trocar de câmera", null) },
            )
        }
    }

    private fun doSwitchCamera(front: Boolean?, done: (Result<CameraController.Preview>) -> Unit) {
        val cam = camera ?: return done(Result.failure(IllegalStateException("Abra a prévia primeiro")))
        val wantFront = front ?: !cam.isFrontFacing
        cam.switchFacing(wantFront, streamSize) { outcome ->
            main.post {
                outcome.onSuccess {
                    server?.updateRotation(videoRotation(cam))
                    publishCapabilities()
                    updateNotification()
                }
                done(outcome)
            }
        }
    }

    private fun startStreaming(width: Int?, height: Int?, fps: Int?, result: MethodChannel.Result) {
        if (width == null || height == null || fps == null) {
            return result.error("argument", "Informe largura, altura e FPS", null)
        }
        doStartStreaming(width, height, fps, remote = false) { outcome ->
            outcome.fold(
                onSuccess = { result.success(it) },
                onFailure = { result.error("start", it.message ?: "Não consegui iniciar a transmissão", null) },
            )
        }
    }

    private fun doStartStreaming(
        width: Int,
        height: Int,
        fps: Int,
        remote: Boolean,
        done: (Result<Map<String, Any?>>) -> Unit,
    ) {
        fun fail(message: String) = done(Result.failure(IllegalStateException(message)))

        val cam = camera ?: return fail("Abra a prévia antes de transmitir")
        val currentServer = server ?: return fail("O servidor não está ligado")
        if (encoder != null) return fail("Já está transmitindo")

        val modes = cameraModes(cam)
        val mode = modes.firstOrNull { it["width"] == width && it["height"] == height }
        if (mode == null || mode["available"] != true) {
            return fail("Resolução indisponível neste aparelho")
        }
        val maxFps = mode["maxFps"] as Int
        if (fps !in cam.fixedFpsOptions() || fps > maxFps) {
            return fail("FPS indisponível nesta resolução")
        }

        val bitrate = bitrateFor(width, height)
        val newEncoder = VideoEncoder(width, height, fps, bitrate, this)
        encoder = newEncoder
        try {
            currentServer.setStream(width, height, fps, bitrate, videoRotation(cam))
            currentServer.setProfiles(CodecSupport.namedAvailability(modes))
            newEncoder.start()
        } catch (e: Exception) {
            newEncoder.stop()
            encoder = null
            currentServer.clearStream()
            return fail(e.message ?: "Não consegui iniciar a transmissão")
        }

        streamMaxFps = maxFps
        streamSize = Size(width, height)
        startedByRemote = remote
        cam.targetFps = fps
        cam.attachEncoder(newEncoder.inputSurface) { outcome ->
            main.post {
                outcome.fold(
                    onSuccess = {
                        activity.window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                        startStats()
                        publishCapabilities()
                        updateNotification()
                        if (!remote) askNotificationsOnce()
                        done(
                            Result.success(
                                mapOf(
                                    "width" to width,
                                    "height" to height,
                                    "fps" to fps,
                                    "bitrateKbps" to bitrate,
                                    "port" to PORT,
                                ),
                            ),
                        )
                    },
                    onFailure = {
                        stopStreaming()
                        fail(it.message ?: "Falha ao ligar a câmera ao codificador")
                    },
                )
            }
        }
    }

    private fun setFps(fps: Int?, result: MethodChannel.Result) {
        doSetFps(fps) { outcome ->
            outcome.fold(
                onSuccess = { result.success(null) },
                onFailure = { result.error("argument", it.message ?: "Falha ao mudar o FPS", null) },
            )
        }
    }

    private fun doSetFps(fps: Int?, done: (Result<Unit>) -> Unit) {
        val cam = camera ?: return done(Result.failure(IllegalStateException("Abra a prévia primeiro")))
        if (fps == null || fps !in cam.fixedFpsOptions() || fps > streamMaxFps) {
            return done(Result.failure(IllegalArgumentException("FPS inválido para esta resolução: $fps")))
        }
        cam.setFps(fps) { outcome ->
            main.post {
                outcome.onSuccess {
                    server?.updateFps(fps)
                    updateNotification()
                }
                done(outcome)
            }
        }
    }

    private fun startListening() {
        if (server != null) return
        val newServer = StreamServer(PORT, APP_VERSION, security, this)
        try {
            newServer.start()
        } catch (e: Exception) {
            events?.success(mapOf("event" to "error", "message" to "Não consegui abrir a porta $PORT: ${e.message}"))
            return
        }
        server = newServer
        publishCapabilities()
        advertiser.start(PORT, APP_VERSION) { name, error ->
            main.post {
                events?.success(
                    mapOf("event" to "discovery", "registered" to (name != null), "name" to name, "error" to error),
                )
            }
        }
    }

    private fun publishCapabilities() {
        val cam = camera ?: return
        val currentServer = server ?: return
        val frame = Protocol.control("capabilities") {
            put(
                "modes",
                JSONArray().also { array ->
                    cameraModes(cam).forEach { m ->
                        array.put(
                            JSONObject().apply {
                                put("width", m["width"])
                                put("height", m["height"])
                                put("available", m["available"])
                                put("maxFps", m["maxFps"])
                                (m["reason"] as? String)?.let { put("reason", it) }
                            },
                        )
                    }
                },
            )
            put("fpsOptions", JSONArray(cam.fixedFpsOptions()))
            put("facing", if (cam.isFrontFacing) "front" else "back")
            put("canSwitch", cam.canSwitch())
            put("streaming", encoder != null)
            put("audio", audio != null)
        }
        currentServer.setCapabilities(frame)
    }

    private fun notifyRemoteState() {
        val size = streamSize
        events?.success(
            mapOf(
                "event" to "remote",
                "streaming" to (encoder != null),
                "width" to (size?.width ?: 0),
                "height" to (size?.height ?: 0),
                "fps" to (camera?.targetFps ?: DEFAULT_FPS),
                "bitrateKbps" to (size?.let { bitrateFor(it.width, it.height) } ?: 0),
                "port" to PORT,
            ),
        )
    }

    override fun onCommand(type: String, message: JSONObject) {
        main.post { handleCommand(type, message) }
    }

    private fun handleCommand(type: String, message: JSONObject) {
        fun refuse(reason: String?) = server?.sendError(reason ?: "O celular não conseguiu executar o comando")
        when (type) {
            "stream.start" -> {
                val width = message.optInt("width", 0)
                val height = message.optInt("height", 0)
                val fps = message.optInt("fps", 0)
                doStartStreaming(width, height, fps, remote = true) { outcome ->
                    outcome.fold(onSuccess = { notifyRemoteState() }, onFailure = { refuse(it.message) })
                }
            }
            "stream.stop" -> {
                if (encoder != null) stopStreaming()
                notifyRemoteState()
            }
            "fps.set" -> doSetFps(message.optInt("fps", 0)) { outcome ->
                outcome.fold(onSuccess = { notifyRemoteState() }, onFailure = { refuse(it.message) })
            }
            "audio.set" -> doSetMicrophone(message.optBoolean("enabled", false)) { outcome ->
                outcome.onFailure {
                    if (it is MicPermissionDenied) {
                        server?.sendError(it.message ?: "Sem permissão do microfone", "PERMISSION_DENIED_MIC")
                    } else {
                        refuse(it.message)
                    }
                }
            }
            "camera.switch" -> {
                val front = when (message.optString("facing")) {
                    "front" -> true
                    "back" -> false
                    else -> null
                }
                doSwitchCamera(front) { outcome ->
                    outcome.fold(
                        onSuccess = {
                            events?.success(
                                mapOf("event" to "camera") + previewMap(it),
                            )
                        },
                        onFailure = { refuse(it.message) },
                    )
                }
            }
        }
    }

    private fun stopStreaming() {
        statsTask?.let { main.removeCallbacks(it) }
        statsTask = null
        lastCounters = null
        streamSize = null
        camera?.detachEncoder()
        encoder?.stop()
        encoder = null
        startedByRemote = false
        server?.clearStream()
        publishCapabilities()
        refreshService()
        main.post { activity.window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON) }
    }

    fun stopAll() {
        stopStreaming()
        stopAudio()
        advertiser.stop()
        server?.stop()
        server = null
        camera?.stop()
        camera = null
    }

    private fun fatal(message: String, recoverable: Boolean = false) {
        main.post {
            stopAll()
            events?.success(mapOf("event" to "error", "message" to message, "recoverable" to recoverable))
        }
    }

    private fun startStats() {
        lastCounters = server?.counters()
        lastStatsAtMs = System.currentTimeMillis()
        val task = object : Runnable {
            override fun run() {
                val current = server?.counters() ?: return
                val previous = lastCounters
                val now = System.currentTimeMillis()
                val seconds = (now - lastStatsAtMs) / 1000.0
                if (previous != null && seconds > 0) {
                    events?.success(
                        mapOf(
                            "event" to "stats",
                            "fps" to (current.frames - previous.frames) / seconds,
                            "bitrateKbps" to ((current.bytes - previous.bytes) * 8.0 / 1000.0 / seconds),
                            "dropped" to current.dropped,
                            "clientConnected" to current.clientConnected,
                        ),
                    )
                }
                lastCounters = current
                lastStatsAtMs = now
                main.postDelayed(this, 1000)
            }
        }
        statsTask = task
        main.postDelayed(task, 1000)
    }

    override fun onClientConnected(peer: String, name: String?) {
        main.post {
            clientName = name
            updateNotification()
            events?.success(mapOf("event" to "client", "connected" to true, "peer" to peer, "name" to name))
        }
    }

    override fun onClientDisconnected() {
        main.post {
            clientName = null
            stopAudio()
            updateNotification()
            events?.success(mapOf("event" to "client", "connected" to false))
            if (startedByRemote && encoder != null) {
                stopStreaming()
                notifyRemoteState()
            }
        }
    }

    override fun onPairingRequest(code: String, computerName: String) {
        main.post {
            events?.success(mapOf("event" to "pairing", "code" to code, "computer" to computerName))
        }
    }

    override fun onPairingEnded(paired: Boolean, computerName: String, reason: String?) {
        main.post {
            events?.success(
                mapOf("event" to "pairingEnded", "paired" to paired, "computer" to computerName, "reason" to reason),
            )
        }
    }

    override fun onKeyframeNeeded() {
        encoder?.requestKeyframe()
    }

    override fun onConfig(data: ByteArray) {
        server?.onConfig(data)
    }

    override fun onFrame(data: ByteArray, ptsUs: Long, keyframe: Boolean) {
        server?.onVideo(data, ptsUs, keyframe)
    }

    override fun onError(error: Exception) {
        fatal("Erro do codificador: ${error.message}")
    }

    override fun onAudioConfig(data: ByteArray) {
        server?.setAudioConfig(data)
    }

    override fun onAudioFrame(data: ByteArray, ptsUs: Long) {
        server?.onAudio(data, ptsUs)
    }

    override fun onAudioError(error: Exception) {
        main.post {
            stopAudio()
            events?.success(
                mapOf("event" to "audioError", "message" to "O microfone parou: ${error.message}"),
            )
        }
    }

    override fun onListen(arguments: Any?, sink: EventChannel.EventSink?) {
        events = sink
    }

    override fun onCancel(arguments: Any?) {
        events = null
    }

    companion object {
        const val METHODS = "cdc/sender"
        const val EVENTS = "cdc/sender/events"
        const val PORT = 47821
        const val APP_VERSION = "0.1.0"
        private const val REQUEST_CAMERA = 4821
        private const val REQUEST_NOTIFICATIONS = 4823
        private const val REQUEST_MIC = 4824
        private const val PREFS = "conectdroidcam"
        private const val ASKED_NOTIFICATIONS = "pediu_notificacao_transmissao"
    }
}
