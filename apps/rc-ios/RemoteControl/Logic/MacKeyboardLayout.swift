import Foundation

/// A Mac host (`AppModel.hostMac`) turns the PC set 1 keys it gets into Mac keys by what they
/// do (`scan_to_mac` on the host): Ctrl is ⌘ Command, Win is ⌃ Control, Alt is ⌥ Option,
/// Backspace is delete ⌫, Delete is forward delete ⌦, Enter is return. The Mac key bar and
/// keyboard therefore send the PC key for each Mac key they show: ⌘C goes out as Ctrl+C.
enum MacKeys {
    static let command = Scan.ctrl
    static let rightCommand = 0xE01D
    static let option = Scan.alt
    static let rightOption = 0xE038
    static let control = Scan.win
    static let rightControl = 0xE05C
    static let shift = Scan.shift
    static let rightShift = Scan.rightShift

    /// An iPad hardware key (`Scan.forHIDUsage`, which sends ⌘ as Win for a Windows host)
    /// for a Mac host: ⌘ goes as Ctrl and ⌃ as Win, so each arrives on the Mac as itself.
    /// The Mac desktop viewer does the same (`key_scan` in the Mac `viewer.rs`).
    static func hardwareScan(_ scan: Int) -> Int {
        switch scan {
        case 0xE05B: return command // left ⌘ (Win for a Windows host)
        case 0xE05C: return rightCommand // right ⌘
        case 0x1D: return control // left ⌃ (Ctrl for a Windows host)
        case 0xE01D: return rightControl // right ⌃
        default: return scan
        }
    }
}

/// A Mac shortcut on the key bar, labelled as a Mac writes it (⇧⌘Z), the same way as the desktop
/// viewer's Mac shortcut menu (`mac_keys.rs`).
struct MacShortcut: Equatable {
    let label: String
    /// What VoiceOver reads: the function, e.g. 重做.
    let spoken: String
    let scan: Int
    /// Pressed in this order around `scan` and released in reverse; only those not already
    /// held by the key bar or the keyboard go down.
    var mods: [Int] = [MacKeys.command]
}

/// The key bar's Mac shortcuts: `edit` where the Windows bar has 复制 / 粘贴 / 撤销 / 全选,
/// `moreEdit` and `system` after its keys. `system` is the desktop viewers' Mac shortcut
/// menu (`mac_keys.rs`): what a Mac keyboard reaches with keys an iPad sends elsewhere.
/// Lock Screen (⌃⌘Q) is left out: a Mac locked from afar may not be unlockable from here.
enum MacShortcuts {
    static let edit: [MacShortcut] = [
        MacShortcut(label: "⌘C", spoken: "拷贝", scan: 0x2E),
        MacShortcut(label: "⌘V", spoken: "粘贴", scan: 0x2F),
        MacShortcut(label: "⌘Z", spoken: "撤销", scan: 0x2C),
        MacShortcut(label: "⌘A", spoken: "全选", scan: 0x1E),
    ]

    static let moreEdit: [MacShortcut] = [
        MacShortcut(label: "⌘X", spoken: "剪切", scan: 0x2D),
        MacShortcut(label: "⇧⌘Z", spoken: "重做", scan: 0x2C, mods: [MacKeys.command, MacKeys.shift]),
        MacShortcut(label: "⌘S", spoken: "存储", scan: 0x1F),
        MacShortcut(label: "⌘F", spoken: "查找", scan: 0x21),
    ]

    static let system: [MacShortcut] = [
        MacShortcut(label: "⌘Tab", spoken: "切换应用", scan: Scan.tab),
        MacShortcut(label: "⌘Space", spoken: "聚焦搜索", scan: Scan.space),
        MacShortcut(label: "⌃↑", spoken: "调度中心", scan: Scan.up, mods: [MacKeys.control]),
        MacShortcut(label: "⌃↓", spoken: "应用窗口", scan: Scan.down, mods: [MacKeys.control]),
        MacShortcut(label: "⌃←", spoken: "左边的桌面", scan: Scan.left, mods: [MacKeys.control]),
        MacShortcut(label: "⌃→", spoken: "右边的桌面", scan: Scan.right, mods: [MacKeys.control]),
        MacShortcut(label: "⌃Space", spoken: "切换输入法", scan: Scan.space, mods: [MacKeys.control]),
        MacShortcut(label: "⇧⌘5", spoken: "截屏与录屏", scan: 0x06, mods: [MacKeys.shift, MacKeys.command]),
        MacShortcut(label: "⌥⌘Esc", spoken: "强制退出", scan: Scan.esc, mods: [MacKeys.option, MacKeys.command]),
    ]

    /// The modifiers a shortcut presses itself: the ones nothing holds yet. A held one stays
    /// down, so the shortcut's release does not lift it under the key bar or the keyboard.
    static func unheld(_ mods: [Int], isHeld: (Int) -> Bool) -> [Int] {
        mods.filter { !isHeld($0) }
    }
}

/// The Mac keyboard that unfolds under the key bar for a Mac host, in the rows of a Mac
/// keyboard (`PcKeyboardLayout` has the PC one).
enum MacKeyboardLayout {
    typealias Key = PcKeyboardLayout.Key

    private static func letters(_ row: String, base: Int) -> [Key] {
        var out: [Key] = []
        for (i, ch) in row.enumerated() {
            let s = String(ch)
            out.append(Key(label: s, scan: base + i, shiftLabel: s.uppercased()))
        }
        return out
    }

    private static func functionRow() -> [Key] {
        var row: [Key] = [Key(label: "esc", scan: Scan.esc, spoken: "Esc")]
        for n in 1...12 {
            row.append(Key(label: "F\(n)", scan: Scan.f(n)))
        }
        row.append(Key(label: "⌦", scan: Scan.delete, repeats: true, spoken: "向前删除"))
        return row
    }

    private static func numberRow() -> [Key] {
        let digits = Array("1234567890")
        let shifted = Array("!@#$%^&*()")
        var row: [Key] = [Key(label: "`", scan: 0x29, shiftLabel: "~")]
        for i in 0..<digits.count {
            row.append(Key(label: String(digits[i]), scan: 0x02 + i, shiftLabel: String(shifted[i])))
        }
        row.append(Key(label: "-", scan: 0x0C, shiftLabel: "_"))
        row.append(Key(label: "=", scan: 0x0D, shiftLabel: "+"))
        row.append(Key(label: "delete", scan: Scan.backspace, width: 1.6, repeats: true, spoken: "删除"))
        return row
    }

    private static func topLetterRow() -> [Key] {
        var row: [Key] = [Key(label: "tab", scan: Scan.tab, width: 1.4, spoken: "Tab")]
        row += letters("qwertyuiop", base: 0x10)
        row.append(Key(label: "[", scan: 0x1A, shiftLabel: "{"))
        row.append(Key(label: "]", scan: 0x1B, shiftLabel: "}"))
        row.append(Key(label: "\\", scan: 0x2B, width: 1.2, shiftLabel: "|"))
        return row
    }

    private static func homeRow() -> [Key] {
        var row: [Key] = [Key(label: "caps lock", scan: 0x3A, width: 1.7, spoken: "大写锁定")]
        row += letters("asdfghjkl", base: 0x1E)
        row.append(Key(label: ";", scan: 0x27, shiftLabel: ":"))
        row.append(Key(label: "'", scan: 0x28, shiftLabel: "\""))
        row.append(Key(label: "return", scan: Scan.enter, width: 1.9, spoken: "回车"))
        return row
    }

    private static func bottomLetterRow() -> [Key] {
        var row: [Key] = [Key(label: "shift", scan: MacKeys.shift, width: 2.1, modifier: true, spoken: "Shift")]
        row += letters("zxcvbnm", base: 0x2C)
        row.append(Key(label: ",", scan: 0x33, shiftLabel: "<"))
        row.append(Key(label: ".", scan: 0x34, shiftLabel: ">"))
        row.append(Key(label: "/", scan: 0x35, shiftLabel: "?"))
        row.append(Key(label: "shift", scan: MacKeys.rightShift, width: 2.5, modifier: true, spoken: "右 Shift"))
        return row
    }

    private static func spaceRow() -> [Key] {
        [
            Key(label: "⌃", scan: MacKeys.control, width: 1.2, modifier: true, spoken: "Control"),
            Key(label: "⌥", scan: MacKeys.option, width: 1.1, modifier: true, spoken: "Option"),
            Key(label: "⌘", scan: MacKeys.command, width: 1.3, modifier: true, spoken: "Command"),
            Key(label: "space", scan: Scan.space, width: 4.6, spoken: "空格"),
            Key(label: "⌘", scan: MacKeys.rightCommand, width: 1.3, modifier: true, spoken: "右 Command"),
            Key(label: "⌥", scan: MacKeys.rightOption, width: 1.1, modifier: true, spoken: "右 Option"),
            Key(label: "←", scan: Scan.left, repeats: true, spoken: "左方向键"),
            Key(label: "↑", scan: Scan.up, repeats: true, spoken: "上方向键"),
            Key(label: "↓", scan: Scan.down, repeats: true, spoken: "下方向键"),
            Key(label: "→", scan: Scan.right, repeats: true, spoken: "右方向键"),
        ]
    }

    static let rows: [[Key]] = [
        functionRow(),
        numberRow(),
        topLetterRow(),
        homeRow(),
        bottomLetterRow(),
        spaceRow(),
    ]
}
