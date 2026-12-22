import XCTest

/// Keys for a Mac host: it maps PC Ctrl to ⌘, Win to ⌃ and Alt to ⌥ (`scan_to_mac` on the host).
final class MacHostKeysTests: XCTestCase {
    func testMacModifiersAreThePcKeysTheHostTurnsIntoThem() {
        XCTAssertEqual(MacKeys.command, 0x1D)
        XCTAssertEqual(MacKeys.rightCommand, 0xE01D)
        XCTAssertEqual(MacKeys.control, 0xE05B)
        XCTAssertEqual(MacKeys.rightControl, 0xE05C)
        XCTAssertEqual(MacKeys.option, 0x38)
        XCTAssertEqual(MacKeys.rightOption, 0xE038)
        XCTAssertEqual(MacKeys.shift, 0x2A)
        XCTAssertEqual(MacKeys.rightShift, 0x36)
    }

    func testHardwareCommandAndControlArriveOnTheMacAsThemselves() {
        func mac(_ usage: Int) -> Int { MacKeys.hardwareScan(Scan.forHIDUsage(usage)) }
        XCTAssertEqual(mac(0xE3), MacKeys.command) // left ⌘
        XCTAssertEqual(mac(0xE7), MacKeys.rightCommand) // right ⌘
        XCTAssertEqual(mac(0xE0), MacKeys.control) // left ⌃
        XCTAssertEqual(mac(0xE4), MacKeys.rightControl) // right ⌃
        XCTAssertEqual(mac(0xE2), MacKeys.option) // left ⌥
        XCTAssertEqual(mac(0xE6), MacKeys.rightOption) // right ⌥
        XCTAssertEqual(mac(0xE1), MacKeys.shift)
        XCTAssertEqual(mac(0x04), 0x1E) // a
        XCTAssertEqual(mac(0x2A), Scan.backspace) // delete
        XCTAssertEqual(mac(0x4C), Scan.delete) // forward delete
        // A Windows host keeps today's mapping: ⌘ is Win, ⌃ is Ctrl.
        XCTAssertEqual(Scan.forHIDUsage(0xE3), Scan.win)
        XCTAssertEqual(Scan.forHIDUsage(0xE0), Scan.ctrl)
        for scan in [0x1D, 0xE01D, 0xE05B, 0xE05C, 0x38, 0x2A, 0x1E] {
            XCTAssertEqual(MacKeys.hardwareScan(MacKeys.hardwareScan(scan)), scan)
        }
    }

    func testMacShortcutsSendTheirPcChords() throws {
        let all = MacShortcuts.edit + MacShortcuts.moreEdit + MacShortcuts.system
        func shortcut(_ spoken: String) throws -> MacShortcut {
            try XCTUnwrap(all.first { $0.spoken == spoken }, spoken)
        }
        let cmd = MacKeys.command, ctrl = MacKeys.control, opt = MacKeys.option, shift = MacKeys.shift
        let expected: [(String, [Int], Int)] = [
            ("拷贝", [cmd], Scan.forChar("c")),
            ("粘贴", [cmd], Scan.forChar("v")),
            ("剪切", [cmd], Scan.forChar("x")),
            ("撤销", [cmd], Scan.forChar("z")),
            ("重做", [cmd, shift], Scan.forChar("z")),
            ("全选", [cmd], Scan.forChar("a")),
            ("存储", [cmd], Scan.forChar("s")),
            ("查找", [cmd], Scan.forChar("f")),
            ("切换应用", [cmd], Scan.tab),
            ("聚焦搜索", [cmd], Scan.space),
            ("调度中心", [ctrl], Scan.up),
            ("应用窗口", [ctrl], Scan.down),
            ("左边的桌面", [ctrl], Scan.left),
            ("右边的桌面", [ctrl], Scan.right),
            ("切换输入法", [ctrl], Scan.space),
            ("截屏与录屏", [shift, cmd], Scan.forChar("5")),
            ("强制退出", [opt, cmd], Scan.esc),
        ]
        XCTAssertEqual(all.count, expected.count)
        for (spoken, mods, scan) in expected {
            let s = try shortcut(spoken)
            XCTAssertEqual(s.mods, mods, spoken)
            XCTAssertEqual(s.scan, scan, spoken)
            XCTAssertNotEqual(s.scan, 0, spoken)
        }
        XCTAssertEqual(try shortcut("撤销").label, "⌘Z")
        XCTAssertEqual(try shortcut("强制退出").label, "⌥⌘Esc")
    }

    func testShortcutLabelsAreUniqueAndEachPressesAModifierOnce() {
        for cluster in [MacShortcuts.edit, MacShortcuts.moreEdit, MacShortcuts.system] {
            XCTAssertEqual(Set(cluster.map(\.label)).count, cluster.count)
            for s in cluster {
                XCTAssertEqual(Set(s.mods).count, s.mods.count, s.label)
                XCTAssertFalse(s.mods.contains(s.scan), s.label)
            }
        }
    }

    func testShortcutBorrowsOnlyTheModifiersNothingHolds() {
        let held: Set<Int> = [MacKeys.command]
        XCTAssertEqual(MacShortcuts.unheld([MacKeys.command, MacKeys.shift], isHeld: held.contains), [MacKeys.shift])
        XCTAssertEqual(MacShortcuts.unheld([MacKeys.command], isHeld: held.contains), [])
        XCTAssertEqual(MacShortcuts.unheld([MacKeys.control, MacKeys.command], isHeld: { _ in false }), [MacKeys.control, MacKeys.command])
    }

    func testMacKeyboardRows() {
        let rows = MacKeyboardLayout.rows
        XCTAssertEqual(rows.count, 6)
        XCTAssertEqual(rows[0].count, 14) // esc, F1…F12, ⌦
        XCTAssertEqual(rows[0].first?.scan, Scan.esc)
        XCTAssertEqual(rows[0].last?.scan, Scan.delete)
        XCTAssertEqual(rows[1].last?.scan, Scan.backspace)
        XCTAssertEqual(rows[1].last?.label, "delete")
        XCTAssertEqual(rows[2].first?.scan, Scan.tab)
        XCTAssertEqual(rows[3].first?.scan, 0x3A) // caps lock
        XCTAssertEqual(rows[3].last?.scan, Scan.enter)
        XCTAssertEqual(rows[4].first?.scan, MacKeys.shift)
        XCTAssertEqual(rows[4].last?.scan, MacKeys.rightShift)
        XCTAssertEqual(rows[5].map(\.scan), [
            MacKeys.control, MacKeys.option, MacKeys.command, Scan.space, MacKeys.rightCommand, MacKeys.rightOption,
            Scan.left, Scan.up, Scan.down, Scan.right,
        ])
        XCTAssertEqual(rows[5].map(\.label).prefix(3), ["⌃", "⌥", "⌘"])
        let modifiers = rows.joined().filter(\.modifier).map(\.scan)
        XCTAssertEqual(Set(modifiers), Set([
            MacKeys.shift, MacKeys.rightShift, MacKeys.control, MacKeys.option, MacKeys.command,
            MacKeys.rightCommand, MacKeys.rightOption,
        ]))
        // The modifier symbols are read out by name.
        XCTAssertTrue(rows.joined().filter(\.modifier).allSatisfy { $0.spoken != nil })
        // Keys line up like the PC keyboard's: every row as wide as the PC row.
        for (i, row) in rows.enumerated() {
            XCTAssertEqual(Set(row.map(\.id)).count, row.count, "row \(i)")
            let pc = PcKeyboardLayout.rows[i].reduce(0) { $0 + $1.width }
            XCTAssertEqual(row.reduce(0) { $0 + $1.width }, pc, accuracy: 1e-9, "row \(i)")
        }
        // Letters, digits and punctuation are the PC keyboard's keys.
        func typing(_ rows: [[PcKeyboardLayout.Key]]) -> [String: Int] {
            var out: [String: Int] = [:]
            for k in rows.joined() where k.label.count == 1 && !k.modifier && k.scan < 0x3A {
                out[k.label] = k.scan
            }
            return out
        }
        XCTAssertEqual(typing(rows), typing(PcKeyboardLayout.rows))
        XCTAssertEqual(rows[1][1].label(shifted: true), "!")
    }

    func testEitherShiftShowsShiftedLabels() {
        var latch = ModifierLatch()
        _ = latch.toggle(MacKeys.rightShift, nowMs: 0)
        XCTAssertTrue(latch.shiftActive)
        _ = latch.toggle(MacKeys.rightShift, nowMs: 1_000)
        XCTAssertFalse(latch.shiftActive)
        _ = latch.toggle(Scan.shift, nowMs: 2_000)
        XCTAssertTrue(latch.shiftActive)
    }

    func testClipboardTextNamesTheMacInEnglish() {
        let status = ClipboardSyncStatus(direction: .fromHost, summary: "x", timestamp: Date())
        XCTAssertEqual(status.label(isEnglish: true), "From PC · x")
        XCTAssertEqual(status.label(isEnglish: true, host: "Mac"), "From Mac · x")
        XCTAssertEqual(status.label(isEnglish: false, host: "Mac"), "来自电脑 · x")
        let text = ClipboardPayload.text("hi")
        XCTAssertEqual(text.toastText(direction: .toHost, isEnglish: true), "Sent text to PC clipboard")
        XCTAssertEqual(text.toastText(direction: .toHost, isEnglish: true, host: "Mac"), "Sent text to Mac clipboard")
        XCTAssertEqual(text.toastText(direction: .fromHost, isEnglish: false, host: "Mac"), "已同步电脑剪贴板文字")
    }
}
