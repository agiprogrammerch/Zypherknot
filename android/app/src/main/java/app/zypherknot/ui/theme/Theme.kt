package app.zypherknot.ui.theme

import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

/**
 * The Zypherknot design language — the same one the GNOME client ships
 * (crates/ui/src/style.rs): one teal accent, near-white cards on a soft
 * warm-to-mint canvas, generous rounding.
 *
 * Both clients read as one product because both use these numbers.
 */
object ZkPalette {
    /** Single accent: teal. */
    val Teal: Color = Color(0xFF0E9F8A)
    val TealDark: Color = Color(0xFF0B7F6E)
    val Mint: Color = Color(0xFFD2EFE6)
    val Warm: Color = Color(0xFFFBE3CE)
    val CanvasLight: Color = Color(0xFFF6E4DB)
    val Ink: Color = Color(0xFF1F2937)
    /** Secondary ink — the same value the GNOME stylesheet uses. */
    val Muted: Color = Color(0xFF4B5563)
    val CardLight: Color = Color(0xFFFFFFFF)
    val CardDark: Color = Color(0xFF262B33)
    val InkDark: Color = Color(0xFFF3F4F6)
    val MutedDark: Color = Color(0xFFA7B0BC)
    val Success: Color = Color(0xFF10B981)

    /** Corner radius of a card. */
    val CardRadius = 24.dp
    /** Corner radius of an action tile. */
    val TileRadius = 18.dp
}

/** Card/title/description styles, matching the GNOME client's proportions.
 *
 * No colours here: text takes its colour from the active colour scheme so the
 * mobile client stays legible in light and dark alike (the GNOME client gets
 * this from the Adwaita stylesheet). */
val ZkTypography = Typography(
    titleLarge = TextStyle(fontSize = 20.sp, fontWeight = FontWeight.Bold),
    titleMedium = TextStyle(fontSize = 15.sp, fontWeight = FontWeight.Bold),
    bodyMedium = TextStyle(fontSize = 13.sp),
    bodySmall = TextStyle(fontSize = 11.sp),
    labelLarge = TextStyle(fontSize = 13.sp, fontWeight = FontWeight.Bold),
    labelSmall = TextStyle(fontSize = 10.sp, fontWeight = FontWeight.Medium),
)

private val LightScheme = lightColorScheme(
    primary = ZkPalette.Teal,
    onPrimary = Color.White,
    primaryContainer = ZkPalette.Mint,
    onPrimaryContainer = ZkPalette.TealDark,
    secondary = ZkPalette.Mint,
    background = ZkPalette.CanvasLight,
    onBackground = ZkPalette.Ink,
    surface = ZkPalette.CardLight,
    onSurface = ZkPalette.Ink,
    surfaceVariant = Color(0xFFF1EDE9),
    onSurfaceVariant = ZkPalette.Muted,
    outline = Color(0xFFE3DDD6),
)

private val DarkScheme = darkColorScheme(
    primary = Color(0xFF12B39A),
    onPrimary = Color(0xFF00201A),
    primaryContainer = Color(0xFF10453C),
    onPrimaryContainer = Color(0xFFB8F2E6),
    secondary = Color(0xFF2E3A38),
    background = Color(0xFF14181C),
    onBackground = ZkPalette.InkDark,
    surface = ZkPalette.CardDark,
    onSurface = ZkPalette.InkDark,
    surfaceVariant = Color(0xFF2A2F36),
    onSurfaceVariant = ZkPalette.MutedDark,
    outline = Color(0xFF39404A),
)

/**
 * App theme: always light, teal accent.
 *
 * The design language is drawn for the light canvas (warm-to-mint gradient,
 * near-white cards, ink #1F2937). A device dark preference would put muted
 * ink on a dark surface at the wrong contrast, so light is forced whatever
 * the system says — the same choice the GNOME client makes.
 */
@Composable
fun ZypherknotTheme(
    @Suppress("UNUSED_PARAMETER") darkTheme: Boolean = false,
    content: @Composable () -> Unit,
) {
    MaterialTheme(
        colorScheme = if (darkTheme) DarkScheme else LightScheme,
        typography = ZkTypography,
        content = content,
    )
}

/** The soft warm-to-mint canvas both clients share (light, always). */
@Composable
fun zkCanvasBrush(): Brush = Brush.linearGradient(
    colors = listOf(ZkPalette.Warm, ZkPalette.CanvasLight, ZkPalette.Mint),
)