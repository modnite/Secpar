package com.pcremote.ui.theme

import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

/** Palette as Compose colours, read via [LocalMidnight]. */
@Immutable
data class MidnightColors(
    val bg: Color, val surface: Color, val surfaceHigh: Color, val border: Color,
    val accent: Color, val accent2: Color, val onAccent: Color,
    val ok: Color, val warn: Color, val bad: Color, val text: Color, val textDim: Color,
    val controlBorder: Color,
    val isDark: Boolean,
    /** The accent on the stream bar, which stays dark over the video in every theme. */
    val streamAccent: Color = Color(0xFF0AFFB6),
    val accentChoice: com.pcremote.settings.AccentChoice = com.pcremote.settings.AccentChoice.MINT,
    /** The colour picked for the Custom accent. */
    val customAccent: Long = Accents.CUSTOM_DEFAULT,
)

private fun Palette.toColors(dark: Boolean, streamAccent: Long = 0xFF0AFFB6) = MidnightColors(
    Color(bg), Color(surface), Color(surfaceHigh), Color(border),
    Color(accent), Color(accent2), Color(onAccent),
    Color(ok), Color(warn), Color(bad), Color(text), Color(textDim), Color(controlBorder), dark, Color(streamAccent),
)

val LocalMidnight = staticCompositionLocalOf { Midnight.dark.toColors(true) }

object MidnightShapes {
    /** Cards and settings groups. */
    val card = RoundedCornerShape(16.dp)
    val control = RoundedCornerShape(50)
    val small = RoundedCornerShape(6.dp)
    /** Buttons, segmented controls and the status chip: as on the desktop. */
    val pill = RoundedCornerShape(50)
}

/** Stream menu colours (fixed in every theme: the menu sits over the video). */
object MenuColors {
    val text = Color(MenuTokens.TEXT)
    val muted = Color(MenuTokens.MUTED)
    val danger = Color(MenuTokens.DANGER)
    val check = Color(MenuTokens.CHECK)
    val fill = Color(MenuTokens.FILL)
    val buttonFill = Color(MenuTokens.BUTTON_FILL)
    val stripFill = Color(MenuTokens.STRIP_FILL)
    val rowPressed = Color.White.copy(alpha = MenuTokens.ROW_PRESSED_ALPHA / 255f)
    val divider = Color.White.copy(alpha = MenuTokens.DIVIDER_ALPHA / 255f)
}

/** Sizes in sp. Body 14/20, page heading 20, group and card titles 14 strong, small 12. */
object TypeScale {
    const val BODY = 14
    const val BODY_LINE = 20
    const val HEADING = 20
    const val HEADING_LINE = 28
    const val TITLE = 14
    const val SMALL = 12
    const val SMALL_LINE = 16
}

/** Body text: Inter, as in the mocks and on the desktop. Sans only (owner, 2026-12-11). */
val Sans = androidx.compose.ui.text.font.FontFamily(
    androidx.compose.ui.text.font.Font(com.pcremote.R.font.inter_medium, FontWeight.Medium),
    androidx.compose.ui.text.font.Font(com.pcremote.R.font.inter_bold, FontWeight.Bold))
private val sans = Sans
/** What is chosen, as in the mocks: Inter Bold. */
fun chosenStyle(size: Int) = TextStyle(fontFamily = Sans, fontWeight = FontWeight.Bold, fontSize = size.sp, lineHeight = (size * 1.3f).sp)
/** The display face: Space Grotesk Bold, for names, headings and big numbers (as on the desktop). */
val Display = androidx.compose.ui.text.font.FontFamily(
    androidx.compose.ui.text.font.Font(com.pcremote.R.font.space_grotesk_bold, FontWeight.Bold))
fun displayStyle(size: Int) = TextStyle(fontFamily = Display, fontWeight = FontWeight.Bold, fontSize = size.sp,
    lineHeight = (size * 1.15f).sp, letterSpacing = (-0.02f * size).sp)
private fun style(size: Int, line: Int, weight: FontWeight) = TextStyle(
    fontFamily = sans, fontWeight = weight, fontSize = size.sp, lineHeight = line.sp, letterSpacing = 0.sp,
)

private val type = Typography().run {
    val body = style(TypeScale.BODY, TypeScale.BODY_LINE, FontWeight.Normal)
    val heading = style(TypeScale.HEADING, TypeScale.HEADING_LINE, FontWeight.Bold).copy(fontFamily = Display)
    val title = style(TypeScale.TITLE, TypeScale.BODY_LINE, FontWeight.Bold).copy(fontFamily = Display)
    val small = style(TypeScale.SMALL, TypeScale.SMALL_LINE, FontWeight.Normal)
    copy(
        headlineLarge = heading, headlineMedium = heading, headlineSmall = heading,
        titleLarge = title, titleMedium = title, titleSmall = title,
        bodyLarge = body, bodyMedium = body, bodySmall = small,
        labelLarge = style(TypeScale.BODY, TypeScale.BODY_LINE, FontWeight.Medium),
        labelMedium = small,
    )
}

/** Big tabular numbers for latency, PIN, timers. */
val NumberStyle = TextStyle(fontFamily = Display, fontSize = 44.sp, fontWeight = FontWeight.Bold, letterSpacing = (-1).sp,
    fontFeatureSettings = "tnum")

@Composable
fun MidnightTheme(
    dark: Boolean = isSystemInDarkTheme(),
    oled: Boolean = false,
    accent: com.pcremote.settings.AccentChoice = com.pcremote.settings.AccentChoice.MINT,
    customAccent: Long = Accents.CUSTOM_DEFAULT,
    content: @Composable () -> Unit,
) {
    val c = Midnight.palette(dark, oled, accent, customAccent).toColors(dark, Accents.dark(accent, customAccent).first)
        .copy(accentChoice = accent, customAccent = customAccent)
    val scheme = (if (dark) darkColorScheme() else lightColorScheme()).copy(
        primary = c.accent, onPrimary = c.onAccent, secondary = c.accent2, tertiary = c.accent2,
        background = c.bg, onBackground = c.text, surface = c.surface, onSurface = c.text,
        surfaceVariant = c.surfaceHigh, onSurfaceVariant = c.textDim, surfaceContainer = c.surface,
        surfaceContainerHigh = c.surfaceHigh, surfaceContainerHighest = c.surfaceHigh,
        surfaceContainerLow = c.surface, surfaceContainerLowest = c.bg,
        outline = c.textDim, outlineVariant = c.border, error = c.bad,
    )
    CompositionLocalProvider(LocalMidnight provides c) {
        MaterialTheme(colorScheme = scheme, typography = type) {
            androidx.compose.runtime.CompositionLocalProvider(
                androidx.compose.foundation.LocalIndication provides FocusIndication(c.accent, androidx.compose.material3.ripple()),
                content = content)
        }
    }
}
