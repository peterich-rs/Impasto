package dev.impasto.plugins.video

import androidx.media3.exoplayer.ExoPlayer
import dev.impasto.host.ExternalTexture
import dev.impasto.host.ImpastoRuntime
import dev.impasto.plugins.mediasession.MediaPlayback
import dev.impasto.plugins.mediasession.VideoOutput
import kotlin.math.sqrt

object VideoPlugin {
    fun register(runtime: ImpastoRuntime) {
        MediaPlayback(runtime, "@impasto/video") { player, name -> Frames(runtime, player, name) }
    }
}

private class Frames(
    private val runtime: ImpastoRuntime,
    private val player: ExoPlayer,
    private val name: String,
) : VideoOutput {
    private var texture: ExternalTexture? = null
    private var size = 0 to 0

    override fun resize(width: Int, height: Int, pixelAspectRatio: Float) {
        val view = runtime.activeView ?: return
        val budget = if (view.supportsHardwareTextures) 4096.0 * 4096 else 2_073_600.0
        val scale =
            minOf(1.0, 4096.0 / maxOf(width, height), sqrt(budget / (width.toDouble() * height)))
        val next =
            maxOf(2, (width * scale).toInt() and -2) to maxOf(2, (height * scale).toInt() and -2)
        if (next != size) {
            close()
            texture =
                view.openExternalTexture(
                    name,
                    next.first,
                    next.second,
                    ExternalTexture.Format.CAMERA_YUV,
                )
            player.setVideoSurface(texture?.surface)
            size = next
        }
        texture?.setTransform(0, false, false, pixelAspectRatio)
    }

    override fun close() {
        player.clearVideoSurface()
        texture?.close()
        texture = null
        size = 0 to 0
    }
}
