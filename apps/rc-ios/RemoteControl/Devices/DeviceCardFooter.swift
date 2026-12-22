import SwiftUI

/// Chips and action buttons below a device card's header. Side by side when they fit,
/// stacked on narrow cards so nothing clips.
struct DeviceCardFooter: View {
    let model: AppModel
    let status: DeviceStatus

    var body: some View {
        ViewThatFits(in: .horizontal) {
            HStack(spacing: Theme.Spacing.s) {
                if status.hasChips {
                    DeviceChipRow(status: status)
                }
                Spacer(minLength: Theme.Spacing.s)
                DeviceActionButtons(model: model, status: status)
            }
            VStack(alignment: .leading, spacing: Theme.Spacing.s) {
                if status.hasChips {
                    DeviceChipRow(status: status)
                }
                if status.hasActions {
                    DeviceActionButtons(model: model, status: status)
                }
            }
        }
    }
}
