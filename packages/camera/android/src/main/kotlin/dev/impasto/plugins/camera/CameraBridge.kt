package dev.impasto.plugins.camera

import android.Manifest
import android.annotation.SuppressLint
import android.content.pm.PackageManager
import android.graphics.ImageFormat
import android.graphics.Rect
import android.hardware.camera2.*
import android.hardware.camera2.params.MeteringRectangle
import android.hardware.display.DisplayManager
import android.media.ImageReader
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.os.Looper
import android.util.Size
import android.view.Surface
import dev.impasto.host.ExternalTexture
import dev.impasto.host.ImpastoNativeRequest
import dev.impasto.host.ImpastoRuntime
import java.io.FileOutputStream
import org.json.JSONObject

object CameraBridge {
    @JvmStatic private external fun scan(width: Int, height: Int, luma: ByteArray): String?

    @JvmStatic
    private external fun metrics(
        id: Long,
        width: Int,
        height: Int,
        min: Float,
        max: Float,
        current: Float,
    )

    fun install(runtime: ImpastoRuntime) {
        val cameras = mutableMapOf<Long, Camera>()
        runtime.registerNativePlugin(
            "@impasto/camera",
            detach = {
                cameras.values.forEach { it.close() }
                cameras.clear()
                null
            },
        ) { request ->
            try {
                val payload = JSONObject(request.payload)
                if (request.operation.startsWith("@impasto/events/")) {
                    val id = payload.getString("topic").substringAfterLast("qr-").toLong()
                    val camera = cameras[id] ?: error("Camera closed")
                    camera.setAnalysis(request.operation.endsWith("/start"), request)
                } else {
                    val id = payload.getLong("id")
                    when (val op = request.operation.substringAfterLast('/')) {
                        "open" -> {
                            require(id !in cameras)
                            val camera =
                                Camera(
                                    runtime,
                                    id,
                                    payload.getString("texture"),
                                    payload.getJSONObject("options"),
                                )
                            cameras[id] = camera
                            camera.start(request)
                        }
                        "close" -> {
                            cameras.remove(id)?.close()
                            request.resolve()
                        }
                        else ->
                            (cameras[id] ?: error("Camera closed")).command(op, payload, request)
                    }
                }
            } catch (error: Exception) {
                request.fail("platform", error.message ?: "Camera failed")
            }
        }
    }

    private class Camera(
        val runtime: ImpastoRuntime,
        val id: Long,
        val name: String,
        options: JSONObject,
    ) : DisplayManager.DisplayListener {
        val main = Handler(Looper.getMainLooper())
        val work = HandlerThread("Impasto camera analysis").apply { start() }
        val analysisHandler = Handler(work.looper)
        val manager = runtime.applicationContext.getSystemService(CameraManager::class.java)
        val displays = runtime.applicationContext.getSystemService(DisplayManager::class.java)
        val preset = options.optString("resolution", "high")
        var front = options.getString("facing") == "front"
        var device: CameraDevice? = null
        var session: CameraCaptureSession? = null
        var characteristics: CameraCharacteristics? = null
        var preview: ExternalTexture? = null
        var previewSize = Size(0, 0)
        var jpeg: ImageReader? = null
        var analyzer: ImageReader? = null
        var watching = false
        var suspended = false
        var closed = false
        var generation = 0L
        var configGeneration = 0L
        var pendingOpen: ImpastoNativeRequest? = null
        var pendingConfig: ImpastoNativeRequest? = null
        var pendingPhoto: ImpastoNativeRequest? = null
        var photoPath = ""
        var flash = "off"
        var zoom = 1f
        var region: MeteringRectangle? = null
        var minimum = 1f
        var maximum = 1f
        var rotation = 0

        init {
            displays.registerDisplayListener(this, main)
        }

        private fun finishOpen(error: String? = null) {
            pendingOpen?.let { if (error == null) it.resolve() else it.fail("open", error) }
            pendingOpen = null
        }

        private fun finishConfig(error: String? = null) {
            pendingConfig?.let { if (error == null) it.resolve() else it.fail("configure", error) }
            pendingConfig = null
        }

        @SuppressLint("MissingPermission")
        fun start(request: ImpastoNativeRequest?) {
            reset()
            pendingOpen = request
            val gen = generation
            try {
                check(
                    runtime.applicationContext.checkSelfPermission(Manifest.permission.CAMERA) ==
                        PackageManager.PERMISSION_GRANTED
                ) {
                    "Camera permission required"
                }
                val view = request?.view ?: runtime.activeView ?: error("No active camera surface")
                val facing =
                    if (front) CameraCharacteristics.LENS_FACING_FRONT
                    else CameraCharacteristics.LENS_FACING_BACK
                val cameraId =
                    manager.cameraIdList.firstOrNull {
                        manager.getCameraCharacteristics(it)[CameraCharacteristics.LENS_FACING] ==
                            facing
                    } ?: error("Lens unavailable")
                val chars = manager.getCameraCharacteristics(cameraId)
                characteristics = chars
                val formats =
                    requireNotNull(chars[CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP])
                val cap =
                    when (preset) {
                        "low" -> 640L * 480
                        "medium" -> 1280L * 720
                        "max" -> 4096L * 4096
                        else -> 1920L * 1080
                    }
                val budget = if (view.supportsHardwareTextures) cap else minOf(cap, 2_073_600)
                val sizes = formats.getOutputSizes(ImageFormat.YUV_420_888)
                previewSize =
                    sizes
                        .filter { it.width <= 4096 && it.height <= 4096 && it.area <= budget }
                        .maxByOrNull { it.area } ?: error("No compatible preview")
                preview =
                    view.openExternalTexture(
                        name,
                        previewSize.width,
                        previewSize.height,
                        ExternalTexture.Format.CAMERA_YUV,
                    )
                val imageSize =
                    requireNotNull(formats.getOutputSizes(ImageFormat.JPEG).maxByOrNull { it.area })
                jpeg =
                    ImageReader.newInstance(imageSize.width, imageSize.height, ImageFormat.JPEG, 2)
                        .also { reader ->
                            reader.setOnImageAvailableListener(
                                { source ->
                                    val image =
                                        runCatching { source.acquireNextImage() }.getOrNull()
                                    if (image != null) {
                                        val photo = pendingPhoto
                                        if (gen != generation || photo == null) {
                                            image.close()
                                        } else {
                                            pendingPhoto = null
                                            val path = photoPath
                                            analysisHandler.post {
                                                try {
                                                    image.use {
                                                        FileOutputStream(path).channel.use { out ->
                                                            val bytes = it.planes[0].buffer
                                                            while (bytes.hasRemaining()) out.write(
                                                                bytes
                                                            )
                                                        }
                                                    }
                                                    main.post {
                                                        photo.resolveJson(
                                                            JSONObject()
                                                                .put("width", imageSize.width)
                                                                .put("height", imageSize.height)
                                                        )
                                                    }
                                                } catch (e: Exception) {
                                                    main.post {
                                                        photo.fail(
                                                            "capture",
                                                            e.message ?: "JPEG write failed",
                                                        )
                                                    }
                                                }
                                            }
                                        }
                                    }
                                },
                                main,
                            )
                        }
                minimum =
                    if (Build.VERSION.SDK_INT >= 30)
                        chars[CameraCharacteristics.CONTROL_ZOOM_RATIO_RANGE]?.lower ?: 1f
                    else 1f
                maximum =
                    if (Build.VERSION.SDK_INT >= 30)
                        chars[CameraCharacteristics.CONTROL_ZOOM_RATIO_RANGE]?.upper ?: 1f
                    else chars[CameraCharacteristics.SCALER_AVAILABLE_MAX_DIGITAL_ZOOM] ?: 1f
                zoom = 1f.coerceIn(minimum, maximum)
                updateRotation()
                manager.openCamera(
                    cameraId,
                    object : CameraDevice.StateCallback() {
                        override fun onOpened(newDevice: CameraDevice) {
                            if (gen != generation) {
                                newDevice.close()
                                return
                            }
                            device = newDevice
                            configure()
                        }

                        override fun onDisconnected(camera: CameraDevice) {
                            camera.close()
                            if (gen == generation) {
                                finishOpen("Camera disconnected")
                                reset()
                            }
                        }

                        override fun onError(camera: CameraDevice, error: Int) {
                            camera.close()
                            if (gen == generation) {
                                finishOpen("Camera error $error")
                                reset()
                            }
                        }
                    },
                    main,
                )
            } catch (e: Exception) {
                finishOpen(e.message ?: "Camera open failed")
                reset()
            }
        }

        fun setAnalysis(value: Boolean, request: ImpastoNativeRequest) {
            if (value == watching || suspended) {
                watching = value
                request.resolve()
                return
            }
            finishConfig("Analysis superseded")
            watching = value
            pendingConfig = request
            configure()
        }

        @Suppress("DEPRECATION")
        private fun configure() {
            val camera = device ?: return
            val gen = ++configGeneration
            session?.close()
            session = null
            analyzer?.close()
            analyzer = null
            try {
                if (watching) {
                    val size =
                        characteristics
                            ?.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP)
                            ?.getOutputSizes(ImageFormat.YUV_420_888)
                            ?.filter { it.area <= 640L * 480 }
                            ?.maxByOrNull { it.area } ?: error("No analysis size")
                    var last = 0L
                    analyzer =
                        ImageReader.newInstance(size.width, size.height, ImageFormat.YUV_420_888, 2)
                            .also { reader ->
                                reader.setOnImageAvailableListener(
                                    { source ->
                                        runCatching { source.acquireLatestImage() }
                                            .getOrNull()
                                            ?.use { image ->
                                                val now = android.os.SystemClock.elapsedRealtime()
                                                if (now - last < 150) return@use
                                                last = now
                                                val p = image.planes[0]
                                                val bytes = ByteArray(image.width * image.height)
                                                val b = p.buffer.duplicate()
                                                val start = b.position()
                                                for (row in 0 until image.height) {
                                                    b.position(start + row * p.rowStride)
                                                    if (p.pixelStride == 1)
                                                        b.get(bytes, row * image.width, image.width)
                                                    else
                                                        for (col in 0 until image.width) bytes[
                                                            row * image.width + col] =
                                                            b.get(
                                                                start +
                                                                    row * p.rowStride +
                                                                    col * p.pixelStride
                                                            )
                                                }
                                                scan(image.width, image.height, bytes)?.let { code
                                                    ->
                                                    main.post {
                                                        if (gen == configGeneration && watching)
                                                            runtime.emitPluginEvent(
                                                                "@impasto/camera/qr-$id",
                                                                JSONObject()
                                                                    .put("text", code)
                                                                    .toString(),
                                                            )
                                                    }
                                                }
                                            }
                                    },
                                    analysisHandler,
                                )
                            }
                }
                val surfaces = listOfNotNull(preview?.surface, jpeg?.surface, analyzer?.surface)
                camera.createCaptureSession(
                    surfaces,
                    object : CameraCaptureSession.StateCallback() {
                        override fun onConfigured(newSession: CameraCaptureSession) {
                            if (gen != configGeneration) {
                                newSession.close()
                                return
                            }
                            session = newSession
                            try {
                                repeatPreview()
                                finishOpen()
                                finishConfig()
                            } catch (e: Exception) {
                                failed(e.message ?: "Preview failed")
                            }
                        }

                        override fun onConfigureFailed(newSession: CameraCaptureSession) {
                            newSession.close()
                            if (gen == configGeneration)
                                failed("Camera stream combination unavailable")
                        }
                    },
                    main,
                )
            } catch (e: Exception) {
                failed(e.message ?: "Camera configure failed")
            }
        }

        private fun failed(reason: String) {
            finishOpen(reason)
            finishConfig(reason)
            reset()
        }

        private fun repeatPreview(focus: Boolean = false) {
            val camera = device ?: return
            val active = session ?: return
            val request = camera.createCaptureRequest(CameraDevice.TEMPLATE_PREVIEW)
            preview?.let { request.addTarget(it.surface) }
            analyzer?.let { request.addTarget(it.surface) }
            controls(request)
            if (focus) {
                request.set(
                    CaptureRequest.CONTROL_AF_TRIGGER,
                    CaptureRequest.CONTROL_AF_TRIGGER_START,
                )
                active.capture(request.build(), null, main)
                request.set(
                    CaptureRequest.CONTROL_AF_TRIGGER,
                    CaptureRequest.CONTROL_AF_TRIGGER_IDLE,
                )
            }
            active.setRepeatingRequest(request.build(), null, main)
        }

        private fun crop(): Rect {
            val a =
                requireNotNull(
                    characteristics?.get(CameraCharacteristics.SENSOR_INFO_ACTIVE_ARRAY_SIZE)
                )
            val w = (a.width() / maxOf(1f, zoom)).toInt().coerceAtLeast(1)
            val h = (a.height() / maxOf(1f, zoom)).toInt().coerceAtLeast(1)
            val x = a.centerX() - w / 2
            val y = a.centerY() - h / 2
            return Rect(x, y, x + w, y + h)
        }

        private fun previewMeteringArea(): Rect {
            val chars = requireNotNull(characteristics)
            // CONTROL_ZOOM_RATIO defines the active array in post-zoom coordinates.
            val base = if (Build.VERSION.SDK_INT >= 30 && chars[CameraCharacteristics.CONTROL_ZOOM_RATIO_RANGE] != null)
                requireNotNull(chars[CameraCharacteristics.SENSOR_INFO_ACTIVE_ARRAY_SIZE])
            else crop()
            val aspect = previewSize.width.toDouble() / previewSize.height
            val width = minOf(base.width(), (base.height() * aspect).toInt()).coerceAtLeast(1)
            val height = minOf(base.height(), (base.width() / aspect).toInt()).coerceAtLeast(1)
            val x = base.left + (base.width() - width) / 2
            val y = base.top + (base.height() - height) / 2
            return Rect(x, y, x + width, y + height)
        }

        private fun controls(request: CaptureRequest.Builder) {
            val chars = characteristics ?: return
            if (Build.VERSION.SDK_INT >= 31 &&
                chars[CameraCharacteristics.SCALER_AVAILABLE_ROTATE_AND_CROP_MODES]?.contains(CaptureRequest.SCALER_ROTATE_AND_CROP_NONE) == true) {
                request.set(CaptureRequest.SCALER_ROTATE_AND_CROP, CaptureRequest.SCALER_ROTATE_AND_CROP_NONE)
            }
            if (
                Build.VERSION.SDK_INT >= 30 &&
                    chars[CameraCharacteristics.CONTROL_ZOOM_RATIO_RANGE] != null
            )
                request.set(CaptureRequest.CONTROL_ZOOM_RATIO, zoom)
            else request.set(CaptureRequest.SCALER_CROP_REGION, crop())
            if (chars[CameraCharacteristics.FLASH_INFO_AVAILABLE] == true)
                request.set(
                    CaptureRequest.FLASH_MODE,
                    if (flash == "torch") CaptureRequest.FLASH_MODE_TORCH
                    else CaptureRequest.FLASH_MODE_OFF,
                )
            val r = region ?: return
            if ((chars[CameraCharacteristics.CONTROL_MAX_REGIONS_AF] ?: 0) > 0) {
                request.set(CaptureRequest.CONTROL_AF_MODE, CaptureRequest.CONTROL_AF_MODE_AUTO)
                request.set(CaptureRequest.CONTROL_AF_REGIONS, arrayOf(r))
            }
            if ((chars[CameraCharacteristics.CONTROL_MAX_REGIONS_AE] ?: 0) > 0)
                request.set(CaptureRequest.CONTROL_AE_REGIONS, arrayOf(r))
        }

        fun command(op: String, data: JSONObject, request: ImpastoNativeRequest) {
            when (op) {
                "facing" -> {
                    front = data.getString("value") == "front"
                    region = null
                    start(request)
                    return
                }
                "suspend" -> {
                    val value = data.getBoolean("value")
                    if (suspended != value) {
                        suspended = value
                        if (value) reset()
                        else {
                            start(request)
                            return
                        }
                    }
                }
                "zoom" -> {
                    zoom = data.getDouble("value").toFloat().coerceIn(minimum, maximum)
                    region = null
                    repeatPreview()
                    updateRotation()
                    request.resolveJson(zoom)
                    return
                }
                "flash" -> {
                    val mode = data.getString("value")
                    require(
                        mode == "off" ||
                            characteristics?.get(CameraCharacteristics.FLASH_INFO_AVAILABLE) == true
                    ) {
                        "Flash unavailable"
                    }
                    flash = mode
                    repeatPreview()
                }
                "focus" -> {
                    var u = data.getDouble("u")
                    var v = data.getDouble("v")
                    if (front) u = 1 - u
                    val point =
                        when (rotation) {
                            90 -> v to 1 - u
                            180 -> 1 - u to 1 - v
                            270 -> 1 - v to u
                            else -> u to v
                        }
                    val chars = requireNotNull(characteristics)
                    if ((chars[CameraCharacteristics.CONTROL_MAX_REGIONS_AF] ?: 0) == 0 &&
                        (chars[CameraCharacteristics.CONTROL_MAX_REGIONS_AE] ?: 0) == 0) {
                        request.fail("unsupported", "Camera does not support focus or metering regions")
                        return
                    }
                    val rect = previewMeteringArea()
                    val a =
                        (rect.left + point.first * rect.width())
                            .toInt()
                            .coerceIn(rect.left, rect.right - 1)
                    val b =
                        (rect.top + point.second * rect.height())
                            .toInt()
                            .coerceIn(rect.top, rect.bottom - 1)
                    val radius = maxOf(1, minOf(rect.width(), rect.height()) / 20)
                    region =
                        MeteringRectangle(
                            Rect(
                                maxOf(rect.left, a - radius),
                                maxOf(rect.top, b - radius),
                                minOf(rect.right, a + radius + 1),
                                minOf(rect.bottom, b + radius + 1),
                            ),
                            MeteringRectangle.METERING_WEIGHT_MAX,
                        )
                    repeatPreview(true)
                }
                "photo" -> {
                    val camera = requireNotNull(device)
                    val active = requireNotNull(session)
                    check(pendingPhoto == null) { "Capture in progress" }
                    val shot = camera.createCaptureRequest(CameraDevice.TEMPLATE_STILL_CAPTURE)
                    shot.addTarget(requireNotNull(jpeg).surface)
                    controls(shot)
                    shot.set(CaptureRequest.JPEG_ORIENTATION, rotation)
                    val mode = if (data.isNull("flash")) flash else data.getString("flash")
                    if (characteristics?.get(CameraCharacteristics.FLASH_INFO_AVAILABLE) == true)
                        shot.set(
                            CaptureRequest.CONTROL_AE_MODE,
                            when (mode) {
                                "auto" -> CaptureRequest.CONTROL_AE_MODE_ON_AUTO_FLASH
                                "on" -> CaptureRequest.CONTROL_AE_MODE_ON_ALWAYS_FLASH
                                else -> CaptureRequest.CONTROL_AE_MODE_ON
                            },
                        )
                    photoPath = data.getString("path")
                    pendingPhoto = request
                    try {
                        active.capture(
                            shot.build(),
                            object : CameraCaptureSession.CaptureCallback() {
                                override fun onCaptureFailed(
                                    s: CameraCaptureSession,
                                    r: CaptureRequest,
                                    f: CaptureFailure,
                                ) {
                                    if (pendingPhoto === request) {
                                        pendingPhoto = null
                                        request.fail("capture", "Photo failed")
                                    }
                                }
                            },
                            main,
                        )
                    } catch (e: Exception) {
                        pendingPhoto = null
                        throw e
                    }
                    return
                }
                else -> error("Unknown camera command")
            }
            request.resolve()
        }

        private fun updateRotation() {
            val sensor = characteristics?.get(CameraCharacteristics.SENSOR_ORIENTATION) ?: return
            val display =
                when (runtime.activeView?.display?.rotation) {
                    Surface.ROTATION_90 -> 90
                    Surface.ROTATION_180 -> 180
                    Surface.ROTATION_270 -> 270
                    else -> 0
                }
            rotation = (sensor + (if (front) display else -display) + 360) % 360
            preview?.setTransform(rotation, front, false, 1f)
            val swap = rotation % 180 != 0
            metrics(
                id,
                if (swap) previewSize.height else previewSize.width,
                if (swap) previewSize.width else previewSize.height,
                minimum,
                maximum,
                zoom,
            )
        }

        override fun onDisplayChanged(displayId: Int) {
            if (runtime.activeView?.display?.displayId == displayId) updateRotation()
        }

        override fun onDisplayAdded(displayId: Int) = Unit

        override fun onDisplayRemoved(displayId: Int) = Unit

        private fun reset() {
            generation++
            configGeneration++
            finishOpen("Camera stopped")
            finishConfig("Camera stopped")
            pendingPhoto?.fail("cancelled", "Camera stopped")
            pendingPhoto = null
            session?.close()
            session = null
            device?.close()
            device = null
            analyzer?.close()
            analyzer = null
            jpeg?.close()
            jpeg = null
            preview?.close()
            preview = null
        }

        fun close() {
            if (!closed) {
                closed = true
                reset()
                displays.unregisterDisplayListener(this)
                work.quitSafely()
            }
        }

        private val Size.area: Long
            get() = width.toLong() * height
    }
}
