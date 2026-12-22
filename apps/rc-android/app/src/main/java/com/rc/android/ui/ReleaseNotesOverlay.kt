package com.rc.android.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.Close
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.rc.android.update.ReleaseNotesPayload

/**
 * Restrained post-update release notes card.
 *
 * Compact monochrome frosted surface, crisp top-right × close button,
 * tap-outside to dismiss, zero marketing banners or forced CTA walls.
 */
@Composable
fun ReleaseNotesOverlay(
    payload: ReleaseNotesPayload?,
    onDismiss: () -> Unit,
) {
    val c = RcThemeColors.current
    val s = RcL10n.current

    AnimatedVisibility(
        visible = payload != null,
        enter = fadeIn(tween(180)),
        exit = fadeOut(tween(140)),
    ) {
        val current = payload ?: return@AnimatedVisibility
        val scrimColor = if (c.isDark) Color(0x70000000) else Color(0x3D000000)
        val cardBg = if (c.isDark) Color(0xEB15161C) else Color(0xF7FFFFFF)
        val cardBorder = if (c.isDark) Color(0x24FFFFFF) else Color(0x18000000)
        val title = when {
            current.isPostUpdate && s.isEn -> "Updated to v${current.version}"
            current.isPostUpdate -> "已更新至 v${current.version}"
            s.isEn -> "What’s in v${current.version}"
            else -> "v${current.version} 更新内容"
        }

        Box(
            modifier = Modifier
                .fillMaxSize()
                .background(scrimColor)
                .clickable(
                    interactionSource = remember { MutableInteractionSource() },
                    indication = null,
                    onClick = onDismiss,
                )
                .statusBarsPadding()
                .navigationBarsPadding()
                .padding(horizontal = 24.dp, vertical = 24.dp),
            contentAlignment = Alignment.Center,
        ) {
            AnimatedVisibility(
                visible = true,
                enter = scaleIn(
                    initialScale = 0.95f,
                    animationSpec = spring(
                        dampingRatio = Spring.DampingRatioNoBouncy,
                        stiffness = Spring.StiffnessMediumLow,
                    ),
                ) + fadeIn(tween(180)),
                exit = scaleOut(targetScale = 0.96f, animationSpec = tween(130)) + fadeOut(tween(130)),
            ) {
                val shape = RoundedCornerShape(22.dp)
                Column(
                    modifier = Modifier
                        .widthIn(max = 352.dp)
                        .fillMaxWidth()
                        .shadow(elevation = if (c.isDark) 24.dp else 16.dp, shape = shape, clip = false)
                        .clip(shape)
                        .background(cardBg)
                        .border(0.8.dp, cardBorder, shape)
                        .clickable(
                            interactionSource = remember { MutableInteractionSource() },
                            indication = null,
                            onClick = {},
                        ),
                ) {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(start = 18.dp, end = 12.dp, top = 14.dp, bottom = 12.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Text(
                            text = title,
                            color = c.label,
                            fontSize = 15.5.sp,
                            fontWeight = FontWeight.SemiBold,
                            modifier = Modifier.weight(1f),
                        )
                        Box(
                            modifier = Modifier
                                .size(28.dp)
                                .clip(CircleShape)
                                .background(c.bgField)
                                .liquidPress(pressedScale = 0.90f, onClick = onDismiss),
                            contentAlignment = Alignment.Center,
                        ) {
                            Icon(
                                imageVector = Icons.Rounded.Close,
                                contentDescription = if (s.isEn) "Close" else "关闭",
                                tint = c.label2,
                                modifier = Modifier.size(16.dp),
                            )
                        }
                    }

                    Box(
                        modifier = Modifier
                            .fillMaxWidth()
                            .heightIn(min = 0.5.dp, max = 0.5.dp)
                            .background(cardBorder),
                    )

                    Column(
                        modifier = Modifier
                            .fillMaxWidth()
                            .heightIn(max = 280.dp)
                            .verticalScroll(rememberScrollState())
                            .padding(horizontal = 18.dp, vertical = 14.dp),
                        verticalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        current.items.forEach { line ->
                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                horizontalArrangement = Arrangement.spacedBy(10.dp),
                                verticalAlignment = Alignment.Top,
                            ) {
                                Box(
                                    modifier = Modifier
                                        .padding(top = 8.dp)
                                        .size(4.dp)
                                        .clip(CircleShape)
                                        .background(c.label3),
                                )
                                Text(
                                    text = line,
                                    color = c.label,
                                    fontSize = 13.5.sp,
                                    lineHeight = 20.sp,
                                    modifier = Modifier.weight(1f),
                                )
                            }
                        }
                        Spacer(Modifier.size(2.dp))
                    }
                }
            }
        }
    }
}
