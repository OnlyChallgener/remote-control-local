package com.rc.android.ui

import kotlin.math.ceil
import kotlin.math.floor
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt

/** A rectangle in dp, relative to the hub content area. */
data class DpBox(val x: Float, val y: Float, val w: Float, val h: Float)

/**
 * Where the hub puts the desktop preview ("TV") and the window cards.
 * Strictly aligned with `docs/redesign/android.html` `hubGeo()`.
 */
data class HubLayoutResult(
    val sideBySide: Boolean,
    val tv: DpBox,
    val list: DpBox,
    val columns: Int,
)

/**
 * Scheme 2 Universal Liquid Glass Stage (`stageFit()` in `android.html`):
 * - When the remote display aspect ratio matches the TV frame within 4%, fill 100% edge-to-edge.
 * - Otherwise keep the outer TV frame rock-steady as a frosted Liquid Glass tray and float the
 *   live video inset by 5.5% of the short side (`6..14 dp`) with optical concentric inner corners.
 */
data class HubStageFitResult(
    val tray: Boolean,
    val x: Float,
    val y: Float,
    val w: Float,
    val h: Float,
    val radius: Float,
    val pad: Float,
)

object HubStageFit {
    fun compute(
        fw: Float,
        fh: Float,
        pw: Float,
        ph: Float,
        outerR: Float = 14f,
    ): HubStageFitResult {
        val safeFw = fw.coerceAtLeast(1f)
        val safeFh = fh.coerceAtLeast(1f)
        val safePw = pw.takeIf { it.isFinite() && it > 0.5f } ?: safeFw
        val safePh = ph.takeIf { it.isFinite() && it > 0.5f } ?: safeFh
        val boxR = safeFw / safeFh
        val picR = safePw / safePh
        val mismatch = max(boxR / picR, picR / boxR) - 1f
        if (mismatch <= 0.04f) {
            return HubStageFitResult(
                tray = false,
                x = 0f,
                y = 0f,
                w = safeFw,
                h = safeFh,
                radius = outerR,
                pad = 0f,
            )
        }
        val pad = (min(safeFw, safeFh) * 0.055f).roundToInt().coerceIn(6, 14).toFloat()
        val aw = (safeFw - pad * 2f).coerceAtLeast(1f)
        val ah = (safeFh - pad * 2f).coerceAtLeast(1f)
        val w: Float
        val h: Float
        if (aw / ah > picR) {
            h = ah
            w = h * picR
        } else {
            w = aw
            h = w / picR
        }
        val innerR = min(outerR - pad * 0.38f, min(w, h) * 0.12f)
            .roundToInt()
            .coerceIn(5, 10)
            .toFloat()
        return HubStageFitResult(
            tray = true,
            x = (safeFw - w) * 0.5f,
            y = (safeFh - h) * 0.5f,
            w = w,
            h = h,
            radius = innerR,
            pad = pad,
        )
    }
}

object HubLayout {
    const val GAP = 12f
    const val CARD_GAP = 12f
    const val CARD_MIN_W = 150f
    const val CARD_MAX_W = 240f
    const val SIDE_LIST_MIN_W = 314f
    const val TV_MAX_FRACTION = 0.66f
    /** Side by side wins when its picture is at least this share of the stacked one's. */
    const val SIDE_BIAS = 0.9f
    /** Room the floating dock needs below the TV (side-by-side) or cards (stacked). */
    const val DOCK_ROOM = 72f

    /** Height of a window card: a full-bleed 16:10.8 thumbnail. */
    fun cardHeight(cardW: Float): Float = cardW * 10.8f / 16f

    /** Cards stay between CARD_MIN_W and CARD_MAX_W wide; up to 4 columns, 5 on very wide screens. */
    fun columnsFor(listW: Float): Int {
        val byMin = floor((listW + CARD_GAP) / (CARD_MIN_W + CARD_GAP)).toInt().coerceIn(1, 4)
        val byMax = ceil((listW + CARD_GAP) / (CARD_MAX_W + CARD_GAP)).toInt()
        return max(byMin, byMax).coerceIn(1, 5)
    }

    private fun cardW(listW: Float, cols: Int) = (listW - (cols - 1) * CARD_GAP) / cols

    /**
     * Picks side-by-side or stacked by which one shows the PC picture larger.
     * Matches `android.html` `hubGeo()` identically:
     * - Side-by-side reserves `dockRoom` below the TV so the centered Dock under the TV never
     *   covers the Windows taskbar, while the right window card grid spans full height.
     */
    fun compute(
        w: Float,
        h: Float,
        pcRatio: Float,
        dockRoom: Float = DOCK_ROOM,
        forceSide: Boolean? = null,
    ): HubLayoutResult {
        val ratio = pcRatio.takeIf { it.isFinite() && it > 0.1f } ?: (16f / 9f)
        val aw = max(w, 1f)
        val ah = max(h, 1f)
        val sideAvailH = (ah - dockRoom).coerceAtLeast(1f)

        // Side by side: the right card column always fits at least two balanced cards.
        val listMin = maxOf(
            SIDE_LIST_MIN_W,
            2f * CARD_MIN_W + CARD_GAP,
            min(370f, (aw * 0.34f).roundToInt().toFloat()),
        )
        val sideW = min(sideAvailH * ratio, aw - GAP - listMin).coerceAtLeast(0f)
        val sideArea = sideW * (sideW / ratio)

        // Stacked: TV full width (or centered if narrower), at most TV_MAX_FRACTION of the height,
        // and one whole row of cards plus the dock must stay visible below it.
        val topCols = columnsFor(aw).coerceAtLeast(2)
        val minRow = cardHeight(cardW(aw, topCols)) + dockRoom
        val topH = minOf(aw / ratio, ah * TV_MAX_FRACTION, ah - GAP - minRow).coerceAtLeast(0f)
        val topArea = (topH * ratio).coerceAtMost(aw) * topH

        val side = forceSide ?: (sideArea >= SIDE_BIAS * topArea && sideW > 0f)
        return if (side) {
            val tvW = sideW.coerceAtLeast(aw * 0.35f).coerceAtMost((aw - GAP - listMin).coerceAtLeast(aw * 0.35f))
            val tvH = min(sideAvailH, tvW / ratio)
            val tvY = ((sideAvailH - tvH) * 0.5f).coerceAtLeast(0f)
            val list = DpBox(tvW + GAP, 0f, (aw - tvW - GAP).coerceAtLeast(1f), ah)
            HubLayoutResult(true, DpBox(0f, tvY, tvW, tvH), list, columnsFor(list.w))
        } else {
            val tvH = max(topH, 60f)
            val tvW = min(aw, tvH * ratio)
            val tvX = ((aw - tvW) * 0.5f).coerceAtLeast(0f)
            val list = DpBox(0f, tvH + GAP, aw, (ah - tvH - GAP).coerceAtLeast(1f))
            HubLayoutResult(false, DpBox(tvX, 0f, tvW, tvH), list, topCols)
        }
    }
}
