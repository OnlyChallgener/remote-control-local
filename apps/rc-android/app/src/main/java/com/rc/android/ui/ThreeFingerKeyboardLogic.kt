package com.rc.android.ui

internal enum class ThreeFingerKeyboardAction { OpenBarOnly, OpenBarAndDirectIme, CloseBar }

internal fun resolveThreeFingerKeyboardAction(
    autoImeEnabled: Boolean,
    inputBarOpen: Boolean,
): ThreeFingerKeyboardAction = when {
    inputBarOpen -> ThreeFingerKeyboardAction.CloseBar
    autoImeEnabled -> ThreeFingerKeyboardAction.OpenBarAndDirectIme
    else -> ThreeFingerKeyboardAction.OpenBarOnly
}
