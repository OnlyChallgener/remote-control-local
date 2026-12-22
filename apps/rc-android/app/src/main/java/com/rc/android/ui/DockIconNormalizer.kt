package com.rc.android.ui

import android.graphics.Bitmap
import android.graphics.BlurMaskFilter
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Rect
import android.graphics.RectF
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import kotlin.math.max

/**
 * Pure Apple macOS-style optical icon normalization for the Dock.
 *
 * Principles matching macOS Dock:
 * - NEVER wraps free-form icons (Folder, VS Code, Chrome, OneNote, etc.) in artificial square boxes.
 * - NEVER crops away any opaque pixels (preserving stepped shapes like OneNote 100% intact).
 * - Trims only empty transparent margins, equalizes visual weight using Apple HIG optical overshoot
 *   (dense squircles ~86% matching Launchpad; circles/folders ~92-94%; open silhouettes ~95%),
 *   and bakes a subtle shape-hugging contact drop shadow once on decode (zero runtime GPU cost).
 */
data class DockIconAsset(
    val bitmap: ImageBitmap,
)

object DockIconNormalizer {
    private const val OUT_SIZE = 128
    private const val ALPHA_THRESHOLD = 16

    fun normalize(src: Bitmap): DockIconAsset {
        val w = src.width
        val h = src.height
        if (w <= 0 || h <= 0) {
            return DockIconAsset(src.asImageBitmap())
        }

        // Bound scratch to 64 KiB, including very wide images.
        val tileWidth = minOf(w, 16 * 1024)
        val tileHeight = minOf(h, 16 * 1024 / tileWidth)
        val pixels = IntArray(tileWidth * tileHeight)

        var minX = w
        var minY = h
        var maxX = -1
        var maxY = -1
        var opaqueCount = 0

        for (top in 0 until h step tileHeight) {
            val rows = minOf(tileHeight, h - top)
            for (left in 0 until w step tileWidth) {
                val cols = minOf(tileWidth, w - left)
                src.getPixels(pixels, 0, cols, left, top, cols, rows)
                for (y in 0 until rows) {
                    val row = y * cols
                    for (x in 0 until cols) {
                        if (pixels[row + x] ushr 24 >= ALPHA_THRESHOLD) {
                            minX = minOf(minX, left + x)
                            maxX = maxOf(maxX, left + x)
                            minY = minOf(minY, top + y)
                            maxY = maxOf(maxY, top + y)
                            opaqueCount++
                        }
                    }
                }
            }
        }

        if (maxX < minX || maxY < minY || opaqueCount == 0) {
            return DockIconAsset(src.asImageBitmap())
        }

        val cw = maxX - minX + 1
        val ch = maxY - minY + 1
        val boxArea = (cw * ch).coerceAtLeast(1)
        val fillRatio = opaqueCount.toFloat() / boxArea.toFloat()

        // Apple macOS HIG optical weight equalization on a transparent canvas:
        // - Dense squircles (WeChat, Antigravity, Antigravity-tools): ~85% (matches Launchpad tile)
        // - Circles / stepped icons (Chrome, OneNote, Folder): ~90-93%
        // - Thin / open silhouettes (VS Code ribbon, Remote-control): ~94-95%
        // Leave ~5% breathing room for the soft shape-hugging contact shadow so it never clips.
        val targetFrac = (0.96f - 0.13f * fillRatio).coerceIn(0.84f, 0.94f)
        val maxDim = max(cw, ch).toFloat()
        val scale = (OUT_SIZE * targetFrac) / maxDim
        val dstW = cw * scale
        val dstH = ch * scale
        val left = (OUT_SIZE - dstW) * 0.5f
        val top = (OUT_SIZE - dstH) * 0.5f - 1.0f // Slight upward optical bias so shadow sits cleanly below

        val srcRect = Rect(minX, minY, maxX + 1, maxY + 1)
        val dstRect = RectF(left, top, left + dstW, top + dstH)

        // First render the clean trimmed & scaled icon onto a transparent layer
        val glyphBmp = Bitmap.createBitmap(OUT_SIZE, OUT_SIZE, Bitmap.Config.ARGB_8888)
        val glyphCanvas = Canvas(glyphBmp)
        val iconPaint = Paint(Paint.ANTI_ALIAS_FLAG or Paint.FILTER_BITMAP_FLAG or Paint.DITHER_FLAG)
        glyphCanvas.drawBitmap(src, srcRect, dstRect, iconPaint)

        // Bake a subtle macOS contact drop shadow matching the icon's EXACT silhouette (never a square!)
        val out = Bitmap.createBitmap(OUT_SIZE, OUT_SIZE, Bitmap.Config.ARGB_8888)
        val outCanvas = Canvas(out)
        val alphaMask = runCatching { glyphBmp.extractAlpha() }.getOrNull()
        if (alphaMask != null) {
            val shadowPaint = Paint(Paint.ANTI_ALIAS_FLAG or Paint.FILTER_BITMAP_FLAG).apply {
                color = Color.argb(62, 10, 14, 24)
                maskFilter = BlurMaskFilter(4.5f, BlurMaskFilter.Blur.NORMAL)
            }
            outCanvas.drawBitmap(alphaMask, 0f, 3.0f, shadowPaint)
            alphaMask.recycle()
        }
        outCanvas.drawBitmap(glyphBmp, 0f, 0f, iconPaint)
        glyphBmp.recycle()

        return DockIconAsset(bitmap = out.asImageBitmap())
    }
}
