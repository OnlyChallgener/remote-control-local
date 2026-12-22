import SwiftUI

/// Shortcut keys, a draft box and the fold-out PC keyboard under the session toolbar, as on
/// Android (KeyBar.kt). Opening the bar does not bring up the system keyboard: 手机键盘 does,
/// or a tap in the draft box. Text is typed into the draft (so Chinese input methods can finish
/// composing) and sent on 发送 or Return; keys go out right away. Ctrl / Alt / Shift / Win are
/// sticky (see `KeyModifiers`).
///
/// The panel is one Liquid Glass surface (material before iOS 26). Everything on it uses
/// fills, never glass, so there is no glass on glass.
struct KeyBar: View {
    @ObservedObject var model: AppModel
    @ObservedObject var modifiers: KeyModifiers
    @Binding var draft: String
    let onClose: () -> Void
    /// The draft field gave up the keyboard: the remote screen must take the hardware
    /// keyboard back, or its keys go nowhere.
    var onReleaseFocus: () -> Void = {}
    /// Sends a held-back trackpad tap before the next remote key or text event.
    var beforeRemoteInput: () -> Void = {}

    @State private var pcKeyboardOpen = false
    @State private var focused = false
    @State private var isComposing = false
    @State private var draftHandle = DraftFieldHandle()
    @State private var showDraftSendError = false
    @State private var draftSendErrorMessage: LocalizedStringKey = ""

    struct Key: Identifiable {
        let label: String
        let scan: Int
        var chord: Int? = nil
        /// A Mac shortcut's modifiers, pressed in order (see `MacShortcut.mods`); used instead of `chord`.
        var mods: [Int] = []
        var mod = false
        /// SF Symbol drawn instead of `label` where the symbol is clearer.
        var symbol: String? = nil
        /// What VoiceOver reads when `label` alone is unclear (symbols, abbreviations).
        var spoken: String? = nil

        var id: String { label }
    }

    // Key clusters, left to right. Each cluster is its own literal so the type checker
    // never sees one long chain.
    private static let escapeKeys: [Key] = [
        Key(label: "Esc", scan: Scan.esc, spoken: "Esc 键"),
        Key(label: "Tab", scan: Scan.tab, symbol: "arrow.right.to.line", spoken: "Tab 键"),
    ]
    private static let modifierKeys: [Key] = [
        Key(label: "Ctrl", scan: Scan.ctrl, mod: true, spoken: "Ctrl 键"),
        Key(label: "Alt", scan: Scan.alt, mod: true, spoken: "Alt 键"),
        Key(label: "Shift", scan: Scan.shift, mod: true, symbol: "shift", spoken: "Shift 键"),
        Key(label: "Win", scan: Scan.win, mod: true, spoken: "Win 键"),
    ]
    private static let arrowKeys: [Key] = [
        Key(label: "←", scan: Scan.left, symbol: "arrow.left", spoken: "左方向键"),
        Key(label: "↑", scan: Scan.up, symbol: "arrow.up", spoken: "上方向键"),
        Key(label: "↓", scan: Scan.down, symbol: "arrow.down", spoken: "下方向键"),
        Key(label: "→", scan: Scan.right, symbol: "arrow.right", spoken: "右方向键"),
    ]
    private static let pageKeys: [Key] = [
        Key(label: "Home", scan: Scan.home),
        Key(label: "End", scan: Scan.end),
        Key(label: "PgUp", scan: Scan.pgUp, spoken: "向上翻页"),
        Key(label: "PgDn", scan: Scan.pgDn, spoken: "向下翻页"),
    ]
    private static let editKeys: [Key] = [
        Key(label: "⌫", scan: Scan.backspace, symbol: "delete.left", spoken: "退格"),
        Key(label: "Del", scan: Scan.delete, spoken: "Delete 删除"),
        Key(label: "Enter", scan: Scan.enter, symbol: "return", spoken: "回车"),
    ]
    private static let shortcutKeys: [Key] = [
        Key(label: "复制", scan: 0x2E, chord: Scan.ctrl),
        Key(label: "粘贴", scan: 0x2F, chord: Scan.ctrl),
        Key(label: "撤销", scan: 0x2C, chord: Scan.ctrl),
        Key(label: "全选", scan: 0x1E, chord: Scan.ctrl),
    ]
    private static let functionKeys: [Key] = (1...12).map { n in
        Key(label: "F\(n)", scan: Scan.f(n))
    }
    private static let clusters: [[Key]] = [
        shortcutKeys, escapeKeys, modifierKeys, arrowKeys, pageKeys, editKeys, functionKeys,
    ]

    /// A Mac host gets its own keys and shortcuts (`MacShortcuts.swift`).
    private var keyClusters: [[Key]] { model.hostMac ? Self.macClusters : Self.clusters }

    /// Panel padding: panel radius minus inner radius, so the field and keys read concentric.
    private static let panelPadding: CGFloat = Theme.Radius.panel - Theme.Radius.inner
    /// Label height inside the bordered 发送 button; with the style's own insets the
    /// button comes out about 44 pt tall, level with the draft field.
    private static let sendLabelMinHeight: CGFloat = 30
    /// Height of the hairline between key clusters, a little shorter than a key cap.
    private static let separatorHeight: CGFloat = 24
    /// The draft field keeps at least this width; buttons give way first in a narrow window.
    private static let draftMinWidth: CGFloat = 96
    private static let primaryMinWidth = draftMinWidth + Theme.Spacing.s + Theme.Size.hit

    var body: some View {
        VStack(spacing: Theme.Spacing.s) {
            KeyBarTopRowLayout(spacing: Theme.Spacing.s, primaryMinWidth: Self.primaryMinWidth) {
                ZStack {
                    // Keep the field mounted so resigning focus can finish marked text.
                    HStack(spacing: Theme.Spacing.s) {
                        draftField
                        sendButtons
                    }
                    .opacity(pcKeyboardOpen ? 0 : 1)
                    .allowsHitTesting(!pcKeyboardOpen)
                    .accessibilityHidden(pcKeyboardOpen)
                    if pcKeyboardOpen { keyRow }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                toggleButtons
            }
            if pcKeyboardOpen {
                if model.hostMac {
                    PcKeyboardView(
                        modifiers: modifiers,
                        rows: MacKeyboardLayout.rows,
                        hapticLevel: model.feedbackPrefs.keyboardWheelHaptic
                    ) { scan in tapKey(scan) }
                        .transition(.opacity)
                } else {
                    PcKeyboardView(
                        modifiers: modifiers,
                        hapticLevel: model.feedbackPrefs.keyboardWheelHaptic
                    ) { scan in tapKey(scan) }
                        .transition(.opacity)
                }
            } else {
                keyRow
            }
        }
        .padding(Self.panelPadding)
        .frame(maxWidth: Theme.Size.panelMaxWidth)
        .floatingGlass(in: RoundedRectangle(cornerRadius: Theme.Radius.panel, style: .continuous))
        .animation(Theme.Motion.quick, value: pcKeyboardOpen)
        // Rows and icon buttons stop growing here; the icon buttons offer the large content
        // viewer for the larger accessibility sizes.
        .dynamicTypeSize(...DynamicTypeSize.accessibility1)
        .onDisappear { focused = false }
        .alert("未能发送草稿", isPresented: $showDraftSendError) {
            Button("好", role: .cancel) {}
        } message: {
            Text(draftSendErrorMessage)
        }
    }

    private var draftField: some View {
        DraftTextField(
            placeholder: "输入文字发送到电脑",
            text: $draft,
            isFocused: $focused,
            isComposing: $isComposing,
            modifierActive: { modifiers.anyActive },
            onModifierText: { sendAsKeys($0) },
            onEmptyBackspace: { tapKey(Scan.backspace) },
            onSubmit: { submitFromKeyboard() },
            onForwardKey: { tapKey($0) },
            onFocusReleased: { onReleaseFocus() },
            handle: draftHandle
        )
        .accessibilityLabel("文字输入框")
        .accessibilityHint("输入后点发送；为空时退格直接发给电脑；按住修饰键时输入的字符直接作为组合键发出")
        // The field's own height follows the text size; it is padded to at least 44 pt.
        .fixedSize(horizontal: false, vertical: true)
        .padding(.horizontal, Theme.Spacing.m)
        .frame(minWidth: Self.draftMinWidth, minHeight: Theme.Size.hit)
        .background(
            Theme.Colors.onGlassFill,
            in: RoundedRectangle(cornerRadius: Theme.Radius.inner, style: .continuous)
        )
        .overlay {
            RoundedRectangle(cornerRadius: Theme.Radius.inner, style: .continuous)
                .strokeBorder(focused ? Color.accentColor.opacity(0.6) : Color.clear, lineWidth: 1)
        }
    }

    // Keep both send actions reachable in narrow windows without forcing Return.
    private var sendButtons: some View {
        ViewThatFits(in: .horizontal) {
            HStack(spacing: Theme.Spacing.s) {
                sendButton
                returnButton
            }
            .fixedSize(horizontal: true, vertical: false)
            Menu {
                Button("只发送文字", action: sendTyped)
                    .disabled(draft.isEmpty || isComposing)
                Button(draft.isEmpty ? "发送回车" : "发送并回车", action: sendWithEnter)
                    .disabled(isComposing)
            } label: {
                Label("发送选项", systemImage: "paperplane")
                    .labelStyle(.iconOnly)
                    .frame(minWidth: Theme.Size.hit, minHeight: Theme.Size.hit)
            }
        }
    }

    private var sendButton: some View {
        Button(action: sendTyped) {
            Text("发送")
                .bold()
                .frame(minHeight: Self.sendLabelMinHeight)
        }
        .buttonStyle(.borderedProminent)
        .buttonBorderShape(.roundedRectangle(radius: Theme.Radius.inner))
        .disabled(draft.isEmpty || isComposing)
        .accessibilityHint("只发文字，不按回车")
    }

    private var returnButton: some View {
        Button(action: sendWithEnter) {
            Label(draft.isEmpty ? "发送回车" : "发送并回车", systemImage: "return")
                .labelStyle(.iconOnly)
                .font(Font.body.bold())
                .frame(minWidth: Theme.Size.hit, minHeight: Theme.Size.hit)
                .background(
                    Theme.Colors.onGlassFill,
                    in: RoundedRectangle(cornerRadius: Theme.Radius.inner, style: .continuous)
                )
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(isComposing)
        .accessibilityShowsLargeContentViewer()
        .accessibilityHint(draft.isEmpty ? "直接向电脑发送回车键" : "发送输入框里的文字，再按回车")
    }

    private var toggleButtons: some View {
        HStack(spacing: Theme.Spacing.s) {
            toggleButton(
                "系统键盘",
                systemImage: focused ? "keyboard.chevron.compact.down" : "keyboard",
                on: focused && !pcKeyboardOpen,
                hint: focused ? "收起系统键盘" : "弹出系统键盘打字",
                action: togglePhoneKeyboard
            )
            pcKeyboardButton
            Button(action: close) {
                Label("关闭键盘栏", systemImage: "xmark")
                    .labelStyle(.iconOnly)
                    .font(Font.body.bold())
                    .frame(minWidth: Theme.Size.hit, minHeight: Theme.Size.hit)
                    .background(Theme.Colors.onGlassFill, in: Circle())
                    .contentShape(Circle())
            }
            .buttonStyle(.plain)
            .accessibilityShowsLargeContentViewer()
            .accessibilityHint("收起整个键盘栏，松开按住的修饰键")
        }
    }

    /// Named, not just an arrow, so the full keyboard is easy to find; the name drops in narrow windows.
    private var pcKeyboardButton: some View {
        Button(action: togglePcKeyboard) {
            // Each label keeps its ideal width, so a window too narrow for the full name falls
            // back to PC instead of truncating it.
            ViewThatFits(in: .horizontal) {
                HStack(spacing: 4) {
                    Text("电脑键盘")
                    Image(systemName: pcKeyboardOpen ? "chevron.up" : "chevron.down")
                }
                .padding(.horizontal, Theme.Spacing.m)
                .fixedSize()
                Text(model.hostShortName)
                    .padding(.horizontal, Theme.Spacing.s)
                    .fixedSize()
            }
            .font(Font.subheadline.weight(.semibold))
            .foregroundStyle(pcKeyboardOpen ? Color.accentColor : Color.primary)
            .frame(minWidth: Theme.Size.hit, minHeight: Theme.Size.hit)
            .background(
                pcKeyboardOpen ? Color.accentColor.opacity(0.25) : Theme.Colors.onGlassFill,
                in: RoundedRectangle(cornerRadius: Theme.Radius.inner, style: .continuous)
            )
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityShowsLargeContentViewer()
        .accessibilityLabel("电脑键盘")
        .accessibilityValue(pcKeyboardOpen ? "已展开" : "已收起")
        .accessibilityHint(pcKeyboardOpen ? "收起电脑键盘，回到输入框" : "展开完整电脑键盘，含字母、F 键和修饰键")
        .accessibilityAddTraits(pcKeyboardOpen ? .isSelected : [])
    }

    private func toggleButton(
        _ title: String,
        systemImage: String,
        on: Bool,
        hint: String,
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            Label(title, systemImage: systemImage)
                .labelStyle(.iconOnly)
                .font(Font.body.weight(.semibold))
                .foregroundStyle(on ? Color.accentColor : Color.primary)
                .frame(minWidth: Theme.Size.hit, minHeight: Theme.Size.hit)
                .background(
                    on ? Color.accentColor.opacity(0.25) : Theme.Colors.onGlassFill,
                    in: RoundedRectangle(cornerRadius: Theme.Radius.inner, style: .continuous)
                )
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityShowsLargeContentViewer()
        .accessibilityValue(on ? "已弹出" : "已收起")
        .accessibilityHint(hint)
        .accessibilityAddTraits(on ? .isSelected : [])
    }

    private var keyRow: some View {
        ScrollView(.horizontal) {
            HStack(spacing: Theme.Spacing.s) {
                let clusters = keyClusters
                ForEach(clusters.indices, id: \.self) { index in
                    if index > 0 {
                        clusterSeparator
                    }
                    HStack(spacing: Theme.Spacing.xs) {
                        ForEach(clusters[index]) { key in
                            KeyCap(
                                key: key,
                                state: key.mod ? modifiers.state(key.scan) : .off,
                                action: { tap(key) },
                                onLock: {
                                    playFeedbackHaptic(level: model.feedbackPrefs.keyboardWheelHaptic, style: .medium)
                                    modifiers.lock(key.scan)
                                }
                            )
                            .disabled(key.scan == Scan.backspace && isComposing)
                        }
                    }
                }
            }
        }
        .scrollIndicators(.hidden)
    }

    /// Hairline between key clusters.
    private var clusterSeparator: some View {
        Rectangle()
            .fill(Color.primary.opacity(0.22))
            .frame(width: 1, height: Self.separatorHeight)
            .accessibilityHidden(true)
    }

    // MARK: - Actions

    private func togglePhoneKeyboard() {
        playFeedbackHaptic(level: model.feedbackPrefs.uiHaptic, style: .light)
        if focused && !pcKeyboardOpen {
            focused = false
            onReleaseFocus()
        } else {
            pcKeyboardOpen = false
            focused = true
        }
    }

    private func togglePcKeyboard() {
        playFeedbackHaptic(level: model.feedbackPrefs.uiHaptic, style: .light)
        pcKeyboardOpen.toggle()
        if pcKeyboardOpen {
            focused = false
            // PC keyboard keys go out directly; the hardware keyboard goes back to the screen.
            onReleaseFocus()
        }
    }

    private func close() {
        playFeedbackHaptic(level: model.feedbackPrefs.uiHaptic, style: .light)
        focused = false
        onClose()
    }

    private func tap(_ k: Key) {
        if k.mod {
            playFeedbackHaptic(level: model.feedbackPrefs.keyboardWheelHaptic, style: .selection)
            modifiers.toggle(k.scan)
            return
        }
        if k.scan == Scan.backspace {
            guard !isComposing else { return }
            // Under the open PC keyboard the draft is hidden: Backspace is the computer's.
            if !pcKeyboardOpen && !draft.isEmpty {
                playFeedbackHaptic(level: model.feedbackPrefs.keyboardWheelHaptic, style: .selection)
                // Delete at the caret through the field; without focus the caret is at the end.
                if draftHandle.deleteBackward?() != true { draft.removeLast() }
                return
            }
        }
        guard model.canSendSessionInput else { return }
        playFeedbackHaptic(level: model.feedbackPrefs.keyboardWheelHaptic, style: .selection)
        beforeRemoteInput()
        if !k.mods.isEmpty {
            let mods = MacShortcuts.unheld(k.mods, isHeld: modifiers.isHeld)
            if mods.isEmpty { model.tapKey(k.scan) } else { model.chord(mods, k.scan) }
        } else if let c = k.chord, !modifiers.isHeld(c) {
            model.chord([c], k.scan)
        } else {
            // A shortcut borrows Ctrl only when neither the key bar nor the keyboard holds it.
            model.tapKey(k.scan)
        }
        modifiers.releaseArmed()
    }

    /// One key with the held modifiers; armed ones come up afterwards.
    private func tapKey(_ scan: Int) {
        guard model.canSendSessionInput else { return }
        beforeRemoteInput()
        model.tapKey(scan)
        modifiers.releaseArmed()
    }

    private func sendAsKeys(_ text: String) {
        guard model.canSendSessionInput, !text.isEmpty else { return }
        beforeRemoteInput()
        for ch in text {
            let s = Scan.forChar(ch)
            if s != 0 { model.tapKey(s) } else { model.sendText(String(ch)) }
        }
        modifiers.releaseArmed()
    }

    private func sendTyped() {
        playFeedbackHaptic(level: model.feedbackPrefs.keyboardWheelHaptic, style: .selection)
        sendDraft(withEnter: false)
    }

    private func sendWithEnter() {
        playFeedbackHaptic(level: model.feedbackPrefs.keyboardWheelHaptic, style: .selection)
        if draft.isEmpty {
            tapKey(Scan.enter)
        } else {
            sendDraft(withEnter: true)
        }
    }

    /// Return on the system keyboard: send the draft, or a plain Enter when it is empty. The
    /// keyboard stays up for the next line.
    private func submitFromKeyboard() {
        if draft.isEmpty {
            tapKey(Scan.enter)
        } else {
            sendDraft(withEnter: false)
        }
        focused = true
    }

    private func sendDraft(withEnter: Bool) {
        guard model.canSendSessionInput else { return }
        // The C text bridge cannot represent a NUL embedded in a string.
        guard !draft.utf8.contains(0) else {
            draftSendErrorMessage = "草稿含有空字符，未发送。请删除空字符后重试。"
            showDraftSendError = true
            return
        }
        guard let segments = DraftWireChunks.segments(draft) else {
            draftSendErrorMessage = "草稿中有单个字符超过 65,535 字节，未发送。请修改后重试。"
            showDraftSendError = true
            return
        }
        beforeRemoteInput()
        for segment in segments {
            switch segment {
            case .text(let text): model.sendText(text)
            case .key(let scan): model.tapKey(scan)
            }
        }
        if withEnter { model.tapKey(Scan.enter) }
        modifiers.releaseArmed()
        draft = ""
    }
}
