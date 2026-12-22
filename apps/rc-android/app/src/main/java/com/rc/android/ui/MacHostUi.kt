package com.rc.android.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.DesktopMac
import androidx.compose.material.icons.rounded.Keyboard
import androidx.compose.material.icons.rounded.SportsEsports
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.rc.android.model.TouchMode

/**
 * The "no display" notice for a Mac host. A Mac has no virtual displays to create or driver to
 * install, so it only says how to get the picture back (the PC one is [NoDisplayHintContent]).
 */
@Composable
fun MacNoDisplayHintContent(compact: Boolean = false) {
    val s = RcL10n.current
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(if (compact) 8.dp else 12.dp),
        modifier = Modifier.padding(horizontal = 20.dp),
    ) {
        Icon(
            imageVector = Icons.Rounded.DesktopMac,
            contentDescription = null,
            tint = Color(0xCCFFFFFF),
            modifier = Modifier.size(if (compact) 26.dp else 34.dp),
        )
        Text(
            text = s.vdNoDisplayTitle,
            color = Color.White,
            fontSize = if (compact) 13.sp else 15.sp,
            fontWeight = FontWeight.Medium,
            textAlign = TextAlign.Center,
        )
        Text(
            text = s.vdNoDisplayMacHint,
            color = Color(0x99FFFFFF),
            fontSize = 12.sp,
            textAlign = TextAlign.Center,
        )
    }
}

/**
 * Guide copy for a Mac host: the same touch sections as the PC guide, no gamepad, and how the
 * keys map (⌘ = a PC keyboard's Ctrl, ⌃ = Win, ⌥ = Alt).
 */
internal fun macGuideSections(activeMode: TouchMode, isEn: Boolean): List<GuideSection> {
    val touch = GuideCatalog.guideSections(activeMode, isEn).filter {
        it.icon != Icons.Rounded.SportsEsports && it.icon != Icons.Rounded.Keyboard
    }
    val hub = GuideSection(
        title = if (isEn) "Hub, Capsule & Keyboard" else "导播台、悬浮胶囊与键盘",
        icon = Icons.Rounded.Keyboard,
        items = if (isEn) {
            listOf(
                GuideRowItem("Fling window to display", "In Hub, long-press any window card and drag it into a top display to move it"),
                GuideRowItem("Floating capsule", "Switches Touch/Trackpad, Keyboard, Rotate & Control Center; drag to snap edges"),
                GuideRowItem("Dual input & 6-dot grip", "Draft edits multiline text; Aa streams live; drag right 6-dot grip to move bar"),
                GuideRowItem("Custom keys & width", "Landscape bar defaults to 80% width; reorder keys & live-preview width in Control Center"),
            )
        } else {
            listOf(
                GuideRowItem("甩卡片投屏", "导播台首页长按窗口卡片，直接拖进顶部显示器即可把窗口移过去"),
                GuideRowItem("悬浮胶囊", "切触控模式、开键盘、旋转、进控制中心；长按拖动可贴边停靠"),
                GuideRowItem("双输入与 6 点把手", "草稿框多行编辑再发；Aa 实时直输；拖最右侧 6 点把手移动键盘条"),
                GuideRowItem("自定义键位与宽度", "横屏默认 80% 宽度，在控制中心可排快捷键并 1:1 实时预览宽度"),
            )
        },
    )
    val macKeys = GuideSection(
        title = if (isEn) "Mac Keys" else "Mac 按键对应",
        icon = Icons.Rounded.Keyboard,
        items = if (isEn) {
            listOf(
                GuideRowItem("⌘ Command", "A hardware keyboard's Ctrl is ⌘: Ctrl+C sends ⌘C (copy), Ctrl+Space ⌘Space (Spotlight)"),
                GuideRowItem("⌃ Control · ⌥ Option", "Win is ⌃ and Alt is ⌥: Win+↑ sends ⌃↑ (Mission Control)"),
                GuideRowItem("delete ⌫ · ⌦", "Backspace is delete ⌫; Delete is forward delete ⌦"),
                GuideRowItem("Keyboard & shortcut bar", "Use the Mac layout and Mac shortcuts; customize the bar in Control Center"),
            )
        } else {
            listOf(
                GuideRowItem("⌘ Command", "外接键盘的 Ctrl 即 ⌘：Ctrl+C 发出 ⌘C 复制，Ctrl+空格 发出 ⌘Space 聚焦搜索"),
                GuideRowItem("⌃ Control · ⌥ Option", "Win 键即 ⌃，Alt 键即 ⌥：Win+↑ 发出 ⌃↑ 调度中心"),
                GuideRowItem("delete ⌫ · ⌦", "退格键即 delete ⌫，Delete 键即向前删除 ⌦"),
                GuideRowItem("全键盘与快捷键栏", "已换成 Mac 布局和 Mac 快捷键，可在控制中心自定义键盘条"),
            )
        },
    )
    return touch + hub + macKeys
}
