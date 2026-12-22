import SwiftUI

/// Section title above a device grid, with the number of computers in it.
struct DeviceSectionHeader: View {
    let title: String
    let count: Int

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: Theme.Spacing.s) {
            Text(title)
            if count > 0 {
                Text("\(count)")
                    .monospacedDigit()
                    .foregroundStyle(.tertiary)
            }
        }
        .font(.headline)
        .foregroundStyle(.secondary)
        .padding(.horizontal, Theme.Spacing.xxs)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(.isHeader)
    }
}
