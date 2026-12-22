import Foundation

/// The key bar for a Mac host (`AppModel.hostMac`): the Windows bar's clusters with Mac keys
/// and Mac shortcuts. Each key sends the PC key the Mac host turns into it (see `MacKeys`).
extension KeyBar {
    /// Left to right, in the Windows bar's order: editing shortcuts, esc and tab, ⌘ ⌥ ⌃ ⇧,
    /// arrows, page keys, the delete keys and return; then the Mac's system shortcuts and more
    /// editing ones before the F keys. Each cluster is its own literal so the type checker
    /// never sees one long chain.
    static let macClusters: [[Key]] = [
        macEditKeys, macEscapeKeys, macModifierKeys, macArrowKeys, macPageKeys, macDeleteKeys, macSystemKeys,
        macMoreEditKeys, macFunctionKeys,
    ]

    private static let macEditKeys: [Key] = MacShortcuts.edit.map(macShortcutKey)
    private static let macMoreEditKeys: [Key] = MacShortcuts.moreEdit.map(macShortcutKey)
    private static let macSystemKeys: [Key] = MacShortcuts.system.map(macShortcutKey)
    private static let macEscapeKeys: [Key] = [
        Key(label: "esc", scan: Scan.esc, spoken: "Esc 键"),
        Key(label: "⇥", scan: Scan.tab, symbol: "arrow.right.to.line", spoken: "Tab 键"),
    ]
    private static let macModifierKeys: [Key] = [
        Key(label: "⌘", scan: MacKeys.command, mod: true, symbol: "command", spoken: "Command 键"),
        Key(label: "⌥", scan: MacKeys.option, mod: true, symbol: "option", spoken: "Option 键"),
        Key(label: "⌃", scan: MacKeys.control, mod: true, symbol: "control", spoken: "Control 键"),
        Key(label: "⇧", scan: MacKeys.shift, mod: true, symbol: "shift", spoken: "Shift 键"),
    ]
    private static let macArrowKeys: [Key] = [
        Key(label: "←", scan: Scan.left, symbol: "arrow.left", spoken: "左方向键"),
        Key(label: "↑", scan: Scan.up, symbol: "arrow.up", spoken: "上方向键"),
        Key(label: "↓", scan: Scan.down, symbol: "arrow.down", spoken: "下方向键"),
        Key(label: "→", scan: Scan.right, symbol: "arrow.right", spoken: "右方向键"),
    ]
    private static let macPageKeys: [Key] = [
        Key(label: "home", scan: Scan.home, spoken: "Home 键"),
        Key(label: "end", scan: Scan.end, spoken: "End 键"),
        Key(label: "page up", scan: Scan.pgUp, spoken: "向上翻页"),
        Key(label: "page down", scan: Scan.pgDn, spoken: "向下翻页"),
    ]
    private static let macDeleteKeys: [Key] = [
        Key(label: "⌫", scan: Scan.backspace, symbol: "delete.left", spoken: "删除"),
        Key(label: "⌦", scan: Scan.delete, symbol: "delete.right", spoken: "向前删除"),
        Key(label: "↩", scan: Scan.enter, symbol: "return", spoken: "回车"),
    ]
    private static let macFunctionKeys: [Key] = (1...12).map { n in
        Key(label: "F\(n)", scan: Scan.f(n))
    }

    private static func macShortcutKey(_ shortcut: MacShortcut) -> Key {
        Key(label: shortcut.label, scan: shortcut.scan, mods: shortcut.mods, spoken: shortcut.spoken)
    }
}
