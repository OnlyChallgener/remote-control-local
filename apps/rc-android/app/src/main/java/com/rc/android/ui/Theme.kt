package com.rc.android.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.sp

@Immutable
data class RcColorPalette(
    val isDark: Boolean,
    val bg: Color,
    val bgGrouped: Color,
    val bgGroupedMuted: Color,
    val bgCard: Color,
    val bgField: Color,
    val separator: Color,
    val label: Color,
    val label2: Color,
    val label3: Color,
    val accent: Color,
    val onPrimary: Color,
    val primaryTop: Color,
    val primaryBottom: Color,
    val accentTint: Color,
    val green: Color,
    val greenText: Color,
    val warn: Color,
    val warnText: Color,
    val red: Color,
    val redText: Color,
    val redTint: Color,
    val rimHi: Color,
    val rimMid: Color,
    val rimLo: Color,
    val navBtnBg: Color,
    val navStuck: Color,
    val iconTileTop: Color,
    val iconTileBottom: Color,
    val iconTileOff: Color,
    val iconTileRim: Color,
    val iconTileRing: Color,
    val trustBg: Color,
    val trustFg: Color,
    val trustCut: Color,
    val askGradA: Color,
    val askGradB: Color,
    val askGradC: Color,
    val dockBg: Color,
    val dockBorder: Color,
    val dockSpecularTop: Color,
    val dockSep: Color,
    val dockDot: Color,
    val segTrack: Color,
    val segThumb: Color,
    val segThumbBorder: Color,
    val segThumbShadow: Color,
    val chipBorder: Color,
    val sheetBg: Color,
    val sheetBorder: Color,
    val sheetBackdrop: Color,
    val popBg: Color,
    val popBorder: Color,
)

val DarkRcPalette = RcColorPalette(
    isDark = true,
    bg = Color(0xFF05060A),
    bgGrouped = Color(0x14FFFFFF),
    bgGroupedMuted = Color(0x0AFFFFFF),
    bgCard = Color(0xFF15161B),
    bgField = Color(0x1AFFFFFF),
    separator = Color(0x16FFFFFF),
    label = Color(0xFFF5F5F7),
    label2 = Color(0x99EBEBF5),
    label3 = Color(0x57EBEBF5),
    accent = Color(0xFFF5F5F7),
    onPrimary = Color(0xFF141519),
    primaryTop = Color(0xFFFFFFFF),
    primaryBottom = Color(0xFFE6E7EC),
    accentTint = Color(0x1FFFFFFF),
    green = Color(0xFF30D158),
    greenText = Color(0xFF30D158),
    warn = Color(0xFFFFD60A),
    warnText = Color(0xFFFFD60A),
    red = Color(0xFFFF453A),
    redText = Color(0xFFFF6961),
    redTint = Color(0x29FF453A),
    rimHi = Color(0x3DFFFFFF),
    rimMid = Color(0x0DFFFFFF),
    rimLo = Color(0x17FFFFFF),
    navBtnBg = Color(0x1AFFFFFF),
    navStuck = Color(0xC20E1018),
    iconTileTop = Color(0x26FFFFFF),
    iconTileBottom = Color(0x14FFFFFF),
    iconTileOff = Color(0x0DFFFFFF),
    iconTileRim = Color(0x38FFFFFF),
    iconTileRing = Color(0x10FFFFFF),
    trustBg = Color(0xFFF5F5F7),
    trustFg = Color(0xFF141519),
    trustCut = Color(0xFF181A22),
    askGradA = Color(0x3DFFBA40),
    askGradB = Color(0x1CFFAA32),
    askGradC = Color(0x08FFA028),
    dockBg = Color(0xBA24252E),
    dockBorder = Color(0x33FFFFFF),
    dockSpecularTop = Color(0x42FFFFFF),
    dockSep = Color(0x29FFFFFF),
    dockDot = Color(0xE6FFFFFF),
    segTrack = Color(0x17FFFFFF),
    segThumb = Color(0x30FFFFFF),
    segThumbBorder = Color(0x2EFFFFFF),
    segThumbShadow = Color(0x47000000),
    chipBorder = Color(0x26FFFFFF),
    sheetBg = Color(0xE61C1D24),
    sheetBorder = Color(0x2EFFFFFF),
    sheetBackdrop = Color(0x8F000000),
    popBg = Color(0xEB202129),
    popBorder = Color(0x33FFFFFF),
)

val LightRcPalette = RcColorPalette(
    isDark = false,
    bg = Color(0xFFEEF1F6),
    bgGrouped = Color(0xC7FFFFFF),
    bgGroupedMuted = Color(0x7AFFFFFF),
    bgCard = Color(0xCCFFFFFF),
    bgField = Color(0x1C767680),
    separator = Color(0x1C3C3C43),
    label = Color(0xFF1D1D1F),
    label2 = Color(0x9E3C3C43),
    label3 = Color(0x613C3C43),
    accent = Color(0xFF1D1D1F),
    onPrimary = Color(0xFFFFFFFF),
    primaryTop = Color(0xFF2D2E34),
    primaryBottom = Color(0xFF18191D),
    accentTint = Color(0x12000000),
    green = Color(0xFF34C759),
    greenText = Color(0xFF248A3D),
    warn = Color(0xFFFF9F0A),
    warnText = Color(0xFFB86800),
    red = Color(0xFFFF3B30),
    redText = Color(0xFFD70015),
    redTint = Color(0x1CFF3B30),
    rimHi = Color(0xFAFFFFFF),
    rimMid = Color(0x52FFFFFF),
    rimLo = Color(0xB8FFFFFF),
    navBtnBg = Color(0xB8FFFFFF),
    navStuck = Color(0xC7F6F8FC),
    iconTileTop = Color(0xF2ECEFF5),
    iconTileBottom = Color(0xE6E2E6EE),
    iconTileOff = Color(0x14767680),
    iconTileRim = Color(0xF2FFFFFF),
    iconTileRing = Color(0x0E000000),
    trustBg = Color(0xFF1D1D1F),
    trustFg = Color(0xFFFFFFFF),
    trustCut = Color(0xFFF6F7FA),
    askGradA = Color(0x3DFFB020),
    askGradB = Color(0x1AFFB028),
    askGradC = Color(0x08FFB028),
    dockBg = Color(0xDBFFFFFF),
    dockBorder = Color(0x20000000),
    dockSpecularTop = Color(0xFFFFFFFF),
    dockSep = Color(0x1A000000),
    dockDot = Color(0xB8000000),
    segTrack = Color(0x1C767680),
    segThumb = Color(0xFFFFFFFF),
    segThumbBorder = Color(0x59FFFFFF),
    segThumbShadow = Color(0x28000000),
    chipBorder = Color(0x1A000000),
    sheetBg = Color(0xEBFAFBFE),
    sheetBorder = Color(0xA6FFFFFF),
    sheetBackdrop = Color(0x42121622),
    popBg = Color(0xF2FFFFFF),
    popBorder = Color(0xB8FFFFFF),
)

val LocalRcColors = staticCompositionLocalOf { DarkRcPalette }

object RcThemeColors {
    val current: RcColorPalette
        @Composable get() = LocalRcColors.current
}

/**
 * Ambient atmospheric wallpaper matching `android-v2.html`:
 * - Light: desaturated morning sky-blue & warm sunrise mist (zero candy clutter).
 * - Dark: deep obsidian with subtle aurora wisps so frosted Liquid Glass cards separate crisply.
 */
@Composable
fun AmbientWallpaperBackground(modifier: Modifier = Modifier) {
    val c = RcThemeColors.current
    Canvas(modifier = modifier.fillMaxSize()) {
        val w = size.width
        val h = size.height
        if (w <= 0f || h <= 0f) return@Canvas
        val diag = maxOf(w, h)
        if (c.isDark) {
            drawRect(
                brush = Brush.verticalGradient(
                    0.0f to Color(0xFF040711),
                    0.5f to Color(0xFF060A16),
                    1.0f to Color(0xFF05060C),
                ),
            )
            // Soft aurora green-cyan top-left band
            drawRect(
                brush = Brush.radialGradient(
                    0.0f to Color(0x3018C996),
                    0.55f to Color(0x120B7BB5),
                    1.0f to Color.Transparent,
                    center = Offset(w * 0.20f, h * 0.24f),
                    radius = diag * 0.65f,
                ),
            )
            // Soft cyan-indigo upper-right glow
            drawRect(
                brush = Brush.radialGradient(
                    0.0f to Color(0x28009CE6),
                    0.6f to Color(0x1055359E),
                    1.0f to Color.Transparent,
                    center = Offset(w * 0.84f, h * 0.20f),
                    radius = diag * 0.62f,
                ),
            )
            // Subtle deep violet base glow
            drawRect(
                brush = Brush.radialGradient(
                    0.0f to Color(0x2932155A),
                    0.7f to Color.Transparent,
                    center = Offset(w * 0.55f, h * 0.92f),
                    radius = diag * 0.60f,
                ),
            )
        } else {
            // Desaturated morning sky -> neutral mist -> warm sunrise horizon
            drawRect(
                brush = Brush.verticalGradient(
                    0.0f to Color(0xFFE7EDF5),
                    0.52f to Color(0xFFF0F2F6),
                    1.0f to Color(0xFFF3EEE9),
                ),
            )
            // Upper-right soft sky blue mist
            drawRect(
                brush = Brush.radialGradient(
                    0.0f to Color(0x5CA9C6E8),
                    0.65f to Color(0x1CA9C6E8),
                    1.0f to Color.Transparent,
                    center = Offset(w * 0.82f, h * 0.16f),
                    radius = diag * 0.68f,
                ),
            )
            // Upper-left cool pale mist
            drawRect(
                brush = Brush.radialGradient(
                    0.0f to Color(0x47CDDBEA),
                    0.65f to Color.Transparent,
                    center = Offset(w * 0.16f, h * 0.22f),
                    radius = diag * 0.54f,
                ),
            )
            // Lower-left warm sunrise tint
            drawRect(
                brush = Brush.radialGradient(
                    0.0f to Color(0x4AF1C9A3),
                    0.68f to Color.Transparent,
                    center = Offset(w * 0.22f, h * 0.86f),
                    radius = diag * 0.66f,
                ),
            )
            // Lower-right soft champagne glow
            drawRect(
                brush = Brush.radialGradient(
                    0.0f to Color(0x3CF4DCC2),
                    0.7f to Color.Transparent,
                    center = Offset(w * 0.84f, h * 0.88f),
                    radius = diag * 0.52f,
                ),
            )
        }
    }
}

private val RcTypography = Typography(
    headlineMedium = TextStyle(
        fontWeight = FontWeight.SemiBold,
        fontSize = 22.sp,
        letterSpacing = (-0.4).sp,
    ),
    titleMedium = TextStyle(
        fontWeight = FontWeight.SemiBold,
        fontSize = 17.sp,
        letterSpacing = (-0.25).sp,
    ),
    bodyMedium = TextStyle(
        fontWeight = FontWeight.Normal,
        fontSize = 14.sp,
    ),
    labelSmall = TextStyle(
        fontFamily = FontFamily.Monospace,
        fontWeight = FontWeight.Normal,
        fontSize = 11.sp,
    ),
)

@Composable
fun RcTheme(
    darkTheme: Boolean = isSystemInDarkTheme(),
    strings: RcStrings = ZhRcStrings,
    content: @Composable () -> Unit,
) {
    val palette = if (darkTheme) DarkRcPalette else LightRcPalette
    val colorScheme = if (darkTheme) {
        darkColorScheme(
            primary = palette.accent,
            onPrimary = palette.onPrimary,
            background = palette.bg,
            onBackground = palette.label,
            surface = palette.bgGrouped,
            onSurface = palette.label,
            surfaceVariant = palette.bgCard,
            onSurfaceVariant = palette.label2,
            outline = palette.separator,
            error = palette.red,
        )
    } else {
        lightColorScheme(
            primary = palette.accent,
            onPrimary = palette.onPrimary,
            background = palette.bg,
            onBackground = palette.label,
            surface = palette.bgGrouped,
            onSurface = palette.label,
            surfaceVariant = palette.bgCard,
            onSurfaceVariant = palette.label2,
            outline = palette.separator,
            error = palette.red,
        )
    }

    CompositionLocalProvider(
        LocalRcColors provides palette,
        LocalRcStrings provides strings,
    ) {
        MaterialTheme(
            colorScheme = colorScheme,
            typography = RcTypography,
            content = content,
        )
    }
}
