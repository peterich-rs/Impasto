package dev.impasto.plugins.mediasession

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.media.AudioAttributes
import android.media.AudioFocusRequest
import android.media.AudioManager
import android.net.Uri
import android.os.Build
import android.os.Handler
import android.os.Looper
import androidx.media3.common.C
import androidx.media3.common.MediaItem
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.media3.common.VideoSize
import androidx.media3.exoplayer.ExoPlayer
import dev.impasto.host.ImpastoNativeRequest
import dev.impasto.host.ImpastoRuntime
import org.json.JSONObject

object MediaSessionPlugin {
    fun register(runtime: ImpastoRuntime) = Unit
}

interface VideoOutput : AutoCloseable {
    fun resize(width: Int, height: Int, pixelAspectRatio: Float)
}

/** All player and focus callbacks run on the runtime main looper. */
class MediaPlayback(
    private val runtime: ImpastoRuntime,
    private val namespace: String,
    private val output: ((ExoPlayer, String) -> VideoOutput)? = null,
) {
    private val players = mutableMapOf<Long, Playback>()
    private val context = runtime.applicationContext
    private val audio = context.getSystemService(AudioManager::class.java)
    private var defaultPolicy = "exclusive"
    private val noisy =
        object : BroadcastReceiver() {
            override fun onReceive(context: Context, intent: Intent) {
                if (intent.action == AudioManager.ACTION_AUDIO_BECOMING_NOISY) {
                    players.values.filter { it.policy != "none" }.forEach { it.pause() }
                }
            }
        }

    init {
        val filter = IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY)
        if (Build.VERSION.SDK_INT >= 33)
            context.registerReceiver(noisy, filter, Context.RECEIVER_NOT_EXPORTED)
        else context.registerReceiver(noisy, filter)
        runtime.registerNativePlugin(
            namespace,
            detach = {
                context.unregisterReceiver(noisy)
                players.values.forEach { it.close() }
                players.clear()
                null
            },
        ) { request ->
            try {
                dispatch(request)
            } catch (error: Exception) {
                request.fail("platform", error.message ?: "Playback failed")
            }
        }
    }

    private fun dispatch(request: ImpastoNativeRequest) {
        val data = JSONObject(request.payload)
        val op = request.operation.substringAfterLast('/')
        if (request.operation.startsWith("@impasto/events/")) {
            val current = players[data.getString("topic").substringAfterLast("events-").toLong()]
            current?.watching = op == "start"
            request.resolve()
            current?.emit()
            return
        }
        if (op == "configure") {
            defaultPolicy =
                when {
                    data.optBoolean("duckOthers") -> "duck"
                    data.optBoolean("mixWithOthers") -> "mix"
                    else -> "exclusive"
                }
            request.resolve()
            return
        }
        val id = data.getLong("id")
        if (op == "close") {
            players.remove(id)?.close()
            request.resolve()
            return
        }
        if (op == "create") {
            check(id !in players)
            val policy =
                data.getJSONObject("options").let {
                    if (it.isNull("focusPolicy")) defaultPolicy else it.getString("focusPolicy")
                }
            val player = ExoPlayer.Builder(context).build()
            try {
                val video = output?.invoke(player, data.getString("texture"))
                if (video == null) {
                    player.trackSelectionParameters =
                        player.trackSelectionParameters
                            .buildUpon()
                            .setTrackTypeDisabled(C.TRACK_TYPE_VIDEO, true)
                            .build()
                }
                players[id] = Playback(id, player, policy, data.optBoolean("suspended"), video)
            } catch (error: Exception) {
                player.release()
                throw error
            }
            request.resolve()
            return
        }
        val session = players[id] ?: return Unit.also { request.fail("closed", "Player is closed") }
        session.handle(op, data, request)
    }

    private inner class Playback(
        val id: Long,
        val player: ExoPlayer,
        val policy: String,
        var suspended: Boolean,
        val video: VideoOutput?,
    ) : Player.Listener, AudioManager.OnAudioFocusChangeListener {
        private val main = Handler(Looper.getMainLooper())
        private var desired = false
        private var interrupted = false
        private var ducked = false
        private var ownsFocus = false
        private var volume = 1f
        private var focusRequest: AudioFocusRequest? = null
        private var pending: ImpastoNativeRequest? = null
        private var state = "idle"
        private var error: String? = null
        var watching = false
        private val progress =
            object : Runnable {
                override fun run() {
                    emit()
                    if (player.isPlaying) main.postDelayed(this, 250)
                }
            }

        init {
            player.addListener(this)
        }

        fun handle(op: String, data: JSONObject, request: ImpastoNativeRequest) {
            when (op) {
                "source" -> {
                    val source = data.getJSONObject("value").getString("uri")
                    val uri =
                        if (source.startsWith("asset:")) {
                            val parts = source.removePrefix("asset:").split('/')
                            require(parts.none { it.isEmpty() || it == ".." || it == "." }) {
                                "Invalid asset path"
                            }
                            Uri.Builder()
                                .scheme("asset")
                                .path("/images/" + parts.joinToString("/"))
                                .build()
                        } else Uri.parse(source)
                    if (uri.scheme !in setOf("asset", "file", "https")) {
                        request.fail("invalid-source", "Expected an asset, file, or HTTPS URI")
                        return
                    }
                    pending?.fail("cancelled", "Source replaced")
                    pending = request
                    state = "loading"
                    error = null
                    emit()
                    player.setMediaItem(MediaItem.fromUri(uri))
                    player.prepare()
                    return
                }
                "play" -> {
                    if (!suspended && !acquire()) {
                        request.fail("focus-denied", "Audio focus unavailable")
                        return
                    }
                    desired = true
                    if (player.playbackState == Player.STATE_ENDED) player.seekTo(0)
                    apply()
                }
                "pause" -> pause()
                "suspend" -> {
                    suspended = data.getBoolean("value")
                    if (suspended) abandon() else if (desired && !acquire()) interrupted = true
                    apply()
                }
                "volume" -> {
                    volume = data.getDouble("value").toFloat().also { require(it in 0f..1f) }
                    apply()
                }
                "rate" ->
                    player.setPlaybackSpeed(
                        data.getDouble("value").toFloat().also { require(it.isFinite() && it > 0) }
                    )
                "loop" ->
                    player.repeatMode =
                        if (data.getBoolean("value")) Player.REPEAT_MODE_ONE
                        else Player.REPEAT_MODE_OFF
                "seek" -> player.seekTo(data.getLong("value").also { require(it >= 0) })
                else -> error("Unknown media command")
            }
            request.resolve()
        }

        private fun apply() {
            player.volume = if (ducked) volume * 0.2f else volume
            player.playWhenReady = desired && !suspended && !interrupted
        }

        fun pause() {
            desired = false
            abandon()
            apply()
        }

        @Suppress("DEPRECATION")
        private fun acquire(): Boolean {
            if (policy == "none" || policy == "mix" || ownsFocus) return true
            val mode =
                if (policy == "duck") AudioManager.AUDIOFOCUS_GAIN_TRANSIENT_MAY_DUCK
                else AudioManager.AUDIOFOCUS_GAIN
            val result =
                if (Build.VERSION.SDK_INT >= 26) {
                    val request =
                        AudioFocusRequest.Builder(mode)
                            .setAudioAttributes(
                                AudioAttributes.Builder()
                                    .setUsage(AudioAttributes.USAGE_MEDIA)
                                    .build()
                            )
                            .setOnAudioFocusChangeListener(this, main)
                            .build()
                    focusRequest = request
                    audio.requestAudioFocus(request)
                } else audio.requestAudioFocus(this, AudioManager.STREAM_MUSIC, mode)
            ownsFocus = result == AudioManager.AUDIOFOCUS_REQUEST_GRANTED
            interrupted = !ownsFocus
            return ownsFocus
        }

        @Suppress("DEPRECATION")
        private fun abandon() {
            if (ownsFocus) {
                if (Build.VERSION.SDK_INT >= 26) focusRequest?.let(audio::abandonAudioFocusRequest)
                else audio.abandonAudioFocus(this)
            }
            ownsFocus = false
            interrupted = false
            ducked = false
        }

        override fun onAudioFocusChange(change: Int) {
            if (!ownsFocus) return
            when (change) {
                AudioManager.AUDIOFOCUS_GAIN -> {
                    interrupted = false
                    ducked = false
                }
                AudioManager.AUDIOFOCUS_LOSS_TRANSIENT_CAN_DUCK -> ducked = true
                AudioManager.AUDIOFOCUS_LOSS_TRANSIENT -> interrupted = true
                AudioManager.AUDIOFOCUS_LOSS -> {
                    desired = false
                    abandon()
                }
            }
            apply()
        }

        override fun onPlaybackStateChanged(value: Int) {
            state =
                when (value) {
                    Player.STATE_BUFFERING -> if (pending == null) "buffering" else "loading"
                    Player.STATE_READY ->
                        if (player.isPlaying) "playing"
                        else if (pending != null) "ready" else "paused"
                    Player.STATE_ENDED -> "ended"
                    else -> if (pending != null) "loading" else "idle"
                }
            if (value == Player.STATE_READY) {
                pending?.resolveJson(metadata())
                pending = null
            }
            if (value == Player.STATE_ENDED) {
                desired = false
                abandon()
            }
            emit()
        }

        override fun onIsPlayingChanged(playing: Boolean) {
            if (playing) state = "playing" else if (state == "playing") state = "paused"
            main.removeCallbacks(progress)
            if (playing) main.post(progress) else emit()
        }

        override fun onVideoSizeChanged(size: VideoSize) {
            if (size.width > 0 && size.height > 0)
                video?.resize(size.width, size.height, size.pixelWidthHeightRatio)
        }

        @androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)
        override fun onTracksChanged(tracks: androidx.media3.common.Tracks) {
            for (group in tracks.groups) {
                if (group.type != C.TRACK_TYPE_VIDEO) continue
                for (i in 0 until group.length) if (group.isTrackSelected(i)) {
                    val f = group.getTrackFormat(i)
                    if (f.width > 0 && f.height > 0) {
                        val swapped = f.rotationDegrees == 90 || f.rotationDegrees == 270
                        video?.resize(
                            if (swapped) f.height else f.width,
                            if (swapped) f.width else f.height,
                            if (swapped) 1f / f.pixelWidthHeightRatio else f.pixelWidthHeightRatio,
                        )
                    }
                }
            }
        }

        override fun onPlayerError(problem: PlaybackException) {
            pending?.fail("invalid-source", problem.message ?: "Media failed")
            pending = null
            state = "error"
            error = problem.message
            pause()
            emit()
        }

        private fun metadata() =
            JSONObject().apply {
                if (player.duration >= 0) put("durationMs", player.duration)
                if (player.videoSize.width > 0)
                    put("width", player.videoSize.width).put("height", player.videoSize.height)
            }

        fun emit() {
            if (!watching) return
            val event =
                metadata()
                    .put("state", state)
                    .put("positionMs", player.currentPosition.coerceAtLeast(0))
            error?.let { event.put("error", it) }
            runtime.emitPluginEvent("$namespace/events-$id", event.toString())
        }

        fun close() {
            pending?.fail("closed", "Player closed")
            main.removeCallbacks(progress)
            player.removeListener(this)
            abandon()
            video?.close()
            player.release()
        }
    }
}
