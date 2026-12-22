import Foundation

/// The full PC keyboard that unfolds under the key bar, same rows as Android's KeyBar.kt.
enum PcKeyboardLayout {
    struct Key: Identifiable, Equatable {
        let label: String
        let scan: Int
        /// Relative width in its row (1 = a letter key).
        var width: Double = 1
        /// Repeats while held, like a real keyboard.
        var repeats = false
        /// Ctrl / Alt / Shift / Win: sticky, see `ModifierLatch`.
        var modifier = false
        /// Shown while Shift is on.
        var shiftLabel: String?
        /// What VoiceOver reads instead of the label (the Mac keyboard's symbols); nil reads the label.
        var spoken: String?

        var id: String { "\(scan)-\(label)" }

        func label(shifted: Bool) -> String {
            if shifted, let s = shiftLabel { return s }
            return label
        }
    }

    private static func letters(_ row: String, base: Int) -> [Key] {
        var out: [Key] = []
        for (i, ch) in row.enumerated() {
            let s = String(ch)
            out.append(Key(label: s, scan: base + i, shiftLabel: s.uppercased()))
        }
        return out
    }

    private static func functionRow() -> [Key] {
        var row: [Key] = [Key(label: "Esc", scan: Scan.esc)]
        for n in 1...12 {
            row.append(Key(label: "F\(n)", scan: Scan.f(n)))
        }
        row.append(Key(label: "Del", scan: Scan.delete, repeats: true))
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
        row.append(Key(label: "Bksp", scan: Scan.backspace, width: 1.6, repeats: true))
        return row
    }

    private static func topLetterRow() -> [Key] {
        var row: [Key] = [Key(label: "Tab", scan: Scan.tab, width: 1.4)]
        row += letters("qwertyuiop", base: 0x10)
        row.append(Key(label: "[", scan: 0x1A, shiftLabel: "{"))
        row.append(Key(label: "]", scan: 0x1B, shiftLabel: "}"))
        row.append(Key(label: "\\", scan: 0x2B, width: 1.2, shiftLabel: "|"))
        return row
    }

    private static func homeRow() -> [Key] {
        var row: [Key] = [Key(label: "Caps", scan: 0x3A, width: 1.7)]
        row += letters("asdfghjkl", base: 0x1E)
        row.append(Key(label: ";", scan: 0x27, shiftLabel: ":"))
        row.append(Key(label: "'", scan: 0x28, shiftLabel: "\""))
        row.append(Key(label: "Enter", scan: Scan.enter, width: 1.9))
        return row
    }

    private static func bottomLetterRow() -> [Key] {
        var row: [Key] = [Key(label: "Shift", scan: Scan.shift, width: 2.4, modifier: true)]
        row += letters("zxcvbnm", base: 0x2C)
        row.append(Key(label: ",", scan: 0x33, shiftLabel: "<"))
        row.append(Key(label: ".", scan: 0x34, shiftLabel: ">"))
        row.append(Key(label: "/", scan: 0x35, shiftLabel: "?"))
        row.append(Key(label: "↑", scan: Scan.up, width: 1.2, repeats: true))
        row.append(Key(label: "Home", scan: Scan.home))
        return row
    }

    private static func spaceRow() -> [Key] {
        [
            Key(label: "Ctrl", scan: Scan.ctrl, width: 1.4, modifier: true),
            Key(label: "Win", scan: Scan.win, width: 1.2, modifier: true),
            Key(label: "Alt", scan: Scan.alt, width: 1.2, modifier: true),
            Key(label: "Space", scan: Scan.space, width: 6.2),
            Key(label: "←", scan: Scan.left, width: 1.2, repeats: true),
            Key(label: "↓", scan: Scan.down, width: 1.2, repeats: true),
            Key(label: "→", scan: Scan.right, width: 1.2, repeats: true),
            Key(label: "End", scan: Scan.end),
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

    /// Delay before a held key starts repeating, then the repeat interval (Android: 400 / 45 ms).
    static let repeatDelay: TimeInterval = 0.4
    static let repeatInterval: TimeInterval = 0.045
}
